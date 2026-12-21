//! Lazy browser service, shared reader cache, and rendered-page responses.
//!
//! Callers must check each user-provided URL with `otto_netguard::check_url`
//! before starting navigation, querying a selector or submitting a login form.

use chrono::Utc;
use serde::{Deserialize, Serialize};

/// Holds the config needed to start the real [`crate::BrowserService`]
/// and defers actually doing so until the first `/browser/page` (or reader-mode
/// navigation) request — starting the Lightpanda sidecar eagerly at boot would
/// make daemon startup depend on locating/spawning an external process for a
/// feature most sessions never touch. Cheap to construct; held as
/// `Arc<BrowserEngineHandle>` by the daemon.
pub struct BrowserEngineHandle {
    configured_bin: Option<String>,
    data_dir: std::path::PathBuf,
    /// The started engine — `None` until first use, and again after an idle
    /// Lightpanda sidecar is stopped (perf N6).
    engine: std::sync::Arc<EngineSlot>,
    /// Rendered pages outlive an idle stop: each (re)started service shares it.
    pages: crate::SharedPageCache,
    /// Immutable annotation provenance store (OT-23.01), persisted per workspace.
    provenance: crate::ProvenanceStore,
    /// Explicitly supplied services are never idle-stopped.
    pinned: bool,
    /// The remote live runtime (daemon Chromium) — created on first use by
    /// `routes::browser_live::runtime`, never at boot.
    live: tokio::sync::OnceCell<std::sync::Arc<crate::live::LiveRuntime>>,
}

impl BrowserEngineHandle {
    pub fn new(configured_bin: Option<String>, data_dir: std::path::PathBuf) -> Self {
        let provenance = crate::ProvenanceStore::new(&data_dir);
        Self {
            configured_bin,
            data_dir,
            engine: std::sync::Arc::new(EngineSlot::default()),
            pages: crate::SharedPageCache::default(),
            provenance,
            pinned: false,
            live: tokio::sync::OnceCell::new(),
        }
    }

    pub fn provenance(&self) -> &crate::ProvenanceStore {
        &self.provenance
    }

    /// Look up cached provenance for a URL inside `(workspace_id, user_id)` without fetching.
    pub fn cached_page_with_provenance(
        &self,
        workspace_id: &str,
        user_id: &str,
        url: &str,
    ) -> Option<(std::sync::Arc<crate::Page>, crate::SourceProvenance)> {
        let scope = crate::cache_scope_for(workspace_id, user_id);
        self.pages.get_with_provenance(&scope, url)
    }

    /// Drop cached page snapshots belonging to `(workspace_id, user_id)` (OT-23.02).
    pub fn invalidate_identity(&self, workspace_id: &str, user_id: &str) {
        self.pages.invalidate_identity(workspace_id, user_id);
    }

    /// The live runtime, created on first call from `init`'s settings + hooks.
    pub async fn live<F, Fut>(&self, init: F) -> std::sync::Arc<crate::live::LiveRuntime>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<
            Output = (
                crate::live::LiveSettings,
                std::sync::Arc<dyn crate::live::LiveHooks>,
            ),
        >,
    {
        self.live
            .get_or_init(|| async {
                let (settings, hooks) = init().await;
                crate::live::LiveRuntime::new(self.data_dir.clone(), hooks, settings)
            })
            .await
            .clone()
    }

    /// The live runtime only if something already started it (no session can
    /// exist otherwise).
    pub fn live_if_started(&self) -> Option<std::sync::Arc<crate::live::LiveRuntime>> {
        self.live.get().cloned()
    }

    /// Daemon shutdown: close every live session and stop every Chromium.
    pub async fn shutdown_live(&self) {
        if let Some(rt) = self.live.get() {
            rt.shutdown().await;
        }
    }

    /// The engine, started (Lightpanda sidecar autodetect) on first use or
    /// after an idle stop. The lease counts the call as in flight, so an idle
    /// stop never kills a sidecar mid-render.
    async fn service(&self) -> EngineLease {
        let mut slot = self.engine.svc.lock().await;
        let svc = match slot.as_ref() {
            Some(svc) => svc.clone(),
            None => {
                let svc = std::sync::Arc::new(
                    crate::BrowserService::autodetect(
                        self.configured_bin.as_deref(),
                        self.data_dir.clone(),
                    )
                    .await
                    .with_page_cache(&self.pages),
                );
                *slot = Some(svc.clone());
                if svc.has_sidecar() && !self.pinned {
                    EngineSlot::arm_idle_stop(&self.engine);
                }
                svc
            }
        };
        EngineLease::new(svc, self.engine.clone())
    }

