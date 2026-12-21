//! One daemon-owned Chromium process (the shared ephemeral one, or one per
//! persistent profile): launch + CDP setup, the browser-level event loop
//! (session-long `Fetch` guard pump, target/popup/crash tracking, downloads),
//! and shutdown. Page sessions ([`super::session::LiveSession`]) register
//! their target id here so browser-level events reach them.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex, Weak};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::process::Child;
use tokio::sync::{Mutex as AsyncMutex, OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinHandle;

use super::chrome::{launch, restrict_dir, LaunchSpec, Launched};
use super::conn::{CdpConn, CdpEvent};
use super::guard::{self, Decision, Paused, VerdictCache};
use super::runtime::LiveError;
use super::session::LiveSession;
use super::types::{safe_segment, ChromeBuild, DownloadPolicy, EPHEMERAL_PROFILE};

/// A page-initiated download larger than this is cancelled.
pub const MAX_DOWNLOAD_BYTES: u64 = 200 * 1024 * 1024;

/// Concurrent in-flight guard verdicts (DNS lookups) per process.
const GUARD_SLOTS: usize = 64;

/// Which cookie jar and profile directory a process serves.
///
/// Both ephemeral and persistent profiles are strictly scoped by
/// `(workspace, owner)` (OT-23.02) so switching workspaces or identities never
/// shares browser processes, cookies, HTTP auth caches, or site storage.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ProcessKey {
    /// Throwaway contexts scoped to `(workspace, owner, headed)`.
    Ephemeral {
        workspace: String,
        owner: String,
        headed: bool,
    },
    /// Persistent jar scoped to `(workspace, owner, name)`.
    Profile {
        workspace: String,
        owner: String,
        name: String,
    },
}

impl ProcessKey {
    pub fn ephemeral(workspace: &str, owner: &str, headed: bool) -> Self {
        Self::Ephemeral {
            workspace: workspace.to_string(),
            owner: owner.to_string(),
            headed,
        }
    }

    pub fn is_ephemeral(&self) -> bool {
        matches!(self, Self::Ephemeral { .. })
    }

    pub fn workspace_id(&self) -> &str {
        match self {
            Self::Ephemeral { workspace, .. } | Self::Profile { workspace, .. } => workspace,
        }
    }

    pub fn owner_id(&self) -> &str {
        match self {
            Self::Ephemeral { owner, .. } | Self::Profile { owner, .. } => owner,
        }
    }

    pub fn matches_scope(&self, workspace: &str, owner: &str) -> bool {
        self.workspace_id() == workspace && self.owner_id() == owner
    }

    pub fn for_profile(workspace: &str, owner: &str, profile: &str) -> Self {
        Self::for_profile_mode(workspace, owner, profile, false)
    }

    pub fn for_profile_mode(workspace: &str, owner: &str, profile: &str, headed: bool) -> Self {
        if profile == EPHEMERAL_PROFILE {
            Self::ephemeral(workspace, owner, headed)
        } else {
            ProcessKey::Profile {
                workspace: workspace.to_string(),
                owner: owner.to_string(),
                name: profile.to_string(),
            }
        }
    }

    pub fn user_data_dir(&self, data_dir: &std::path::Path) -> PathBuf {
        let base = data_dir.join("browser");
        match self {
            ProcessKey::Ephemeral {
                workspace,
                owner,
                headed,
            } => base
                .join("ephemeral")
                .join(safe_segment(workspace))
                .join(safe_segment(owner))
                .join(if *headed { "headed-udd" } else { "udd" }),
            ProcessKey::Profile {
                workspace,
                owner,
                name,
            } => base
                .join("profiles")
                .join(safe_segment(workspace))
                .join(safe_segment(owner))
                .join(safe_segment(name)),
        }
    }

    /// Quarantine folder for a profile's downloads, always scoped by
    /// `(workspace, owner)`.
    pub fn downloads_dir(&self, data_dir: &std::path::Path) -> PathBuf {
        let base = data_dir.join("browser").join("downloads");
        match self {
            ProcessKey::Ephemeral {
                workspace, owner, ..
            } => ephemeral_downloads_dir(data_dir, workspace, owner),
            ProcessKey::Profile {
                workspace,
                owner,
                name,
            } => base
                .join(safe_segment(workspace))
                .join(safe_segment(owner))
                .join(safe_segment(name)),
        }
    }

    pub fn log_name(&self) -> String {
        match self {
            ProcessKey::Ephemeral {
                workspace,
                owner,
                headed,
            } => format!(
                "chrome-ephemeral{}-{}-{}.log",
                if *headed { "-headed" } else { "" },
                safe_segment(workspace),
                safe_segment(owner)
            ),
            ProcessKey::Profile {
                workspace,
                owner,
                name,
            } => format!(
                "chrome-{}-{}-{}.log",
                safe_segment(workspace),
                safe_segment(owner),
                safe_segment(name)
            ),
        }
    }
}

