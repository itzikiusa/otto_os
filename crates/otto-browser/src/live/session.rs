//! One remote live session: a page target (in its own browser context when
//! ephemeral) driven over the process's CDP pipe. Owns the screencast (with
//! per-viewer ack backpressure + adaptive quality), viewer input dispatch,
//! the human/agent control lock, navigation, screenshots, JS dialogs, and the
//! screenshot-then-approve hold for an agent's outward actions.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex as StdMutex, Weak};
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{mpsc, Mutex as AsyncMutex};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Bytes;

use crate::recovery::{
    is_safe_restore_url, redact_action_target, NavigationSafety, PendingFormState, RecoveryStore,
    ScrollPosition, TabRecoverySnapshot,
};

use super::conn::CdpEvent;
use super::control::{ControlError, ControlLock};
use super::devtools::{self, DevtoolsBuffer, DevtoolsSnapshot, InspectedElement};
use super::emulation::{self, EmulationConfig};
use super::flow::{Adaptive, ViewerFlow};
use super::guard::{self, Paused};
use super::hooks::{LiveAudit, LiveHooks, OutwardAction};
use super::input;
use super::process::{download_behavior, ephemeral_downloads_dir, ChromeProcess};
use super::protocol::{
    encode_frame, jpeg_size, ClientMsg, ControlAction, FrameHeader, NavAction, ServerMsg,
    FRAME_VERSION,
};
use super::runtime::{cdp_live, LiveError};
use super::types::{
    safe_segment, ControllerKind, LiveSessionInfo, SessionState, Viewport, MAX_VIEWERS,
};

/// Per-input CDP call budget (a page stuck in a JS dialog never answers).
const INPUT_TIMEOUT: Duration = Duration::from_secs(5);
/// Mouse moves closer together than this are coalesced (dropped).
const MOVE_COALESCE: Duration = Duration::from_millis(8);
/// Cursor-shape probes at most this often.
const CURSOR_PROBE_EVERY: Duration = Duration::from_millis(100);
/// An unanswered JS dialog is dismissed after this long.
const DIALOG_AUTO_DISMISS: Duration = Duration::from_secs(60);
/// How long an agent's outward action waits for a human decision.
pub const OUTWARD_APPROVAL_TIMEOUT: Duration = Duration::from_secs(600);
/// Outbound queue per viewer (frames are window-limited, so this only fills
/// when the viewer's socket is wedged — it is then dropped).
const VIEWER_QUEUE: usize = 64;
/// Full-page captures are clipped to this many CSS px per side.
pub const MAX_CAPTURE_PX: f64 = 16_384.0;
const MAX_CAPTURE_AREA: f64 = 12_000_000.0;

/// What a viewer's WebSocket task sends.
#[derive(Debug, Clone)]
pub enum ViewerOut {
    Text(String),
    Frame(Arc<Bytes>),
}

struct Viewer {
    user_id: String,
    can_drive: bool,
    warned: bool,
    tx: mpsc::Sender<ViewerOut>,
    flow: ViewerFlow<Arc<Bytes>>,
    visible: bool,
}

struct Inner {
    state: SessionState,
    url: String,
    title: String,
    loading: bool,
    can_go_back: bool,
    can_go_forward: bool,
    viewport: Viewport,
    emulation: EmulationConfig,
    devtools: DevtoolsBuffer,
    control: ControlLock,
    created_at: String,
    last_activity: Instant,
    last_activity_at: String,
    screencast_on: bool,
    adaptive: Adaptive,
    pending_cdp_ack: Option<i64>,
    latest_frame: Option<(u64, Arc<Bytes>)>,
    initial_error: Option<ServerMsg>,
    last_move: Option<Instant>,
    last_probe: Option<Instant>,
    cursor: String,
    dialog_seq: u64,
    pending_dialog: Option<ServerMsg>,
    guard_spa_mutations: bool,
    /// Explicit human override (`Some(false)` opts out of auto-guard on agent acquire).
    guard_spa_override: Option<bool>,
    /// Last known safe read-only (`GET`) URL for crash recovery.
    last_safe_url: String,
    /// Last observed viewport scroll offset (from screencast metadata).
    last_scroll: ScrollPosition,
    /// Active/in-flight mutating form submission (never auto-resubmitted on crash).
    pending_form: Option<PendingFormState>,
}

/// What opening a session needs.
#[derive(Debug, Clone)]
pub struct OpenParams {
    pub tab_id: String,
    pub workspace_id: String,
    pub owner_id: String,
    pub profile: String,
    pub viewport: Viewport,
    pub url: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ScreenshotMode {
    #[default]
    Viewport,
    FullPage,
    Element,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ImageFormat {
    #[default]
    Png,
    Jpeg,
}

impl ImageFormat {
    pub fn mime(self) -> &'static str {
        match self {
            ImageFormat::Png => "image/png",
            ImageFormat::Jpeg => "image/jpeg",
        }
    }
}

/// `BrowserScreenshotReq`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ScreenshotRequest {
    #[serde(default)]
    pub mode: ScreenshotMode,
    #[serde(default)]
    pub selector: Option<String>,
    #[serde(default)]
    pub format: ImageFormat,
    #[serde(default)]
    pub quality: Option<u8>,
}

pub struct Screenshot {
    pub bytes: Vec<u8>,
    pub mime: &'static str,
    pub url: String,
}

#[derive(Deserialize)]
pub struct PageText {
    pub url: String,
    pub title: String,
    pub text: String,
    #[serde(default)]
    pub selected_text: String,
}

/// Active selection + document identity snapshot from a remote live tab (OT-03.31).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageSelection {
    pub url: String,
    pub title: String,
    pub text: String,
}

/// Pure JS expression reading the live page's selection without exposing password inputs.
pub fn page_selection_expr() -> &'static str {
    r#"(() => {
        const e = document.activeElement;
        let selected = "";
        if (!(e instanceof HTMLInputElement && e.type === "password")) {
            selected = e && typeof e.selectionStart === "number" && typeof e.selectionEnd === "number"
                ? e.value.slice(e.selectionStart, e.selectionEnd)
                : String(window.getSelection() ?? "");
        }
        return {
            url: location.href,
            title: document.title.slice(0, 1024),
            text: selected.trim().slice(0, 30000).toWellFormed(),
        };
    })()"#
}

/// A clip rectangle in CSS px.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Clip {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// `Page.captureScreenshot` params. Pure — unit-tested.
pub fn screenshot_params(format: ImageFormat, quality: Option<u8>, clip: Option<Clip>) -> Value {
    let mut p = json!({
        "format": match format { ImageFormat::Png => "png", ImageFormat::Jpeg => "jpeg" },
    });
    if format == ImageFormat::Jpeg {
        p["quality"] = json!(quality.unwrap_or(80).clamp(1, 100));
    }
    if let Some(c) = clip {
        let w = c.width.clamp(1.0, MAX_CAPTURE_PX);
        let h = c.height.clamp(1.0, MAX_CAPTURE_PX);
        p["clip"] =
            json!({"x": c.x.max(0.0), "y": c.y.max(0.0), "width": w, "height": h, "scale": 1});
        p["captureBeyondViewport"] = json!(true);
    }
    p
}

/// JS returning the document-relative box of the first `selector` match
/// (`null` when nothing matches). The selector is JSON-escaped.
pub fn element_box_expr(selector: &str) -> String {
    let sel = serde_json::to_string(selector).unwrap_or_else(|_| "\"\"".into());
    format!(
        "(function(){{var e;try{{e=document.querySelector({sel});}}catch(_){{return null;}}\
         if(!e)return null;e.scrollIntoView({{block:'nearest',inline:'nearest'}});\
         var r=e.getBoundingClientRect();\
         return {{x:r.left+window.scrollX,y:r.top+window.scrollY,w:r.width,h:r.height}};}})()"
    )
}

pub struct LiveSession {
    pub tab_id: String,
    pub workspace_id: String,
    pub owner_id: String,
    pub profile: String,
    proc: Arc<ChromeProcess>,
    target_id: String,
    sid: String,
    context_id: Option<String>,
    downloads_dir: PathBuf,
    data_dir: PathBuf,
    hooks: Arc<dyn LiveHooks>,
    recovery: Option<Arc<RecoveryStore>>,
    inner: StdMutex<Inner>,
    emulation_lock: AsyncMutex<()>,
    devtools_lock: AsyncMutex<()>,
    initial_navigation: otto_core::cancel_signal::CancelSignal,
    initial_navigation_lock: AsyncMutex<()>,
    viewers: StdMutex<HashMap<u64, Viewer>>,
    input_budget: Arc<tokio::sync::Semaphore>,
    next_viewer: AtomicU64,
    frame_seq: AtomicU64,
    history_refresh: AtomicU8,
    closed: AtomicBool,
    close_done: tokio::sync::watch::Sender<bool>,
    event_task: StdMutex<Option<JoinHandle<()>>>,
}

fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339()
}

impl LiveSession {
    /// Create the context/target, attach, enable the domains, and navigate.
    pub async fn create(
        proc: Arc<ChromeProcess>,
        p: OpenParams,
        data_dir: PathBuf,
        hooks: Arc<dyn LiveHooks>,
    ) -> Result<Arc<Self>, LiveError> {
        Self::create_with_recovery(proc, p, data_dir, hooks, None).await
    }

    /// Create a live session bound to an optional `(workspace_id, owner_id)`-scoped
    /// [`RecoveryStore`] and verify strict process-scope containment (OT-23.02 / OT-23.03).
    pub async fn create_with_recovery(
        proc: Arc<ChromeProcess>,
        p: OpenParams,
        data_dir: PathBuf,
        hooks: Arc<dyn LiveHooks>,
        recovery: Option<Arc<RecoveryStore>>,
    ) -> Result<Arc<Self>, LiveError> {
        if !proc.key.matches_scope(&p.workspace_id, &p.owner_id) {
            return Err(LiveError::Conflict(
                "browser process belongs to a different workspace or identity".into(),
            ));
        }
        let conn = proc.conn.clone();
        let vp = p.viewport.clamped();
        let ephemeral = proc.key.is_ephemeral();

        let context_id = if ephemeral {
            let r = conn
                .call(
                    "Target.createBrowserContext",
                    json!({"disposeOnDetach": true}),
                    None,
                )
                .await
                .map_err(cdp_live)?;
            Some(
                r["browserContextId"]
                    .as_str()
                    .ok_or_else(|| LiveError::Engine("no browserContextId".into()))?
                    .to_string(),
            )
        } else {
            None
        };
        let downloads_dir = if ephemeral {
            ephemeral_downloads_dir(&data_dir, &p.workspace_id, &p.owner_id)
        } else {
            proc.downloads_dir.clone()
        };

        let target = Self::create_target(&proc, context_id.as_deref(), &downloads_dir, vp).await;
        let (target_id, sid) = match target {
            Ok(t) => t,
            Err(e) => {
                if let Some(ctx) = &context_id {
                    let _ = conn
                        .call(
                            "Target.disposeBrowserContext",
                            json!({"browserContextId": ctx}),
                            None,
                        )
                        .await;
                }
                return Err(e);
            }
        };

        let (tx, rx) = mpsc::channel::<CdpEvent>(super::conn::QUEUE_MESSAGES);
        conn.route(&sid, tx);
        let now = Instant::now();
        let session = Arc::new(Self {
            tab_id: p.tab_id.clone(),
            workspace_id: p.workspace_id.clone(),
            owner_id: p.owner_id.clone(),
            profile: p.profile.clone(),
            proc: proc.clone(),
            target_id: target_id.clone(),
            sid: sid.clone(),
            context_id,
            downloads_dir,
            data_dir,
            hooks,
            recovery,
            inner: StdMutex::new(Inner {
                state: SessionState::Starting,
                url: "about:blank".into(),
                title: String::new(),
                loading: false,
                can_go_back: false,
                can_go_forward: false,
                viewport: vp,
                emulation: EmulationConfig::default(),
                devtools: DevtoolsBuffer::default(),
                control: ControlLock::default(),
                created_at: now_rfc3339(),
                last_activity: now,
                last_activity_at: now_rfc3339(),
                screencast_on: false,
                adaptive: Adaptive::new(now),
                pending_cdp_ack: None,
                latest_frame: None,
                initial_error: None,
                last_move: None,
                last_probe: None,
                cursor: "default".into(),
                dialog_seq: 0,
                pending_dialog: None,
                guard_spa_mutations: false,
                guard_spa_override: None,
                last_safe_url: p
                    .url
                    .as_deref()
                    .filter(|u| is_safe_restore_url(u))
                    .unwrap_or_default()
                    .to_string(),
                last_scroll: ScrollPosition::default(),
                pending_form: None,
            }),
            emulation_lock: AsyncMutex::new(()),
            devtools_lock: AsyncMutex::new(()),
            initial_navigation: Default::default(),
            initial_navigation_lock: AsyncMutex::new(()),
            viewers: StdMutex::new(HashMap::new()),
            input_budget: Arc::new(tokio::sync::Semaphore::new(2 * 1024 * 1024)),
            next_viewer: AtomicU64::new(1),
            frame_seq: AtomicU64::new(0),
            history_refresh: AtomicU8::new(0),
            closed: AtomicBool::new(false),
            close_done: tokio::sync::watch::channel(false).0,
            event_task: StdMutex::new(None),
        });
        proc.register(&target_id, &session);
        let task = tokio::spawn(session_loop(Arc::downgrade(&session), rx));
        if let Ok(mut t) = session.event_task.lock() {
            *t = Some(task);
        }

        if let Err(e) = session.enable_domains(vp).await {
            session.close("closed").await;
            return Err(e);
        }
        session.set_state(SessionState::Ready);
        if let Some(url) = &p.url {
            if let Err(e) = session.navigate(NavAction::Goto, Some(url.clone())).await {
                tracing::info!("browser live: initial navigation failed: {e}");
            }
        }
        session.hooks.session_changed(&session.info());
        Ok(session)
    }