    /// The rendered page, from the service's short-lived per-workspace cache
    /// when a render of `url` is under a minute old (or in flight) — `fresh`
    /// forces a new render (the reader's reload button). Caller must
    /// netguard-check `url` first — see module docs.
    pub async fn page(
        &self,
        scope: &str,
        url: &str,
        fresh: bool,
    ) -> Result<std::sync::Arc<crate::Page>, crate::EngineError> {
        if let Some(page) = (!fresh).then(|| self.pages.get(scope, url)).flatten() {
            return Ok(page);
        }
        self.service().await.page_shared(scope, url, fresh).await
    }

    /// Identity-scoped page fetch partitioned by `(workspace_id, user_id)` and
    /// returning immutable retrieval provenance (OT-23.01 / OT-23.02).
    pub async fn page_for_identity(
        &self,
        workspace_id: &str,
        user_id: &str,
        url: &str,
        fresh: bool,
    ) -> Result<(std::sync::Arc<crate::Page>, crate::SourceProvenance), crate::EngineError> {
        let (page, prov, _) = self
            .page_for_identity_detailed(workspace_id, user_id, url, fresh, false)
            .await?;
        Ok((page, prov))
    }

    /// Detailed identity-scoped page fetch returning
    /// `(page, provenance, from_cache, meta)` (OT-23.02 / OT-23.05 / OT-23.11 /
    /// OT-23.12 / OT-23.13 / OT-23.17). When `preserve_cache` is true, performs
    /// a one-off refresh without replacing the cached research snapshot.
    pub async fn page_for_identity_with_meta(
        &self,
        workspace_id: &str,
        user_id: &str,
        url: &str,
        fresh: bool,
        preserve_cache: bool,
    ) -> Result<
        (
            std::sync::Arc<crate::Page>,
            crate::SourceProvenance,
            bool,
            crate::PageRenderMeta,
        ),
        crate::EngineError,
    > {
        let scope = crate::cache_scope_for(workspace_id, user_id);
        if !fresh && !preserve_cache {
            if let Some((page, prov, meta)) = self.pages.get_with_provenance_and_meta(&scope, url) {
                return Ok((page, prov, true, meta));
            }
        }
        self.service()
            .await
            .page_for_identity_with_meta(workspace_id, user_id, url, fresh, preserve_cache)
            .await
    }

    /// Detailed identity-scoped page fetch returning `(page, provenance, from_cache)`
    /// (OT-23.12 / OT-23.13). When `preserve_cache` is true, performs a one-off
    /// refresh without replacing the cached research snapshot.
    pub async fn page_for_identity_detailed(
        &self,
        workspace_id: &str,
        user_id: &str,
        url: &str,
        fresh: bool,
        preserve_cache: bool,
    ) -> Result<(std::sync::Arc<crate::Page>, crate::SourceProvenance, bool), crate::EngineError>
    {
        let (page, prov, from_cache, _) = self
            .page_for_identity_with_meta(workspace_id, user_id, url, fresh, preserve_cache)
            .await?;
        Ok((page, prov, from_cache))
    }

    /// Identity-scoped selector query returning BOTH the resolved post-redirect
    /// document URL and matching nodes (OT-23.06).
    pub async fn query_for_identity_with_url(
        &self,
        workspace_id: &str,
        user_id: &str,
        url: &str,
        selector: &str,
        fresh: bool,
    ) -> Result<(String, Vec<crate::MatchedNode>), crate::EngineError> {
        self.service()
            .await
            .query_for_identity_with_url(workspace_id, user_id, url, selector, fresh)
            .await
    }

    /// Identity-scoped selector query partitioned by `(workspace_id, user_id)`.
    pub async fn query_for_identity(
        &self,
        workspace_id: &str,
        user_id: &str,
        url: &str,
        selector: &str,
        fresh: bool,
    ) -> Result<Vec<crate::MatchedNode>, crate::EngineError> {
        self.service()
            .await
            .query_for_identity(workspace_id, user_id, url, selector, fresh)
            .await
    }

