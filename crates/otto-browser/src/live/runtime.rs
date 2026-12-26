//! [`LiveRuntime`] — the daemon-wide owner of remote live sessions: settings,
//! the one-time engine install, the Chromium process pool (shared ephemeral
//! process + one per persistent profile, capped), the SSRF guard proxy, the
//! per-tab session map, and the janitor (idle sessions, empty processes,
//! crashed leftovers). Everything is lazy: nothing starts until a user opens
//! a remote live tab or asks for the engine download.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex, RwLock, Weak};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::json;
use tokio::sync::{watch, Mutex as AsyncMutex};
use tokio::task::JoinHandle;

use crate::cdp::CdpError;

use super::chrome::LaunchSpec;
use super::hooks::{LiveAudit, LiveHooks};
use super::install::{
    self, effective_sha256, is_installed, pin_for, BinarySource, DittoExtractor, EngineDiscovery,
    Extractor, FailingFetcher, Fetcher, InstallJob, InstallState, ReqwestFetcher, ResolvedBinary,
};
use super::process::{ChromeProcess, ProcessKey};
use super::proxy::GuardProxy;
use super::session::{LiveSession, OpenParams};
use super::signin::{is_signin_tab, MAX_SIGNIN_SESSIONS};
use super::types::{
    valid_profile_name, ChromeBuild, LiveSettings, Viewport, EPHEMERAL_PROFILE, MAX_PROCESSES,
    PROCESS_IDLE_EXIT_SECS,
};

/// How often the janitor sweeps.
const SWEEP_EVERY: Duration = Duration::from_secs(20);

#[derive(Debug, thiserror::Error)]
pub enum LiveError {
    #[error("no compatible Chromium found and no managed download is available on this host")]
    Unsupported,
    #[error("no Chromium build is installed — enable remote live view first")]
    NotInstalled,
    #[error("{0}")]
    Invalid(String),
    #[error("no live session")]
    NotFound,
    #[error("{0}")]
    Conflict(String),
    #[error("too many live sessions (limit {0})")]
    TooMany(u32),
    #[error("browser engine unavailable: {0}")]
    Engine(String),
    #[error("navigation to {0} blocked (SSRF guard)")]
    Blocked(String),
    #[error("the agent is paused while a person drives this tab")]
    AgentPaused,
    #[error("timed out waiting for {0}")]
    Timeout(String),
}

pub fn cdp_live(e: CdpError) -> LiveError {
    match e {
        CdpError::Timeout(what) => LiveError::Timeout(what),
        CdpError::Blocked(host) => LiveError::Blocked(host),
        other => LiveError::Engine(other.to_string()),
    }
}

/// `BrowserEngineBuildStatus`.
#[derive(Debug, Clone, Serialize)]
pub struct BuildStatus {
    pub build: ChromeBuild,
    pub version: String,
    pub platform: String,
    pub installed: bool,
    pub download_bytes: u64,
    pub label: String,
    pub sha256_pinned: bool,
    pub path: Option<String>,
    pub source: Option<BinarySource>,
}

/// `BrowserLiveStatus`.
#[derive(Debug, Clone, Serialize)]
pub struct LiveStatus {
    pub platform_supported: bool,
    pub download_supported: bool,
    pub install_allowed: bool,
    pub ready: bool,
    pub selected_build: Option<ChromeBuild>,
    pub builds: Vec<BuildStatus>,
    pub settings: LiveSettings,
    pub install: Option<InstallJob>,
    pub processes: usize,
    pub sessions: usize,
}

pub struct LiveRuntime {
    data_dir: PathBuf,
    hooks: Arc<dyn LiveHooks>,
    settings: RwLock<LiveSettings>,
    settings_update: AsyncMutex<()>,
    discovery: EngineDiscovery,
    network_policy: watch::Sender<bool>,
    procs: AsyncMutex<HashMap<ProcessKey, Arc<ChromeProcess>>>,
    sessions: StdMutex<HashMap<String, Arc<LiveSession>>>,
    open_lock: Arc<AsyncMutex<()>>,
    proxy: AsyncMutex<Option<Arc<GuardProxy>>>,
    install: StdMutex<Option<InstallJob>>,
    installing: AtomicBool,
    fetcher: Arc<dyn Fetcher>,
    extractor: Arc<dyn Extractor>,
    janitor: StdMutex<Option<JoinHandle<()>>>,
}

/// A background snapshot may outlive a replacement under the same key.
/// Compare identity and remove under one map lock, before asynchronous cleanup.
fn remove_if_same<T>(
    entries: &mut HashMap<String, Arc<T>>,
    key: &str,
    expected: &Arc<T>,
) -> Option<Arc<T>> {
    if entries
        .get(key)
        .is_some_and(|current| Arc::ptr_eq(current, expected))
    {
        entries.remove(key)
    } else {
        None
    }
}

impl LiveRuntime {
    pub fn new(data_dir: PathBuf, hooks: Arc<dyn LiveHooks>, settings: LiveSettings) -> Arc<Self> {
        let fetcher: Arc<dyn Fetcher> = match ReqwestFetcher::new() {
            Ok(f) => Arc::new(f),
            Err(e) => {
                tracing::error!(
                    error = %e,
                    "browser live: failed to build netguarded download client; engine installs will fail closed"
                );
                Arc::new(FailingFetcher::new(format!(
                    "failed to initialize guarded download client: {e}"
                )))
            }
        };
        Self::with_io(data_dir, hooks, settings, fetcher, Arc::new(DittoExtractor))
    }