    async fn create_target(
        proc: &Arc<ChromeProcess>,
        context_id: Option<&str>,
        downloads_dir: &std::path::Path,
        vp: Viewport,
    ) -> Result<(String, String), LiveError> {
        let conn = &proc.conn;
        if let Some(ctx) = context_id {
            conn.call(
                "Browser.setDownloadBehavior",
                download_behavior(proc.download_policy, downloads_dir, Some(ctx)),
                None,
            )
            .await
            .map_err(cdp_live)?;
        }
        let mut create = json!({"url": "about:blank", "width": vp.width, "height": vp.height});
        if let Some(ctx) = context_id {
            create["browserContextId"] = json!(ctx);
        }
        let r = conn
            .call("Target.createTarget", create, None)
            .await
            .map_err(cdp_live)?;
        let target_id = r["targetId"]
            .as_str()
            .ok_or_else(|| LiveError::Engine("Target.createTarget: no targetId".into()))?
            .to_string();
        let attached = conn
            .call(
                "Target.attachToTarget",
                json!({"targetId": target_id, "flatten": true}),
                None,
            )
            .await
            .map_err(cdp_live)
            .and_then(|r| {
                r["sessionId"]
                    .as_str()
                    .map(str::to_string)
                    .ok_or_else(|| LiveError::Engine("Target.attachToTarget: no sessionId".into()))
            });
        match attached {
            Ok(sid) => Ok((target_id, sid)),
            Err(e) => {
                conn.send("Target.closeTarget", json!({"targetId": target_id}), None);
                Err(e)
            }
        }
    }

    async fn enable_domains(&self, vp: Viewport) -> Result<(), LiveError> {
        let sid = Some(self.sid.as_str());
        let conn = &self.proc.conn;
        if !self.proc.browser_fetch {
            // Per-target fallback: without interception this page would browse
            // unguarded by the Fetch pump — refuse (fail closed).
            conn.call(
                "Fetch.enable",
                json!({"patterns": [{"urlPattern": "*", "requestStage": "Request"}]}),
                sid,
            )
            .await
            .map_err(|e| {
                LiveError::Engine(format!("cannot intercept this page's requests: {e}"))
            })?;
        }
        let (page_res, _, _, metrics_res) = tokio::join!(
            conn.call("Page.enable", json!({}), sid),
            conn.call(
                "Page.setInterceptFileChooserDialog",
                json!({"enabled": true}),
                sid,
            ),
            conn.call(
                "Emulation.setFocusEmulationEnabled",
                json!({"enabled": true}),
                sid,
            ),
            conn.call(
                "Emulation.setDeviceMetricsOverride",
                metrics_params(vp),
                sid,
            ),
        );
        page_res.map_err(cdp_live)?;
        metrics_res.map_err(cdp_live)?;
        Ok(())
    }

    // ---------------------------------------------------------------- state

    pub fn info(&self) -> LiveSessionInfo {
        let viewers = self.viewers.lock().map(|v| v.len()).unwrap_or(0) as u32;
        let i = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        LiveSessionInfo {
            tab_id: self.tab_id.clone(),
            workspace_id: self.workspace_id.clone(),
            owner_id: self.owner_id.clone(),
            engine: "remote",
            build: self.proc.build,
            version: self.proc.version.clone(),
            profile: self.profile.clone(),
            headed: self.proc.headed,
            state: i.state,
            url: i.url.clone(),
            title: i.title.clone(),
            loading: i.loading,
            can_go_back: i.can_go_back,
            can_go_forward: i.can_go_forward,
            viewport: i.viewport,
            emulation: i.emulation.clone(),
            devtools_enabled: i.devtools.enabled,
            controller: i.control.kind(),
            controller_user_id: i.control.human_user().map(str::to_string),
            viewers,
            guard_spa_mutations: i.guard_spa_mutations,
            created_at: i.created_at.clone(),
            last_activity_at: i.last_activity_at.clone(),
        }
    }

    pub fn state(&self) -> SessionState {
        self.inner
            .lock()
            .map(|i| i.state)
            .unwrap_or(SessionState::Closed)
    }

    /// Usable (not crashed / closed).
    pub fn is_live(&self) -> bool {
        !self.closed.load(Ordering::SeqCst)
            && matches!(self.state(), SessionState::Starting | SessionState::Ready)
    }

    pub fn agent_drives(&self) -> bool {
        self.inner
            .lock()
            .map(|i| i.control.agent_drives())
            .unwrap_or(false)
    }

    pub fn guard_spa_mutations(&self) -> bool {
        self.inner
            .lock()
            .map(|i| i.guard_spa_mutations)
            .unwrap_or(false)
    }

    /// Effective SPA mutation guard for request interception: enabled whenever
    /// configured on OR when an agent drives the session and the user has not
    /// explicitly opted out (OT-23.02).
    pub fn effective_guard_spa_mutations(&self) -> bool {
        self.inner
            .lock()
            .map(|i| {
                i.guard_spa_mutations
                    || (i.control.agent_drives() && i.guard_spa_override != Some(false))
            })
            .unwrap_or(false)
    }

    /// Initialize default SPA mutation guard from runtime settings without
    /// recording an explicit per-session human opt-out.
    pub(super) fn init_guard_spa_mutations(&self, enabled: bool) {
        if let Ok(mut i) = self.inner.lock() {
            i.guard_spa_mutations = enabled;
        }
    }

    /// Toggle the SPA (`Fetch`/`XHR`) outward mutation guard live for this
    /// session and broadcast updated state to viewers. Records an explicit
    /// user preference so `set_guard_spa_mutations(false)` is honoured even
    /// while an agent drives.
    pub fn set_guard_spa_mutations(&self, enabled: bool) -> bool {
        let changed = self
            .inner
            .lock()
            .map(|mut i| {
                let prev = i.guard_spa_mutations;
                i.guard_spa_mutations = enabled;
                i.guard_spa_override = Some(enabled);
                prev != enabled
            })
            .unwrap_or(false);
        if changed {
            self.touch();
            self.broadcast_state();
            self.audit(
                "browser.live.guard",
                None,
                json!({ "guard_spa_mutations": enabled }),
            );
        }
        changed
    }

    /// Record a safe read-only (`GET`) top-level document navigation for crash
    /// recovery (OT-23.03). Clears any previously completed pending form state.
    pub fn record_safe_document_nav(&self, url: &str) {
        if !is_safe_restore_url(url) {
            return;
        }
        if let Ok(mut i) = self.inner.lock() {
            i.last_safe_url = url.to_string();
            i.pending_form = None;
        }
        let _ = self.persist_recovery_snapshot(false);
    }

    /// Record an active/in-flight mutating document form submission (`POST`/
    /// `PUT`/`PATCH`/`DELETE`) so crash recovery refuses to blindly resubmit
    /// it and instead restores the safe pre-submit page (OT-23.03).
    pub fn record_pending_form(&self, action_url: &str, method: &str) {
        if let Ok(mut i) = self.inner.lock() {
            let safe_origin = if is_safe_restore_url(&i.last_safe_url) {
                i.last_safe_url.clone()
            } else if is_safe_restore_url(&i.url) {
                i.url.clone()
            } else {
                String::new()
            };
            i.pending_form = Some(PendingFormState {
                form_page_url: safe_origin,
                action_target: redact_action_target(action_url),
                method: method.to_ascii_uppercase(),
                dirty_field_count: 0,
                recorded_at: now_rfc3339(),
            });
        }
        let _ = self.persist_recovery_snapshot(false);
    }

    /// Build the current recovery snapshot for this tab.
    pub fn recovery_snapshot(&self, crashed: bool) -> TabRecoverySnapshot {
        let i = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let safe_url = if is_safe_restore_url(&i.last_safe_url) {
            i.last_safe_url.clone()
        } else if is_safe_restore_url(&i.url) {
            i.url.clone()
        } else {
            String::new()
        };
        let safety = if i.pending_form.is_some() {
            NavigationSafety::PendingFormSubmission
        } else {
            NavigationSafety::SafeReadOnly
        };
        TabRecoverySnapshot {
            tab_id: self.tab_id.clone(),
            workspace_id: self.workspace_id.clone(),
            owner_id: self.owner_id.clone(),
            safe_url,
            title: i.title.clone(),
            method: "GET".into(),
            scroll: i.last_scroll.sanitized(),
            annotation_ids: Vec::new(),
            safety,
            pending_form: i.pending_form.clone(),
            crashed,
            updated_at: now_rfc3339(),
        }
    }

    fn persist_recovery_snapshot(&self, crashed: bool) -> TabRecoverySnapshot {
        let snap = self.recovery_snapshot(crashed);
        if let Some(store) = &self.recovery {
            if !snap.safe_url.is_empty() || snap.pending_form.is_some() || crashed {
                store.upsert(snap.clone());
            }
        }
        snap
    }

    pub fn downloads_dir(&self) -> PathBuf {
        self.downloads_dir.clone()
    }

    pub fn context_id(&self) -> Option<String> {
        self.context_id.clone()
    }

    pub fn viewer_count(&self) -> usize {
        self.viewers.lock().map(|v| v.len()).unwrap_or(0)
    }

    pub fn headed(&self) -> bool {
        self.proc.headed
    }