    /// A selector query against the (cached) rendered page — see
    /// [`Self::page`]. Caller must netguard-check `url` first.
    pub async fn query(
        &self,
        scope: &str,
        url: &str,
        selector: &str,
        fresh: bool,
    ) -> Result<Vec<crate::MatchedNode>, crate::EngineError> {
        self.service()
            .await
            .query_shared(scope, url, selector, fresh)
            .await
    }

    /// Pin an explicitly supplied service without auto-detection or idle shutdown.
    /// This constructor keeps provenance in memory and has no configured data
    /// directory. The daemon uses [`Self::new`] for its persistent browser.
    /// Route tests use a scripted service to avoid a real sidecar or network.
    pub fn with_service(service: crate::BrowserService) -> Self {
        let engine = EngineSlot::default();
        *engine.svc.try_lock().expect("fresh slot") = Some(std::sync::Arc::new(service));
        Self {
            configured_bin: None,
            data_dir: std::path::PathBuf::new(),
            engine: std::sync::Arc::new(engine),
            pages: crate::SharedPageCache::default(),
            provenance: crate::ProvenanceStore::in_memory(),
            pinned: true,
            live: tokio::sync::OnceCell::new(),
        }
    }

    /// Fill and submit a login form at `url`, returning the logged-in
    /// heuristic and which engine ran it. Caller must netguard-check `url`
    /// first — see module docs. Never logs or echoes `username`/`password`.
    pub async fn login(
        &self,
        url: &str,
        username: &str,
        password: &str,
    ) -> Result<(bool, &'static str), crate::EngineError> {
        let svc = self.service().await;
        let logged_in = svc.login(url, username, password).await?;
        Ok((logged_in, svc.engine_name()))
    }
}

/// A Lightpanda sidecar idle this long is stopped (perf N6); the next reader
/// fetch starts a new one (rendered pages are kept — see `pages`).
const ENGINE_IDLE_STOP: std::time::Duration = std::time::Duration::from_secs(15 * 60);
/// How often the idle check runs — only while a sidecar is alive.
const ENGINE_IDLE_CHECK: std::time::Duration = std::time::Duration::from_secs(60);

/// The started browser engine plus its use tracking.
struct EngineSlot {
    svc: tokio::sync::Mutex<Option<std::sync::Arc<crate::BrowserService>>>,
    last_used: std::sync::Mutex<std::time::Instant>,
    in_flight: std::sync::atomic::AtomicUsize,
    /// An idle-check task is running (at most one, and only while a sidecar
    /// exists — no timer runs for a daemon that never used the reader).
    checking: std::sync::atomic::AtomicBool,
}

impl Default for EngineSlot {
    fn default() -> Self {
        Self {
            svc: tokio::sync::Mutex::new(None),
            last_used: std::sync::Mutex::new(std::time::Instant::now()),
            in_flight: std::sync::atomic::AtomicUsize::new(0),
            checking: std::sync::atomic::AtomicBool::new(false),
        }
    }
}

/// Whether an engine last used at `last_used` with `in_flight` calls running
/// should be stopped at `now`.
fn engine_idle_expired(
    last_used: std::time::Instant,
    now: std::time::Instant,
    in_flight: usize,
    idle: std::time::Duration,
) -> bool {
    in_flight == 0 && now.saturating_duration_since(last_used) >= idle
}

impl EngineSlot {
    fn touch(&self) {
        *self.last_used.lock().unwrap_or_else(|p| p.into_inner()) = std::time::Instant::now();
    }

    /// Drop the engine (stopping its sidecar) if it has been idle for `idle`
    /// at `now` with nothing in flight. Returns whether the slot is now empty.
    async fn stop_if_idle(&self, now: std::time::Instant, idle: std::time::Duration) -> bool {
        use std::sync::atomic::Ordering;
        let mut slot = self.svc.lock().await;
        let last = *self.last_used.lock().unwrap_or_else(|p| p.into_inner());
        let stop = slot.is_none()
            || engine_idle_expired(last, now, self.in_flight.load(Ordering::SeqCst), idle);
        if stop {
            if slot.take().is_some() {
                tracing::info!("browser: stopping the idle lightpanda sidecar");
            }
            // Disarm while still holding the slot: a start racing this stop
            // takes the lock after us and re-arms a fresh check.
            self.checking.store(false, Ordering::SeqCst);
        }
        stop
    }