    /// Injectable download/extract (tests).
    pub fn with_io(
        data_dir: PathBuf,
        hooks: Arc<dyn LiveHooks>,
        settings: LiveSettings,
        fetcher: Arc<dyn Fetcher>,
        extractor: Arc<dyn Extractor>,
    ) -> Arc<Self> {
        Arc::new(Self {
            data_dir,
            hooks,
            network_policy: watch::channel(settings.allow_local).0,
            settings: RwLock::new(settings),
            settings_update: AsyncMutex::new(()),
            discovery: EngineDiscovery::from_host(),
            procs: AsyncMutex::new(HashMap::new()),
            sessions: StdMutex::new(HashMap::new()),
            open_lock: Arc::new(AsyncMutex::new(())),
            proxy: AsyncMutex::new(None),
            install: StdMutex::new(None),
            installing: AtomicBool::new(false),
            fetcher,
            extractor,
            janitor: StdMutex::new(None),
        })
    }

    pub fn data_dir(&self) -> &std::path::Path {
        &self.data_dir
    }

    pub fn settings(&self) -> LiveSettings {
        self.settings.read().map(|s| s.clone()).unwrap_or_default()
    }

    pub async fn lock_settings_update(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.settings_update.lock().await
    }

    /// Replace the settings (validated by the caller). Running processes keep
    /// the build/headed mode they were launched with.
    pub fn set_settings(&self, s: LiveSettings) {
        if let Ok(mut g) = self.settings.write() {
            self.network_policy.send_if_modified(|allow| {
                let changed = *allow != s.allow_local;
                *allow = s.allow_local;
                changed
            });
            *g = s;
        }
    }

    pub async fn status(&self) -> LiveStatus {
        let platform = self.discovery.platform;
        let settings = self.settings();
        let available = self.discovery.available(&self.data_dir);
        let selected_build = select_binary(&available, settings.build).map(|b| b.build);
        let builds = ChromeBuild::ALL
            .iter()
            .map(|b| {
                let pin = platform.and_then(|platform| pin_for(*b, platform));
                let resolved = available.iter().find(|bin| bin.build == *b);
                BuildStatus {
                    build: *b,
                    version: resolved
                        .and_then(|bin| bin.version.clone())
                        .or_else(|| {
                            pin.filter(|_| resolved.is_none())
                                .map(|p| p.version.to_string())
                        })
                        .unwrap_or_default(),
                    platform: platform.unwrap_or(std::env::consts::OS).to_string(),
                    installed: resolved.is_some(),
                    download_bytes: pin.map_or(0, |p| p.size),
                    label: pin.map_or(b.as_str(), |p| p.label).to_string(),
                    sha256_pinned: pin.and_then(effective_sha256).is_some(),
                    path: resolved.map(|bin| bin.path.display().to_string()),
                    source: resolved.map(|bin| bin.source),
                }
            })
            .collect();
        let processes = self
            .procs
            .lock()
            .await
            .values()
            .filter(|p| !p.is_dead())
            .count();
        LiveStatus {
            platform_supported: platform.is_some() || selected_build.is_some(),
            download_supported: platform.is_some(),
            install_allowed: false,
            ready: selected_build.is_some(),
            selected_build,
            builds,
            settings,
            install: self.install.lock().ok().and_then(|j| j.clone()),
            processes,
            sessions: self.live_session_count(),
        }
    }

    /// Match an Ask request to the caller's live document. If multiple
    /// sessions have the same URL, their authenticated page state may differ.
    pub async fn page_text_for(
        &self,
        workspace_id: &str,
        owner_id: &str,
        url: &str,
    ) -> Option<super::session::PageText> {
        let tabs = self.sessions_in(workspace_id);
        let mut matches = tabs
            .into_iter()
            .filter(|s| s.owner_id == owner_id && s.is_live() && s.info().url == url);
        let session = matches.next()?;
        if matches.next().is_some() {
            return None;
        }
        session
            .page_text()
            .await
            .ok()
            .filter(|page| page.url == url)
    }

    // --------------------------------------------------------------- install