    /// Snapshot the visible document, active selection, and identity in the same evaluation.
    pub async fn page_text(&self) -> Result<PageText, LiveError> {
        let reply = self
            .proc
            .conn
            .call_with_timeout(
                "Runtime.evaluate",
                json!({
                    "expression": r#"(() => {
                        const e = document.activeElement;
                        let selected = "";
                        if (!(e instanceof HTMLInputElement && e.type === "password")) {
                            selected = e && typeof e.selectionStart === "number" && typeof e.selectionEnd === "number"
                                ? e.value.slice(e.selectionStart, e.selectionEnd)
                                : String(window.getSelection() ?? "");
                        }
                        return {
                            url: location.href,
                            title: document.title.slice(0, 1024),
                            text: (document.body?.innerText ?? "").slice(0, 30000).toWellFormed(),
                            selected_text: selected.trim().slice(0, 30000).toWellFormed(),
                        };
                    })()"#,
                    "returnByValue": true,
                }),
                Some(&self.sid),
                INPUT_TIMEOUT,
            )
            .await
            .map_err(cdp_live)?;
        let page: PageText = serde_json::from_value(reply["result"]["value"].clone())
            .map_err(|_| LiveError::Engine("could not read the live page".into()))?;
        if !page.url.starts_with("http://") && !page.url.starts_with("https://") {
            return Err(LiveError::NotFound);
        }
        Ok(page)
    }

    /// Snapshot the live document's current text selection and active URL in one evaluation (OT-03.31).
    pub async fn page_selection(&self) -> Result<PageSelection, LiveError> {
        let reply = self
            .proc
            .conn
            .call_with_timeout(
                "Runtime.evaluate",
                json!({
                    "expression": page_selection_expr(),
                    "returnByValue": true,
                }),
                Some(&self.sid),
                INPUT_TIMEOUT,
            )
            .await
            .map_err(cdp_live)?;
        let sel: PageSelection = serde_json::from_value(reply["result"]["value"].clone())
            .map_err(|_| LiveError::Engine("could not read the live page selection".into()))?;
        if !sel.url.starts_with("http://") && !sel.url.starts_with("https://") {
            return Err(LiveError::NotFound);
        }
        Ok(sel)
    }

    /// Idle time — `None` while a viewer is attached.
    pub fn idle_for(&self, now: Instant) -> Option<Duration> {
        if self
            .viewers
            .lock()
            .is_ok_and(|vs| vs.values().any(|v| v.visible))
        {
            return None;
        }
        self.inner
            .lock()
            .ok()
            .map(|i| now.saturating_duration_since(i.last_activity))
    }

    fn touch(&self) {
        if let Ok(mut i) = self.inner.lock() {
            i.last_activity = Instant::now();
            i.last_activity_at = now_rfc3339();
        }
    }

    fn set_state(&self, s: SessionState) {
        if let Ok(mut i) = self.inner.lock() {
            i.state = s;
        }
        self.broadcast_state();
    }

    // -------------------------------------------------------------- viewers

    fn send_to(&self, viewer_id: u64, msg: ServerMsg) {
        let tx = self
            .viewers
            .lock()
            .ok()
            .and_then(|v| v.get(&viewer_id).map(|v| v.tx.clone()));
        if let Some(tx) = tx {
            let _ = tx.try_send(ViewerOut::Text(msg.to_json()));
        }
    }

    fn broadcast_msg(&self, msg: ServerMsg) {
        let telemetry = matches!(msg, ServerMsg::Console { .. } | ServerMsg::Network { .. });
        let text = msg.to_json();
        let mut dead = Vec::new();
        if let Ok(vs) = self.viewers.lock() {
            for (id, v) in vs.iter() {
                if telemetry && v.tx.capacity() <= 16 {
                    continue;
                }
                if v.tx.try_send(ViewerOut::Text(text.clone())).is_err() {
                    dead.push(*id);
                }
            }
        }
        if !dead.is_empty() {
            self.remove_viewers(&dead);
        }
    }

    pub fn broadcast_state(&self) {
        let info = self.info();
        self.broadcast_msg(ServerMsg::State {
            session: Box::new(info),
        });
    }

    pub fn notify_blocked(&self, host: &str) {
        self.broadcast_msg(ServerMsg::Blocked {
            host: host.to_string(),
            reason: "ssrf",
        });
    }

    pub fn notify_popup(&self, url: &str) {
        self.broadcast_msg(ServerMsg::Popup {
            url: url.to_string(),
        });
    }

    pub fn notify_download(&self, status: &'static str, filename: &str, bytes: Option<u64>) {
        self.broadcast_msg(ServerMsg::Download {
            status,
            filename: filename.to_string(),
            bytes,
        });
    }

    /// Attach a viewer (the WS task). `can_drive` = Edit + ws editor.
    pub fn attach(
        self: &Arc<Self>,
        user_id: &str,
        can_drive: bool,
    ) -> Result<ViewerHandle, LiveError> {
        if !self.is_live() {
            return Err(LiveError::NotFound);
        }
        let (tx, rx) = mpsc::channel(VIEWER_QUEUE);
        let id = self.next_viewer.fetch_add(1, Ordering::SeqCst);
        {
            let mut vs = self.viewers.lock().map_err(|_| LiveError::NotFound)?;
            if vs.len() >= MAX_VIEWERS {
                return Err(LiveError::Conflict(format!(
                    "at most {MAX_VIEWERS} viewers per live session"
                )));
            }
            vs.insert(
                id,
                Viewer {
                    user_id: user_id.to_string(),
                    can_drive,
                    warned: false,
                    tx,
                    flow: ViewerFlow::default(),
                    visible: true,
                },
            );
        }
        self.touch();
        self.broadcast_state();
        let error = self.inner.lock().ok().and_then(|i| i.initial_error.clone());
        if let Some(error) = error {
            self.send_to(id, error);
        }
        let dialog = self
            .inner
            .lock()
            .ok()
            .and_then(|i| i.pending_dialog.clone());
        if let Some(dialog) = dialog {
            self.send_to(id, dialog);
        }
        self.sync_screencast(Some(id));
        Ok(ViewerHandle {
            id,
            rx,
            session: self.clone(),
        })
    }

    /// Single viewer-removal cleanup path (explicit detach and queue-full
    /// evictions in `broadcast_msg`, `on_frame`, and `on_ack`): releases
    /// `ControlLock` for any user with no remaining driving viewer, stops the
    /// screencast when the last viewer leaves, bumps activity, and broadcasts
    /// the updated state.
    fn remove_viewers(&self, viewer_ids: &[u64]) {
        if viewer_ids.is_empty() {
            return;
        }
        let departed_drivers = match self.viewers.lock() {
            Ok(mut vs) => {
                let mut removed_users = Vec::new();
                for id in viewer_ids {
                    if let Some(v) = vs.remove(id) {
                        if !removed_users.contains(&v.user_id) {
                            removed_users.push(v.user_id);
                        }
                    }
                }
                if removed_users.is_empty() {
                    return;
                }
                removed_users
                    .into_iter()
                    .filter(|u| {
                        !vs.values()
                            .any(|v| v.user_id == *u && v.can_drive && v.visible)
                    })
                    .collect::<Vec<_>>()
            }
            Err(_) => return,
        };
        if !departed_drivers.is_empty() {
            if let Ok(mut i) = self.inner.lock() {
                for user in &departed_drivers {
                    i.control.human_left(user);
                }
            }
        }
        self.sync_screencast(None);
        self.touch();
        self.broadcast_state();
    }

    fn detach(&self, viewer_id: u64) {
        self.remove_viewers(&[viewer_id]);
    }

    fn set_visible(&self, id: u64, visible: bool) {
        let release = if let Ok(mut viewers) = self.viewers.lock() {
            let Some(viewer) = viewers.get_mut(&id) else {
                return;
            };
            if viewer.visible == visible {
                return;
            }
            viewer.visible = visible;
            viewer.flow = ViewerFlow::default();
            let user = viewer.user_id.clone();
            (!visible
                && !viewers
                    .values()
                    .any(|v| v.visible && v.can_drive && v.user_id == user))
            .then_some(user)
        } else {
            return;
        };
        if let Some(user) = release {
            if let Ok(mut inner) = self.inner.lock() {
                inner.control.human_left(&user);
            }
            self.broadcast_state();
        }
        self.touch();
        self.sync_screencast(visible.then_some(id));
    }

    fn set_can_drive(&self, viewer_id: u64, can_drive: bool) {
        let release_user = match self.viewers.lock() {
            Ok(mut vs) => {
                let Some(v) = vs.get_mut(&viewer_id) else {
                    return;
                };
                v.can_drive = can_drive;
                if !can_drive {
                    let user = v.user_id.clone();
                    let still_driving = vs
                        .values()
                        .any(|other| other.user_id == user && other.can_drive && other.visible);
                    (!still_driving).then_some(user)
                } else {
                    None
                }
            }
            Err(_) => return,
        };
        if let Some(user) = release_user {
            let released = self
                .inner
                .lock()
                .map(|mut i| i.control.human_left(&user))
                .unwrap_or(false);
            if released {
                self.touch();
                self.broadcast_state();
            }
        }
    }

    // ------------------------------------------------------------ screencast

    /// Stream transitions and Chrome ACKs are serialized under the same
    /// viewer → session lock order as frame delivery.
    fn sync_screencast(&self, seed: Option<u64>) {
        let (Ok(mut viewers), Ok(mut inner)) = (self.viewers.lock(), self.inner.lock()) else {
            return;
        };
        let active = viewers.values().any(|v| v.visible);
        if active && !inner.screencast_on {
            self.start_screencast(&mut inner);
        } else if !active && inner.screencast_on {
            self.stop_screencast(&mut inner);
        }
        if let Some((seq, frame)) = &inner.latest_frame {
            if let Some(viewer) = seed
                .and_then(|id| viewers.get_mut(&id))
                .filter(|v| v.visible && v.flow.is_empty())
            {
                if let Some(frame) = viewer.flow.offer(*seq, frame.clone(), Instant::now()) {
                    let _ = viewer.tx.try_send(ViewerOut::Frame(frame));
                }
            }
        }
        if viewers.values().any(|v| v.visible && v.flow.has_capacity()) {
            if let Some(ack) = inner.pending_cdp_ack.take() {
                self.ack_chrome(ack);
            }
        }
    }

    fn start_screencast(&self, inner: &mut Inner) {
        inner.screencast_on = true;
        let (quality, nth, max_scale) = inner.adaptive.params();
        let vp = inner.viewport;
        let scale = vp
            .device_scale_factor
            .min(max_scale)
            .min((2_073_600.0 / (f64::from(vp.width) * f64::from(vp.height))).sqrt());
        self.proc.conn.send(
            "Page.startScreencast",
            json!({
                "format": "jpeg",
                "quality": quality,
                "maxWidth": (vp.width as f64 * scale).round() as u32,
                "maxHeight": (vp.height as f64 * scale).round() as u32,
                "everyNthFrame": nth,
            }),
            Some(&self.sid),
        );
    }

    fn stop_screencast(&self, inner: &mut Inner) {
        inner.screencast_on = false;
        inner.pending_cdp_ack = None;
        inner.latest_frame = None;
        self.proc
            .conn
            .send("Page.stopScreencast", json!({}), Some(&self.sid));
    }

    fn restart_screencast(&self) {
        if let Ok(mut i) = self.inner.lock() {
            if i.screencast_on {
                self.stop_screencast(&mut i);
                self.start_screencast(&mut i);
            }
        }
    }

    fn ack_chrome(&self, screencast_sid: i64) {
        self.proc.conn.send(
            "Page.screencastFrameAck",
            json!({"sessionId": screencast_sid}),
            Some(&self.sid),
        );
    }

    fn on_frame(&self, params: &Value) {
        const HEADER_RESERVE: usize = 512;
        let Some(sc_sid) = params["sessionId"].as_i64() else {
            return;
        };
        // Fast path: if no viewer is attached, skip base64 decode & frame encoding.
        if !self
            .viewers
            .lock()
            .is_ok_and(|vs| vs.values().any(|v| v.visible))
        {
            self.ack_chrome(sc_sid);
            return;
        }
        let b64 = params["data"].as_str().unwrap_or("");
        // Decode base64 directly into a single buffer after reserving header
        // headroom so the JPEG payload is never allocated or copied twice.
        let mut raw = Vec::with_capacity(HEADER_RESERVE + base64::decoded_len_estimate(b64.len()));
        raw.resize(HEADER_RESERVE, 0);
        if base64::engine::general_purpose::STANDARD
            .decode_vec(b64, &mut raw)
            .is_err()
        {
            self.ack_chrome(sc_sid);
            return;
        }
        let md = &params["metadata"];
        let f = |k: &str| md[k].as_f64().unwrap_or(0.0);
        let (w, h) = jpeg_size(&raw[HEADER_RESERVE..])
            .unwrap_or((f("deviceWidth") as u32, f("deviceHeight") as u32));
        let seq = self.frame_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let header = FrameHeader {
            seq,
            mime: "image/jpeg".into(),
            width: w,
            height: h,
            device_width: f("deviceWidth"),
            device_height: f("deviceHeight"),
            page_scale_factor: md["pageScaleFactor"].as_f64().unwrap_or(1.0),
            offset_top: f("offsetTop"),
            scroll_x: f("scrollOffsetX"),
            scroll_y: f("scrollOffsetY"),
            timestamp: f("timestamp"),
        };
        let json = serde_json::to_vec(&header).unwrap_or_default();
        let prefix_len = 5 + json.len();
        let frame = if prefix_len <= HEADER_RESERVE {
            let start = HEADER_RESERVE - prefix_len;
            raw[start] = FRAME_VERSION;
            raw[start + 1..start + 5].copy_from_slice(&(json.len() as u32).to_be_bytes());
            raw[start + 5..HEADER_RESERVE].copy_from_slice(&json);
            Arc::new(Bytes::from(raw).slice(start..))
        } else {
            Arc::new(Bytes::from(encode_frame(&header, &raw[HEADER_RESERVE..])))
        };
        let now = Instant::now();
        let mut any_capacity = false;
        let mut none = true;
        let mut dead = Vec::new();
        if let (Ok(mut vs), Ok(mut inner)) = (self.viewers.lock(), self.inner.lock()) {
            if !inner.screencast_on {
                self.ack_chrome(sc_sid);
                return;
            }
            inner.latest_frame = Some((seq, frame.clone()));
            inner.last_scroll = ScrollPosition {
                x: header.scroll_x,
                y: header.scroll_y,
            }
            .sanitized();
            for (id, v) in vs.iter_mut().filter(|(_, v)| v.visible) {
                if let Some(fr) = v.flow.offer(seq, frame.clone(), now) {
                    if v.tx.try_send(ViewerOut::Frame(fr)).is_err() {
                        dead.push(*id);
                        continue;
                    }
                }
                none = false;
                if v.flow.has_capacity() {
                    any_capacity = true;
                }
            }
            if none || any_capacity {
                self.ack_chrome(sc_sid);
            } else {
                inner.pending_cdp_ack = Some(sc_sid);
            }
        }
        if !dead.is_empty() {
            self.remove_viewers(&dead);
        }
    }

    fn on_ack(&self, viewer_id: u64, seq: u64) {
        let now = Instant::now();
        let mut sample = None;
        let mut drop_it = false;
        if let Ok(mut vs) = self.viewers.lock() {
            if let Some(v) = vs.get_mut(&viewer_id) {
                if !v.visible || !v.flow.expects_ack(seq) {
                    return;
                }
                if let Some(fr) = v.flow.ack(seq, now) {
                    drop_it = v.tx.try_send(ViewerOut::Frame(fr)).is_err();
                }
                let (sent, dropped) = v.flow.take_counters();
                sample = Some((v.user_id.clone(), v.flow.rtt_ms(), sent, dropped));
            }
        } else {
            return;
        }
        let Some((user, rtt, sent, dropped)) = sample else {
            return;
        };
        if drop_it {
            self.remove_viewers(&[viewer_id]);
        }
        self.sync_screencast(None);
        let change = match self.inner.lock() {
            Ok(mut i) => {
                if i.control.human_user().is_none_or(|driver| driver == user) {
                    i.adaptive.observe(rtt, sent, dropped);
                }
                if i.screencast_on {
                    i.adaptive.decide(now)
                } else {
                    None
                }
            }
            Err(_) => None,
        };
        if change.is_some() {
            self.restart_screencast();
        }
    }

    // ----------------------------------------------------------------- input

    /// One frame from a viewer.
    pub async fn handle_client(self: &Arc<Self>, viewer_id: u64, msg: ClientMsg) {
        if let ClientMsg::Ack { seq } = msg {
            self.on_ack(viewer_id, seq);
            return;
        }
        if let ClientMsg::Visibility { visible } = msg {
            self.set_visible(viewer_id, visible);
            return;
        }
        let who = self.viewers.lock().ok().and_then(|mut vs| {
            vs.get_mut(&viewer_id).filter(|v| v.visible).map(|v| {
                let first_refusal = !v.can_drive && !v.warned;
                if first_refusal {
                    v.warned = true;
                }
                (v.user_id.clone(), v.can_drive, first_refusal)
            })
        });
        let Some((user, can_drive, first_refusal)) = who else {
            return;
        };
        if !can_drive {
            if first_refusal {
                self.send_to(
                    viewer_id,
                    ServerMsg::error("forbidden", "you can watch this session but not drive it"),
                );
            }
            return;
        }
        self.touch();
        match msg {
            ClientMsg::Control { action } => {
                let changed = match self.inner.lock() {
                    Ok(mut i) => match action {
                        ControlAction::TakeOver => i.control.take_over(&user),
                        ControlAction::HandBack => i.control.hand_back(),
                    },
                    Err(_) => false,
                };
                if changed {
                    self.broadcast_state();
                    let what = match action {
                        ControlAction::TakeOver => "take_over",
                        ControlAction::HandBack => "hand_back",
                    };
                    self.audit(
                        "browser.live.control",
                        Some(user.clone()),
                        json!({ "action": what }),
                    );
                }
            }
            ClientMsg::Devtools { enabled } => match self.set_devtools(enabled).await {
                Ok(snapshot) => {
                    self.send_to(viewer_id, ServerMsg::DevtoolsSnapshot { snapshot });
                }
                Err(e) => {
                    self.send_to(viewer_id, ServerMsg::error("input_failed", e.to_string()));
                }
            },
            ClientMsg::ClearDevtools => {
                self.clear_devtools();
            }
            ClientMsg::Inspect { x, y } => match self.inspect_at(x, y).await {
                Ok(element) => {
                    self.send_to(viewer_id, ServerMsg::Inspected { element });
                }
                Err(e) => {
                    self.send_to(viewer_id, ServerMsg::error("input_failed", e.to_string()));
                }
            },
            ClientMsg::SetGuard {
                guard_spa_mutations,
            } => {
                if self.set_guard_spa_mutations(guard_spa_mutations) {
                    self.audit(
                        "browser.live.guard",
                        Some(user.clone()),
                        json!({ "guard_spa_mutations": guard_spa_mutations }),
                    );
                }
            }
            other => {
                let claim = match self.inner.lock() {
                    Ok(mut i) => i.control.human_input(&user),
                    Err(_) => Ok(false),
                };
                match claim {
                    Err(_) => {
                        self.send_to(
                            viewer_id,
                            ServerMsg::error(
                                "not_driver",
                                "the agent is driving — take over first",
                            ),
                        );
                        return;
                    }
                    Ok(true) => self.broadcast_state(),
                    Ok(false) => {}
                }
                let selection = match &other {
                    ClientMsg::Key {
                        action: super::protocol::KeyAction::Down,
                        code,
                        modifiers,
                        ..
                    } if matches!(
                        input::editing_command(code, *modifiers),
                        Some("copy" | "cut")
                    ) =>
                    {
                        self.selected_text().await
                    }
                    _ => None,
                };
                match self.dispatch_input(other).await {
                    Ok(()) => {
                        if let Some(text) = selection {
                            self.send_to(viewer_id, ServerMsg::Clipboard { text });
                        }
                    }
                    Err(e) => {
                        let code = match e {
                            LiveError::Blocked(_) | LiveError::Invalid(_) => "nav_failed",
                            _ => "input_failed",
                        };
                        self.send_to(viewer_id, ServerMsg::error(code, e.to_string()));
                    }
                }
            }
        }
    }

    /// Read the target's selection before a cut can remove it. Never read
    /// the host clipboard or expose a password field.
    pub async fn selected_text(&self) -> Option<String> {
        let reply = self
            .proc
            .conn
            .call_with_timeout(
                "Runtime.evaluate",
                json!({
                    "expression": r#"(() => {
                    const e = document.activeElement;
                    if (e instanceof HTMLInputElement && e.type === "password") return "";
                    const text = e && typeof e.selectionStart === "number"
                      ? e.value.slice(e.selectionStart, e.selectionEnd)
                      : String(window.getSelection() ?? "");
                    return text.slice(0, 100000).toWellFormed();
                })()"#,
                    "returnByValue": true,
                }),
                Some(&self.sid),
                Duration::from_millis(750),
            )
            .await
            .ok()?;
        reply["result"]["value"]
            .as_str()
            .filter(|text| !text.is_empty())
            .map(str::to_string)
    }

    /// Dispatch one input/nav/resize/dialog frame (human or agent).
    pub async fn dispatch_input(self: &Arc<Self>, msg: ClientMsg) -> Result<(), LiveError> {
        let conn = &self.proc.conn;
        let sid = Some(self.sid.as_str());
        let call = |cmd: input::Command| async move {
            conn.call_with_timeout(cmd.0, cmd.1, sid, INPUT_TIMEOUT)
                .await
                .map(|_| ())
                .map_err(cdp_live)
        };
        match msg {
            ClientMsg::Ack { .. }
            | ClientMsg::Visibility { .. }
            | ClientMsg::Control { .. }
            | ClientMsg::Devtools { .. }
            | ClientMsg::ClearDevtools
            | ClientMsg::Inspect { .. }
            | ClientMsg::SetGuard { .. } => Ok(()),
            ClientMsg::Mouse {
                action,
                x,
                y,
                button,
                buttons,
                click_count,
                delta_x,
                delta_y,
                modifiers,
            } => {
                let is_move = action == super::protocol::MouseAction::Move;
                if is_move && !self.move_due() {
                    return Ok(());
                }
                call(input::mouse(
                    action,
                    x,
                    y,
                    button,
                    buttons,
                    click_count,
                    delta_x,
                    delta_y,
                    modifiers,
                ))
                .await?;
                if is_move {
                    self.maybe_probe_cursor(x, y);
                }
                Ok(())
            }
            ClientMsg::Key {
                action,
                key,
                code,
                text,
                key_code,
                location,
                repeat,
                modifiers,
            } => {
                call(input::key(
                    action,
                    &key,
                    &code,
                    text.as_deref(),
                    key_code,
                    location,
                    repeat,
                    modifiers,
                ))
                .await
            }
            ClientMsg::Text { text } | ClientMsg::Paste { text } => {
                call(input::insert_text(&text)).await
            }
            ClientMsg::Ime {
                text,
                selection_start,
                selection_end,
            } => {
                call(input::ime_composition(
                    &text,
                    selection_start,
                    selection_end,
                ))
                .await
            }
            ClientMsg::Nav { action, url } => self.navigate(action, url).await,
            ClientMsg::Resize {
                width,
                height,
                device_scale_factor,
            } => {
                self.resize(Viewport {
                    width,
                    height,
                    device_scale_factor: device_scale_factor.unwrap_or(1.0),
                })
                .await
            }
            ClientMsg::Dialog {
                accept,
                prompt_text,
            } => {
                let mut p = json!({"accept": accept});
                if let Some(t) = prompt_text {
                    p["promptText"] = json!(t.chars().take(10_000).collect::<String>());
                }
                let seq = self.inner.lock().map(|i| i.dialog_seq).unwrap_or_default();
                call(("Page.handleJavaScriptDialog", p)).await?;
                self.clear_dialog(Some(seq));
                Ok(())
            }
            ClientMsg::Emulate {
                viewport,
                emulation,
            } => self.apply_emulation(viewport, emulation).await.map(|_| ()),
        }
    }

    fn move_due(&self) -> bool {
        let now = Instant::now();
        match self.inner.lock() {
            Ok(mut i) => {
                let due = i
                    .last_move
                    .is_none_or(|t| now.saturating_duration_since(t) >= MOVE_COALESCE);
                if due {
                    i.last_move = Some(now);
                }
                due
            }
            Err(_) => true,
        }
    }

    fn maybe_probe_cursor(self: &Arc<Self>, x: f64, y: f64) {
        let now = Instant::now();
        let due = match self.inner.lock() {
            Ok(mut i) => {
                let due = i
                    .last_probe
                    .is_none_or(|t| now.saturating_duration_since(t) >= CURSOR_PROBE_EVERY);
                if due {
                    i.last_probe = Some(now);
                }
                due
            }
            Err(_) => false,
        };
        if !due {
            return;
        }
        let me = Arc::downgrade(self);
        tokio::spawn(async move {
            let Some(s) = me.upgrade() else { return };
            let r = s
                .proc
                .conn
                .call_with_timeout(
                    "Runtime.evaluate",
                    json!({"expression": input::cursor_probe_expr(x, y), "returnByValue": true}),
                    Some(&s.sid),
                    Duration::from_secs(1),
                )
                .await;
            let Ok(v) = r else { return };
            let css = v
                .pointer("/result/value")
                .and_then(Value::as_str)
                .unwrap_or("default");
            let cursor = input::normalize_cursor(css);
            let changed = match s.inner.lock() {
                Ok(mut i) if i.cursor != cursor => {
                    i.cursor = cursor.to_string();
                    true
                }
                _ => false,
            };
            if changed {
                s.broadcast_msg(ServerMsg::Cursor {
                    cursor: cursor.to_string(),
                });
            }
        });
    }

    // ------------------------------------------------------------ navigation

    pub(super) fn start_initial_navigation(self: &Arc<Self>, url: String) -> JoinHandle<()> {
        let session = self.clone();
        tokio::spawn(async move {
            let _initial = session.initial_navigation_lock.lock().await;
            let result = tokio::select! {
                biased;
                _ = session.initial_navigation.cancelled() => return,
                result = session.navigate_inner(NavAction::Goto, Some(url)) => result,
            };
            if session.initial_navigation.is_cancelled() {
                return;
            }
            if let Err(e) = result {
                let msg = match e {
                    LiveError::Blocked(host) => ServerMsg::Blocked {
                        host,
                        reason: "ssrf",
                    },
                    other => ServerMsg::error("nav_failed", other.to_string()),
                };
                if let Ok(mut i) = session.inner.lock() {
                    i.initial_error = Some(msg.clone());
                }
                session.broadcast_msg(msg);
            }
        })
    }

    pub async fn navigate(&self, action: NavAction, url: Option<String>) -> Result<(), LiveError> {
        self.initial_navigation.cancel();
        // Wait only for the initial future to observe cancellation. Any CDP
        // command it already sent precedes the person's command in the pipe.
        drop(self.initial_navigation_lock.lock().await);
        self.navigate_inner(action, url).await
    }

    async fn navigate_inner(
        &self,
        action: NavAction,
        url: Option<String>,
    ) -> Result<(), LiveError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(LiveError::NotFound);
        }
        if let Ok(mut i) = self.inner.lock() {
            i.initial_error = None;
        }
        let conn = &self.proc.conn;
        let sid = Some(self.sid.as_str());
        match action {
            NavAction::Goto => {
                let url =
                    url.ok_or_else(|| LiveError::Invalid("url is required for goto".into()))?;
                let url = validate_nav_url(&url, self.proc.allow_local()).await?;
                let r = conn
                    .call("Page.navigate", json!({"url": url}), sid)
                    .await
                    .map_err(cdp_live)?;
                if let Some(err) = r["errorText"].as_str().filter(|s| !s.is_empty()) {
                    if err.contains("ERR_BLOCKED_BY_CLIENT") {
                        return Err(LiveError::Blocked(guard::host_of(&url)));
                    }
                    return Err(LiveError::Engine(format!("navigation failed: {err}")));
                }
                Ok(())
            }
            NavAction::Back | NavAction::Forward => {
                let h = conn
                    .call("Page.getNavigationHistory", json!({}), sid)
                    .await
                    .map_err(cdp_live)?;
                let idx = h["currentIndex"].as_i64().unwrap_or(0);
                let entries = h["entries"].as_array().cloned().unwrap_or_default();
                let target = if action == NavAction::Back {
                    idx - 1
                } else {
                    idx + 1
                };
                if target < 0 || target as usize >= entries.len() {
                    return Ok(()); // nothing there — a no-op, like the browser
                }
                let entry_id = entries[target as usize]["id"].as_i64().unwrap_or(0);
                conn.call(
                    "Page.navigateToHistoryEntry",
                    json!({"entryId": entry_id}),
                    sid,
                )
                .await
                .map(|_| ())
                .map_err(cdp_live)
            }
            NavAction::Reload => conn
                .call("Page.reload", json!({}), sid)
                .await
                .map(|_| ())
                .map_err(cdp_live),
            NavAction::Stop => conn
                .call("Page.stopLoading", json!({}), sid)
                .await
                .map(|_| ())
                .map_err(cdp_live),
        }
    }

    pub async fn resize(&self, vp: Viewport) -> Result<(), LiveError> {
        let _guard = self.emulation_lock.lock().await;
        let vp = vp.clamped();
        let emu = {
            let inner = self.inner.lock().map_err(|_| LiveError::NotFound)?;
            if vp == inner.viewport {
                return Ok(());
            }
            inner.emulation.clone()
        };
        self.proc
            .conn
            .call(
                "Emulation.setDeviceMetricsOverride",
                emulation::device_metrics_params(vp, &emu),
                Some(&self.sid),
            )
            .await
            .map_err(cdp_live)?;
        if let Ok(mut i) = self.inner.lock() {
            i.viewport = vp;
        }
        self.restart_screencast();
        drop(_guard);
        self.broadcast_state();
        Ok(())
    }

    /// Apply a device emulation profile (mobile metrics, orientation, touch,
    /// User-Agent, `prefers-color-scheme`) and optionally update the viewport.
    pub async fn apply_emulation(
        &self,
        viewport: Option<Viewport>,
        emulation_cfg: EmulationConfig,
    ) -> Result<LiveSessionInfo, LiveError> {
        let _guard = self.emulation_lock.lock().await;
        let mut emu = emulation_cfg.sanitized();
        let (prev_vp, next_vp, prev_emu) = match self.inner.lock() {
            Ok(i) => (
                i.viewport,
                viewport.map(Viewport::clamped).unwrap_or(i.viewport),
                i.emulation.clone(),
            ),
            Err(_) => (
                Viewport::default(),
                viewport.map(Viewport::clamped).unwrap_or_default(),
                EmulationConfig::default(),
            ),
        };
        let sid = Some(self.sid.as_str());
        let conn = &self.proc.conn;
        conn.call(
            "Emulation.setDeviceMetricsOverride",
            emulation::device_metrics_params(next_vp, &emu),
            sid,
        )
        .await
        .map_err(cdp_live)?;
        let (touch_res, ua_res, media_res) = tokio::join!(
            conn.call(
                "Emulation.setTouchEmulationEnabled",
                emulation::touch_emulation_params(&emu),
                sid,
            ),
            conn.call(
                "Emulation.setUserAgentOverride",
                emulation::user_agent_params(&emu),
                sid,
            ),
            conn.call(
                "Emulation.setEmulatedMedia",
                emulation::emulated_media_params(&emu),
                sid,
            ),
        );
        if let Err(e) = touch_res {
            tracing::warn!("browser live: Emulation.setTouchEmulationEnabled failed: {e}");
            emu.has_touch = prev_emu.has_touch;
        }
        if let Err(e) = ua_res {
            tracing::warn!("browser live: Emulation.setUserAgentOverride failed: {e}");
            emu.user_agent = prev_emu.user_agent;
        }
        if let Err(e) = media_res {
            tracing::warn!("browser live: Emulation.setEmulatedMedia failed: {e}");
            emu.color_scheme = prev_emu.color_scheme;
        }
        if let Ok(mut i) = self.inner.lock() {
            i.viewport = next_vp;
            i.emulation = emu;
        }
        if next_vp != prev_vp {
            self.restart_screencast();
        }
        drop(_guard);
        self.broadcast_state();
        Ok(self.info())
    }

    /// Enable or disable opt-in Console + Network DevTools streaming on this
    /// live session. Disabled by default so idle tabs pay zero CDP overhead.
    pub async fn set_devtools(&self, enabled: bool) -> Result<DevtoolsSnapshot, LiveError> {
        let _guard = self.devtools_lock.lock().await;
        let sid = Some(self.sid.as_str());
        let conn = &self.proc.conn;
        if enabled {
            // Flip enabled BEFORE Runtime.enable so console messages replayed
            // during domain enablement are buffered instead of dropped.
            if let Ok(mut i) = self.inner.lock() {
                i.devtools.enabled = true;
            }
            // Zero body buffer caps: we only collect metadata (method, redacted
            // URL, status, timing), never response payloads.
            let (rt_res, net_res) = tokio::join!(
                conn.call("Runtime.enable", json!({}), sid),
                conn.call(
                    "Network.enable",
                    json!({"maxTotalBufferSize": 0, "maxResourceBufferSize": 0}),
                    sid,
                ),
            );
            match (rt_res, net_res) {
                (Ok(_), Ok(_)) => {}
                (Err(e), Ok(_)) => {
                    let _ = conn.call("Network.disable", json!({}), sid).await;
                    if let Ok(mut i) = self.inner.lock() {
                        i.devtools.enabled = false;
                    }
                    return Err(cdp_live(e));
                }
                (Ok(_), Err(e)) => {
                    let _ = conn.call("Runtime.disable", json!({}), sid).await;
                    if let Ok(mut i) = self.inner.lock() {
                        i.devtools.enabled = false;
                    }
                    return Err(cdp_live(e));
                }
                (Err(e), Err(_)) => {
                    if let Ok(mut i) = self.inner.lock() {
                        i.devtools.enabled = false;
                    }
                    return Err(cdp_live(e));
                }
            }
        } else {
            if let Ok(mut i) = self.inner.lock() {
                i.devtools.enabled = false;
            }
            let _ = tokio::join!(
                conn.call("Runtime.disable", json!({}), sid),
                conn.call("Network.disable", json!({}), sid),
            );
        }
        let snapshot = match self.inner.lock() {
            Ok(i) => i.devtools.snapshot(),
            Err(_) => DevtoolsSnapshot::default(),
        };
        drop(_guard);
        self.broadcast_state();
        Ok(snapshot)
    }

    pub fn clear_devtools(&self) {
        let snapshot = match self.inner.lock() {
            Ok(mut i) => {
                i.devtools.clear();
                i.devtools.snapshot()
            }
            Err(_) => DevtoolsSnapshot::default(),
        };
        self.broadcast_msg(ServerMsg::DevtoolsSnapshot { snapshot });
    }

    /// Inspect the DOM element at viewport CSS coordinates `(x, y)`.
    pub async fn inspect_at(&self, x: f64, y: f64) -> Result<Option<InspectedElement>, LiveError> {
        let r = self
            .proc
            .conn
            .call_with_timeout(
                "Runtime.evaluate",
                json!({
                    "expression": devtools::inspect_element_expr(x, y),
                    "returnByValue": true,
                }),
                Some(&self.sid),
                INPUT_TIMEOUT,
            )
            .await
            .map_err(cdp_live)?;
        let val = r.pointer("/result/value").cloned().unwrap_or(Value::Null);
        if val.is_null() {
            return Ok(None);
        }
        serde_json::from_value(val)
            .map(Some)
            .map_err(|e| LiveError::Engine(format!("bad inspect payload: {e}")))
    }

    fn schedule_history_refresh(self: &Arc<Self>) {
        // 0 = idle, 1 = one refresh running, 2 = refresh requested.
        if self.history_refresh.swap(2, Ordering::AcqRel) != 0 {
            return;
        }
        let session = self.clone();
        tokio::spawn(async move {
            loop {
                session.history_refresh.store(1, Ordering::Release);
                session.refresh_history().await;
                if session
                    .history_refresh
                    .compare_exchange(1, 0, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    break;
                }
            }
        });
    }

    async fn refresh_history(&self) {
        let Ok(h) = self
            .proc
            .conn
            .call("Page.getNavigationHistory", json!({}), Some(&self.sid))
            .await
        else {
            return;
        };
        let idx = h["currentIndex"].as_i64().unwrap_or(0);
        let len = h["entries"].as_array().map(|e| e.len()).unwrap_or(0) as i64;
        let (back, fwd) = (idx > 0, idx + 1 < len);
        let changed = match self.inner.lock() {
            Ok(mut i) if i.can_go_back != back || i.can_go_forward != fwd => {
                i.can_go_back = back;
                i.can_go_forward = fwd;
                true
            }
            _ => false,
        };
        if changed {
            self.broadcast_state();
        }
    }

    // ------------------------------------------------------------ screenshots

    pub async fn screenshot(&self, req: &ScreenshotRequest) -> Result<Screenshot, LiveError> {
        let _capture =
            self.proc.capture_slots.try_acquire().map_err(|_| {
                LiveError::Conflict("Chromium is already capturing screenshots".into())
            })?;
        let conn = &self.proc.conn;
        let sid = Some(self.sid.as_str());
        let clip = match req.mode {
            ScreenshotMode::Viewport => None,
            ScreenshotMode::FullPage => {
                let m = conn
                    .call("Page.getLayoutMetrics", json!({}), sid)
                    .await
                    .map_err(cdp_live)?;
                let size = if m["cssContentSize"].is_object() {
                    &m["cssContentSize"]
                } else {
                    &m["contentSize"]
                };
                Some(Clip {
                    x: 0.0,
                    y: 0.0,
                    width: size["width"].as_f64().unwrap_or(1280.0),
                    height: size["height"].as_f64().unwrap_or(800.0),
                })
            }
            ScreenshotMode::Element => {
                let sel = req
                    .selector
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        LiveError::Invalid("selector is required for an element screenshot".into())
                    })?;
                if sel.len() > 1000 {
                    return Err(LiveError::Invalid("selector too long".into()));
                }
                let r = conn
                    .call(
                        "Runtime.evaluate",
                        json!({"expression": element_box_expr(sel), "returnByValue": true}),
                        sid,
                    )
                    .await
                    .map_err(cdp_live)?;
                let b = r.pointer("/result/value").cloned().unwrap_or(Value::Null);
                if b.is_null() {
                    return Err(LiveError::NotFound);
                }
                Some(Clip {
                    x: b["x"].as_f64().unwrap_or(0.0),
                    y: b["y"].as_f64().unwrap_or(0.0),
                    width: b["w"].as_f64().unwrap_or(1.0),
                    height: b["h"].as_f64().unwrap_or(1.0),
                })
            }
        };
        let vp = self.inner.lock().map_err(|_| LiveError::NotFound)?.viewport;
        let (width, height) = clip.map_or((f64::from(vp.width), f64::from(vp.height)), |clip| {
            (
                clip.width.clamp(1.0, MAX_CAPTURE_PX),
                clip.height.clamp(1.0, MAX_CAPTURE_PX),
            )
        });
        if width * height * vp.device_scale_factor.powi(2) > MAX_CAPTURE_AREA {
            return Err(LiveError::Invalid(
                "screenshot exceeds the 12 megapixel limit".into(),
            ));
        }
        let r = conn
            .call_with_timeout(
                "Page.captureScreenshot",
                screenshot_params(req.format, req.quality, clip),
                sid,
                Duration::from_secs(60),
            )
            .await
            .map_err(cdp_live)?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(r["data"].as_str().unwrap_or(""))
            .map_err(|e| LiveError::Engine(format!("bad screenshot data: {e}")))?;
        let url = self.inner.lock().map(|i| i.url.clone()).unwrap_or_default();
        Ok(Screenshot {
            bytes,
            mime: req.format.mime(),
            url,
        })
    }

    // ------------------------------------------------------------------ agent

    /// The agent wants to drive. Refused (paused) while a human drives.
    /// Safely enables `guard_spa_mutations` unless the user explicitly opted
    /// out for this session (OT-23.02).
    pub fn agent_acquire(&self) -> Result<(), LiveError> {
        let r = match self.inner.lock() {
            Ok(mut i) => match i.control.agent_acquire() {
                Ok(changed) => {
                    let mut guard_changed = false;
                    if !i.guard_spa_mutations && i.guard_spa_override != Some(false) {
                        i.guard_spa_mutations = true;
                        guard_changed = true;
                    }
                    Ok(changed || guard_changed)
                }
                Err(e) => Err(e),
            },
            Err(_) => return Err(LiveError::NotFound),
        };
        match r {
            Ok(changed) => {
                if changed {
                    self.broadcast_state();
                }
                Ok(())
            }
            Err(ControlError::AgentPaused) | Err(ControlError::NotDriver) => {
                Err(LiveError::AgentPaused)
            }
        }
    }

    pub fn agent_release(&self) {
        let changed = self
            .inner
            .lock()
            .map(|mut i| i.control.agent_release())
            .unwrap_or(false);
        if changed {
            self.broadcast_state();
        }
    }

    pub fn controller(&self) -> ControllerKind {
        self.inner
            .lock()
            .map(|i| i.control.kind())
            .unwrap_or(ControllerKind::None)
    }

    /// REST take-over / hand-back (same rules as the WS frame).
    pub fn control(&self, user_id: &str, action: ControlAction) -> bool {
        let changed = match self.inner.lock() {
            Ok(mut i) => match action {
                ControlAction::TakeOver => i.control.take_over(user_id),
                ControlAction::HandBack => i.control.hand_back(),
            },
            Err(_) => false,
        };
        if changed {
            self.touch();
            self.broadcast_state();
            let what = match action {
                ControlAction::TakeOver => "take_over",
                ControlAction::HandBack => "hand_back",
            };
            self.audit(
                "browser.live.control",
                Some(user_id.to_string()),
                json!({ "action": what }),
            );
        }
        changed
    }

    /// An agent's outward document request is paused at the Fetch stage:
    /// screenshot the page as it is, file an approval, and continue the
    /// request only when a human approves it.
    pub async fn hold_outward(self: &Arc<Self>, req: Paused, via: Option<String>) {
        let conn = self.proc.conn.clone();
        let shot = self
            .screenshot(&ScreenshotRequest {
                mode: ScreenshotMode::Viewport,
                selector: None,
                format: ImageFormat::Jpeg,
                quality: Some(70),
            })
            .await
            .ok();
        let screenshot_path = if let Some(shot) = shot {
            let session = self.clone();
            tokio::task::spawn_blocking(move || session.store_approval_shot(&shot.bytes))
                .await
                .ok()
                .flatten()
        } else {
            None
        };
        let (page_url, page_title) = self
            .inner
            .lock()
            .map(|i| (i.url.clone(), i.title.clone()))
            .unwrap_or_default();
        let resource_type = req.resource_type.clone();
        let body_preview = guard::format_body_preview(req.post_data.as_deref());
        let action = OutwardAction {
            workspace_id: self.workspace_id.clone(),
            tab_id: self.tab_id.clone(),
            owner_id: self.owner_id.clone(),
            page_origin: guard::display_origin(&page_url),
            page_title,
            method: req.method.clone(),
            target_host: guard::host_of(&req.url),
            screenshot_path,
            resource_type: resource_type.clone(),
            body_preview: body_preview.clone(),
        };
        let title = action.title();
        let approved = match self.hooks.request_approval(&action).await {
            Ok(id) => {
                self.broadcast_msg(ServerMsg::Approval {
                    approval_id: id.clone(),
                    status: "pending",
                    title: title.clone(),
                    resource_type: resource_type.clone(),
                    body_preview: body_preview.clone(),
                });
                let mut closed = self.close_done.subscribe();
                let decided = tokio::select! {
                    result = self.hooks.await_approval(&id, OUTWARD_APPROVAL_TIMEOUT) => result,
                    _ = closed.wait_for(|closed| *closed) => None,
                };
                let ok = decided == Some(true) && self.is_live();
                self.broadcast_msg(ServerMsg::Approval {
                    approval_id: id,
                    status: if ok { "approved" } else { "denied" },
                    title,
                    resource_type,
                    body_preview,
                });
                ok
            }
            Err(e) => {
                tracing::warn!("browser live: could not file an approval: {e}");
                self.broadcast_msg(ServerMsg::error(
                    "input_failed",
                    "an outward action needs approval, but the approval queue is unavailable",
                ));
                false
            }
        };
        if approved {
            conn.send(
                "Fetch.continueRequest",
                json!({"requestId": req.request_id}),
                via.as_deref(),
            );
        } else {
            conn.send(
                "Fetch.failRequest",
                json!({"requestId": req.request_id, "errorReason": "BlockedByClient"}),
                via.as_deref(),
            );
        }
        self.audit(
            "browser.live.outward",
            None,
            json!({
                "method": action.method,
                "host": action.target_host,
                "approved": approved,
                "driver": "agent",
            }),
        );
    }

    fn store_approval_shot(&self, bytes: &[u8]) -> Option<String> {
        let dir = self.data_dir.join("browser").join("approvals");
        std::fs::create_dir_all(&dir).ok()?;
        super::chrome::restrict_dir(&dir);
        let path = dir.join(format!(
            "{}-{}.jpg",
            safe_segment(&self.tab_id),
            chrono::Utc::now().timestamp_millis()
        ));
        otto_core::fs_atomic::write_atomic_mode(&path, bytes, Some(0o600)).ok()?;
        prune_approval_shots(&dir, APPROVAL_SHOT_MAX_FILES, APPROVAL_SHOT_MAX_AGE);
        Some(path.display().to_string())
    }

    // ---------------------------------------------------------------- events

    fn clear_dialog(&self, expected: Option<u64>) {
        let cleared = self.inner.lock().is_ok_and(|mut inner| {
            if expected.is_some_and(|seq| seq != inner.dialog_seq) {
                return false;
            }
            inner.dialog_seq += 1;
            inner.pending_dialog.take().is_some()
        });
        if cleared {
            self.broadcast_msg(dialog_closed_msg());
        }
    }

    fn audit(&self, action: &'static str, user_id: Option<String>, mut detail: Value) {
        detail["workspace_id"] = json!(self.workspace_id);
        detail["profile"] = json!(self.profile);
        let entry = LiveAudit {
            action,
            user_id: user_id.or_else(|| Some(self.owner_id.clone())),
            target: self.tab_id.clone(),
            detail,
        };
        let hooks = self.hooks.clone();
        tokio::spawn(async move { hooks.audit(entry).await });
    }

    pub fn on_target_info(&self, title: &str, url: &str) {
        let changed = match self.inner.lock() {
            Ok(mut i) if i.title != title || (!url.is_empty() && i.url != url) => {
                i.title = title.chars().take(500).collect();
                if !url.is_empty() {
                    i.url = url.to_string();
                }
                true
            }
            _ => false,
        };
        if changed {
            self.broadcast_state();
        }
    }

    /// The page target died (`crashed`) or was closed by the page itself.
    pub fn on_target_gone(&self, crashed: bool) {
        let first = match self.inner.lock() {
            Ok(mut i) if matches!(i.state, SessionState::Starting | SessionState::Ready) => {
                i.state = if crashed {
                    SessionState::Crashed
                } else {
                    SessionState::Closed
                };
                true
            }
            _ => false,
        };
        if !first {
            return;
        }
        if crashed {
            let snap = self.persist_recovery_snapshot(true);
            self.broadcast_msg(ServerMsg::RecoveryAvailable {
                snapshot: Box::new(snap),
            });
        }
        self.broadcast_state();
        self.broadcast_msg(ServerMsg::Closed {
            reason: if crashed { "crashed" } else { "closed" },
        });
        if let Ok(mut vs) = self.viewers.lock() {
            vs.clear();
        }
        self.hooks.session_changed(&self.info());
    }

    async fn on_event(self: &Arc<Self>, ev: CdpEvent) {
        let p = &ev.params;
        match ev.method.as_str() {
            "Page.screencastFrame" => self.on_frame(p),
            "Page.frameNavigated" => {
                let frame = &p["frame"];
                if frame.get("parentId").and_then(Value::as_str).is_some() {
                    return;
                }
                let url = frame["url"].as_str().unwrap_or("").to_string();
                let driver = match self.controller() {
                    ControllerKind::Agent => "agent",
                    ControllerKind::Human => "human",
                    ControllerKind::None => "none",
                };
                let user = self
                    .inner
                    .lock()
                    .ok()
                    .and_then(|i| i.control.human_user().map(str::to_string));
                if let Ok(mut i) = self.inner.lock() {
                    i.url = url.clone();
                    if is_safe_restore_url(&url) && i.pending_form.is_none() {
                        i.last_safe_url = url.clone();
                    }
                }
                let _ = self.persist_recovery_snapshot(false);
                self.broadcast_state();
                if url.starts_with("http://") || url.starts_with("https://") {
                    self.audit(
                        "browser.live.navigate",
                        user,
                        json!({"host": guard::host_of(&url), "driver": driver}),
                    );
                }
                self.schedule_history_refresh();
            }
            "Page.navigatedWithinDocument" => {
                if p["frameId"].as_str() != Some(self.target_id.as_str()) {
                    return;
                }
                if let Some(url) = p["url"].as_str() {
                    if let Ok(mut i) = self.inner.lock() {
                        i.url = url.to_string();
                    }
                }
                self.broadcast_state();
                self.schedule_history_refresh();
            }
            "Page.frameStartedLoading" | "Page.frameStoppedLoading" => {
                if p["frameId"].as_str() != Some(self.target_id.as_str()) {
                    return;
                }
                let loading = ev.method == "Page.frameStartedLoading";
                let changed = match self.inner.lock() {
                    Ok(mut i) if i.loading != loading => {
                        i.loading = loading;
                        true
                    }
                    _ => false,
                };
                if changed {
                    self.broadcast_state();
                }
            }
            "Page.javascriptDialogOpening" => {
                let msg = bound_dialog_msg(p);
                let seq = match self.inner.lock() {
                    Ok(mut i) => {
                        i.dialog_seq += 1;
                        i.pending_dialog = Some(msg.clone());
                        i.dialog_seq
                    }
                    Err(_) => 0,
                };
                self.broadcast_msg(msg);
                let me = Arc::downgrade(self);
                tokio::spawn(async move {
                    tokio::time::sleep(DIALOG_AUTO_DISMISS).await;
                    let Some(s) = me.upgrade() else { return };
                    let still = s.inner.lock().map(|i| i.dialog_seq == seq).unwrap_or(false);
                    if still
                        && s.proc
                            .conn
                            .call(
                                "Page.handleJavaScriptDialog",
                                json!({"accept": false}),
                                Some(&s.sid),
                            )
                            .await
                            .is_ok()
                    {
                        s.clear_dialog(Some(seq));
                    }
                });
            }
            "Page.javascriptDialogClosed" => self.clear_dialog(None),
            "Page.fileChooserOpened" => {
                self.broadcast_msg(ServerMsg::error(
                    "input_failed",
                    "file uploads aren't supported in the remote live view yet",
                ));
            }
            "Inspector.targetCrashed" => self.on_target_gone(true),
            "Fetch.requestPaused" => {
                self.proc.on_paused(ev);
            }
            "Runtime.consoleAPICalled" => {
                let entry = self
                    .inner
                    .lock()
                    .ok()
                    .and_then(|mut i| i.devtools.push_console_event(p));
                if let Some(entry) = entry {
                    self.broadcast_msg(ServerMsg::Console { entry });
                }
            }
            "Runtime.exceptionThrown" => {
                let entry = self
                    .inner
                    .lock()
                    .ok()
                    .and_then(|mut i| i.devtools.push_exception_event(p));
                if let Some(entry) = entry {
                    self.broadcast_msg(ServerMsg::Console { entry });
                }
            }
            "Network.requestWillBeSent" => {
                let entry = self
                    .inner
                    .lock()
                    .ok()
                    .and_then(|mut i| i.devtools.on_request_will_be_sent(p));
                if let Some(entry) = entry {
                    self.broadcast_msg(ServerMsg::Network { entry });
                }
            }
            "Network.responseReceived" => {
                let entry = self
                    .inner
                    .lock()
                    .ok()
                    .and_then(|mut i| i.devtools.on_response_received(p));
                if let Some(entry) = entry {
                    self.broadcast_msg(ServerMsg::Network { entry });
                }
            }
            "Network.loadingFinished" => {
                let entry = self
                    .inner
                    .lock()
                    .ok()
                    .and_then(|mut i| i.devtools.on_loading_finished(p));
                if let Some(entry) = entry {
                    self.broadcast_msg(ServerMsg::Network { entry });
                }
            }
            "Network.loadingFailed" => {
                let entry = self
                    .inner
                    .lock()
                    .ok()
                    .and_then(|mut i| i.devtools.on_loading_failed(p));
                if let Some(entry) = entry {
                    self.broadcast_msg(ServerMsg::Network { entry });
                }
            }
            _ => {}
        }
    }

    /// Tear down: tell viewers, close the target, dispose an ephemeral
    /// context (its cookies go with it), unregister. Idempotent.
    pub async fn close(self: &Arc<Self>, reason: &'static str) {
        let mut done = self.close_done.subscribe();
        if !self.closed.swap(true, Ordering::SeqCst) {
            self.initial_navigation.cancel();
            let session = self.clone();
            tokio::spawn(async move {
                session.teardown(reason).await;
                session.close_done.send_replace(true);
            });
        }
        let _ = done.wait_for(|done| *done).await;
    }

    async fn teardown(&self, reason: &'static str) {
        if let Ok(mut i) = self.inner.lock() {
            if i.state != SessionState::Crashed {
                i.state = SessionState::Closed;
            }
        }
        self.broadcast_msg(ServerMsg::Closed { reason });
        if let Ok(mut vs) = self.viewers.lock() {
            vs.clear();
        }
        let conn = &self.proc.conn;
        if !conn.is_closed() {
            conn.send("Page.stopScreencast", json!({}), Some(&self.sid));
            let _ = conn
                .call_with_timeout(
                    "Target.closeTarget",
                    json!({"targetId": self.target_id}),
                    None,
                    Duration::from_secs(5),
                )
                .await;
            if let Some(ctx) = &self.context_id {
                let _ = conn
                    .call_with_timeout(
                        "Target.disposeBrowserContext",
                        json!({"browserContextId": ctx}),
                        None,
                        Duration::from_secs(5),
                    )
                    .await;
            }
        }
        conn.unroute(&self.sid);
        self.proc.unregister(&self.target_id);
        if let Ok(mut t) = self.event_task.lock() {
            if let Some(h) = t.take() {
                h.abort();
            }
        }
        self.hooks.session_changed(&self.info());
    }
}