pub fn ephemeral_downloads_dir(
    data_dir: &std::path::Path,
    workspace: &str,
    owner: &str,
) -> PathBuf {
    data_dir
        .join("browser")
        .join("downloads")
        .join("ephemeral")
        .join(safe_segment(workspace))
        .join(safe_segment(owner))
}

struct DownloadInfo {
    _slot: OwnedSemaphorePermit,
    session: Weak<LiveSession>,
    filename: String,
    dir: PathBuf,
    context_id: Option<String>,
}

pub struct ChromeProcess {
    pub key: ProcessKey,
    pub build: ChromeBuild,
    pub version: String,
    pub headed: bool,
    pub conn: Arc<CdpConn>,
    pub download_policy: DownloadPolicy,
    pub downloads_dir: PathBuf,
    /// Browser-level `Fetch.enable` took (covers every target, incl. OOPIFs,
    /// workers and popups). When `false`, each session enables it on its own
    /// target instead (the guard proxy still vets every connection).
    pub browser_fetch: bool,
    child: AsyncMutex<Option<Child>>,
    targets: StdMutex<HashMap<String, Weak<LiveSession>>>,
    popups: StdMutex<HashMap<String, String>>,
    downloads: StdMutex<HashMap<String, DownloadInfo>>,
    download_slots: Arc<Semaphore>,
    verdicts: StdMutex<VerdictCache>,
    network_policy: tokio::sync::watch::Receiver<bool>,
    guard_slots: Arc<Semaphore>,
    guard_queue: Arc<Semaphore>,
    approval_slots: Semaphore,
    pub(super) capture_slots: Semaphore,
    empty_since: StdMutex<Option<Instant>>,
    dead: AtomicBool,
    loop_task: StdMutex<Option<JoinHandle<()>>>,
}