    /// Start the one-time download of `build` (explicit user action only).
    /// Returns the job as it starts — or an `installed` job when there is
    /// nothing to do.
    pub fn start_install(self: &Arc<Self>, build: ChromeBuild) -> Result<InstallJob, LiveError> {
        let platform = self.discovery.platform.ok_or(LiveError::Unsupported)?;
        let pin = *pin_for(build, platform).ok_or(LiveError::Unsupported)?;
        if is_installed(&self.data_dir, &pin) {
            let mut job = InstallJob::new(&pin);
            job.state = InstallState::Installed;
            job.received_bytes = pin.size;
            job.finished_at = Some(job.started_at.clone());
            return Ok(job);
        }
        let sha = effective_sha256(&pin).ok_or_else(|| {
            LiveError::Invalid(format!(
                "the {} download's sha256 is not pinned in this Otto build — refusing to install it",
                build.as_str()
            ))
        })?;
        if self.installing.swap(true, Ordering::SeqCst) {
            return Err(LiveError::Conflict(
                "an engine download is already running".into(),
            ));
        }
        let job = InstallJob::new(&pin);
        if let Ok(mut j) = self.install.lock() {
            *j = Some(job.clone());
        }
        let me = self.clone();
        tokio::spawn(async move {
            let weak = Arc::downgrade(&me);
            let progress = move |j: &InstallJob| {
                if let Some(rt) = weak.upgrade() {
                    if let Ok(mut slot) = rt.install.lock() {
                        *slot = Some(j.clone());
                    }
                    rt.hooks.install_progress(j);
                }
            };
            let result = install::install(
                &me.data_dir,
                &pin,
                &sha,
                me.fetcher.as_ref(),
                me.extractor.clone(),
                &progress,
            )
            .await;
            me.installing.store(false, Ordering::SeqCst);
            match &result {
                Ok(path) => tracing::info!(
                    "browser live: installed {} {} at {}",
                    pin.build.as_str(),
                    pin.version,
                    path.display()
                ),
                Err(e) => tracing::warn!(
                    "browser live: installing {} failed: {e}",
                    pin.build.as_str()
                ),
            }
        });
        Ok(job)
    }

    // -------------------------------------------------------------- sessions

    pub fn session(&self, tab_id: &str) -> Option<Arc<LiveSession>> {
        self.sessions
            .lock()
            .ok()
            .and_then(|s| s.get(tab_id).cloned())
    }

    /// A sign-in's session has no saved tab behind it.
    async fn tab_exists(&self, tab_id: &str) -> bool {
        is_signin_tab(tab_id) || self.hooks.tab_exists(tab_id).await
    }

    /// Live (tabs, sign-ins).
    fn live_counts(&self) -> (usize, usize) {
        self.sessions
            .lock()
            .map(|s| {
                let live = s.values().filter(|x| x.is_live());
                live.fold((0, 0), |(tabs, signins), x| {
                    if is_signin_tab(&x.tab_id) {
                        (tabs, signins + 1)
                    } else {
                        (tabs + 1, signins)
                    }
                })
            })
            .unwrap_or_default()
    }