async fn session_loop(me: Weak<LiveSession>, mut rx: mpsc::Receiver<CdpEvent>) {
    while let Some(ev) = rx.recv().await {
        let Some(s) = me.upgrade() else { return };
        s.on_event(ev).await;
    }
}

/// `Emulation.setDeviceMetricsOverride` params (default desktop emulation).
pub fn metrics_params(vp: Viewport) -> Value {
    emulation::device_metrics_params(vp, &EmulationConfig::default())
}

/// A navigation target must be http(s) and pass the SSRF pre-check (the
/// Fetch pump + guard proxy re-vet every hop afterwards).
pub async fn validate_nav_url(raw: &str, allow_local: bool) -> Result<String, LiveError> {
    let trimmed = raw.trim();
    let parsed =
        reqwest::Url::parse(trimmed).map_err(|_| LiveError::Invalid("not a valid URL".into()))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(LiveError::Invalid("only http(s) URLs can be opened".into()));
    }
    super::proxy::check_url(&parsed, allow_local)
        .await
        .map_err(|_| LiveError::Blocked(guard::host_of(trimmed)))?;
    Ok(parsed.to_string())
}

/// A viewer's end: receive frames/messages, forward client frames.
/// Dropping it detaches the viewer.
pub struct ViewerHandle {
    pub id: u64,
    rx: mpsc::Receiver<ViewerOut>,
    session: Arc<LiveSession>,
}