    /// Start the idle check for a freshly started sidecar (no-op when one is
    /// already running). It ends once the engine is stopped.
    fn arm_idle_stop(this: &std::sync::Arc<Self>) {
        use std::sync::atomic::Ordering;
        if this.checking.swap(true, Ordering::SeqCst) {
            return;
        }
        let slot = this.clone();
        otto_core::supervise::spawn_boxed(async move {
            loop {
                tokio::time::sleep(ENGINE_IDLE_CHECK).await;
                if slot
                    .stop_if_idle(std::time::Instant::now(), ENGINE_IDLE_STOP)
                    .await
                {
                    break;
                }
            }
        });
    }
}

/// One call's hold on the engine: counted in flight, and the use time is
/// refreshed when it starts and ends.
struct EngineLease {
    svc: std::sync::Arc<crate::BrowserService>,
    slot: std::sync::Arc<EngineSlot>,
}

impl EngineLease {
    fn new(svc: std::sync::Arc<crate::BrowserService>, slot: std::sync::Arc<EngineSlot>) -> Self {
        slot.in_flight
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        slot.touch();
        Self { svc, slot }
    }
}

impl std::ops::Deref for EngineLease {
    type Target = crate::BrowserService;
    fn deref(&self) -> &Self::Target {
        &self.svc
    }
}