    /// The workspace's live tabs. A sign-in's page is not one: it is never
    /// listed and never read for an agent.
    pub fn sessions_in(&self, workspace_id: &str) -> Vec<Arc<LiveSession>> {
        self.sessions
            .lock()
            .map(|s| {
                s.values()
                    .filter(|x| x.workspace_id == workspace_id && !is_signin_tab(&x.tab_id))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Live sessions a daemon restart closes (the restart dialog).
    pub fn restart_impact(&self) -> Vec<otto_core::restart::ImpactItem> {
        let labels = ("live browser session", "live browser sessions");
        vec![otto_core::restart::ImpactItem::new(
            false,
            "live_browser",
            labels,
            self.live_session_count(),
            vec![],
        )]
    }

    fn live_session_count(&self) -> usize {
        self.sessions
            .lock()
            .map(|s| s.values().filter(|x| x.is_live()).count())
            .unwrap_or(0)
    }

    /// Open (or re-attach to the owner's existing) session for a tab.
    /// `Ok((session, created))`.
    pub async fn open(
        self: &Arc<Self>,
        p: OpenParams,
    ) -> Result<(Arc<LiveSession>, bool), LiveError> {
        self.open_with_local_window(p, false).await
    }

    /// Open a session nobody had before: one that is there under this tab id is
    /// closed first, in the same turn, so no other open comes between.
    pub async fn open_fresh(
        self: &Arc<Self>,
        p: OpenParams,
    ) -> Result<Arc<LiveSession>, LiveError> {
        self.open_in_turn(p, false, true).await.map(|(s, _)| s)
    }

    pub async fn open_with_local_window(
        self: &Arc<Self>,
        p: OpenParams,
        local_window_allowed: bool,
    ) -> Result<(Arc<LiveSession>, bool), LiveError> {
        self.open_in_turn(p, local_window_allowed, false).await
    }

    async fn open_in_turn(
        self: &Arc<Self>,
        p: OpenParams,
        local_window_allowed: bool,
        fresh: bool,
    ) -> Result<(Arc<LiveSession>, bool), LiveError> {
        let serial = self.open_lock.clone().lock_owned().await;
        let runtime = self.clone();
        // Keep lifecycle ownership through setup even if the HTTP caller
        // disconnects while Chrome is creating a target or a context.
        tokio::spawn(async move {
            runtime
                .open_serial(p, local_window_allowed, fresh, serial)
                .await
        })
        .await
        .map_err(|e| LiveError::Engine(format!("live tab setup ended: {e}")))?
    }

    async fn open_serial(
        self: &Arc<Self>,
        mut p: OpenParams,
        local_window_allowed: bool,
        fresh: bool,
        serial: tokio::sync::OwnedMutexGuard<()>,
    ) -> Result<(Arc<LiveSession>, bool), LiveError> {
        self.ensure_janitor();
        if !valid_profile_name(&p.profile) {
            return Err(LiveError::Invalid(
                "profile must be \"ephemeral\" or match [a-z0-9_-]{1,40}".into(),
            ));
        }
        let signin = is_signin_tab(&p.tab_id);
        if signin && p.profile != EPHEMERAL_PROFILE {
            // A persistent profile keeps its cookies on disk; a sign-in's live
            // in the Keychain only.
            return Err(LiveError::Invalid(
                "a sign-in runs in a throwaway session".into(),
            ));
        }
        if !self.tab_exists(&p.tab_id).await {
            return Err(LiveError::NotFound);
        }
        if let Some(existing) = self.session(&p.tab_id) {
            let live = existing.is_live();
            if live && existing.owner_id != p.owner_id {
                return Err(LiveError::Conflict(
                    "another user owns this tab's live session".into(),
                ));
            }
            if live && !fresh {
                if existing.headed() && !local_window_allowed {
                    return Err(LiveError::Conflict(
                        "this live tab has a window on the Otto host".into(),
                    ));
                }
                drop(serial);
                if let Some(url) = p.url {
                    existing
                        .navigate(super::protocol::NavAction::Goto, Some(url))
                        .await?;
                }
                return Ok((existing, false));
            }
            // Crashed / closed leftovers are replaced.
            self.remove(&p.tab_id);
            existing.close("replaced").await;
            if live {
                let detail = json!({"reason": "replaced"});
                self.audit("browser.live.close", &existing, detail).await;
            }
        }

        let settings = self.settings();
        let (tabs, signins) = self.live_counts();
        if !signin && tabs >= settings.max_sessions as usize {
            return Err(LiveError::TooMany(settings.max_sessions));
        }
        if signin && signins >= MAX_SIGNIN_SESSIONS {
            return Err(LiveError::TooMany(MAX_SIGNIN_SESSIONS as u32));
        }
        let available = self.discovery.available(&self.data_dir);
        let binary = match select_binary(&available, settings.build) {
            Some(b) => b.clone(),
            None if self.discovery.configured.is_some() => {
                return Err(LiveError::Engine(
                    "OTTO_CHROME_BIN is not executable".into(),
                ));
            }
            None if self.discovery.platform.is_none() => return Err(LiveError::Unsupported),
            None => return Err(LiveError::NotInstalled),
        };
        let headed = local_window_allowed && settings.headed && binary.build.supports_headed();
        let mut key = ProcessKey::for_profile(&p.workspace_id, &p.owner_id, &p.profile);
        if headed && key.is_ephemeral() {
            key = ProcessKey::EphemeralHeaded;
        }
        let proc = self.process_for(key, binary, headed, &settings).await?;
        // Re-arm after every insert: the janitor exits once nothing is left
        // to sweep, and may have done so between the call above and here.
        self.ensure_janitor();
        let initial_url = p.url.take();
        let session =
            LiveSession::create(proc, p, self.data_dir.clone(), self.hooks.clone()).await?;
        if !self.tab_exists(&session.tab_id).await {
            session.close("closed").await;
            return Err(LiveError::NotFound);
        }
        if settings.guard_spa_mutations {
            session.set_guard_spa_mutations(true);
        }
        if let Ok(mut s) = self.sessions.lock() {
            s.insert(session.tab_id.clone(), session.clone());
        }
        if let Some(url) = initial_url {
            drop(session.start_initial_navigation(url));
        }
        drop(serial);
        self.ensure_janitor();
        self.audit(
            "browser.live.open",
            &session,
            json!({"build": session.info().build.as_str(), "headed": session.info().headed}),
        )
        .await;
        Ok((session, true))
    }

    fn remove(&self, tab_id: &str) -> Option<Arc<LiveSession>> {
        self.sessions.lock().ok().and_then(|mut s| s.remove(tab_id))
    }

    /// Close a tab's session (no-op when none).
    pub async fn close(&self, tab_id: &str, reason: &'static str) -> bool {
        let _opening = self.open_lock.lock().await;
        let Some(s) = self.remove(tab_id) else {
            return false;
        };
        s.close(reason).await;
        self.audit("browser.live.close", &s, json!({"reason": reason}))
            .await;
        true
    }

    /// Close this very session: one that took its tab id later stays open.
    pub async fn close_session(&self, session: &Arc<LiveSession>, reason: &'static str) {
        self.close_snapshot(&session.tab_id, session, reason).await;
    }

    async fn close_snapshot(
        &self,
        tab_id: &str,
        expected: &Arc<LiveSession>,
        reason: &'static str,
    ) {
        let removed = self
            .sessions
            .lock()
            .ok()
            .and_then(|mut sessions| remove_if_same(&mut sessions, tab_id, expected));
        if let Some(session) = removed {
            session.close(reason).await;
            self.audit("browser.live.close", &session, json!({"reason":reason}))
                .await;
        }
    }

    async fn audit(&self, action: &'static str, s: &LiveSession, mut detail: serde_json::Value) {
        detail["workspace_id"] = json!(s.workspace_id);
        detail["profile"] = json!(s.profile);
        self.hooks
            .audit(LiveAudit {
                action,
                user_id: Some(s.owner_id.clone()),
                target: s.tab_id.clone(),
                detail,
            })
            .await;
    }

    async fn proxy(&self) -> Result<Arc<GuardProxy>, LiveError> {
        let mut g = self.proxy.lock().await;
        if let Some(p) = g.as_ref() {
            return Ok(p.clone());
        }
        let p = Arc::new(
            GuardProxy::with_policy(self.network_policy.subscribe())
                .await
                .map_err(|e| LiveError::Engine(format!("start the guard proxy: {e}")))?,
        );
        *g = Some(p.clone());
        Ok(p)
    }

    async fn process_for(
        &self,
        key: ProcessKey,
        binary: ResolvedBinary,
        headed: bool,
        settings: &LiveSettings,
    ) -> Result<Arc<ChromeProcess>, LiveError> {
        let mut procs = self.procs.lock().await;
        if let Some(p) = procs.get(&key) {
            if !p.is_dead() {
                if p.headed && !headed {
                    return Err(LiveError::Conflict(
                        "this profile is running in a window on the Otto host".into(),
                    ));
                }
                return Ok(p.clone());
            }
            procs.remove(&key);
        }
        let evicted = if procs.len() >= MAX_PROCESSES {
            let idle = procs
                .iter()
                .find(|(_, p)| p.session_count() == 0 || p.is_dead())
                .map(|(k, _)| k.clone());
            match idle.and_then(|k| procs.remove(&k)) {
                Some(p) => Some(p),
                None => {
                    return Err(LiveError::Conflict(format!(
                        "at most {MAX_PROCESSES} browser profiles can run at once — close a live tab first"
                    )))
                }
            }
        } else {
            None
        };
        // open_lock owns process admission across launch and eviction.
        // Status reads the registry without waiting for the Chrome handshake.
        drop(procs);
        if let Some(p) = evicted {
            p.shutdown().await;
        }
        let proxy = self.proxy().await?;
        let spec = LaunchSpec {
            binary: binary.path,
            build: binary.build,
            headed,
            user_data_dir: key.user_data_dir(&self.data_dir),
            viewport: Viewport::default(),
            extra_args: proxy.chrome_args(),
            log_path: self
                .data_dir
                .join("browser")
                .join("logs")
                .join(key.log_name()),
        };
        let downloads = key.downloads_dir(&self.data_dir);
        let proc = ChromeProcess::start(
            key.clone(),
            spec,
            settings.downloads,
            downloads,
            self.network_policy.subscribe(),
        )
        .await?;
        self.procs.lock().await.insert(key, proc.clone());
        Ok(proc)
    }

    // ---------------------------------------------------------------- janitor

    fn ensure_janitor(self: &Arc<Self>) {
        let Ok(mut j) = self.janitor.lock() else {
            return;
        };
        if j.is_some() {
            return;
        }
        let weak: Weak<Self> = Arc::downgrade(self);
        *j = Some(tokio::spawn(async move {
            loop {
                tokio::time::sleep(SWEEP_EVERY).await;
                let Some(rt) = weak.upgrade() else { return };
                rt.sweep().await;
                // Nothing left to sweep: stop waking every SWEEP_EVERY (perf
                // F10). Checked under the janitor lock, and `open` re-arms
                // after each insert, so a new session never goes unswept.
                let Ok(mut j) = rt.janitor.lock() else {
                    continue;
                };
                let no_sessions = rt.sessions.lock().map(|s| s.is_empty()).unwrap_or(false);
                let no_procs = rt.procs.try_lock().map(|p| p.is_empty()).unwrap_or(false);
                if no_sessions && no_procs {
                    *j = None;
                    return;
                }
            }
        }));
    }

    /// Close idle sessions, drop crashed/closed ones nobody watches, and stop
    /// processes that have been empty for [`PROCESS_IDLE_EXIT_SECS`].
    pub async fn sweep(&self) {
        let now = Instant::now();
        let idle_limit = Duration::from_secs(self.settings().idle_timeout_secs);
        let snapshot: Vec<(String, Arc<LiveSession>)> = self
            .sessions
            .lock()
            .map(|s| s.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default();
        self.sweep_sessions(snapshot, now, idle_limit).await;
        // An open owns a process before its target has registered. Do not reap
        // that apparently empty process, or relaunch the same profile before
        // shutdown finishes. Keep the same open_lock -> procs order as open().
        let _opening = self.open_lock.lock().await;
        let stale: Vec<Arc<ChromeProcess>> = {
            let mut procs = self.procs.lock().await;
            let keys: Vec<ProcessKey> = procs
                .iter()
                .filter(|(_, p)| {
                    p.is_dead()
                        || (p.session_count() == 0
                            && p.empty_for(now)
                                .is_some_and(|d| d >= Duration::from_secs(PROCESS_IDLE_EXIT_SECS)))
                })
                .map(|(k, _)| k.clone())
                .collect();
            keys.iter().filter_map(|k| procs.remove(k)).collect()
        };
        for p in stale {
            p.shutdown().await;
        }
    }

    async fn sweep_sessions(
        &self,
        snapshot: Vec<(String, Arc<LiveSession>)>,
        now: Instant,
        idle_limit: Duration,
    ) {
        for (tab, s) in snapshot {
            if !s.is_live() {
                if s.viewer_count() == 0 {
                    self.close_snapshot(&tab, &s, "closed").await;
                }
                continue;
            }
            if s.idle_for(now).is_some_and(|d| d >= idle_limit) {
                tracing::info!("browser live: closing idle session for tab {tab}");
                self.close_snapshot(&tab, &s, "idle").await;
            }
        }
    }

    /// Daemon shutdown: close every session, stop every process.
    pub async fn shutdown(&self) {
        let tabs: Vec<String> = self
            .sessions
            .lock()
            .map(|s| s.keys().cloned().collect())
            .unwrap_or_default();
        for t in tabs {
            self.close(&t, "closed").await;
        }
        let procs: Vec<Arc<ChromeProcess>> =
            self.procs.lock().await.drain().map(|(_, p)| p).collect();
        for p in procs {
            p.shutdown().await;
        }
        if let Ok(mut j) = self.janitor.lock() {
            if let Some(h) = j.take() {
                h.abort();
            }
        }
    }
}

fn select_binary(available: &[ResolvedBinary], preferred: ChromeBuild) -> Option<&ResolvedBinary> {
    available
        .iter()
        .find(|b| b.build == preferred)
        .or_else(|| available.first())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::hooks::NoopHooks;
    use install::current_platform;

    #[test]
    fn stale_cleanup_cannot_remove_a_reopened_session() {
        // The janitor holds the old Arc while open replaces the same tab key.
        let old = Arc::new("crashed session");
        let replacement = Arc::new("new live session");
        let mut sessions = HashMap::from([("tab".to_string(), old.clone())]);
        let snapshot = sessions["tab"].clone();
        sessions.insert("tab".into(), replacement.clone());
        assert!(remove_if_same(&mut sessions, "tab", &snapshot).is_none());
        assert!(Arc::ptr_eq(&sessions["tab"], &replacement));
        // A current candidate is removed once; an already removed one is a no-op.
        assert!(Arc::ptr_eq(
            &remove_if_same(&mut sessions, "tab", &replacement).unwrap(),
            &replacement
        ));
        assert!(remove_if_same(&mut sessions, "tab", &replacement).is_none());
    }

    #[tokio::test]
    async fn process_reaping_waits_for_open_to_finish() {
        use super::super::conn::CdpConn;
        use super::super::guard::VerdictCache;
        let data = tempfile::tempdir().unwrap();
        let rt = rt(data.path());
        let (ours, _browser) = tokio::io::duplex(4096);
        let (read, write) = tokio::io::split(ours);
        let (conn, _events) = CdpConn::start(read, write);
        let proc =
            super::super::process::burst_tests::process_fixture(conn, VerdictCache::default());
        proc.conn.shutdown();
        rt.procs.lock().await.insert(ProcessKey::Ephemeral, proc);
        let opening = rt.open_lock.lock().await;
        let sweep = rt.sweep();
        tokio::pin!(sweep);
        // Poll cleanup once while an open owns lifecycle admission. No sleeps.
        tokio::select! {
            biased;
            _ = &mut sweep => panic!("reaping ran during an in-flight open"),
            _ = std::future::ready(()) => {}
        }
        assert_eq!(rt.procs.lock().await.len(), 1);
        drop(opening);
        sweep.await;
        assert!(rt.procs.lock().await.is_empty());
    }

    #[tokio::test]
    async fn stale_janitor_snapshot_preserves_replacement_target() {
        use super::super::conn::CdpConn;
        use super::super::guard::VerdictCache;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        for crashed in [false, true] {
            let (ours, mut browser) = tokio::io::duplex(65536);
            let (read, write) = tokio::io::split(ours);
            let (conn, _events) = CdpConn::start(read, write);
            let proc =
                super::super::process::burst_tests::process_fixture(conn, VerdictCache::default());
            let closed = Arc::new(StdMutex::new(Vec::new()));
            let log = closed.clone();
            let responder = tokio::spawn(async move {
                let mut target = 0;
                loop {
                    let mut bytes = Vec::new();
                    loop {
                        let Ok(byte) = browser.read_u8().await else {
                            return;
                        };
                        if byte == 0 {
                            break;
                        }
                        bytes.push(byte);
                    }
                    let command: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                    let result = match command["method"].as_str().unwrap() {
                        "Target.createBrowserContext" => {
                            json!({"browserContextId":format!("ctx-{target}")})
                        }
                        "Target.createTarget" => {
                            target += 1;
                            json!({"targetId":format!("target-{target}")})
                        }
                        "Target.attachToTarget" => json!({"sessionId":format!("session-{target}")}),
                        "Target.closeTarget" => {
                            log.lock()
                                .unwrap()
                                .push(command["params"]["targetId"].clone());
                            json!({"success":true})
                        }
                        _ => json!({}),
                    };
                    let mut response =
                        serde_json::to_vec(&json!({"id":command["id"],"result":result})).unwrap();
                    response.push(0);
                    if browser.write_all(&response).await.is_err() {
                        return;
                    }
                }
            });
            let data = tempfile::tempdir().unwrap();
            let rt = rt(data.path());
            let old = LiveSession::create(
                proc.clone(),
                params("ephemeral"),
                data.path().into(),
                Arc::new(NoopHooks),
            )
            .await
            .unwrap();
            if crashed {
                old.on_target_gone(true);
            }
            let snapshot = vec![("tab1".to_string(), old.clone())];
            // Complete the same replacement publication as open(), after snapshot.
            let new = LiveSession::create(
                proc.clone(),
                params("ephemeral"),
                data.path().into(),
                Arc::new(NoopHooks),
            )
            .await
            .unwrap();
            rt.sessions
                .lock()
                .unwrap()
                .insert("tab1".into(), new.clone());
            rt.sweep_sessions(snapshot, Instant::now(), Duration::ZERO)
                .await;
            assert!(new.is_live());
            assert!(Arc::ptr_eq(&rt.session("tab1").unwrap(), &new));
            assert!(
                closed.lock().unwrap().is_empty(),
                "replacement target was closed"
            );
            rt.close("tab1", "closed").await;
            assert!(!new.is_live());
            assert_eq!(*closed.lock().unwrap(), vec![json!("target-2")]);
            old.close("closed").await;
            proc.conn.shutdown();
            responder.abort();
        }
    }

    fn rt(dir: &std::path::Path) -> Arc<LiveRuntime> {
        let mut runtime = LiveRuntime::new(
            dir.to_path_buf(),
            Arc::new(NoopHooks),
            LiveSettings::default(),
        );
        let discovery = &mut Arc::get_mut(&mut runtime).unwrap().discovery;
        discovery.configured = None;
        discovery.system.clear();
        runtime
    }

    fn params(profile: &str) -> OpenParams {
        OpenParams {
            tab_id: "tab1".into(),
            workspace_id: "w1".into(),
            owner_id: "u1".into(),
            profile: profile.into(),
            viewport: Viewport::default(),
            url: None,
        }
    }

    /// A persistent profile writes its cookies to disk: a sign-in never gets one.
    #[tokio::test]
    async fn a_signin_never_runs_in_a_persistent_profile() {
        let dir = tempfile::tempdir().unwrap();
        let mut p = params("work");
        p.tab_id = crate::live::signin_tab_id("01A");
        assert!(matches!(
            rt(dir.path()).open(p).await,
            Err(LiveError::Invalid(_))
        ));
    }

    /// The managed lighter engine, played by a script that says yes to all.
    /// `false`: this platform has none.
    fn install_fake_engine(dir: &std::path::Path) -> bool {
        use std::os::unix::fs::PermissionsExt;

        let Some(platform) = install::current_platform() else {
            return false;
        };
        let pin = pin_for(ChromeBuild::ChromeHeadlessShell, platform).unwrap();
        let exe = install::managed_exe(dir, pin);
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        let script = r#"#!/usr/bin/python3
import json, os, sys
assert '--headless=new' not in sys.argv
request = b''
while chunk := os.read(3, 4096):
    request += chunk
    while b'\x00' in request:
        msg, request = request.split(b'\x00', 1)
        call = json.loads(msg)
        result = {
            'Browser.getVersion': {'product': 'HeadlessChrome/149.0.0.0'},
            'Target.createBrowserContext': {'browserContextId': 'context'},
            'Target.createTarget': {'targetId': 'target'},
            'Target.attachToTarget': {'sessionId': 'session'},
            'Page.getFrameTree': {'frameTree': {'frame': {'id': 'target'}}},
        }.get(call['method'], {})
        if 'id' in call:
            os.write(4, json.dumps({'id': call['id'], 'result': result}).encode() + b'\x00')
"#;
        std::fs::write(&exe, script).unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(
            install::build_dir(dir, pin).join(install::INSTALLED_MARKER),
            pin.sha256,
        )
        .unwrap();
        true
    }

    /// A sign-in page is nobody else's: the one of a run that ended late is
    /// closed, not taken over.
    #[tokio::test]
    async fn a_fresh_open_never_joins_a_session_that_is_there() {
        let tmp = tempfile::tempdir().unwrap();
        if !install_fake_engine(tmp.path()) {
            return;
        }
        let rt = rt(tmp.path());
        let (late, _) = rt.open(params("ephemeral")).await.unwrap();
        let (joined, created) = rt.open(params("ephemeral")).await.unwrap();
        assert!(!created && Arc::ptr_eq(&joined, &late), "a tab is joined");
        let own = rt.open_fresh(params("ephemeral")).await.unwrap();
        assert!(!Arc::ptr_eq(&own, &late));
        assert!(!late.is_live() && own.is_live());
        // The late run closes what it opened, and only that.
        rt.close_session(&late, "closed").await;
        assert!(own.is_live());
        assert!(Arc::ptr_eq(&rt.session("tab1").unwrap(), &own));
        rt.shutdown().await;
    }

    #[tokio::test]
    async fn opens_with_only_the_managed_lighter_engine_installed() {
        let tmp = tempfile::tempdir().unwrap();
        if !install_fake_engine(tmp.path()) {
            return;
        }
        let rt = rt(tmp.path());
        let status = rt.status().await;
        assert_eq!(
            status.selected_build,
            Some(ChromeBuild::ChromeHeadlessShell)
        );
        let (session, created) = rt.open(params("ephemeral")).await.unwrap();
        assert!(created);
        assert_eq!(session.info().build, ChromeBuild::ChromeHeadlessShell);
        rt.shutdown().await;
    }

    #[tokio::test]
    async fn unpinned_hosts_resolve_both_system_and_configured_chromium() {
        let tmp = tempfile::tempdir().unwrap();
        let mut rt = rt(tmp.path());
        let discovery = &mut Arc::get_mut(&mut rt).unwrap().discovery;
        discovery.platform = None;
        discovery.system = vec![PathBuf::from("/usr/bin/true")];
        let status = rt.status().await;
        assert!(status.platform_supported && status.ready && !status.download_supported);
        assert_eq!(status.selected_build, Some(ChromeBuild::Chrome));
        assert_eq!(status.builds[0].source, Some(BinarySource::System));
        Arc::get_mut(&mut rt).unwrap().discovery.configured = Some(PathBuf::from("/usr/bin/true"));
        let status = rt.status().await;
        assert_eq!(status.builds[0].source, Some(BinarySource::Env));
    }

    #[tokio::test]
    #[ignore = "requires OTTO_TEST_CHROME_BIN with a full Chromium-family browser"]
    async fn system_chromium_streams_a_local_development_page_and_reaps_on_close() {
        use super::super::protocol::ClientMsg;
        use super::super::session::ViewerOut;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let tmp = tempfile::tempdir().unwrap();
        let mut rt = rt(tmp.path());
        let discovery = &mut Arc::get_mut(&mut rt).unwrap().discovery;
        discovery.platform = None;
        discovery.system = vec![PathBuf::from(
            std::env::var_os("OTTO_TEST_CHROME_BIN").unwrap(),
        )];

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let url = format!(
            "http://localhost:{}/",
            listener.local_addr().unwrap().port()
        );
        let web = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut request = [0; 4096];
                    if stream.read(&mut request).await.unwrap_or(0) == 0 {
                        return;
                    }
                    let body = "<!doctype html><html><head><title>Dev fixture</title></head><body><h1>Visible page text</h1></body></html>";
                    let response = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    let _ = stream.write_all(response.as_bytes()).await;
                });
            }
        });
        let (session, _) = rt
            .open(OpenParams {
                url: Some(url.clone()),
                ..params("ephemeral")
            })
            .await
            .unwrap();
        let mut viewer = session.attach("u1", true).unwrap();
        let first_frame = tokio::time::timeout(Duration::from_secs(15), async {
            let mut loaded = false;
            let mut framed = false;
            while let Some(output) = viewer.recv().await {
                match output {
                    ViewerOut::Frame(frame) => {
                        let end = 5 + u32::from_be_bytes(frame[1..5].try_into().unwrap()) as usize;
                        let head: serde_json::Value =
                            serde_json::from_slice(&frame[5..end]).unwrap();
                        assert_eq!(&frame[end..end + 2], &[0xff, 0xd8]);
                        viewer
                            .handle(ClientMsg::Ack {
                                seq: head["seq"].as_u64().unwrap(),
                            })
                            .await;
                        framed = true;
                    }
                    ViewerOut::Text(text) => {
                        let msg: serde_json::Value = serde_json::from_str(&text).unwrap();
                        loaded |=
                            msg["session"]["url"] == url && msg["session"]["loading"] == false;
                    }
                }
                if framed && loaded {
                    return;
                }
            }
            panic!("viewer ended before the development page loaded");
        })
        .await;
        if let Err(error) = first_frame {
            let info = session.info();
            let log = std::fs::read_to_string(tmp.path().join("browser/logs/chrome-ephemeral.log"))
                .unwrap_or_default();
            rt.shutdown().await;
            panic!("waiting for a live development page: {error}; {info:?}\n{log}");
        }
        let page = rt.page_text_for("w1", "u1", &url).await.unwrap();
        assert_eq!(page.title, "Dev fixture", "body: {}", page.text);
        assert_eq!(page.text, "Visible page text");
        viewer
            .handle(ClientMsg::Visibility { visible: false })
            .await;
        assert!(session.idle_for(Instant::now()).is_some());
        drop(viewer);
        assert!(rt.close("tab1", "closed").await);
        assert!(rt.session("tab1").is_none());
        rt.shutdown().await;
        assert_eq!(rt.status().await.processes, 0);
        web.abort();
    }

    #[tokio::test]
    async fn status_reports_both_builds_uninstalled_on_a_fresh_data_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let st = rt(tmp.path()).status().await;
        assert_eq!(st.builds.len(), 2);
        assert!(st.builds.iter().all(|b| !b.installed));
        assert_eq!(st.sessions, 0);
        assert_eq!(st.processes, 0);
        assert_eq!(st.settings, LiveSettings::default());
    }

    #[tokio::test]
    async fn opening_without_an_engine_is_refused_before_any_launch() {
        let tmp = tempfile::tempdir().unwrap();
        let r = rt(tmp.path()).open(params("ephemeral")).await;
        assert!(matches!(
            r,
            Err(LiveError::NotInstalled) | Err(LiveError::Unsupported)
        ));
    }

    #[tokio::test]
    async fn bad_profile_names_are_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let r = rt(tmp.path()).open(params("../escape")).await;
        assert!(matches!(r, Err(LiveError::Invalid(_))));
    }

    #[tokio::test]
    async fn install_is_refused_when_the_checksum_is_not_pinned() {
        if current_platform().is_none() {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let runtime = rt(tmp.path());
        for b in ChromeBuild::ALL {
            let pin = pin_for(b, current_platform().unwrap()).unwrap();
            if effective_sha256(pin).is_none() {
                assert!(matches!(
                    runtime.start_install(b),
                    Err(LiveError::Invalid(_))
                ));
            }
        }
    }

    #[test]
    fn cdp_errors_map_to_live_errors() {
        assert!(matches!(
            cdp_live(CdpError::Timeout("x".into())),
            LiveError::Timeout(_)
        ));
        assert!(matches!(cdp_live(CdpError::Closed), LiveError::Engine(_)));
        assert!(matches!(
            cdp_live(CdpError::Blocked("h".into())),
            LiveError::Blocked(_)
        ));
    }
}