impl ViewerHandle {
    pub async fn recv(&mut self) -> Option<ViewerOut> {
        self.rx.recv().await
    }

    pub async fn handle(&self, msg: ClientMsg) {
        self.session.handle_client(self.id, msg).await;
    }

    pub fn stalled(&self, limit: Duration) -> bool {
        self.session.viewers.lock().is_ok_and(|vs| {
            vs.get(&self.id)
                .is_some_and(|v| v.visible && v.flow.stalled(Instant::now(), limit))
        })
    }

    pub fn reserve_input(&self, bytes: usize) -> Option<tokio::sync::OwnedSemaphorePermit> {
        let charge = u32::try_from(bytes.saturating_add(std::mem::size_of::<ClientMsg>())).ok()?;
        self.session
            .input_budget
            .clone()
            .try_acquire_many_owned(charge)
            .ok()
    }

    /// Narrow (or restore) the drive right after a periodic re-check.
    pub fn set_can_drive(&self, can_drive: bool) {
        self.session.set_can_drive(self.id, can_drive);
    }

    pub fn session(&self) -> &Arc<LiveSession> {
        &self.session
    }
}

impl Drop for ViewerHandle {
    fn drop(&mut self) {
        self.session.detach(self.id);
    }
}

/// Retention caps for persisted approval screenshots (`browser/approvals/*.jpg`).
const APPROVAL_SHOT_MAX_FILES: usize = 50;
const APPROVAL_SHOT_MAX_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// Prune old approval JPEG screenshots so `browser/approvals/` cannot grow
/// without bound on disk. Removes `.jpg` files older than `max_age` and keeps
/// at most the newest `max_files` by modification time.
fn prune_approval_shots(dir: &std::path::Path, max_files: usize, max_age: Duration) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let now = std::time::SystemTime::now();
    let mut entries: Vec<(std::time::SystemTime, std::path::PathBuf)> = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("jpg") {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
        if now.duration_since(mtime).unwrap_or_default() > max_age {
            let _ = std::fs::remove_file(&path);
        } else {
            entries.push((mtime, path));
        }
    }
    if entries.len() > max_files {
        // Newest first, remove everything past `max_files`.
        entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
        for (_, path) in entries.into_iter().skip(max_files) {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Cap all user-visible fields from `Page.javascriptDialogOpening` so a hostile
/// page cannot flood viewers with multi-megabyte `defaultPrompt` or `url` strings.
fn dialog_closed_msg() -> ServerMsg {
    ServerMsg::Dialog {
        dialog_type: "closed".into(),
        message: String::new(),
        default_prompt: String::new(),
        url: String::new(),
    }
}

fn bound_dialog_msg(p: &Value) -> ServerMsg {
    ServerMsg::Dialog {
        dialog_type: p["type"]
            .as_str()
            .unwrap_or("alert")
            .chars()
            .take(64)
            .collect(),
        message: p["message"]
            .as_str()
            .unwrap_or("")
            .chars()
            .take(4000)
            .collect(),
        default_prompt: p["defaultPrompt"]
            .as_str()
            .unwrap_or("")
            .chars()
            .take(1000)
            .collect(),
        url: p["url"].as_str().unwrap_or("").chars().take(2048).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screenshot_params_per_mode() {
        let p = screenshot_params(ImageFormat::Png, Some(10), None);
        assert_eq!(p["format"], "png");
        assert!(p.get("quality").is_none());
        assert!(p.get("clip").is_none());
        let p = screenshot_params(
            ImageFormat::Jpeg,
            Some(250),
            Some(Clip {
                x: -3.0,
                y: 10.0,
                width: 1280.0,
                height: 99_999.0,
            }),
        );
        assert_eq!(p["quality"], 100);
        assert_eq!(p["clip"]["x"], 0.0);
        assert_eq!(p["clip"]["height"], MAX_CAPTURE_PX);
        assert_eq!(p["captureBeyondViewport"], true);
    }

    #[test]
    fn element_box_expression_escapes_the_selector() {
        let js = element_box_expr("a[href=\"x\"]'); alert(1); ('");
        assert!(js.contains(r#"document.querySelector("a[href=\"x\"]'); alert(1); ('")"#));
    }

    #[test]
    fn screenshot_request_defaults() {
        let r: ScreenshotRequest = serde_json::from_str("{}").unwrap();
        assert_eq!(r.mode, ScreenshotMode::Viewport);
        assert_eq!(r.format, ImageFormat::Png);
        let r: ScreenshotRequest =
            serde_json::from_str(r#"{"mode":"full_page","format":"jpeg","quality":50}"#).unwrap();
        assert_eq!(r.mode, ScreenshotMode::FullPage);
        assert_eq!(r.format.mime(), "image/jpeg");
    }

    #[tokio::test]
    async fn navigation_targets_are_vetted() {
        assert!(matches!(
            validate_nav_url("file:///etc/passwd", false).await,
            Err(LiveError::Invalid(_))
        ));
        assert!(matches!(
            validate_nav_url("javascript:alert(1)", false).await,
            Err(LiveError::Invalid(_))
        ));
        assert!(matches!(
            validate_nav_url("http://127.0.0.1:7700/api/v1/sessions", false).await,
            Err(LiveError::Blocked(_))
        ));
        assert!(matches!(
            validate_nav_url("http://169.254.169.254/", false).await,
            Err(LiveError::Blocked(_))
        ));
        assert!(validate_nav_url("https://8.8.8.8/", false).await.is_ok());
    }

    #[test]
    fn metrics_follow_the_viewport() {
        let p = metrics_params(Viewport {
            width: 800,
            height: 600,
            device_scale_factor: 2.0,
        });
        assert_eq!(p["width"], 800);
        assert_eq!(p["deviceScaleFactor"], 2.0);
        assert_eq!(p["mobile"], false);
    }

    async fn read_cdp_frame<R: tokio::io::AsyncRead + Unpin>(r: &mut R) -> Value {
        use tokio::io::AsyncReadExt;
        let mut buf = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            r.read_exact(&mut byte).await.unwrap();
            if byte[0] == 0 {
                break;
            }
            buf.push(byte[0]);
        }
        serde_json::from_slice(&buf).unwrap()
    }

    async fn write_cdp_frame<W: tokio::io::AsyncWrite + Unpin>(w: &mut W, msg: Value) {
        use tokio::io::AsyncWriteExt;
        let mut bytes = serde_json::to_vec(&msg).unwrap();
        bytes.push(0);
        w.write_all(&bytes).await.unwrap();
        w.flush().await.unwrap();
    }

    fn build_test_session(route_events: bool) -> (Arc<LiveSession>, tokio::io::DuplexStream) {
        let (proc, browser) = ChromeProcess::for_test();
        let rx = if route_events {
            let (tx, rx) = mpsc::channel::<CdpEvent>(super::super::conn::QUEUE_MESSAGES);
            proc.conn.route("S1", tx);
            Some(rx)
        } else {
            None
        };
        let now = Instant::now();
        let session = Arc::new(LiveSession {
            tab_id: "tab-1".into(),
            workspace_id: "ws-1".into(),
            owner_id: "alice".into(),
            profile: "ephemeral".into(),
            proc,
            target_id: "T1".into(),
            sid: "S1".into(),
            context_id: None,
            downloads_dir: PathBuf::new(),
            data_dir: PathBuf::new(),
            hooks: Arc::new(super::super::hooks::NoopHooks),
            recovery: None,
            inner: StdMutex::new(Inner {
                state: SessionState::Ready,
                url: "https://example.test/".into(),
                title: String::new(),
                loading: false,
                can_go_back: false,
                can_go_forward: false,
                viewport: Viewport::default(),
                emulation: EmulationConfig::default(),
                devtools: DevtoolsBuffer::default(),
                control: ControlLock::default(),
                created_at: now_rfc3339(),
                last_activity: now,
                last_activity_at: now_rfc3339(),
                screencast_on: false,
                adaptive: Adaptive::new(now),
                pending_cdp_ack: None,
                latest_frame: None,
                initial_error: None,
                last_move: None,
                last_probe: None,
                cursor: "default".into(),
                dialog_seq: 0,
                pending_dialog: None,
                guard_spa_mutations: false,
                guard_spa_override: None,
                last_safe_url: "https://example.test/".into(),
                last_scroll: ScrollPosition::default(),
                pending_form: None,
            }),
            emulation_lock: AsyncMutex::new(()),
            devtools_lock: AsyncMutex::new(()),
            initial_navigation: Default::default(),
            initial_navigation_lock: AsyncMutex::new(()),
            viewers: StdMutex::new(HashMap::new()),
            input_budget: Arc::new(tokio::sync::Semaphore::new(2 * 1024 * 1024)),
            next_viewer: AtomicU64::new(1),
            frame_seq: AtomicU64::new(0),
            history_refresh: AtomicU8::new(0),
            closed: AtomicBool::new(false),
            close_done: tokio::sync::watch::channel(false).0,
            event_task: StdMutex::new(None),
        });
        if let Some(rx) = rx {
            let task = tokio::spawn(session_loop(Arc::downgrade(&session), rx));
            if let Ok(mut t) = session.event_task.lock() {
                *t = Some(task);
            }
        }
        (session, browser)
    }

    fn test_live_session() -> (
        Arc<LiveSession>,
        tokio::io::ReadHalf<tokio::io::DuplexStream>,
        tokio::io::WriteHalf<tokio::io::DuplexStream>,
    ) {
        let (session, browser) = build_test_session(true);
        let (r, w) = tokio::io::split(browser);
        (session, r, w)
    }

    fn test_session() -> (Arc<LiveSession>, tokio::io::DuplexStream) {
        build_test_session(false)
    }

    #[tokio::test]
    async fn an_explicit_navigation_discards_the_initial_failure() {
        let (session, mut read, mut write) = test_live_session();
        let initial_navigation = session.start_initial_navigation("https://8.8.8.8/".into());
        let initial = read_cdp_frame(&mut read).await;
        assert_eq!(initial["method"], "Page.navigate");
        let explicit = tokio::spawn({
            let session = session.clone();
            async move {
                session
                    .navigate(NavAction::Goto, Some("https://1.1.1.1/".into()))
                    .await
                    .unwrap();
            }
        });
        let command = read_cdp_frame(&mut read).await;
        assert_eq!(command["params"]["url"], "https://1.1.1.1/");
        write_cdp_frame(&mut write, json!({"id":command["id"], "result":{}})).await;
        explicit.await.unwrap();
        write_cdp_frame(
            &mut write,
            json!({"id":initial["id"], "result":{"errorText":"net::ERR_FAILED"}}),
        )
        .await;
        initial_navigation.await.unwrap();
        assert!(session.inner.lock().unwrap().initial_error.is_none());
    }

    #[tokio::test]
    async fn apply_emulation_dispatches_cdp_commands_and_updates_info() {
        let (session, mut browser_r, mut browser_w) = test_live_session();
        let vp = Viewport {
            width: 393,
            height: 852,
            device_scale_factor: 3.0,
        };
        let cfg = EmulationConfig {
            preset_id: Some("iphone-16-pro".into()),
            mobile: true,
            has_touch: true,
            user_agent: Some("Mozilla/5.0 (iPhone)".into()),
            color_scheme: Some(super::emulation::ColorScheme::Dark),
            orientation: Some(super::emulation::Orientation::Portrait),
        };
        let s2 = session.clone();
        let task = tokio::spawn(async move { s2.apply_emulation(Some(vp), cfg).await });

        let mut methods = Vec::new();
        for _ in 0..4 {
            let cmd = read_cdp_frame(&mut browser_r).await;
            methods.push(cmd["method"].as_str().unwrap().to_string());
            if cmd["method"] == "Emulation.setDeviceMetricsOverride" {
                assert_eq!(cmd["params"]["width"], 393);
                assert_eq!(cmd["params"]["height"], 852);
                assert_eq!(cmd["params"]["mobile"], true);
            }
            write_cdp_frame(&mut browser_w, json!({"id": cmd["id"], "result": {}})).await;
        }
        assert_eq!(
            methods,
            vec![
                "Emulation.setDeviceMetricsOverride",
                "Emulation.setTouchEmulationEnabled",
                "Emulation.setUserAgentOverride",
                "Emulation.setEmulatedMedia",
            ]
        );
        let info = task.await.unwrap().unwrap();
        assert_eq!(info.viewport, vp);
        assert_eq!(info.emulation.preset_id.as_deref(), Some("iphone-16-pro"));
        assert!(info.emulation.mobile);
        assert!(info.emulation.has_touch);
        assert_eq!(
            info.emulation.color_scheme,
            Some(super::emulation::ColorScheme::Dark)
        );
    }

    #[tokio::test]
    async fn apply_emulation_does_not_record_rejected_optional_overrides() {
        let (session, mut browser_r, mut browser_w) = test_live_session();
        let cfg = EmulationConfig {
            preset_id: Some("pixel-9".into()),
            mobile: true,
            has_touch: true,
            user_agent: Some("CustomUA".into()),
            color_scheme: Some(super::emulation::ColorScheme::Dark),
            orientation: Some(super::emulation::Orientation::Portrait),
        };
        let s2 = session.clone();
        let task = tokio::spawn(async move { s2.apply_emulation(None, cfg).await });
        for _ in 0..4 {
            let cmd = read_cdp_frame(&mut browser_r).await;
            let resp = if cmd["method"] == "Emulation.setEmulatedMedia" {
                json!({"id": cmd["id"], "error": {"code": -32000, "message": "unsupported"}})
            } else {
                json!({"id": cmd["id"], "result": {}})
            };
            write_cdp_frame(&mut browser_w, resp).await;
        }
        let info = task.await.unwrap().unwrap();
        assert!(info.emulation.mobile);
        assert!(info.emulation.has_touch);
        assert_eq!(info.emulation.user_agent.as_deref(), Some("CustomUA"));
        assert_eq!(info.emulation.color_scheme, None);
    }

    #[tokio::test]
    async fn set_devtools_captures_replayed_console_during_enable_and_reverts_on_error() {
        let (session, mut browser_r, mut browser_w) = test_live_session();
        let s2 = session.clone();
        let enable = tokio::spawn(async move { s2.set_devtools(true).await });

        // Browser receives Runtime.enable, replays a console message BEFORE
        // replying, then replies to Runtime.enable and Network.enable.
        let cmd1 = read_cdp_frame(&mut browser_r).await;
        assert_eq!(cmd1["method"], "Runtime.enable");
        write_cdp_frame(
            &mut browser_w,
            json!({
                "method": "Runtime.consoleAPICalled",
                "sessionId": "S1",
                "params": {
                    "type": "log",
                    "args": [{"type": "string", "value": "replayed-before-reply"}],
                    "timestamp": 1234.0
                }
            }),
        )
        .await;
        // Let session_loop process the event before replying to Runtime.enable.
        tokio::time::sleep(Duration::from_millis(20)).await;
        write_cdp_frame(&mut browser_w, json!({"id": cmd1["id"], "result": {}})).await;

        let cmd2 = read_cdp_frame(&mut browser_r).await;
        assert_eq!(cmd2["method"], "Network.enable");
        write_cdp_frame(&mut browser_w, json!({"id": cmd2["id"], "result": {}})).await;

        let snap = enable.await.unwrap().unwrap();
        assert!(snap.enabled);
        assert!(
            snap.console
                .iter()
                .any(|c| c.text.contains("replayed-before-reply")),
            "console event replayed during Runtime.enable must be captured: {:?}",
            snap.console
        );

        // Disable, then test rollback when Network.enable fails.
        let s3 = session.clone();
        let disable = tokio::spawn(async move { s3.set_devtools(false).await });
        for expected in ["Runtime.disable", "Network.disable"] {
            let cmd = read_cdp_frame(&mut browser_r).await;
            assert_eq!(cmd["method"], expected);
            write_cdp_frame(&mut browser_w, json!({"id": cmd["id"], "result": {}})).await;
        }
        assert!(!disable.await.unwrap().unwrap().enabled);

        let s4 = session.clone();
        let fail_enable = tokio::spawn(async move { s4.set_devtools(true).await });
        let cmd_rt = read_cdp_frame(&mut browser_r).await;
        assert_eq!(cmd_rt["method"], "Runtime.enable");
        write_cdp_frame(&mut browser_w, json!({"id": cmd_rt["id"], "result": {}})).await;
        let cmd_net = read_cdp_frame(&mut browser_r).await;
        assert_eq!(cmd_net["method"], "Network.enable");
        write_cdp_frame(
            &mut browser_w,
            json!({"id": cmd_net["id"], "error": {"code": -32000, "message": "network denied"}}),
        )
        .await;
        let cmd_cleanup = read_cdp_frame(&mut browser_r).await;
        assert_eq!(cmd_cleanup["method"], "Runtime.disable");
        write_cdp_frame(
            &mut browser_w,
            json!({"id": cmd_cleanup["id"], "result": {}}),
        )
        .await;

        assert!(fail_enable.await.unwrap().is_err());
        assert!(
            !session.info().devtools_enabled,
            "devtools_enabled must revert to false when Network.enable fails"
        );
    }

    #[tokio::test]
    async fn apply_emulation_and_resize_are_serialized() {
        let (session, mut browser_r, mut browser_w) = test_live_session();
        let mobile_vp = Viewport {
            width: 393,
            height: 852,
            device_scale_factor: 3.0,
        };
        let resized_vp = Viewport {
            width: 852,
            height: 393,
            device_scale_factor: 3.0,
        };
        let cfg = EmulationConfig {
            preset_id: Some("iphone-16-pro".into()),
            mobile: true,
            has_touch: true,
            user_agent: None,
            color_scheme: None,
            orientation: None,
        };

        let s_emu = session.clone();
        let emu_task =
            tokio::spawn(async move { s_emu.apply_emulation(Some(mobile_vp), cfg).await });
        // Wait until apply_emulation has sent its first command and holds emulation_lock.
        let first = read_cdp_frame(&mut browser_r).await;
        assert_eq!(first["method"], "Emulation.setDeviceMetricsOverride");
        assert_eq!(first["params"]["width"], 393);

        // Start a concurrent resize while apply_emulation is mid-flight.
        let s_res = session.clone();
        let resize_task = tokio::spawn(async move { s_res.resize(resized_vp).await });
        tokio::task::yield_now().await;

        // Finish apply_emulation's 4 commands; resize must NOT interleave.
        write_cdp_frame(&mut browser_w, json!({"id": first["id"], "result": {}})).await;
        for expected in [
            "Emulation.setTouchEmulationEnabled",
            "Emulation.setUserAgentOverride",
            "Emulation.setEmulatedMedia",
        ] {
            let cmd = read_cdp_frame(&mut browser_r).await;
            assert_eq!(
                cmd["method"], expected,
                "resize must wait until apply_emulation completes"
            );
            write_cdp_frame(&mut browser_w, json!({"id": cmd["id"], "result": {}})).await;
        }
        emu_task.await.unwrap().unwrap();

        // Now resize runs with the updated mobile EmulationConfig!
        let resize_cmd = read_cdp_frame(&mut browser_r).await;
        assert_eq!(resize_cmd["method"], "Emulation.setDeviceMetricsOverride");
        assert_eq!(resize_cmd["params"]["width"], 852);
        assert_eq!(resize_cmd["params"]["height"], 393);
        assert_eq!(resize_cmd["params"]["mobile"], true);
        write_cdp_frame(
            &mut browser_w,
            json!({"id": resize_cmd["id"], "result": {}}),
        )
        .await;
        resize_task.await.unwrap().unwrap();

        let info = session.info();
        assert_eq!(info.viewport, resized_vp);
        assert!(info.emulation.mobile);
    }

    fn fill_viewer_queue(session: &LiveSession, viewer_id: u64) {
        let tx = session
            .viewers
            .lock()
            .unwrap()
            .get(&viewer_id)
            .unwrap()
            .tx
            .clone();
        while tx.try_send(ViewerOut::Text("pad".into())).is_ok() {}
    }

    fn latest_state_msg(rx: &mut ViewerHandle) -> Option<Value> {
        let mut last = None;
        while let Ok(item) = rx.rx.try_recv() {
            if let ViewerOut::Text(txt) = item {
                if let Ok(v) = serde_json::from_str::<Value>(&txt) {
                    if v["type"] == "state" {
                        last = Some(v);
                    }
                }
            }
        }
        last
    }

    #[tokio::test]
    async fn broadcast_msg_eviction_releases_control_stops_screencast_and_broadcasts() {
        let (session, _browser) = test_session();
        let alice = session.attach("alice", true).unwrap();
        let mut bob = session.attach("bob", false).unwrap();
        let _ = latest_state_msg(&mut bob);

        // Agent acquires, then alice takes over (so agent is waiting).
        {
            let mut i = session.inner.lock().unwrap();
            i.control.agent_acquire().unwrap();
            assert!(i.control.take_over("alice"));
            assert!(i.screencast_on);
        }

        // Wedge alice's outbound queue; broadcasting evicts alice.
        fill_viewer_queue(&session, alice.id);
        session.notify_popup("https://example.test/pop");

        assert_eq!(session.viewer_count(), 1);
        assert!(
            session.agent_drives(),
            "evicted driver must release control to waiting agent"
        );
        assert_eq!(session.info().controller, ControllerKind::Agent);
        assert_eq!(session.info().controller_user_id, None);
        let state = latest_state_msg(&mut bob).expect("peer viewer must receive updated state");
        assert_eq!(state["session"]["controller"], "agent");
        assert_eq!(state["session"]["viewers"], 1);

        // Now wedge bob too: last viewer evicted -> screencast stops.
        fill_viewer_queue(&session, bob.id);
        session.notify_popup("https://example.test/pop2");
        assert_eq!(session.viewer_count(), 0);
        assert!(!session.inner.lock().unwrap().screencast_on);
    }

    #[tokio::test]
    async fn on_frame_eviction_releases_control_and_stops_screencast() {
        let (session, _browser) = test_session();
        let alice = session.attach("alice", true).unwrap();
        {
            let mut i = session.inner.lock().unwrap();
            assert!(i.control.take_over("alice"));
            assert!(i.screencast_on);
        }
        fill_viewer_queue(&session, alice.id);

        let frame_params = json!({
            "sessionId": 42,
            "data": base64::engine::general_purpose::STANDARD.encode(b"fake-jpeg"),
            "metadata": {
                "deviceWidth": 1280.0,
                "deviceHeight": 800.0,
                "pageScaleFactor": 1.0,
                "offsetTop": 0.0,
                "scrollOffsetX": 0.0,
                "scrollOffsetY": 0.0,
                "timestamp": 1.0
            }
        });
        session.on_frame(&frame_params);

        assert_eq!(session.viewer_count(), 0);
        assert_eq!(session.info().controller, ControllerKind::None);
        assert_eq!(session.info().controller_user_id, None);
        assert!(!session.inner.lock().unwrap().screencast_on);
    }

    #[tokio::test]
    async fn on_ack_eviction_releases_control_and_stops_screencast() {
        let (session, _browser) = test_session();
        let alice = session.attach("alice", true).unwrap();
        {
            let mut i = session.inner.lock().unwrap();
            assert!(i.control.take_over("alice"));
            assert!(i.screencast_on);
        }
        // Fill alice's flow window so the next offered frame is buffered in `flow`
        // and flushed on `on_ack`.
        let now = Instant::now();
        let dummy = Arc::new(Bytes::from_static(&[1u8, 2, 3]));
        {
            let mut vs = session.viewers.lock().unwrap();
            let v = vs.get_mut(&alice.id).unwrap();
            let mut seq = 1u64;
            while v.flow.offer(seq, dummy.clone(), now).is_some() {
                seq += 1;
            }
            // Buffer one pending frame beyond the in-flight window.
            assert!(v.flow.offer(seq, dummy.clone(), now).is_none());
        }
        fill_viewer_queue(&session, alice.id);

        // Acking seq 1 tries to send the buffered frame -> queue full -> eviction.
        session.on_ack(alice.id, 1);

        assert_eq!(session.viewer_count(), 0);
        assert_eq!(session.info().controller, ControllerKind::None);
        assert_eq!(session.info().controller_user_id, None);
        assert!(!session.inner.lock().unwrap().screencast_on);
    }

    #[tokio::test]
    async fn set_can_drive_false_releases_control_when_last_driver_revoked_and_broadcasts() {
        let (session, _browser) = test_session();
        let alice1 = session.attach("alice", true).unwrap();
        let alice2 = session.attach("alice", true).unwrap();
        let mut bob = session.attach("bob", false).unwrap();
        let _ = latest_state_msg(&mut bob);

        {
            let mut i = session.inner.lock().unwrap();
            i.control.agent_acquire().unwrap();
            assert!(i.control.take_over("alice"));
        }

        // Revoking one of alice's two driving viewers keeps her control lock.
        alice1.set_can_drive(false);
        assert_eq!(session.info().controller, ControllerKind::Human);
        assert_eq!(session.info().controller_user_id.as_deref(), Some("alice"));
        assert!(latest_state_msg(&mut bob).is_none());

        // Revoking alice's last driving viewer releases control and broadcasts state.
        alice2.set_can_drive(false);
        assert_eq!(session.info().controller, ControllerKind::Agent);
        assert_eq!(session.info().controller_user_id, None);
        let state = latest_state_msg(&mut bob).expect("peer must receive state broadcast");
        assert_eq!(state["session"]["controller"], "agent");
    }

    #[tokio::test]
    async fn capture_pauses_with_no_visible_viewers_and_resumes_after_show() {
        let (session, mut browser) = test_session();
        let first = session.attach("alice", true).unwrap();
        let second = session.attach("bob", false).unwrap();
        assert_eq!(
            read_cdp_frame(&mut browser).await["method"],
            "Page.startScreencast"
        );
        first.handle(ClientMsg::Visibility { visible: false }).await;
        assert!(session.inner.lock().unwrap().screencast_on);
        second
            .handle(ClientMsg::Visibility { visible: false })
            .await;
        assert_eq!(
            read_cdp_frame(&mut browser).await["method"],
            "Page.stopScreencast"
        );
        assert!(session.idle_for(Instant::now()).is_some());
        first.handle(ClientMsg::Visibility { visible: true }).await;
        assert_eq!(
            read_cdp_frame(&mut browser).await["method"],
            "Page.startScreencast"
        );
        drop(first);
        assert_eq!(
            read_cdp_frame(&mut browser).await["method"],
            "Page.stopScreencast"
        );
        drop(second);
        assert_eq!(session.viewer_count(), 0);
    }

    #[tokio::test]
    async fn detaching_last_driving_viewer_releases_control_even_with_watch_only_viewer() {
        let (session, _browser) = test_session();
        let alice_driver = session.attach("alice", true).unwrap();
        let mut alice_watcher = session.attach("alice", false).unwrap();
        let _ = latest_state_msg(&mut alice_watcher);

        {
            let mut i = session.inner.lock().unwrap();
            assert!(i.control.take_over("alice"));
        }

        drop(alice_driver);

        assert_eq!(session.viewer_count(), 1);
        assert_eq!(session.info().controller, ControllerKind::None);
        assert_eq!(session.info().controller_user_id, None);
        let state = latest_state_msg(&mut alice_watcher).expect("watcher must see release");
        assert_eq!(state["session"]["controller"], "none");
    }

    #[test]
    fn bound_dialog_msg_caps_all_fields() {
        let huge = "x".repeat(10_000);
        let msg = bound_dialog_msg(&json!({
            "type": huge,
            "message": huge,
            "defaultPrompt": huge,
            "url": huge,
        }));
        match msg {
            ServerMsg::Dialog {
                dialog_type,
                message,
                default_prompt,
                url,
            } => {
                assert_eq!(dialog_type.len(), 64);
                assert_eq!(message.len(), 4000);
                assert_eq!(default_prompt.len(), 1000);
                assert_eq!(url.len(), 2048);
            }
            other => panic!("expected Dialog, got {other:?}"),
        }
    }

    #[test]
    fn prune_approval_shots_caps_count_and_keeps_non_jpg_untouched() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..8 {
            std::fs::write(dir.path().join(format!("shot-{i:02}.jpg")), b"jpg").unwrap();
        }
        std::fs::write(dir.path().join("keep.txt"), b"txt").unwrap();
        prune_approval_shots(dir.path(), 3, Duration::from_secs(3600));
        let jpgs: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("jpg"))
            .collect();
        assert_eq!(jpgs.len(), 3);
        assert!(dir.path().join("keep.txt").exists());
    }

    #[tokio::test]
    async fn set_guard_spa_mutations_toggles_and_broadcasts_state() {
        let (session, _browser) = test_session();
        let mut viewer = session.attach("alice", true).unwrap();
        let _ = latest_state_msg(&mut viewer);

        assert!(!session.guard_spa_mutations());
        assert!(!session.info().guard_spa_mutations);

        assert!(session.set_guard_spa_mutations(true));
        assert!(session.guard_spa_mutations());
        assert!(session.info().guard_spa_mutations);
        let state = latest_state_msg(&mut viewer).expect("viewer must receive updated state");
        assert_eq!(state["session"]["guard_spa_mutations"], true);

        // Idempotent second call does not re-broadcast.
        assert!(!session.set_guard_spa_mutations(true));
        assert!(latest_state_msg(&mut viewer).is_none());
    }

    #[tokio::test]
    async fn agent_acquire_enables_spa_mutation_guard_safely_and_respects_explicit_opt_out() {
        let (session, _browser) = test_session();
        let mut viewer = session.attach("alice", true).unwrap();
        let _ = latest_state_msg(&mut viewer);

        assert!(!session.guard_spa_mutations());
        assert!(!session.effective_guard_spa_mutations());

        // Acquiring agent control automatically turns on SPA mutation guarding.
        session.agent_acquire().unwrap();
        assert!(session.guard_spa_mutations());
        assert!(session.effective_guard_spa_mutations());
        let state = latest_state_msg(&mut viewer).expect("viewer notified of agent + guard");
        assert_eq!(state["session"]["guard_spa_mutations"], true);

        // Explicit human opt-out is respected even while an agent drives.
        assert!(session.set_guard_spa_mutations(false));
        assert!(!session.guard_spa_mutations());
        assert!(!session.effective_guard_spa_mutations());
    }

    #[tokio::test]
    async fn create_rejects_mismatched_workspace_or_owner_process() {
        let (ours, _browser) = tokio::io::duplex(4096);
        let (read, write) = tokio::io::split(ours);
        let (conn, _events) = super::super::conn::CdpConn::start(read, write);
        // `for_test_with_conn` is scoped to ("ws-1", "alice").
        let proc = ChromeProcess::for_test_with_conn(conn);
        let err = LiveSession::create(
            proc.clone(),
            OpenParams {
                tab_id: "tab-x".into(),
                workspace_id: "ws-2".into(),
                owner_id: "alice".into(),
                profile: "ephemeral".into(),
                viewport: Viewport::default(),
                url: None,
            },
            PathBuf::new(),
            Arc::new(super::super::hooks::NoopHooks),
        )
        .await
        .err()
        .expect("cross-workspace process must be refused");
        assert!(matches!(err, LiveError::Conflict(_)));

        let err2 = LiveSession::create(
            proc,
            OpenParams {
                tab_id: "tab-y".into(),
                workspace_id: "ws-1".into(),
                owner_id: "bob".into(),
                profile: "ephemeral".into(),
                viewport: Viewport::default(),
                url: None,
            },
            PathBuf::new(),
            Arc::new(super::super::hooks::NoopHooks),
        )
        .await
        .err()
        .expect("cross-identity process must be refused");
        assert!(matches!(err2, LiveError::Conflict(_)));
    }

    #[tokio::test]
    async fn crash_records_recovery_snapshot_and_blocks_pending_form_resubmit() {
        let (session, _browser) = test_session();
        let mut viewer = session.attach("alice", true).unwrap();
        let _ = latest_state_msg(&mut viewer);

        session.record_safe_document_nav("https://research.example/paper");
        session.record_pending_form("https://research.example/submit?token=secret", "POST");
        session.on_target_gone(true);

        let mut saw_recovery = None;
        let mut saw_closed = false;
        while let Ok(Some(msg)) =
            tokio::time::timeout(Duration::from_millis(200), viewer.recv()).await
        {
            if let ViewerOut::Text(raw) = msg {
                let v: Value = serde_json::from_str(&raw).unwrap();
                match v["type"].as_str() {
                    Some("recovery_available") => saw_recovery = Some(v["snapshot"].clone()),
                    Some("closed") if v["reason"] == "crashed" => saw_closed = true,
                    _ => {}
                }
            }
        }
        assert!(saw_closed, "expected closed(crashed) frame");
        let snap: TabRecoverySnapshot =
            serde_json::from_value(saw_recovery.expect("expected recovery_available frame"))
                .unwrap();
        assert_eq!(snap.safe_url, "https://research.example/paper");
        assert_eq!(snap.safety, NavigationSafety::PendingFormSubmission);
        let decision = crate::recovery::plan_tab_recovery(&snap);
        assert!(decision.resubmit_blocked);
        assert_eq!(
            decision.action,
            crate::recovery::TabRestoreAction::RestoreSafeHoldForm
        );
        assert_eq!(
            decision.restore_url.as_deref(),
            Some("https://research.example/paper")
        );
        let pf = decision.pending_form.unwrap();
        assert_eq!(pf.method, "POST");
        assert_eq!(pf.action_target, "https://research.example/submit");
    }

    #[test]
    fn page_selection_expr_reads_selection_and_guards_passwords() {
        let expr = page_selection_expr();
        assert!(expr.contains("window.getSelection()"));
        assert!(expr.contains("location.href"));
        assert!(expr.contains("password"));
        let sel: PageSelection = serde_json::from_value(json!({
            "url": "https://docs.example.com/auth#mid",
            "title": "Auth Guide",
            "text": "MID_PAGE_EXCERPT: rotate tokens every 90s"
        }))
        .unwrap();
        assert_eq!(sel.url, "https://docs.example.com/auth#mid");
        assert_eq!(sel.text, "MID_PAGE_EXCERPT: rotate tokens every 90s");
    }
}

#[cfg(test)]
#[path = "session_chromium_tests.rs"]
mod chromium_tests;

#[cfg(test)]
#[path = "session_http_chromium_tests.rs"]
mod http_chromium_tests;