impl Drop for EngineLease {
    fn drop(&mut self) {
        self.slot.touch();
        self.slot
            .in_flight
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

#[derive(Deserialize)]
pub struct CreateTabReq {
    pub url: String,
}

#[derive(Deserialize, Default)]
pub struct PatchTabReq {
    pub url: Option<String>,
    pub title: Option<String>,
    pub mode: Option<String>,
}

#[derive(Deserialize)]
pub struct PageQuery {
    pub url: String,
    /// `0`/`false` → `html` comes back empty. The reader UI and the MCP tool
    /// only use `markdown`; the raw markup is up to 2 MB per navigation
    /// (perf SB-15). Default: included (API compatibility).
    #[serde(default)]
    pub include_html: Option<String>,
    /// `1`/`true` → bypass the daemon's one-minute page cache (an explicit
    /// reload). Default: a render under a minute old is reused.
    #[serde(default)]
    pub fresh: Option<String>,
    /// `1`/`true` → one-off live refresh that does NOT replace the cached
    /// research snapshot or mutate saved evidence (OT-23.13).
    #[serde(default)]
    pub preserve_cache: Option<String>,
}

impl PageQuery {
    pub fn wants_html(&self) -> bool {
        !matches!(self.include_html.as_deref(), Some("0" | "false"))
    }
}

/// `?fresh=1|true` on the page/query routes.
pub fn is_fresh(v: Option<&str>) -> bool {
    matches!(v, Some("1" | "true"))
}

/// `{url,title,markdown,html,engine,degraded,fetched_at,content_sha256,provenance,...}` —
/// mirrors `crate::Page` plus immutable retrieval provenance (OT-23.01)
/// and Pass 5 reader/redirect/auth/cache diagnostics (OT-23.04..OT-23.24).
#[derive(Serialize)]
pub struct BrowserPageResp {
    url: String,
    title: String,
    markdown: String,
    html: String,
    engine: String,
    degraded: bool,
    fetched_at: String,
    content_sha256: String,
    provenance: crate::SourceProvenance,
    from_cache: bool,
    last_successful_at: String,
    preserved_cache: bool,
    canonical_url: String,
    diagnostics: crate::PageDiagnostics,
    auth_status: crate::AuthExpiryStatus,
}

#[derive(Deserialize)]
pub struct SelectorQuery {
    pub url: String,
    pub selector: String,
    /// Same as [`PageQuery::fresh`].
    #[serde(default)]
    pub fresh: Option<String>,
}

/// `{selector,outer_html,text}` — mirrors `crate::MatchedNode`
/// field-for-field (that struct isn't `Serialize`, so this is the wire copy).
#[derive(Serialize)]
struct MatchedNodeResp {
    selector: String,
    outer_html: String,
    text: String,
}

#[derive(Serialize)]
pub struct BrowserQueryResp {
    resolved_url: String,
    matches: Vec<MatchedNodeResp>,
}

impl BrowserPageResp {
    /// Convert an authorized render and its retrieval metadata into a reader snapshot.
    pub fn from_render(
        q: &PageQuery,
        page: &crate::Page,
        provenance: crate::SourceProvenance,
        from_cache: bool,
        preserve_cache: bool,
        meta: &crate::PageRenderMeta,
    ) -> Self {
        let diagnostics = crate::build_page_diagnostics(
            &q.url,
            &page.url,
            &page.html,
            &page.markdown,
            page.degraded,
            meta.pre_render_markdown.as_deref(),
            &meta.failed_resources,
        );
        let has_password_input = page.html.to_ascii_lowercase().contains("type=\"password\"")
            || page.html.to_ascii_lowercase().contains("type='password'");
        let auth_status = crate::check_auth_expiry(
            &q.url,
            &page.url,
            meta.http_status,
            &page.title,
            &page.markdown,
            has_password_input,
            meta.cookie_expires_at_epoch_secs,
            Utc::now().timestamp(),
        );
        let canonical_url = diagnostics.canonical_url.clone();
        let html = if q.wants_html() {
            page.html.clone()
        } else {
            String::new()
        };
        Self {
            url: page.url.clone(),
            title: page.title.clone(),
            markdown: page.markdown.clone(),
            html,
            engine: page.engine.clone(),
            degraded: page.degraded,
            fetched_at: provenance.fetched_at.clone(),
            last_successful_at: provenance.fetched_at.clone(),
            content_sha256: provenance.content_sha256.clone(),
            provenance,
            from_cache,
            preserved_cache: preserve_cache,
            canonical_url,
            diagnostics,
            auth_status,
        }
    }
}

impl From<(String, Vec<crate::MatchedNode>)> for BrowserQueryResp {
    fn from((resolved_url, matches): (String, Vec<crate::MatchedNode>)) -> Self {
        Self {
            resolved_url,
            matches: matches
                .into_iter()
                .map(|m| MatchedNodeResp {
                    selector: m.selector,
                    outer_html: m.outer_html,
                    text: m.text,
                })
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// perf N6: the idle decision — stop only when idle long enough AND no
    /// call is in flight.
    #[test]
    fn engine_idle_stop_needs_quiet_and_no_calls_in_flight() {
        let t0 = std::time::Instant::now();
        let idle = ENGINE_IDLE_STOP;
        assert!(!engine_idle_expired(t0, t0 + idle / 2, 0, idle));
        assert!(engine_idle_expired(t0, t0 + idle, 0, idle));
        assert!(
            !engine_idle_expired(t0, t0 + idle * 2, 1, idle),
            "never mid-render"
        );
        // A clock that reads earlier than the last use is not idle.
        assert!(!engine_idle_expired(t0 + idle, t0, 0, idle));
    }

    /// perf N6: an idle engine is dropped from the slot (killing a sidecar)
    /// but a leased one is kept; the next call starts a fresh engine.
    #[tokio::test]
    async fn idle_engine_is_stopped_and_restarted_on_next_use() {
        let slot = std::sync::Arc::new(EngineSlot::default());
        let svc = std::sync::Arc::new(crate::BrowserService::with_engines(
            std::sync::Arc::new(crate::FallbackEngine::from_static("<p>a</p>")),
            crate::FallbackEngine::from_static("<p>a</p>"),
        ));
        *slot.svc.lock().await = Some(svc.clone());
        let later = std::time::Instant::now() + ENGINE_IDLE_STOP * 2;

        let lease = EngineLease::new(svc.clone(), slot.clone());
        assert!(
            !slot.stop_if_idle(later, ENGINE_IDLE_STOP).await,
            "in flight"
        );
        assert!(slot.svc.lock().await.is_some());
        drop(lease);
        assert_eq!(slot.in_flight.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(slot.stop_if_idle(later, ENGINE_IDLE_STOP).await);
        assert!(slot.svc.lock().await.is_none(), "engine dropped");

        // The handle restarts an engine on demand (plain fetch here: no
        // lightpanda binary is configured in tests).
        let handle = BrowserEngineHandle::new(
            Some("/nonexistent/lightpanda".into()),
            std::path::PathBuf::from("/tmp"),
        );
        *handle.engine.svc.lock().await = None;
        let lease = handle.service().await;
        assert!(handle.engine.svc.lock().await.is_some());
        drop(lease);
    }
}