impl ChromeProcess {
    /// Launch + set up. `spec.user_data_dir` must come from `key`.
    pub async fn start(
        key: ProcessKey,
        spec: LaunchSpec,
        download_policy: DownloadPolicy,
        downloads_dir: PathBuf,
        network_policy: tokio::sync::watch::Receiver<bool>,
    ) -> Result<Arc<Self>, LiveError> {
        if key.is_ephemeral() {
            // Retire the previous throwaway profile before launch, then
            // unlink its cache files without delaying the handshake.
            let retired = spec.user_data_dir.with_extension(otto_core::new_id());
            match tokio::fs::rename(&spec.user_data_dir, &retired).await {
                Ok(()) => {
                    tokio::spawn(async move {
                        if let Err(error) = tokio::fs::remove_dir_all(&retired).await {
                            tracing::warn!(%error, "could not remove retired ephemeral browser data");
                        }
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    return Err(LiveError::Engine(format!(
                        "retire the ephemeral browser profile: {e}"
                    )))
                }
            }
        }
        let Launched {
            child,
            conn,
            browser_events,
        } = launch(&spec).map_err(|e| LiveError::Engine(format!("launch chromium: {e}")))?;

        let setup = Self::setup(&conn, download_policy, &downloads_dir).await;
        let (version, browser_fetch) = match setup {
            Ok(v) => v,
            Err(e) => {
                let mut child = child;
                let _ = child.start_kill();
                let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
                conn.shutdown();
                return Err(e);
            }
        };

        let proc = Arc::new(Self {
            key,
            build: spec.build,
            version,
            headed: spec.headed,
            conn,
            download_policy,
            downloads_dir,
            browser_fetch,
            child: AsyncMutex::new(Some(child)),
            targets: StdMutex::new(HashMap::new()),
            popups: StdMutex::new(HashMap::new()),
            downloads: StdMutex::new(HashMap::new()),
            download_slots: Arc::new(Semaphore::new(8)),
            verdicts: StdMutex::new(VerdictCache::default()),
            network_policy,
            guard_slots: Arc::new(Semaphore::new(GUARD_SLOTS)),
            guard_queue: Arc::new(Semaphore::new(GUARD_SLOTS * 2)),
            approval_slots: Semaphore::new(8),
            capture_slots: Semaphore::new(2),
            empty_since: StdMutex::new(Some(Instant::now())),
            dead: AtomicBool::new(false),
            loop_task: StdMutex::new(None),
        });
        let weak = Arc::downgrade(&proc);
        let task = tokio::spawn(event_loop(weak, browser_events));
        if let Ok(mut t) = proc.loop_task.lock() {
            *t = Some(task);
        }
        tracing::info!(
            "browser live: chromium {} ready ({:?}, browser-level fetch guard: {})",
            proc.version,
            proc.key,
            proc.browser_fetch
        );
        Ok(proc)
    }

    #[cfg(test)]
    pub(crate) fn for_test_with_conn(conn: Arc<CdpConn>) -> Arc<Self> {
        Arc::new(Self {
            key: ProcessKey::ephemeral("ws-1", "alice", false),
            build: ChromeBuild::Chrome,
            version: "fixture".into(),
            headed: false,
            conn,
            download_policy: DownloadPolicy::Block,
            downloads_dir: PathBuf::new(),
            browser_fetch: true,
            child: AsyncMutex::new(None),
            targets: StdMutex::new(HashMap::new()),
            popups: StdMutex::new(HashMap::new()),
            downloads: StdMutex::new(HashMap::new()),
            download_slots: Arc::new(Semaphore::new(8)),
            verdicts: StdMutex::new(VerdictCache::default()),
            network_policy: tokio::sync::watch::channel(false).1,
            guard_slots: Arc::new(Semaphore::new(GUARD_SLOTS)),
            guard_queue: Arc::new(Semaphore::new(GUARD_SLOTS * 2)),
            approval_slots: Semaphore::new(8),
            capture_slots: Semaphore::new(2),
            empty_since: StdMutex::new(None),
            dead: AtomicBool::new(false),
            loop_task: StdMutex::new(None),
        })
    }

    async fn setup(
        conn: &Arc<CdpConn>,
        policy: DownloadPolicy,
        downloads_dir: &std::path::Path,
    ) -> Result<(String, bool), LiveError> {
        let v = conn
            .call_with_timeout(
                "Browser.getVersion",
                json!({}),
                None,
                Duration::from_secs(20),
            )
            .await
            .map_err(|e| {
                LiveError::Engine(format!("chromium did not answer on the CDP pipe: {e}"))
            })?;
        let product = v.get("product").and_then(Value::as_str).unwrap_or("");
        let version = product.split('/').nth(1).unwrap_or(product).to_string();
        conn.call("Target.setDiscoverTargets", json!({"discover": true}), None)
            .await
            .map_err(|e| LiveError::Engine(format!("Target.setDiscoverTargets: {e}")))?;
        let browser_fetch = conn
            .call(
                "Fetch.enable",
                json!({"patterns": [{"urlPattern": "*", "requestStage": "Request"}]}),
                None,
            )
            .await
            .is_ok();
        if !browser_fetch {
            tracing::warn!(
                "browser live: browser-level Fetch.enable refused; guarding per target instead"
            );
        }
        conn.call(
            "Browser.setDownloadBehavior",
            download_behavior(policy, downloads_dir, None),
            None,
        )
        .await
        .map_err(|e| LiveError::Engine(format!("Browser.setDownloadBehavior: {e}")))?;
        Ok((version, browser_fetch))
    }

    pub fn is_dead(&self) -> bool {
        self.dead.load(Ordering::SeqCst) || self.conn.is_closed()
    }

    pub fn register(&self, target_id: &str, session: &Arc<LiveSession>) {
        if let Ok(mut t) = self.targets.lock() {
            t.insert(target_id.to_string(), Arc::downgrade(session));
        }
        if let Ok(mut e) = self.empty_since.lock() {
            *e = None;
        }
    }

    pub fn unregister(&self, target_id: &str) {
        let empty = match self.targets.lock() {
            Ok(mut t) => {
                t.remove(target_id);
                t.retain(|_, w| w.strong_count() > 0);
                t.is_empty()
            }
            Err(_) => false,
        };
        if empty {
            if let Ok(mut e) = self.empty_since.lock() {
                *e = Some(Instant::now());
            }
        }
    }

    /// How long this process has had no sessions (`None` while it has some).
    pub fn empty_for(&self, now: Instant) -> Option<Duration> {
        self.empty_since
            .lock()
            .ok()
            .and_then(|e| *e)
            .map(|at| now.saturating_duration_since(at))
    }

    pub fn session_count(&self) -> usize {
        self.targets
            .lock()
            .map(|t| t.values().filter(|w| w.strong_count() > 0).count())
            .unwrap_or(0)
    }

    fn session(&self, target_id: &str) -> Option<Arc<LiveSession>> {
        self.targets
            .lock()
            .ok()
            .and_then(|t| t.get(target_id).and_then(Weak::upgrade))
    }

    fn only_session(&self) -> Option<Arc<LiveSession>> {
        let t = self.targets.lock().ok()?;
        let live: Vec<_> = t.values().filter_map(Weak::upgrade).collect();
        if live.len() == 1 {
            live.into_iter().next()
        } else {
            None
        }
    }

    /// Answer one paused request (browser-level, or `via` a page session when
    /// the per-target fallback is in use).
    pub(super) fn allow_local(&self) -> bool {
        *self.network_policy.borrow()
    }

    pub fn on_paused(self: &Arc<Self>, event: CdpEvent) {
        let Some(req) = Paused::parse(&event.params) else {
            return;
        };
        // Ordinary same-origin resource bursts need no DNS worker once their
        // origin was vetted. Handle safe cached requests inline so scheduler
        // timing cannot consume all guard slots before any worker is polled.
        // Outward methods still take the approval-aware decision path below;
        // the proxy independently re-vets every network connection.
        if !guard::is_outward_method(&req.method)
            && self.verdicts.lock().ok().and_then(|cache| {
                cache.get(
                    &guard::verdict_key(&req.url, self.allow_local()),
                    Instant::now(),
                )
            }) == Some(true)
        {
            self.conn.send(
                "Fetch.continueRequest",
                json!({"requestId": req.request_id}),
                event.session_id.as_deref(),
            );
            return;
        }
        let Ok(admission) = self.guard_queue.clone().try_acquire_owned() else {
            // Admission is before spawning: a page cannot retain unbounded
            // request bodies in tasks waiting behind slow DNS. Never continue
            // a request whose guard could not run.
            self.conn.send(
                "Fetch.failRequest",
                json!({"requestId": req.request_id, "errorReason": "BlockedByClient"}),
                event.session_id.as_deref(),
            );
            return;
        };
        let me = self.clone();
        tokio::spawn(async move {
            let permit = tokio::select! {
                _ = me.conn.closed() => return,
                permit = tokio::time::timeout(Duration::from_secs(2), me.guard_slots.clone().acquire_owned()) => permit,
            };
            let Ok(Ok(permit)) = permit else {
                me.conn.send(
                    "Fetch.failRequest",
                    json!({
                        "requestId": req.request_id, "errorReason": "BlockedByClient",
                    }),
                    event.session_id.as_deref(),
                );
                return;
            };
            tokio::select! {
                _ = me.conn.closed() => {},
                _ = me.clone().resolve_paused(req, event, permit, admission) => {},
            }
        });
    }

    async fn resolve_paused(
        self: Arc<Self>,
        req: Paused,
        event: CdpEvent,
        permit: OwnedSemaphorePermit,
        admission: OwnedSemaphorePermit,
    ) {
        let allowed = tokio::time::timeout(
            Duration::from_secs(15),
            guard::vet_for(&req.url, &self.verdicts, self.allow_local()),
        )
        .await
        .unwrap_or(false);
        let session = req.frame_id.as_deref().and_then(|f| self.session(f));
        let agent_drives = session.as_ref().is_some_and(|s| s.agent_drives());
        let guard_spa = session
            .as_ref()
            .is_some_and(|s| s.effective_guard_spa_mutations());
        if allowed {
            if let Some(s) = &session {
                if req.is_document() {
                    if guard::is_outward_method(&req.method) {
                        s.record_pending_form(&req.url, &req.method);
                    } else {
                        s.record_safe_document_nav(&req.url);
                    }
                }
            }
        }
        let via = event.session_id.clone();
        // Ordinary fetches can resume while a separately bounded approval
        // waits on a person. Retain only the parsed request in that path.
        drop(event);
        drop(permit);
        drop(admission);
        match guard::decide_with_spa_guard(
            allowed,
            &req,
            session.is_some(),
            agent_drives,
            guard_spa,
        ) {
            Decision::Continue => {
                self.conn.send(
                    "Fetch.continueRequest",
                    json!({"requestId": req.request_id}),
                    via.as_deref(),
                );
            }
            Decision::Fail { document } => {
                self.conn.send(
                    "Fetch.failRequest",
                    json!({"requestId": req.request_id, "errorReason": "BlockedByClient"}),
                    via.as_deref(),
                );
                if document {
                    if let Some(s) = &session {
                        s.notify_blocked(&guard::host_of(&req.url));
                    }
                    tracing::info!(
                        host = %guard::host_of(&req.url),
                        "browser live: navigation blocked by the SSRF guard"
                    );
                }
            }
            Decision::HoldOutward => match (session, self.approval_slots.try_acquire()) {
                (Some(s), Ok(_approval)) => s.hold_outward(req, via).await,
                _ => self.conn.send(
                    "Fetch.failRequest",
                    json!({"requestId": req.request_id, "errorReason": "BlockedByClient"}),
                    via.as_deref(),
                ),
            },
        }
    }

    fn on_browser_event(self: &Arc<Self>, ev: CdpEvent) {
        let p = &ev.params;
        match ev.method.as_str() {
            "Fetch.requestPaused" => {
                self.on_paused(ev);
            }
            "Target.targetInfoChanged" => {
                let info = &p["targetInfo"];
                let tid = info["targetId"].as_str().unwrap_or("");
                let url = info["url"].as_str().unwrap_or("");
                if self.is_popup(tid) {
                    if is_web_url(url) {
                        self.close_popup(tid, Some(url.to_string()));
                    }
                    return;
                }
                if let Some(s) = self.session(tid) {
                    s.on_target_info(info["title"].as_str().unwrap_or(""), url);
                }
            }
            "Target.targetCreated" => {
                let info = &p["targetInfo"];
                let tid = info["targetId"].as_str().unwrap_or("").to_string();
                let opener = info["openerId"].as_str().unwrap_or("");
                let is_page = info["type"].as_str() == Some("page");
                if is_page && !opener.is_empty() && self.session(opener).is_some() {
                    if let Ok(mut pp) = self.popups.lock() {
                        pp.insert(tid.clone(), opener.to_string());
                    }
                    let url = info["url"].as_str().unwrap_or("");
                    if is_web_url(url) {
                        self.close_popup(&tid, Some(url.to_string()));
                    } else {
                        // A popup that never navigates (script-written) is
                        // closed without a url after a short grace period.
                        let me = Arc::downgrade(self);
                        tokio::spawn(async move {
                            tokio::time::sleep(Duration::from_secs(3)).await;
                            if let Some(me) = me.upgrade() {
                                if me.is_popup(&tid) {
                                    me.close_popup(&tid, None);
                                }
                            }
                        });
                    }
                }
            }
            "Target.targetDestroyed" => {
                let tid = p["targetId"].as_str().unwrap_or("");
                if let Ok(mut pp) = self.popups.lock() {
                    pp.remove(tid);
                }
                if let Some(s) = self.session(tid) {
                    s.on_target_gone(false);
                }
            }
            "Target.targetCrashed" => {
                let tid = p["targetId"].as_str().unwrap_or("");
                if let Some(s) = self.session(tid) {
                    s.on_target_gone(true);
                }
            }
            "Browser.downloadWillBegin" => self.on_download_begin(p),
            "Browser.downloadProgress" => self.on_download_progress(p),
            _ => {}
        }
    }

    fn is_popup(&self, tid: &str) -> bool {
        self.popups
            .lock()
            .map(|p| p.contains_key(tid))
            .unwrap_or(false)
    }

    fn close_popup(&self, tid: &str, url: Option<String>) {
        let opener = self.popups.lock().ok().and_then(|mut p| p.remove(tid));
        self.conn
            .send("Target.closeTarget", json!({"targetId": tid}), None);
        if let (Some(opener), Some(url)) = (opener, url) {
            if let Some(s) = self.session(&opener) {
                s.notify_popup(&url);
            }
        }
    }

    fn on_download_begin(&self, p: &Value) {
        let guid = p["guid"].as_str().unwrap_or("").to_string();
        if !valid_download_guid(&guid) {
            return;
        }
        let filename = sanitize_filename(p["suggestedFilename"].as_str().unwrap_or("download"));
        let session = p["frameId"]
            .as_str()
            .and_then(|f| self.session(f))
            .or_else(|| self.only_session());
        let (dir, context_id) = match &session {
            Some(s) => (s.downloads_dir(), s.context_id()),
            None => (self.downloads_dir.clone(), None),
        };
        if self.download_policy == DownloadPolicy::Block {
            if let Some(s) = &session {
                s.notify_download("blocked", &filename, None);
            }
            return;
        }
        let Ok(slot) = self.download_slots.clone().try_acquire_owned() else {
            self.cancel_download(&guid, context_id.as_deref());
            if let Some(s) = session {
                s.notify_download("blocked", &filename, None);
            }
            return;
        };
        if let Ok(mut d) = self.downloads.lock() {
            d.insert(
                guid,
                DownloadInfo {
                    _slot: slot,
                    session: session.as_ref().map(Arc::downgrade).unwrap_or_default(),
                    filename,
                    dir,
                    context_id,
                },
            );
        }
    }

    fn cancel_download(&self, guid: &str, context_id: Option<&str>) {
        let mut params = json!({"guid": guid});
        if let Some(context) = context_id {
            params["browserContextId"] = json!(context);
        }
        self.conn.send("Browser.cancelDownload", params, None);
    }

    fn on_download_progress(&self, p: &Value) {
        let guid = p["guid"].as_str().unwrap_or("").to_string();
        let state = p["state"].as_str().unwrap_or("");
        let received = parse_received_bytes(&p["receivedBytes"]);
        match state {
            "inProgress" if received > MAX_DOWNLOAD_BYTES => {
                let info = self.downloads.lock().ok().and_then(|mut d| d.remove(&guid));
                if let Some(info) = info {
                    self.cancel_download(&guid, info.context_id.as_deref());
                    if let Some(s) = info.session.upgrade() {
                        s.notify_download("blocked", &info.filename, Some(received));
                    }
                }
            }
            "completed" => {
                let info = self.downloads.lock().ok().and_then(|mut d| d.remove(&guid));
                if let Some(info) = info {
                    tokio::spawn(async move {
                        let result = quarantine_download(&info, &guid, received).await;
                        let status = if let Err(error) = result {
                            tracing::warn!(%error, "browser download could not be quarantined");
                            "blocked"
                        } else {
                            "quarantined"
                        };
                        if let Some(s) = info.session.upgrade() {
                            s.notify_download(status, &info.filename, Some(received));
                        }
                    });
                }
            }
            "canceled" => {
                if let Ok(mut d) = self.downloads.lock() {
                    d.remove(&guid);
                }
            }
            _ => {}
        }
    }

    /// Every session on this process lost its browser.
    fn on_exit(&self) {
        self.dead.store(true, Ordering::SeqCst);
        let sessions: Vec<Arc<LiveSession>> = self
            .targets
            .lock()
            .map(|t| t.values().filter_map(Weak::upgrade).collect())
            .unwrap_or_default();
        for s in sessions {
            s.on_target_gone(true);
        }
        tracing::warn!("browser live: chromium ({:?}) exited", self.key);
    }

    /// `Browser.close`, then SIGKILL after a grace period.
    pub async fn shutdown(&self) {
        self.dead.store(true, Ordering::SeqCst);
        let _ = self
            .conn
            .call_with_timeout("Browser.close", json!({}), None, Duration::from_secs(3))
            .await;
        let mut guard = self.child.lock().await;
        if let Some(mut child) = guard.take() {
            match tokio::time::timeout(Duration::from_secs(3), child.wait()).await {
                Ok(_) => {}
                Err(_) => {
                    let _ = child.start_kill();
                    let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
                }
            }
        }
        self.conn.shutdown();
        if let Ok(mut t) = self.loop_task.lock() {
            if let Some(h) = t.take() {
                h.abort();
            }
        }
    }

    /// Reap the child after an unexpected exit (no zombie).
    async fn reap(&self) {
        let mut guard = self.child.lock().await;
        if let Some(mut child) = guard.take() {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
        }
    }
}

async fn event_loop(proc: Weak<ChromeProcess>, mut events: tokio::sync::mpsc::Receiver<CdpEvent>) {
    while let Some(ev) = events.recv().await {
        let Some(p) = proc.upgrade() else {
            return;
        };
        p.on_browser_event(ev);
    }
    // The pipe closed: the browser is gone.
    if let Some(p) = proc.upgrade() {
        p.on_exit();
        p.reap().await;
    }
}

/// `Browser.setDownloadBehavior` params for a policy (optionally for one
/// browser context).
pub fn download_behavior(
    policy: DownloadPolicy,
    dir: &std::path::Path,
    context_id: Option<&str>,
) -> Value {
    let mut v = match policy {
        DownloadPolicy::Block => json!({"behavior": "deny", "eventsEnabled": true}),
        DownloadPolicy::Quarantine => {
            let _ = std::fs::create_dir_all(dir);
            restrict_dir(dir);
            // `allowAndName` saves under the download GUID — the page can't
            // choose the on-disk name (no path tricks, no overwrite).
            json!({
                "behavior": "allowAndName",
                "downloadPath": dir.display().to_string(),
                "eventsEnabled": true,
            })
        }
    };
    if let Some(ctx) = context_id {
        v["browserContextId"] = json!(ctx);
    }
    v
}

fn is_web_url(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

/// A display-only filename: no path separators or control characters.
pub fn sanitize_filename(raw: &str) -> String {
    let s: String = raw
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| {
            if c == '/' || c == '\\' || c == ':' {
                '_'
            } else {
                c
            }
        })
        .take(200)
        .collect();
    let s = s.trim().trim_start_matches('.').to_string();
    if s.is_empty() {
        "download".into()
    } else {
        s
    }
}

const QUARANTINE_MAX_FILES: usize = 64;
const QUARANTINE_MAX_BYTES: u64 = 1024 * 1024 * 1024;
static QUARANTINE_COMMIT: AsyncMutex<()> = AsyncMutex::const_new(());

fn valid_download_guid(guid: &str) -> bool {
    guid.len() == 36 && guid.bytes().all(|b| b == b'-' || b.is_ascii_hexdigit())
}

/// Finish a new archive before reporting success. Existing downloads stay
/// available; a new download is discarded if it would exceed the quota.
async fn quarantine_download(
    info: &DownloadInfo,
    guid: &str,
    received: u64,
) -> std::io::Result<()> {
    let _commit = QUARANTINE_COMMIT.lock().await;
    let path = info.dir.join(guid);
    let meta = info.dir.join(format!("{guid}.json"));
    let result = async {
        let mut entries = tokio::fs::read_dir(&info.dir).await?;
        let mut bytes = 0u64;
        let mut count = 0usize;
        while let Some(entry) = entries.next_entry().await? {
            if !entry.file_name().to_str().is_some_and(valid_download_guid) {
                continue;
            }
            let stat = entry.metadata().await?;
            if stat.is_file() {
                count += 1;
                bytes = bytes.saturating_add(stat.len());
                if count > QUARANTINE_MAX_FILES || bytes > QUARANTINE_MAX_BYTES {
                    return Err(std::io::Error::other("download quarantine is full"));
                }
            }
        }
        let stat = tokio::fs::symlink_metadata(&path).await?;
        if !stat.is_file() || stat.len() > MAX_DOWNLOAD_BYTES {
            return Err(std::io::Error::other(
                "download is missing or exceeds its size cap",
            ));
        }
        {
            use std::os::unix::fs::PermissionsExt;
            tokio::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).await?;
        }
        #[cfg(target_os = "macos")]
        {
            let value = format!("0081;{:x};Otto;", chrono::Utc::now().timestamp());
            let status = tokio::time::timeout(
                Duration::from_secs(10),
                tokio::process::Command::new("/usr/bin/xattr")
                    .arg("-w")
                    .arg("com.apple.quarantine")
                    .arg(value)
                    .arg(&path)
                    .stdin(std::process::Stdio::null())
                    .kill_on_drop(true)
                    .status(),
            )
            .await
            .map_err(|_| std::io::Error::other("xattr quarantine timed out"))??;
            if !status.success() {
                return Err(std::io::Error::other(
                    "could not mark the file as quarantined",
                ));
            }
        }
        tokio::fs::write(
            &meta,
            json!({
                "filename": info.filename,
                "bytes": received,
                "saved_at": chrono::Utc::now().to_rfc3339(),
            })
            .to_string(),
        )
        .await
    }
    .await;
    if result.is_err() {
        let _ = tokio::fs::remove_file(&path).await;
        let _ = tokio::fs::remove_file(&meta).await;
    }
    result
}

#[cfg(test)]
impl ChromeProcess {
    /// Lightweight fixture process backed by a duplex CDP pipe (no Chromium).
    pub(crate) fn for_test() -> (Arc<Self>, tokio::io::DuplexStream) {
        let (ours, browser) = tokio::io::duplex(64 * 1024);
        let (read, write) = tokio::io::split(ours);
        let (conn, _events) = CdpConn::start(read, write);
        (Self::for_test_with_conn(conn), browser)
    }
}

fn parse_received_bytes(v: &Value) -> u64 {
    v.as_u64()
        .or_else(|| {
            v.as_f64().filter(|f| f.is_finite() && *f >= 0.0).map(|f| {
                if f >= u64::MAX as f64 {
                    u64::MAX
                } else {
                    f as u64
                }
            })
        })
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn profile_keys_scope_jars_by_workspace_owner_and_name() {
        let d = Path::new("/data");
        let e1 = ProcessKey::for_profile("w1", "u1", EPHEMERAL_PROFILE);
        let e2 = ProcessKey::for_profile("w1", "u2", EPHEMERAL_PROFILE);
        let e3 = ProcessKey::for_profile("w2", "u1", EPHEMERAL_PROFILE);
        assert_eq!(e1, ProcessKey::ephemeral("w1", "u1", false));
        assert!(e1.is_ephemeral());
        assert_ne!(e1.user_data_dir(d), e2.user_data_dir(d));
        assert_ne!(e1.user_data_dir(d), e3.user_data_dir(d));
        assert_ne!(e1.downloads_dir(d), e2.downloads_dir(d));
        assert_ne!(e1.downloads_dir(d), e3.downloads_dir(d));
        assert!(e1.matches_scope("w1", "u1"));
        assert!(!e1.matches_scope("w1", "u2"));
        assert!(!e1.matches_scope("w2", "u1"));

        let a = ProcessKey::for_profile("w1", "u1", "work");
        let b = ProcessKey::for_profile("w1", "u2", "work");
        let c = ProcessKey::for_profile("w2", "u1", "work");
        assert_ne!(a.user_data_dir(d), b.user_data_dir(d));
        assert_ne!(a.user_data_dir(d), c.user_data_dir(d));
        assert_eq!(
            a.user_data_dir(d),
            Path::new("/data/browser/profiles/w1/u1/work")
        );
        // Hostile ids can't escape the profiles root.
        let evil = ProcessKey::for_profile("../..", "..", "x");
        assert!(evil.user_data_dir(d).starts_with("/data/browser/profiles/"));
        assert!(!evil.user_data_dir(d).to_string_lossy().contains(".."));
        assert_ne!(a.downloads_dir(d), b.downloads_dir(d));
    }

    #[test]
    fn download_behavior_per_policy() {
        let tmp = tempfile::tempdir().unwrap();
        let v = download_behavior(DownloadPolicy::Block, tmp.path(), None);
        assert_eq!(v["behavior"], "deny");
        let dir = tmp.path().join("q");
        let v = download_behavior(DownloadPolicy::Quarantine, &dir, Some("CTX"));
        assert_eq!(v["behavior"], "allowAndName");
        assert_eq!(v["browserContextId"], "CTX");
        assert!(dir.is_dir());
    }

    #[test]
    fn filenames_are_display_safe() {
        assert_eq!(sanitize_filename("../../etc/passwd"), "_.._etc_passwd");
        assert_eq!(sanitize_filename("a\u{0}b\nc.pdf"), "abc.pdf");
        assert_eq!(sanitize_filename("..."), "download");
        assert_eq!(sanitize_filename(""), "download");
    }
    #[tokio::test]
    async fn guard_overload_fails_request_without_queueing_a_waiter() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (ours, mut browser) = tokio::io::duplex(4096);
        let (read, write) = tokio::io::split(ours);
        let (conn, mut events) = CdpConn::start(read, write);
        let proc = Arc::new(ChromeProcess {
            key: ProcessKey::ephemeral("w1", "u1", false),
            build: ChromeBuild::Chrome,
            version: "fixture".into(),
            headed: false,
            conn,
            download_policy: DownloadPolicy::Block,
            downloads_dir: PathBuf::new(),
            browser_fetch: true,
            child: AsyncMutex::new(None),
            targets: StdMutex::new(HashMap::new()),
            popups: StdMutex::new(HashMap::new()),
            downloads: StdMutex::new(HashMap::new()),
            download_slots: Arc::new(Semaphore::new(8)),
            verdicts: StdMutex::new(VerdictCache::default()),
            network_policy: tokio::sync::watch::channel(false).1,
            guard_slots: Arc::new(Semaphore::new(GUARD_SLOTS)),
            guard_queue: Arc::new(Semaphore::new(GUARD_SLOTS * 2)),
            approval_slots: Semaphore::new(8),
            capture_slots: Semaphore::new(2),
            empty_since: StdMutex::new(None),
            dead: AtomicBool::new(false),
            loop_task: StdMutex::new(None),
        });
        let _busy = proc
            .guard_queue
            .clone()
            .acquire_many_owned((GUARD_SLOTS * 2) as u32)
            .await
            .unwrap();
        browser.write_all(b"{\"method\":\"Fetch.requestPaused\",\"params\":{\"requestId\":\"overflow\",\"request\":{\"url\":\"https://example.com/\"}}}\0").await.unwrap();
        proc.on_browser_event(events.recv().await.unwrap());
        let reply = tokio::time::timeout(Duration::from_secs(1), async {
            let mut bytes = vec![];
            loop {
                let b = browser.read_u8().await.unwrap();
                if b == 0 {
                    break;
                }
                bytes.push(b);
            }
            serde_json::from_slice::<Value>(&bytes).unwrap()
        })
        .await
        .expect("guard overload must fail closed immediately, not queue behind DNS");
        assert_eq!(reply["method"], "Fetch.failRequest");
        assert_eq!(reply["params"]["requestId"], "overflow");
    }

    #[test]
    fn parse_received_bytes_handles_negative_and_overflow_floats() {
        assert_eq!(parse_received_bytes(&json!(1024)), 1024);
        assert_eq!(parse_received_bytes(&json!(2048.0)), 2048);
        assert_eq!(parse_received_bytes(&json!(-50.0)), 0);
        assert_eq!(parse_received_bytes(&json!(1e30)), u64::MAX);
        assert_eq!(parse_received_bytes(&Value::Null), 0);
    }
}

#[cfg(test)]
#[path = "process_burst_tests.rs"]
pub(crate) mod burst_tests;
