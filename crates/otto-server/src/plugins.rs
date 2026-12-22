//! Runtime (out-of-process) custom plugins: supervisor + reverse-proxy + scoped
//! host-API + iframe asset server + management.
//!
//! A plugin is an external program (any language) under the plugins home with an
//! `otto-plugin.json` manifest. When **enabled**, Otto spawns it on a loopback
//! port and reverse-proxies `/api/v1/plugins/<slug>/*` to it (behind the auth +
//! RBAC feature-guard). The sidecar calls back into the token-authenticated host
//! API (`/api/v1/plugin-host/*`) for capabilities (repos, Jira creds, agents). Its
//! iframe UI is served from `/plugins/<slug>/ui/*`.
//!
//! Trust model: plugins are user-installed local processes with a scoped token to
//! the host API. Install is an admin action; plugins are disabled by default;
//! disable/remove kills the process. See docs/plugins/AUTHORING.md.

use std::collections::HashMap;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Path as AxPath, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use tokio::process::{Child, Command};

use otto_core::auth::AuthUser;
use otto_core::event::{Event, ResourceOp};
use otto_core::Error;
use otto_state::{NewPlugin, PluginRecord, PluginsRepo};

use crate::auth::{require_root, CurrentUser};
use crate::error::{ApiError, ApiResult};
use crate::fast_routing::{any, delete, get, post, FastRouter};
use crate::state::ServerCtx;

// ===========================================================================
// Manifest
// ===========================================================================

/// `otto-plugin.json` on disk.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PluginManifestFile {
    pub slug: String,
    pub name: String,
    #[serde(default = "default_icon")]
    pub icon: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: String,
    /// argv to run the sidecar (from the plugin dir); it must bind $OTTO_PLUGIN_PORT.
    pub exec: Vec<String>,
    /// iframe assets dir (relative to the plugin dir). None = no UI.
    #[serde(default)]
    pub ui: Option<String>,
    #[serde(default)]
    pub health: Option<String>,
    /// Full tools for `/plugin-host/agents/run` turns (default: tool-less, sandboxed).
    #[serde(default)]
    pub agent_tools: bool,
    /// Optional explicit capability allow-list for `/plugin-host/*` endpoints
    /// (e.g. `"repos"`, `"jira"`, `"jira:credentials"`, `"agents"`). When
    /// declared, host-API calls outside this list are denied with `403`.
    #[serde(default)]
    pub capabilities: Option<Vec<String>>,
}

/// Mint a 256-bit CSPRNG plugin token (64 hex chars).
fn mint_plugin_token() -> String {
    use rand::rand_core::UnwrapErr;
    use rand::rngs::SysRng;
    use rand::Rng;
    let mut buf = [0u8; 32];
    UnwrapErr(SysRng).fill_bytes(&mut buf);
    hex::encode(buf)
}

/// Constant-time byte comparison for equal-length secrets.
fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[derive(Clone)]
struct CachedPluginMeta {
    stamp: Option<(u64, u128)>,
    capabilities: Option<Vec<String>>,
    /// `(canonical_ui_dir, is_inside_source)` — `None` when `ui_dir` absent or unresolvable (404).
    canon_ui_dir: Option<(PathBuf, bool)>,
}

type PluginMetaMap = HashMap<(String, String), CachedPluginMeta>;
static PLUGIN_META_CACHE: std::sync::OnceLock<std::sync::RwLock<PluginMetaMap>> =
    std::sync::OnceLock::new();

fn evict_plugin_cache(slug: &str) {
    if let Some(cache) = PLUGIN_META_CACHE.get() {
        if let Ok(mut g) = cache.write() {
            g.retain(|(s, _), _| s != slug);
        }
    }
}

fn manifest_stamp(dir: &Path) -> Option<(u64, u128)> {
    let m = std::fs::metadata(dir.join("otto-plugin.json")).ok()?;
    let ns = m
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    Some((m.len(), ns))
}

fn plugin_meta_for(rec: &PluginRecord) -> CachedPluginMeta {
    let dir = Path::new(&rec.source);
    let stamp = manifest_stamp(dir);
    let key = (rec.slug.clone(), rec.source.clone());
    let cache = PLUGIN_META_CACHE.get_or_init(Default::default);
    if let Some(hit) = cache
        .read()
        .ok()
        .and_then(|g| g.get(&key).filter(|m| m.stamp == stamp).cloned())
    {
        return hit;
    }
    let capabilities = match stamp {
        None => None,
        Some(_) => match load_manifest(dir) {
            Ok(m) => m.capabilities,
            Err(_) => Some(Vec::new()),
        },
    };
    let canon_ui_dir = rec.ui_dir.as_deref().and_then(|ui| {
        let base = dir.join(ui).canonicalize().ok()?;
        let ok = ui_dir_inside_source(&rec.source, &base);
        Some((base, ok))
    });
    let meta = CachedPluginMeta {
        stamp,
        capabilities,
        canon_ui_dir,
    };
    if let Ok(mut g) = cache.write() {
        if g.len() > 256 {
            g.clear();
        }
        g.insert(key, meta.clone());
    }
    meta
}

fn plugin_allows_capability(rec: &PluginRecord, capability: &str) -> bool {
    plugin_meta_for(rec)
        .capabilities
        .is_none_or(|caps| caps.iter().any(|c| c == capability))
}

fn default_icon() -> String {
    "box".into()
}

fn valid_slug(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && s.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
}

fn load_manifest(dir: &Path) -> Result<PluginManifestFile, String> {
    let path = dir.join("otto-plugin.json");
    let raw =
        std::fs::read_to_string(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let m: PluginManifestFile =
        serde_json::from_str(&raw).map_err(|e| format!("parse otto-plugin.json: {e}"))?;
    if !valid_slug(&m.slug) {
        return Err(format!("invalid slug '{}' (use ^[a-z][a-z0-9-]*$)", m.slug));
    }
    if m.exec.is_empty() {
        return Err("manifest `exec` must not be empty".into());
    }
    Ok(m)
}

// ===========================================================================
// Supervisor
// ===========================================================================

/// Max stdout/stderr lines retained per managed plugin sidecar.
const MAX_LOG_LINES: usize = 200;
/// Max bytes retained per single captured log line (prevents OOM from huge lines).
const MAX_LOG_LINE_BYTES: usize = 4 * 1024;

/// One captured stdout/stderr line from a managed plugin sidecar.
#[derive(Debug, Clone, Serialize)]
pub struct PluginLogLine {
    pub ts: String,
    pub stream: &'static str,
    pub line: String,
}

/// Live runtime telemetry for a single plugin (surfaced on `GET /plugin-admin`,
/// `POST /plugins/{slug}/restart`, and `GET /plugins/{slug}/logs`).
#[derive(Debug, Clone)]
pub struct PluginRuntimeSnapshot {
    pub running: bool,
    pub last_error: Option<String>,
    pub pid: Option<u32>,
    pub started_at: Option<String>,
    pub uptime_secs: Option<u64>,
    pub restart_count: u64,
    pub health_status: &'static str,
}

/// A live sidecar. Its `Child` is owned by a per-plugin watcher task (see
/// [`PluginManager::adopt`]), which reaps it the moment it exits — a crashed
/// sidecar must not linger as a zombie with its port still published to the
/// proxy (a later process binding that freed port would then receive plugin
/// traffic, `x-otto-user` headers included).
struct RunningPlugin {
    port: u16,
    /// Sent as `x-otto-plugin-token` on every proxied request (sidecar auth).
    token: String,
    /// OS process ID while running.
    pid: Option<u32>,
    /// UTC timestamp when this sidecar spawned.
    started_at: chrono::DateTime<chrono::Utc>,
    /// Which spawn this entry belongs to: the watcher of an older spawn must
    /// never remove a newer one's entry.
    generation: u64,
    /// Asks the watcher to kill + reap the child (dropping it does the same).
    stop: tokio::sync::oneshot::Sender<()>,
    watcher: tokio::task::JoinHandle<()>,
}

type RunningMap = std::sync::Arc<Mutex<HashMap<String, RunningPlugin>>>;

/// Why each plugin is not running (a spawn error, or how its sidecar exited);
/// cleared by a successful start. Shown in the admin list so an enabled but
/// dead plugin is not just "Enabled".
type LastErrors = std::sync::Arc<Mutex<HashMap<String, String>>>;
type LogBuffers = std::sync::Arc<Mutex<HashMap<String, std::collections::VecDeque<PluginLogLine>>>>;
type RestartCounts = std::sync::Arc<Mutex<HashMap<String, u64>>>;

/// Remove `owner`'s entry only while it still belongs to `generation`: the
/// watcher of an older spawn must never un-publish a newer spawn's port.
/// Returns whether it removed anything.
fn remove_if_generation(
    map: &mut HashMap<String, RunningPlugin>,
    owner: &str,
    generation: u64,
) -> bool {
    if map.get(owner).is_some_and(|r| r.generation == generation) {
        map.remove(owner);
        true
    } else {
        false
    }
}

fn push_plugin_log(logs: &LogBuffers, slug: &str, stream: &'static str, raw: &str) {
    let line = if raw.len() > MAX_LOG_LINE_BYTES {
        let end = raw.floor_char_boundary(MAX_LOG_LINE_BYTES);
        format!("{}…", &raw[..end])
    } else {
        raw.to_string()
    };
    let entry = PluginLogLine {
        ts: chrono::Utc::now().to_rfc3339(),
        stream,
        line,
    };
    let mut map = logs.lock().unwrap_or_else(|e| e.into_inner());
    let ring = map.entry(slug.to_string()).or_default();
    if ring.len() >= MAX_LOG_LINES {
        ring.pop_front();
    }
    ring.push_back(entry);
}

fn spawn_log_pump<R>(pipe: R, logs: LogBuffers, slug: String, stream: &'static str)
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    otto_core::supervise::spawn_boxed(async move {
        use tokio::io::{AsyncBufReadExt, BufReader};
        let mut reader = BufReader::new(pipe);
        let mut line = String::with_capacity(256);
        loop {
            line.clear();
            match reader.read_line(&mut line).await {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
                    push_plugin_log(&logs, &slug, stream, trimmed);
                }
            }
        }
    });
}

/// Supervises enabled plugin sidecars (spawn/stop) and tracks their ports for the
/// reverse proxy.
pub struct PluginManager {
    repo: PluginsRepo,
    plugins_home: PathBuf,
    data_dir: PathBuf,
    /// Base URL the sidecar uses to call back (`…/api/v1/plugin-host`).
    host_api_base: String,
    running: RunningMap,
    last_errors: LastErrors,
    logs: LogBuffers,
    restart_counts: RestartCounts,
    /// Source of [`RunningPlugin::generation`].
    generations: std::sync::atomic::AtomicU64,
    /// Serialize management transitions, including copying replacement files.
    lifecycle: tokio::sync::Mutex<()>,
    http: reqwest::Client,
    /// Tells open windows that a sidecar went down by itself; the routes'
    /// own writes are announced by `live_resources`. `None` in unit tests.
    events: Option<tokio::sync::broadcast::Sender<otto_core::event::Event>>,
}

impl PluginManager {
    pub fn new(
        repo: PluginsRepo,
        plugins_home: PathBuf,
        data_dir: PathBuf,
        host_api_base: String,
    ) -> Self {
        Self {
            repo,
            plugins_home,
            data_dir,
            host_api_base,
            running: RunningMap::default(),
            last_errors: LastErrors::default(),
            logs: LogBuffers::default(),
            restart_counts: RestartCounts::default(),
            generations: std::sync::atomic::AtomicU64::new(0),
            lifecycle: tokio::sync::Mutex::new(()),
            http: proxy_client(PROXY_CONNECT_TIMEOUT, PROXY_TIMEOUT),
            events: None,
        }
    }

    pub fn with_events(
        mut self,
        events: tokio::sync::broadcast::Sender<otto_core::event::Event>,
    ) -> Self {
        self.events = Some(events);
        self
    }

    pub fn repo(&self) -> &PluginsRepo {
        &self.repo
    }

    pub fn plugins_home(&self) -> &Path {
        &self.plugins_home
    }

    /// Caller holds the management lifecycle lock. Reinstallation always
    /// ends disabled, including a previously enabled installation.
    async fn replace(&self, record: NewPlugin) -> otto_core::Result<PluginRecord> {
        self.repo.set_enabled(&record.slug, false).await?;
        self.stop(&record.slug).await;
        self.repo.upsert(record).await
    }

    /// Start enabled plugins that have no live sidecar yet.
    pub async fn start_enabled(&self) {
        let _guard = self.lifecycle.lock().await;
        let enabled = match self.repo.list_enabled().await {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!("plugins: list_enabled failed: {e}");
                return;
            }
        };
        futures_util::future::join_all(enabled.into_iter().map(|p| async move {
            // Boot recovery runs after the API starts accepting requests.
            // An early enable may already have work in flight. The lifecycle
            // lock serializes that enable with this check, and the watcher
            // removes exited children from the map.
            if self
                .running
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(&p.slug)
            {
                return;
            }
            if let Err(e) = self.spawn(&p).await {
                tracing::warn!(plugin = %p.slug, "plugins: spawn failed: {e}");
                self.set_last_error(&p.slug, e);
            }
        }))
        .await;
    }

    /// Spawn one plugin's sidecar on a fresh loopback port. Replaces any existing.
    pub async fn spawn(&self, p: &PluginRecord) -> Result<u16, String> {
        // Slugs are validated at install time, but re-check before the path
        // join — the DB row is the only thing standing between this and the fs.
        if !valid_slug(&p.slug) {
            return Err(format!("invalid slug '{}'", p.slug));
        }
        let [prog, args @ ..] = p.exec.as_slice() else {
            return Err(format!("plugin '{}' has empty exec command", p.slug));
        };
        self.stop(&p.slug).await;
        let port = free_port().ok_or("no free loopback port")?;
        otto_netguard::register_daemon_port(port); // allow-local API calls can't reach it
        let data_dir = self.data_dir.join("plugins").join(&p.slug);
        if let Err(e) = tokio::fs::create_dir_all(&data_dir).await {
            tracing::warn!(plugin = %p.slug, path = %data_dir.display(), error = %e, "plugins: create data_dir failed");
        }

        let runtime_token = mint_plugin_token();
        let mut cmd = Command::new(prog);
        cmd.args(args);
        cmd.current_dir(&p.source);
        cmd.env("OTTO_PLUGIN_SLUG", &p.slug);
        cmd.env("OTTO_PLUGIN_PORT", port.to_string());
        cmd.env("OTTO_PLUGIN_TOKEN", &runtime_token);
        cmd.env("OTTO_HOST_API", &self.host_api_base);
        cmd.env("OTTO_PLUGIN_DATA_DIR", &data_dir);
        cmd.stdout(std::process::Stdio::piped());
        cmd.stderr(std::process::Stdio::piped());
        cmd.kill_on_drop(true);
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("spawn `{}`: {e}", p.exec.join(" ")))?;
        if let Some(stdout) = child.stdout.take() {
            spawn_log_pump(
                stdout,
                std::sync::Arc::clone(&self.logs),
                p.slug.clone(),
                "stdout",
            );
        }
        if let Some(stderr) = child.stderr.take() {
            spawn_log_pump(
                stderr,
                std::sync::Arc::clone(&self.logs),
                p.slug.clone(),
                "stderr",
            );
        }

        // Best-effort readiness wait (don't fail the spawn if slow).
        #[cfg(not(test))]
        const READY_POLLS: usize = 20;
        #[cfg(test)]
        const READY_POLLS: usize = 8;
        #[cfg(not(test))]
        const READY_POLL_DELAY: Duration = Duration::from_millis(150);
        #[cfg(test)]
        const READY_POLL_DELAY: Duration = Duration::from_millis(30);

        let health = if p.health.is_empty() {
            "/health"
        } else {
            &p.health
        };
        let url = format!("http://127.0.0.1:{port}{health}");
        for attempt in 0..READY_POLLS {
            if let Some(status) = child
                .try_wait()
                .map_err(|e| format!("check plugin process: {e}"))?
            {
                return Err(format!(
                    "plugin '{}' exited during startup: {status}",
                    p.slug
                ));
            }
            if self
                .http
                .get(&url)
                .header("x-otto-plugin-token", &runtime_token)
                .timeout(Duration::from_millis(500))
                .send()
                .await
                .map(|r| r.status().is_success())
                .unwrap_or(false)
            {
                tracing::debug!(plugin = %p.slug, attempt, "plugin sidecar passed readiness probe");
                break;
            }
            tokio::time::sleep(READY_POLL_DELAY).await;
        }
        if let Some(status) = child
            .try_wait()
            .map_err(|e| format!("check plugin process: {e}"))?
        {
            return Err(format!(
                "plugin '{}' exited during startup: {status}",
                p.slug
            ));
        }
        // Keep ownership local during readiness: cancellation or failure kills
        // the child and cannot leave a stale published port.
        self.adopt(&p.slug, port, &runtime_token, child);
        self.last_errors
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&p.slug);
        tracing::info!(plugin = %p.slug, port, "plugins: sidecar started");
        Ok(port)
    }

    /// Publish `child` on `port` and hand it to a watcher task that awaits its
    /// exit. An unexpected exit un-publishes the port at once (generation-
    /// checked) so the proxy answers "plugin not running" instead of
    /// forwarding to whatever binds the freed port next; [`Self::stop`]
    /// signals the watcher instead of waiting on the child itself. No
    /// auto-restart: a crashing sidecar stays down until re-enabled.
    fn adopt(&self, slug: &str, port: u16, token: &str, mut child: Child) {
        let generation = self
            .generations
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (stop, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let running = std::sync::Arc::clone(&self.running);
        let last_errors = std::sync::Arc::clone(&self.last_errors);
        let events = self.events.clone();
        let owner = slug.to_string();
        // Publish under the lock the watcher takes: a child that dies at once
        // cannot be reaped before its entry exists (and so stay published).
        let pid = child.id();
        let mut map = self.running.lock().unwrap_or_else(|e| e.into_inner());
        let watcher = tokio::spawn(async move {
            tokio::select! {
                status = child.wait() => {
                    let mut map = running.lock().unwrap_or_else(|e| e.into_inner());
                    let current = remove_if_generation(&mut map, &owner, generation);
                    drop(map);
                    let cause = match &status {
                        Ok(status) => format!("the service exited unexpectedly ({status})"),
                        Err(e) => format!("the service could not be supervised: {e}"),
                    };
                    match status {
                        Ok(status) => tracing::warn!(plugin = %owner, port, %status, "plugins: sidecar exited unexpectedly; down until re-enabled or the daemon restarts"),
                        Err(e) => tracing::warn!(plugin = %owner, port, "plugins: sidecar wait failed: {e}"),
                    }
                    // Only the current spawn's death is the plugin's state.
                    if current {
                        last_errors.lock().unwrap_or_else(|e| e.into_inner()).insert(owner, cause);
                        // No request made this change: tell open Plugins pages.
                        if let Some(events) = events {
                            let _ = events.send(Event::ResourceChanged {
                                kind: "plugin".into(),
                                op: ResourceOp::Updated,
                                workspace_id: None,
                                id: None,
                                user_id: None,
                                origin: None,
                            });
                        }
                    }
                }
                // A stop request, or the manager (the sender) went away.
                _ = stop_rx => {
                    let _ = child.start_kill();
                    let _ = child.wait().await;
                }
            }
        });
        // A previous entry (spawn() stops it first, so only a racing caller)
        // is stopped by dropping its sender; its watcher reaps the child.
        map.insert(
            slug.to_string(),
            RunningPlugin {
                port,
                token: token.to_string(),
                pid,
                started_at: chrono::Utc::now(),
                generation,
                stop,
                watcher,
            },
        );
    }

    /// Caller holds the lifecycle lock. Restart an enabled plugin sidecar.
    async fn restart(&self, slug: &str) -> otto_core::Result<PluginRecord> {
        let rec = self
            .repo
            .get(slug)
            .await?
            .ok_or_else(|| Error::NotFound(format!("plugin {slug}")))?;
        if !rec.enabled {
            return Err(Error::Invalid(format!(
                "plugin '{slug}' is disabled — enable it before restarting"
            )));
        }
        self.stop(slug).await;
        if let Err(error) = self.spawn(&rec).await {
            self.set_last_error(slug, error.clone());
            return Err(Error::Internal(format!("restart spawn: {error}")));
        }
        {
            let mut counts = self
                .restart_counts
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *counts.entry(slug.to_string()).or_insert(0) += 1;
        }
        Ok(rec)
    }

    /// Tail up to `limit` captured stdout/stderr lines for `slug` (capped at `MAX_LOG_LINES`).
    pub fn logs_of(&self, slug: &str, limit: usize) -> Vec<PluginLogLine> {
        let cap = limit.clamp(1, MAX_LOG_LINES);
        let map = self.logs.lock().unwrap_or_else(|e| e.into_inner());
        let Some(ring) = map.get(slug) else {
            return Vec::new();
        };
        let skip = ring.len().saturating_sub(cap);
        ring.iter().skip(skip).cloned().collect()
    }

    /// Caller holds the lifecycle lock. Enable only survives a viable startup.
    async fn enable(&self, slug: &str) -> otto_core::Result<PluginRecord> {
        let rec = self
            .repo
            .get(slug)
            .await?
            .ok_or_else(|| Error::NotFound(format!("plugin {slug}")))?;
        self.repo.set_enabled(slug, true).await?;
        let enabled = PluginRecord {
            enabled: true,
            ..rec
        };
        if let Err(error) = self.spawn(&enabled).await {
            self.set_last_error(slug, error.clone());
            self.repo.set_enabled(slug, false).await?;
            return Err(Error::Internal(format!("spawn: {error}")));
        }
        Ok(enabled)
    }

    /// Stop a running plugin (kills the child). No-op if not running.
    pub async fn stop(&self, slug: &str) {
        let running = self
            .running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(slug);
        if let Some(rp) = running {
            // The watcher kills and reaps the child; awaiting it keeps `stop`
            // synchronous (the port is free when this returns).
            let _ = rp.stop.send(());
            let _ = rp.watcher.await;
            tracing::info!(plugin = %slug, "plugins: sidecar stopped");
        }
    }

    /// Stop every running plugin sidecar (called during daemon teardown).
    pub async fn stop_all(&self) {
        let entries: Vec<(String, RunningPlugin)> = self
            .running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .collect();
        for (slug, rp) in entries {
            let _ = rp.stop.send(());
            let _ = rp.watcher.await;
            tracing::info!(plugin = %slug, "plugins: sidecar stopped on shutdown");
        }
    }

    #[cfg(test)]
    fn port_of(&self, slug: &str) -> Option<u16> {
        self.route_of(slug).map(|(port, _)| port)
    }

    fn route_of(&self, slug: &str) -> Option<(u16, String)> {
        let map = self.running.lock().unwrap_or_else(|e| e.into_inner());
        map.get(slug).map(|r| (r.port, r.token.clone()))
    }

    /// Authenticate a running sidecar's ephemeral in-memory token using
    /// constant-time comparison across all live sidecars.
    fn slug_for_running_token(&self, token: &str) -> Option<String> {
        let map = self.running.lock().unwrap_or_else(|e| e.into_inner());
        let mut matched = None;
        for (slug, rp) in map.iter() {
            if ct_eq(rp.token.as_bytes(), token.as_bytes()) {
                matched = Some(slug.clone());
            }
        }
        matched
    }

    fn set_last_error(&self, slug: &str, error: String) {
        self.last_errors
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(slug.to_string(), error);
    }

    /// `(running, last_error)` for the admin list.
    fn runtime_of(&self, slug: &str) -> (bool, Option<String>) {
        let snap = self.snapshot_of(slug, true);
        (snap.running, snap.last_error)
    }

    /// Full live telemetry snapshot for a plugin row.
    pub fn snapshot_of(&self, slug: &str, enabled: bool) -> PluginRuntimeSnapshot {
        let (running, pid, started_at, uptime_secs) = {
            let map = self.running.lock().unwrap_or_else(|e| e.into_inner());
            match map.get(slug) {
                Some(rp) => {
                    let secs = (chrono::Utc::now() - rp.started_at).num_seconds().max(0) as u64;
                    (true, rp.pid, Some(rp.started_at.to_rfc3339()), Some(secs))
                }
                None => (false, None, None, None),
            }
        };
        let last_error = if running {
            None
        } else {
            self.last_errors
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(slug)
                .cloned()
        };
        let restart_count = self
            .restart_counts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(slug)
            .copied()
            .unwrap_or(0);
        let health_status = if !enabled {
            "disabled"
        } else if running {
            "running"
        } else if last_error.is_some() {
            "error"
        } else {
            "stopped"
        };
        PluginRuntimeSnapshot {
            running,
            last_error,
            pid,
            started_at,
            uptime_secs,
            restart_count,
            health_status,
        }
    }
}

/// A free loopback port for the sidecar to bind. Residual race (bind, read,
/// release, then the child binds later): another local process can take the
/// port in that gap and answer the readiness probe. The plugin protocol has
/// no identity handshake to close it — `/health` does not echo
/// `OTTO_PLUGIN_TOKEN` and plugins report no port of their own — so this
/// stays best-effort until the protocol grows one. The watcher in
/// [`PluginManager::adopt`] at least un-publishes a port whose sidecar died.
fn free_port() -> Option<u16> {
    let l = TcpListener::bind("127.0.0.1:0").ok()?;
    l.local_addr().ok().map(|a| a.port())
}

// ===========================================================================
// Routers
// ===========================================================================

/// API routes (mounted under `/api/v1`, behind auth + feature-guard):
/// public list, the slug-gated reverse proxy, and the admin management surface.
pub fn api_routes() -> Router<ServerCtx> {
    FastRouter::new()
        .route("/plugins", get(list_enabled))
        .route("/plugins/{slug}/restart", post(restart_plugin))
        .route("/plugins/{slug}/logs", get(plugin_logs))
        .route("/plugins/{slug}", any(proxy))
        .route("/plugins/{slug}/{*rest}", any(proxy))
        .route("/plugin-admin", get(admin_list))
        .route("/plugin-admin/preview", post(install::<true>))
        .route("/plugin-admin/install", post(install::<false>))
        .route("/plugin-admin/{slug}/enable", post(enable))
        .route("/plugin-admin/{slug}/disable", post(disable))
        .route("/plugin-admin/{slug}", delete(remove))
        .into_router()
}

/// Scoped host API (merged into the PUBLIC routes — sidecar-token auth, NOT user
/// auth). Each handler validates the `OTTO_PLUGIN_TOKEN` bearer.
pub fn host_routes() -> Router<ServerCtx> {
    FastRouter::new()
        .route("/plugin-host/repos", get(host_repos))
        .route("/plugin-host/jira/accounts", get(host_jira_accounts))
        .route("/plugin-host/jira/credentials", get(host_jira_credentials))
        .route("/plugin-host/agents/run", post(host_agents_run))
        // Read-only PRs as the root user (otto_git::serve_pr_read / PR_READ_PATHS).
        .route("/plugin-host/repos/{id}/prs", get(host_prs))
        .route("/plugin-host/repos/{id}/prs/{number}", get(host_prs))
        .route(
            "/plugin-host/repos/{id}/prs/{number}/commits",
            get(host_prs),
        )
        .route("/plugin-host/repos/{id}/prs/{number}/diff", get(host_prs))
        .into_router()
}

/// Root-mounted iframe asset server: `/plugins/{slug}/ui/{*path}` (public static).
pub fn asset_router(ctx: ServerCtx) -> Router {
    FastRouter::new()
        .route("/plugins/{slug}/ui", get(asset))
        // The iframe loads `…/ui/` (trailing slash, so relative asset URLs
        // resolve under it). `{*path}` does not match an empty tail in axum,
        // so without this explicit route the request would fall through to
        // the SPA fallback and the iframe would render Otto itself.
        .route("/plugins/{slug}/ui/", get(asset))
        .route("/plugins/{slug}/ui/{*path}", get(asset))
        .with_state(ctx)
}

// ===========================================================================
// Handlers — public list + reverse proxy
// ===========================================================================

#[derive(Serialize)]
struct PluginNav {
    slug: String,
    name: String,
    icon: String,
    has_ui: bool,
    /// Whether its service (sidecar) is up. The page is served statically
    /// either way, so the frame uses this to show "service stopped" instead
    /// of a page whose every call 502s. (The cause is admin-only.)
    running: bool,
}

/// `GET /api/v1/plugins` — enabled plugins (slug/name/icon) for the UI sidebar.
/// Any authed user; the UI filters by `canPlugin`. (Exempt in policy.)
async fn list_enabled(State(ctx): State<ServerCtx>) -> ApiResult<Json<Vec<PluginNav>>> {
    let list = ctx.plugins.repo().list_enabled().await.map_err(ApiError)?;
    Ok(Json(
        list.into_iter()
            .map(|p| PluginNav {
                running: ctx.plugins.runtime_of(&p.slug).0,
                slug: p.slug,
                name: p.name,
                icon: p.icon,
                has_ui: p.ui_dir.is_some(),
            })
            .collect(),
    ))
}

/// Reverse-proxy `/api/v1/plugins/{slug}/*` to the sidecar. The auth +
/// feature-guard already authorized this (slug-keyed). Forwards method, query,
/// body, content-type, the caller identity (X-Otto-User) and the plugin's
/// own token (X-Otto-Plugin-Token: sidecars refuse requests without it).
async fn proxy(State(ctx): State<ServerCtx>, req: Request) -> Response {
    let path = req.uri().path().to_string();
    let Some((slug, rest)) = split_plugin_path(&path) else {
        return (StatusCode::BAD_REQUEST, "bad plugin path").into_response();
    };
    let Some((port, token)) = ctx.plugins.route_of(&slug) else {
        return (StatusCode::BAD_GATEWAY, "plugin not running").into_response();
    };
    let user = req.extensions().get::<AuthUser>().map(|u| u.0.clone());
    let method = req.method().clone();
    let query = req
        .uri()
        .query()
        .map(|q| format!("?{q}"))
        .unwrap_or_default();
    let pass = passed_headers(req.headers(), &["content-type", "accept", "if-none-match"]);

    let body = match axum::body::to_bytes(req.into_body(), 16 * 1024 * 1024).await {
        Ok(b) => b,
        Err(_) => return (StatusCode::PAYLOAD_TOO_LARGE, "body too large").into_response(),
    };

    let url = format!("http://127.0.0.1:{port}/{rest}{query}");
    let rmethod =
        reqwest::Method::from_bytes(method.as_str().as_bytes()).unwrap_or(reqwest::Method::GET);
    // `Bytes` → reqwest body without copying the (≤ 16 MB) buffer again.
    let mut rb = ctx.plugins.http.request(rmethod, &url).body(body);
    rb = rb.header("x-otto-plugin-token", token);
    for (name, value) in pass {
        rb = rb.header(name, value);
    }
    if let Some(u) = user {
        rb = rb
            .header("x-otto-user", u.id.as_str())
            .header("x-otto-user-name", u.display_name);
    }
    forward(rb).await
}

/// Sidecar connect deadline: a plugin on loopback either accepts at once or
/// is not there.
const PROXY_CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// Whole-request deadline (send → last body byte). A hung sidecar used to pin
/// one of the webview's 6 sockets forever (perf SI-08); now it answers 504.
const PROXY_TIMEOUT: Duration = Duration::from_secs(60);

/// The proxy's client: loopback-only, bounded connect + total time, never
/// routes through ambient HTTP proxies and NEVER follows redirects (a sidecar
/// returning 302/307 must not trigger SSRF or leak `x-otto-plugin-token` /
/// `x-otto-user` to another host).
fn proxy_client(connect: Duration, total: Duration) -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(connect)
        .timeout(total)
        .build()
        .unwrap_or_default()
}

/// Send a proxied request and relay the sidecar's answer. A deadline hit —
/// while waiting for headers OR mid-body — is `504`, never a truncated `200`.
async fn forward(rb: reqwest::RequestBuilder) -> Response {
    forward_with_limit(rb, 64 * 1024 * 1024).await
}

async fn forward_with_limit(rb: reqwest::RequestBuilder, limit: usize) -> Response {
    let mut resp = match rb.send().await {
        Ok(r) => r,
        Err(e) if e.is_timeout() => {
            return (StatusCode::GATEWAY_TIMEOUT, "plugin did not answer in time").into_response()
        }
        Err(e) => return (StatusCode::BAD_GATEWAY, format!("plugin proxy: {e}")).into_response(),
    };
    let status = resp.status();
    let ct = resp.headers().get(reqwest::header::CONTENT_TYPE).cloned();
    let ct = ct.unwrap_or(HeaderValue::from_static("application/octet-stream"));
    let pass = passed_headers(resp.headers(), &RESPONSE_HEADERS);
    if resp
        .content_length()
        .is_some_and(|size| size > limit as u64)
    {
        return (
            StatusCode::BAD_GATEWAY,
            "plugin response exceeds the buffered response limit",
        )
            .into_response();
    }
    let mut bytes = Vec::new();
    loop {
        match resp.chunk().await {
            Ok(Some(chunk)) => {
                if chunk.len() > limit.saturating_sub(bytes.len()) {
                    return (
                        StatusCode::BAD_GATEWAY,
                        "plugin response exceeds the buffered response limit",
                    )
                        .into_response();
                }
                bytes.extend_from_slice(&chunk);
            }
            Ok(None) => break,
            Err(e) if e.is_timeout() => {
                return (StatusCode::GATEWAY_TIMEOUT, "plugin response timed out").into_response()
            }
            Err(e) => {
                return (StatusCode::BAD_GATEWAY, format!("plugin proxy body: {e}")).into_response()
            }
        }
    }
    let mut out = Response::builder()
        .status(StatusCode::from_u16(status.as_u16()).unwrap_or(StatusCode::BAD_GATEWAY))
        .header("content-type", ct.as_bytes());
    for (name, value) in pass {
        out = out.header(name, value);
    }
    let out = out.body(Body::from(bytes));
    out.unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response())
}

/// Sidecar response headers relayed to the caller (besides content-type);
/// everything else (cookies, CORS, framing…) stays with the sidecar.
const RESPONSE_HEADERS: [&str; 5] = [
    "content-disposition",
    "cache-control",
    "etag",
    "last-modified",
    "content-encoding",
];

/// The allowlisted `names` present in `headers`, as (name, raw value) pairs.
fn passed_headers(headers: &HeaderMap, names: &[&'static str]) -> Vec<(&'static str, Vec<u8>)> {
    let get = |n: &&'static str| Some((*n, headers.get(*n)?.as_bytes().to_vec()));
    names.iter().filter_map(get).collect()
}

/// Split `[/api/v1]/plugins/<slug>/<rest>` — the PREFIX only: a later
/// `/plugins/` inside `<rest>` belongs to the sidecar's own path.
fn split_plugin_path(path: &str) -> Option<(String, String)> {
    let after = path.strip_prefix("/api/v1").unwrap_or(path);
    let after = after.strip_prefix("/plugins/")?;
    let mut it = after.splitn(2, '/');
    let slug = it.next()?.to_string();
    let rest = it.next().unwrap_or("").to_string();
    if slug.is_empty() {
        return None;
    }
    Some((slug, rest))
}

// ===========================================================================
// Handlers — management (root only)
// ===========================================================================

/// One `GET /api/v1/plugin-admin` row: the stored record plus the sidecar's
/// live state, so an enabled plugin whose service failed to start or died is
/// shown as "not running — <cause>" instead of just "Enabled".
#[derive(Serialize)]
struct PluginAdminRow {
    #[serde(flatten)]
    record: PluginRecord,
    running: bool,
    last_error: Option<String>,
    pid: Option<u32>,
    started_at: Option<String>,
    uptime_secs: Option<u64>,
    restart_count: u64,
    health_status: &'static str,
}

impl PluginAdminRow {
    fn from_record(manager: &PluginManager, record: PluginRecord) -> Self {
        let snap = manager.snapshot_of(&record.slug, record.enabled);
        Self {
            record,
            running: snap.running,
            last_error: snap.last_error,
            pid: snap.pid,
            started_at: snap.started_at,
            uptime_secs: snap.uptime_secs,
            restart_count: snap.restart_count,
            health_status: snap.health_status,
        }
    }
}

/// `GET /api/v1/plugin-admin` — full installed-plugin list (admin).
async fn admin_list(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<Vec<PluginAdminRow>>> {
    require_root(&user)?;
    let rows = ctx.plugins.repo().list().await.map_err(ApiError)?;
    Ok(Json(
        rows.into_iter()
            .map(|record| PluginAdminRow::from_record(&ctx.plugins, record))
            .collect(),
    ))
}

#[derive(Deserialize)]
struct PluginLogsQuery {
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Serialize)]
struct PluginLogsResp {
    slug: String,
    running: bool,
    pid: Option<u32>,
    lines: Vec<PluginLogLine>,
}

/// `POST /api/v1/plugins/{slug}/restart` — stop & respawn an enabled plugin helper.
async fn restart_plugin(
    State(ctx): State<ServerCtx>,
    AxPath(slug): AxPath<String>,
    auth: crate::auth::CurrentAuthContext,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<PluginAdminRow>> {
    require_root(&user)?;
    crate::auth::require_human(&auth.0)?;
    let _guard = ctx.plugins.lifecycle.lock().await;
    let rec = ctx.plugins.restart(&slug).await.map_err(ApiError)?;
    audit(&ctx, Some(&user), "plugin.restarted", &slug, None).await;
    Ok(Json(PluginAdminRow::from_record(&ctx.plugins, rec)))
}

/// `GET /api/v1/plugins/{slug}/logs?limit=200` — recent stdout/stderr ring buffer.
async fn plugin_logs(
    State(ctx): State<ServerCtx>,
    AxPath(slug): AxPath<String>,
    Query(q): Query<PluginLogsQuery>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<PluginLogsResp>> {
    require_root(&user)?;
    let rec = ctx
        .plugins
        .repo()
        .get(&slug)
        .await
        .map_err(ApiError)?
        .ok_or_else(|| ApiError(Error::NotFound(format!("plugin {slug}"))))?;
    let snap = ctx.plugins.snapshot_of(&slug, rec.enabled);
    let lines = ctx.plugins.logs_of(&slug, q.limit.unwrap_or(MAX_LOG_LINES));
    Ok(Json(PluginLogsResp {
        slug,
        running: snap.running,
        pid: snap.pid,
        lines,
    }))
}

#[derive(Deserialize)]
struct InstallReq {
    /// A local directory path or a git URL.
    source: String,
    /// Optional for older clients. Refuse a changed manifest or replacement
    /// after a person reviewed it, before stopping an existing helper.
    expected_preview: Option<String>,
}

async fn install_preview(
    repo: &PluginsRepo,
    m: &PluginManifestFile,
    req: &InstallReq,
) -> ApiResult<serde_json::Value> {
    use sha2::{Digest, Sha256};
    let installed = repo.get(&m.slug).await.map_err(ApiError)?;
    let mut preview = serde_json::json!({
        "manifest": m,
        "installed_version": installed.as_ref().map(|r| &r.version),
        "installed_at": installed.as_ref().map(|r| &r.installed_at),
        "enabled": installed.is_some_and(|r| r.enabled),
    });
    let digest = hex::encode(Sha256::digest(
        serde_json::json!([req.source.trim(), preview]).to_string(),
    ));
    if req.expected_preview.as_ref().is_some_and(|x| *x != digest) {
        return Err(ApiError(Error::Conflict(
            "Plugin or installed version changed. Review the source again.".into(),
        )));
    }
    preview["preview_id"] = digest.into();
    Ok(preview)
}

/// `POST /api/v1/plugin-admin/install` — install from a local path or git URL.
/// Copies/clones into the plugins home, reads the manifest, registers it (disabled).
async fn install<const PREVIEW: bool>(
    State(ctx): State<ServerCtx>,
    auth: crate::auth::CurrentAuthContext,
    CurrentUser(user): CurrentUser,
    Json(req): Json<InstallReq>,
) -> ApiResult<Json<serde_json::Value>> {
    require_root(&user)?;
    crate::auth::require_human(&auth.0)?;
    let _guard = ctx.plugins.lifecycle.lock().await;
    let home = ctx.plugins.plugins_home().to_path_buf();
    tokio::fs::create_dir_all(&home).await.ok();

    // Resolve the source into home/<slug>.
    let src = req.source.trim();
    let dir = if src.starts_with("http://") || src.starts_with("https://") || src.ends_with(".git")
    {
        let name = src
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or("plugin")
            .trim_end_matches(".git")
            .to_string();
        // The name is derived from a caller-supplied URL and becomes a dir
        // under the plugins home — reject `..`/separators before the join.
        let name = otto_core::paths::safe_component(&name)
            .ok_or_else(|| ApiError(Error::Invalid(format!("unsafe repo name '{name}'"))))?;
        let dest = home.join(name);
        // Clone into a fresh staging directory first so a failed network clone
        // never clobbers an existing installation, and reinstalling an existing
        // git-URL plugin cleanly replaces `home/<name>` (matching local-path).
        static CLONE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = CLONE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let staging = home.join(format!(".clone-{name}-{}-{seq}", std::process::id()));
        let _ = tokio::fs::remove_dir_all(&staging).await;
        let clone_url = otto_netguard::check_https_url(src)
            .await
            .map_err(|e| ApiError(Error::Invalid(format!("plugin source: {e}"))))?;
        // The IDE installer's guards (G-053): https only, a public host, no
        // redirects, a 60 s deadline.
        let clone = otto_git::hardened_command()
            .args([
                "-c",
                "protocol.allow=never",
                "-c",
                "protocol.https.allow=always",
                "-c",
                "http.followRedirects=false",
                "clone",
                "--depth",
                "1",
                "--",
                clone_url.as_str(),
            ])
            .arg(&staging)
            .output();
        let failed = match tokio::time::timeout(std::time::Duration::from_secs(60), clone).await {
            Ok(Ok(out)) if out.status.success() => None,
            Ok(Ok(out)) => Some(Error::Invalid(format!(
                "git clone failed: {}",
                String::from_utf8_lossy(&out.stderr)
            ))),
            Ok(Err(e)) => Some(Error::Internal(format!("git clone: {e}"))),
            Err(_) => Some(Error::Upstream("git clone timed out after 60s".into())),
        };
        if let Some(e) = failed {
            let _ = tokio::fs::remove_dir_all(&staging).await;
            return Err(ApiError(e));
        }
        let staged_manifest = match load_manifest(&staging) {
            Ok(m) => m,
            Err(e) => {
                let _ = tokio::fs::remove_dir_all(&staging).await;
                return Err(ApiError(Error::Invalid(e)));
            }
        };
        if PREVIEW || req.expected_preview.is_some() {
            let preview = install_preview(ctx.plugins.repo(), &staged_manifest, &req).await;
            if PREVIEW || preview.is_err() {
                let _ = tokio::fs::remove_dir_all(&staging).await;
                return preview.map(Json);
            }
        }
        // Stop/disable any existing plugin under this slug before swapping files.
        let _ = ctx
            .plugins
            .repo()
            .set_enabled(&staged_manifest.slug, false)
            .await;
        ctx.plugins.stop(&staged_manifest.slug).await;
        let (st, dst) = (staging.clone(), dest.clone());
        if let Err(e) = crate::offload::blocking(move || replace_dir(&st, &dst)).await {
            let _ = tokio::fs::remove_dir_all(&staging).await;
            return Err(ApiError(Error::Internal(e)));
        }
        dest
    } else {
        let srcp = PathBuf::from(src);
        let m = load_manifest(&srcp).map_err(|e| ApiError(Error::Invalid(e)))?;
        if PREVIEW {
            return install_preview(ctx.plugins.repo(), &m, &req)
                .await
                .map(Json);
        }
        if req.expected_preview.is_some() {
            install_preview(ctx.plugins.repo(), &m, &req).await?;
        }
        // Disable credentials and stop the old process before replacing files
        // it may still execute. A failed copy leaves an honestly disabled row.
        ctx.plugins
            .repo()
            .set_enabled(&m.slug, false)
            .await
            .map_err(ApiError)?;
        ctx.plugins.stop(&m.slug).await;
        let dest = home.join(&m.slug);
        if srcp.canonicalize().ok() != dest.canonicalize().ok() {
            let (from, to) = (srcp.clone(), dest.clone());
            crate::offload::blocking(move || copy_dir(&from, &to))
                .await
                .map_err(|e| ApiError(Error::Internal(e)))?;
        }
        dest
    };

    let m = load_manifest(&dir).map_err(|e| ApiError(Error::Invalid(e)))?;
    let rec = ctx
        .plugins
        .replace(NewPlugin {
            slug: m.slug.clone(),
            name: m.name,
            icon: m.icon,
            version: m.version,
            description: m.description,
            source: dir.to_string_lossy().to_string(),
            exec: m.exec,
            ui_dir: m.ui,
            health: m.health.unwrap_or_else(|| "/health".into()),
            token: mint_plugin_token(),
        })
        .await
        .map_err(ApiError)?;
    let detail = Some(serde_json::json!({ "source": src }));
    audit(&ctx, Some(&user), "plugin.installed", &rec.slug, detail).await;
    Ok(Json(serde_json::json!(rec)))
}

/// `POST /api/v1/plugin-admin/{slug}/enable` — enable + spawn.
async fn enable(
    State(ctx): State<ServerCtx>,
    AxPath(slug): AxPath<String>,
    auth: crate::auth::CurrentAuthContext,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<PluginRecord>> {
    require_root(&user)?;
    crate::auth::require_human(&auth.0)?;
    let _guard = ctx.plugins.lifecycle.lock().await;
    let enabled = ctx.plugins.enable(&slug).await.map_err(ApiError)?;
    audit(&ctx, Some(&user), "plugin.enabled", &slug, None).await;
    Ok(Json(enabled))
}

/// `POST /api/v1/plugin-admin/{slug}/disable` — disable + stop.
async fn disable(
    State(ctx): State<ServerCtx>,
    AxPath(slug): AxPath<String>,
    auth: crate::auth::CurrentAuthContext,
    CurrentUser(user): CurrentUser,
) -> ApiResult<StatusCode> {
    require_root(&user)?;
    crate::auth::require_human(&auth.0)?;
    let _guard = ctx.plugins.lifecycle.lock().await;
    ctx.plugins
        .repo()
        .set_enabled(&slug, false)
        .await
        .map_err(ApiError)?;
    ctx.plugins.stop(&slug).await;
    evict_plugin_cache(&slug);
    audit(&ctx, Some(&user), "plugin.disabled", &slug, None).await;
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /api/v1/plugin-admin/{slug}` — stop + unregister (files are kept).
async fn remove(
    State(ctx): State<ServerCtx>,
    AxPath(slug): AxPath<String>,
    auth: crate::auth::CurrentAuthContext,
    CurrentUser(user): CurrentUser,
) -> ApiResult<StatusCode> {
    require_root(&user)?;
    crate::auth::require_human(&auth.0)?;
    let _guard = ctx.plugins.lifecycle.lock().await;
    ctx.plugins.stop(&slug).await;
    ctx.plugins.repo().delete(&slug).await.map_err(ApiError)?;
    evict_plugin_cache(&slug);
    audit(&ctx, Some(&user), "plugin.removed", &slug, None).await;
    Ok(StatusCode::NO_CONTENT)
}

/// One plugin audit row (`user` is None for a sidecar's own host-API call).
async fn audit(
    ctx: &ServerCtx,
    user: Option<&otto_core::domain::User>,
    action: &str,
    slug: &str,
    detail: Option<serde_json::Value>,
) {
    let (user_id, target) = (user.map(|u| u.id.clone()), Some(slug.to_string()));
    let (action, ip) = (action.to_string(), None);
    let entry = otto_state::NewAuditEntry {
        user_id,
        action,
        target,
        detail,
        ip,
    };
    ctx.audit(entry).await;
}

// ===========================================================================
// Handlers — iframe assets (public static)
// ===========================================================================

#[derive(Deserialize)]
struct AssetPath {
    slug: String,
    #[serde(default)]
    path: String,
}

/// The manifest's `ui` directory must resolve INSIDE the plugin's own source
/// dir. `/plugins/{slug}/ui/*` is served without a bearer (the plugin page
/// loads before it holds one), so a manifest saying `"ui": "/"` or `"../.."`
/// would otherwise turn it into an unauthenticated file server.
fn ui_dir_inside_source(source: &str, c_base: &std::path::Path) -> bool {
    std::path::Path::new(source)
        .canonicalize()
        .is_ok_and(|src| c_base.starts_with(src))
}

/// Content-Security-Policy for static plugin UIs served under `/plugins/{slug}/ui/*`.
/// Blocks external scripts, external network/image exfiltration, `<object>`,
/// `<base>` hijacking, and third-party framing while keeping local plugin
/// bundles, inline bootstrap scripts, and `blob:` report downloads working.
///
/// `frame-ancestors` must name the desktop origin: the packaged app's page is
/// `tauri://localhost` (`http://tauri.localhost` on some WebKit builds), not
/// the daemon origin, so `'self'` alone made every plugin page render blank in
/// the desktop app. No `X-Frame-Options` for the same reason — SAMEORIGIN
/// can't list the shell, and `frame-ancestors` supersedes it anyway.
const PLUGIN_UI_CSP: &str = "default-src 'self'; \
    script-src 'self' 'unsafe-inline'; \
    style-src 'self' 'unsafe-inline'; \
    img-src 'self' data: blob:; \
    font-src 'self' data:; \
    connect-src 'self' blob: data:; \
    object-src 'none'; \
    base-uri 'self'; \
    form-action 'self'; \
    frame-ancestors 'self' tauri://localhost http://tauri.localhost";

async fn asset(
    State(ctx): State<ServerCtx>,
    AxPath(p): AxPath<AssetPath>,
    headers: HeaderMap,
) -> Response {
    let rec = match ctx.plugins.repo().get(&p.slug).await {
        Ok(Some(r)) if r.enabled && r.ui_dir.is_some() => r,
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    let rel = if p.path.is_empty() {
        "index.html".to_owned()
    } else {
        p.path
    };
    let resolved = tokio::task::spawn_blocking(move || -> Result<(PathBuf, String), StatusCode> {
        let (c_base, inside) = plugin_meta_for(&rec)
            .canon_ui_dir
            .ok_or(StatusCode::NOT_FOUND)?;
        let c_target = c_base
            .join(&rel)
            .canonicalize()
            .map_err(|_| StatusCode::NOT_FOUND)?;
        if !inside || !c_target.starts_with(&c_base) {
            return Err(StatusCode::FORBIDDEN);
        }
        let meta = std::fs::metadata(&c_target).map_err(|_| StatusCode::NOT_FOUND)?;
        Ok((c_target, otto_sessions::host_util::file_etag(&meta)))
    })
    .await;
    let (c_target, etag) = match resolved {
        Ok(Ok(pair)) => pair,
        Ok(Err(status)) => return status.into_response(),
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };
    if otto_sessions::host_util::etag_matches(&headers, &etag) {
        return Response::builder()
            .status(StatusCode::NOT_MODIFIED)
            .header("etag", &etag)
            .header("cache-control", "no-cache")
            .body(Body::empty())
            .unwrap_or_else(|_| StatusCode::NOT_MODIFIED.into_response());
    }
    match tokio::fs::read(&c_target).await {
        Ok(bytes) => Response::builder()
            .status(StatusCode::OK)
            .header("content-type", mime_for(&c_target))
            .header("etag", &etag)
            .header("cache-control", "no-cache")
            .header("content-security-policy", PLUGIN_UI_CSP)
            .header("x-content-type-options", "nosniff")
            .header("referrer-policy", "no-referrer")
            .body(Body::from(bytes))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response()),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

fn mime_for(p: &Path) -> &'static str {
    match p.extension().and_then(|e| e.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") | Some("mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("woff2") => "font/woff2",
        _ => "application/octet-stream",
    }
}

// ===========================================================================
// Handlers — scoped host API (sidecar-token auth)
// ===========================================================================

/// Authenticate a sidecar by its `Authorization: Bearer <OTTO_PLUGIN_TOKEN>`.
///
/// The error is BOXED because an `axum::Response` is ~128 bytes: returning one
/// by value would make every `Result` this produces that wide, on the success
/// path too (`clippy::result_large_err`). Callers unbox with `return *r`.
async fn auth_plugin(ctx: &ServerCtx, headers: &HeaderMap) -> Result<PluginRecord, Box<Response>> {
    let token = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    if token.is_empty() {
        return Err(Box::new(
            (StatusCode::UNAUTHORIZED, "missing plugin token").into_response(),
        ));
    }
    // Prefer live ephemeral in-memory tokens minted per spawn.
    if let Some(slug) = ctx.plugins.slug_for_running_token(token) {
        return match ctx.plugins.repo().get(&slug).await {
            Ok(Some(rec)) if rec.enabled => Ok(rec),
            Ok(_) => Err(Box::new(
                (StatusCode::UNAUTHORIZED, "invalid plugin token").into_response(),
            )),
            Err(e) => {
                tracing::error!(plugin = %slug, "plugin auth lookup failed: {e}");
                Err(Box::new(
                    (StatusCode::INTERNAL_SERVER_ERROR, "internal server error").into_response(),
                ))
            }
        };
    }
    match ctx.plugins.repo().find_enabled_by_token(token).await {
        Ok(Some(rec)) => Ok(rec),
        Ok(None) => Err(Box::new(
            (StatusCode::UNAUTHORIZED, "invalid plugin token").into_response(),
        )),
        Err(e) => {
            tracing::error!("plugin token lookup failed: {e}");
            Err(Box::new(
                (StatusCode::INTERNAL_SERVER_ERROR, "internal server error").into_response(),
            ))
        }
    }
}

async fn require_capability(
    ctx: &ServerCtx,
    rec: &PluginRecord,
    capability: &str,
) -> Result<(), Box<Response>> {
    if plugin_allows_capability(rec, capability) {
        return Ok(());
    }
    audit(
        ctx,
        None,
        "plugin.capability_denied",
        &rec.slug,
        Some(serde_json::json!({ "capability": capability })),
    )
    .await;
    Err(Box::new(
        (
            StatusCode::FORBIDDEN,
            format!(
                "plugin '{}' does not declare capability '{capability}'",
                rec.slug
            ),
        )
            .into_response(),
    ))
}

#[derive(Serialize)]
struct HostRepo {
    id: String,
    name: String,
    path: String,
    remote_url: Option<String>,
}

async fn host_repos(State(ctx): State<ServerCtx>, headers: HeaderMap) -> Response {
    let rec = match auth_plugin(&ctx, &headers).await {
        Ok(r) => r,
        Err(r) => return *r,
    };
    if let Err(r) = require_capability(&ctx, &rec, "repos").await {
        return *r;
    }
    match ctx.git_store.list_all_repos().await {
        Ok(repos) => Json(
            repos
                .into_iter()
                .map(|r| HostRepo {
                    id: r.id.to_string(),
                    name: r.name,
                    path: r.path,
                    remote_url: r.remote_url,
                })
                .collect::<Vec<_>>(),
        )
        .into_response(),
        Err(e) => {
            tracing::error!(plugin = %rec.slug, "plugin host_repos failed: {e}");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal server error").into_response()
        }
    }
}

/// `GET /plugin-host/repos/{id}/prs…` (see `host_routes`).
async fn host_prs(State(ctx): State<ServerCtx>, req: Request) -> Response {
    let rec = match auth_plugin(&ctx, req.headers()).await {
        Ok(r) => r,
        Err(r) => return *r,
    };
    if let Err(r) = require_capability(&ctx, &rec, "repos").await {
        return *r;
    }
    let root = otto_state::UsersRepo::new(ctx.pool.clone())
        .active_root()
        .await;
    otto_git::serve_pr_read(std::sync::Arc::new(ctx), root, "/plugin-host", req).await
}

#[derive(Serialize)]
struct HostJiraAccount {
    id: String,
    label: String,
    base_url: String,
    email: String,
}

async fn host_jira_accounts(State(ctx): State<ServerCtx>, headers: HeaderMap) -> Response {
    let rec = match auth_plugin(&ctx, &headers).await {
        Ok(r) => r,
        Err(r) => return *r,
    };
    if let Err(r) = require_capability(&ctx, &rec, "jira").await {
        return *r;
    }
    match ctx.issues_store.list_all_accounts().await {
        // Jira credentials only — the host API hands plugins Atlassian
        // `email:token` pairs; a Linear key is not one.
        Ok(accts) => Json(
            accts
                .into_iter()
                .filter(|a| a.provider == otto_core::domain::IssueProviderKind::Jira)
                .map(|a| HostJiraAccount {
                    id: a.id.to_string(),
                    label: a.label,
                    base_url: a.base_url,
                    email: a.email,
                })
                .collect::<Vec<_>>(),
        )
        .into_response(),
        Err(e) => {
            tracing::error!(plugin = %rec.slug, "plugin host_jira_accounts failed: {e}");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal server error").into_response()
        }
    }
}

#[derive(Deserialize)]
struct AccountQuery {
    account: String,
}

#[derive(Serialize)]
struct HostJiraCreds {
    base_url: String,
    email: String,
    token: String,
}

/// Returns the Jira credentials (incl. token) for an account. The plugin is
/// trusted user-installed code; the token never leaves the loopback host API,
/// and every access is recorded in the audit log.
async fn host_jira_credentials(
    State(ctx): State<ServerCtx>,
    headers: HeaderMap,
    Query(q): Query<AccountQuery>,
) -> Response {
    let rec = match auth_plugin(&ctx, &headers).await {
        Ok(r) => r,
        Err(r) => return *r,
    };
    if let Err(r) = require_capability(&ctx, &rec, "jira:credentials").await {
        return *r;
    }
    let account = match ctx
        .issues_store
        .get_account(&otto_core::Id::from(q.account.as_str()))
        .await
    {
        Ok(a) => a,
        Err(_) => return (StatusCode::NOT_FOUND, "account not found").into_response(),
    };
    if account.provider != otto_core::domain::IssueProviderKind::Jira {
        return (StatusCode::NOT_FOUND, "not a Jira account").into_response();
    }
    let token = match otto_core::secrets::get_async(&ctx.secrets, &account.token_ref).await {
        Ok(Some(t)) => t,
        Ok(None) => return (StatusCode::NOT_FOUND, "token missing").into_response(),
        Err(e) => {
            tracing::error!(plugin = %rec.slug, account = %account.id, "plugin jira secret read failed: {e}");
            return (StatusCode::INTERNAL_SERVER_ERROR, "internal server error").into_response();
        }
    };
    audit(
        &ctx,
        None,
        "plugin.jira_credentials_read",
        &rec.slug,
        Some(serde_json::json!({ "account_id": account.id })),
    )
    .await;
    Json(HostJiraCreds {
        base_url: account.base_url,
        email: account.email,
        token,
    })
    .into_response()
}

#[derive(Deserialize)]
struct AgentRunReq {
    prompt: String,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    model: Option<String>,
    /// Agent CLI to run the prompt on: "claude" (default) uses the
    /// orchestrator's PTY driver; "codex" runs a headless `codex exec`. Lets
    /// plugins fan work out across every provider the user subscribes to.
    #[serde(default)]
    provider: Option<String>,
}

#[derive(Serialize)]
struct AgentRunResp {
    text: String,
}

async fn host_agents_run(
    State(ctx): State<ServerCtx>,
    headers: HeaderMap,
    Json(req): Json<AgentRunReq>,
) -> Response {
    let rec = match auth_plugin(&ctx, &headers).await {
        Ok(rec) => rec,
        Err(r) => return *r,
    };
    if let Err(r) = require_capability(&ctx, &rec, "agents").await {
        return *r;
    }
    // The prompt carries text the plugin collected (Jira, git…): untrusted,
    // tool-less turn unless the manifest opts into `agent_tools` (then only
    // in the plugin's data dir or a registered repo). See otto-orchestrator.
    let tools = load_manifest(Path::new(&rec.source)).is_ok_and(|m| m.agent_tools);
    let repos = if tools {
        ctx.git_store.list_all_repos().await.unwrap_or_default()
    } else {
        Vec::new()
    };
    let repos: Vec<String> = repos.into_iter().map(|r| r.path).collect();
    let data_dir = ctx.plugins.data_dir.join("plugins").join(&rec.slug);
    let scope = match otto_orchestrator::plugin_agent::plugin_agent_scope(
        tools,
        req.cwd.as_deref(),
        &data_dir,
        &repos,
        std::env::current_dir().ok().as_deref(),
    ) {
        Ok(scope) => scope,
        Err(e) => return (StatusCode::BAD_REQUEST, e).into_response(),
    };
    // No workspace context here (plugins are host-scoped), so resolve the default
    // agent through the global `default_provider` setting, else "claude".
    let provider = ctx
        .resolve_provider_or_fallback(None, req.provider.as_deref(), "plugins.host_agents_run")
        .await;
    let cwd = scope.cwd().map(|d| d.to_string_lossy().to_string());
    let detail = serde_json::json!({ "provider": provider, "agent_tools": tools, "cwd": cwd, "prompt_chars": req.prompt.len() });
    audit(&ctx, None, "plugin.agent_run", &rec.slug, Some(detail)).await;
    let run =
        ctx.orchestrator
            .run_plugin_agent(&provider, &req.prompt, req.model.as_deref(), &scope);
    match run.await {
        Ok(text) => Json(AgentRunResp { text }).into_response(),
        Err(e) => ApiError(e).into_response(),
    }
}

pub(crate) use otto_core::paths::copy_dir;

/// Atomically replace `dst` with staged directory `src` (both under `plugins_home`),
/// falling back to `copy_dir` if cross-device. Runs inside `crate::offload::blocking`.
#[allow(clippy::disallowed_methods)]
fn replace_dir(src: &Path, dst: &Path) -> Result<(), String> {
    if dst.exists() {
        std::fs::remove_dir_all(dst)
            .map_err(|e| format!("remove existing plugin dir {}: {e}", dst.display()))?;
    }
    match std::fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(_) => {
            copy_dir(src, dst)?;
            let _ = std::fs::remove_dir_all(src);
            Ok(())
        }
    }
}

#[cfg(test)]
mod proxy_timeout_tests {
    use super::*;

    #[tokio::test]
    async fn preview_is_read_only_and_install_requires_the_reviewed_manifest() {
        let repo = PluginsRepo::new(otto_state::db::test_pool().await);
        let mut manifest: PluginManifestFile = serde_json::from_value(serde_json::json!({
            "slug": "demo", "name": "Example", "exec": ["demo"]
        }))
        .unwrap();
        let mut req = InstallReq {
            source: "/tmp/a".to_owned(),
            expected_preview: None,
        };
        let preview = install_preview(&repo, &manifest, &req).await.unwrap();
        assert!(repo.get("demo").await.unwrap().is_none());
        req.expected_preview = Some(preview["preview_id"].as_str().unwrap().into());
        assert!(install_preview(&repo, &manifest, &req).await.is_ok());
        manifest.agent_tools = true;
        assert!(matches!(
            install_preview(&repo, &manifest, &req).await,
            Err(ApiError(Error::Conflict(_)))
        ));
        manifest.agent_tools = false;
        req.source = "/tmp/b".into();
        assert!(install_preview(&repo, &manifest, &req).await.is_err());
        assert!(repo.get("demo").await.unwrap().is_none());
    }

    #[test]
    fn a_ui_dir_outside_the_plugin_is_refused() {
        let src = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(src.path().join("ui")).unwrap();
        let source = src.path().to_string_lossy();
        let inside = src.path().join("ui").canonicalize().unwrap();
        assert!(ui_dir_inside_source(&source, &inside));
        for escape in ["/", ".."] {
            let c = src.path().join(escape).canonicalize().unwrap();
            assert!(!ui_dir_inside_source(&source, &c), "{escape}");
        }
    }

    #[tokio::test]
    async fn replacing_enabled_plugin_stops_old_process_and_disables_rotated_token() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        otto_state::migrator().run(&pool).await.unwrap();
        let repo = PluginsRepo::new(pool);
        let tmp = tempfile::tempdir().unwrap();
        let manager = PluginManager::new(
            repo.clone(),
            tmp.path().join("plugins"),
            tmp.path().into(),
            "http://127.0.0.1:1".into(),
        );
        let record = |token: &str, exec: &str| NewPlugin {
            slug: "fixture".into(),
            name: "Fixture".into(),
            icon: "box".into(),
            version: "1".into(),
            description: String::new(),
            source: tmp.path().to_string_lossy().into(),
            exec: vec![exec.into()],
            ui_dir: None,
            health: "/health".into(),
            token: token.into(),
        };
        repo.upsert(record("old", "/bin/sh")).await.unwrap();
        repo.set_enabled("fixture", true).await.unwrap();
        let child = Command::new("/bin/sh")
            .args(["-c", "exec sleep 60"])
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        manager.adopt("fixture", 1, "t", child);
        let _guard = manager.lifecycle.lock().await;
        let updated = manager
            .replace(record("new", "/missing/new-executable"))
            .await
            .unwrap();
        assert!(!updated.enabled);
        assert_eq!(updated.exec, ["/missing/new-executable"]);
        assert!(manager.port_of("fixture").is_none());
        assert!(repo.find_enabled_by_token("old").await.unwrap().is_none());
        assert!(repo.find_enabled_by_token("new").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn delayed_startup_preserves_early_enable_and_explicit_restart_still_replaces_it() {
        let repo = PluginsRepo::new(otto_state::db::test_pool().await);
        let tmp = tempfile::tempdir().unwrap();
        let manager = PluginManager::new(
            repo.clone(),
            tmp.path().join("plugins"),
            tmp.path().into(),
            "http://127.0.0.1:1".into(),
        );
        for slug in ["early", "pending", "disabled"] {
            repo.upsert(NewPlugin {
                slug: slug.into(),
                name: slug.into(),
                icon: "box".into(),
                version: "1".into(),
                description: String::new(),
                source: tmp.path().to_string_lossy().into(),
                exec: vec!["/bin/sleep".into(), "60".into()],
                ui_dir: None,
                health: "/health".into(),
                token: slug.into(),
            })
            .await
            .unwrap();
        }
        repo.set_enabled("pending", true).await.unwrap();
        let generation = || manager.running.lock().unwrap()["early"].generation;
        {
            let _guard = manager.lifecycle.lock().await;
            manager.enable("early").await.unwrap();
        }
        let original = generation();
        manager.start_enabled().await;
        let recovered = generation();
        let pending = manager.port_of("pending");
        let disabled = manager.port_of("disabled");
        {
            let _guard = manager.lifecycle.lock().await;
            manager.restart("early").await.unwrap();
        }
        let restarted = generation();
        manager.stop_all().await;
        assert_eq!(recovered, original, "startup interrupted an early enable");
        assert!(pending.is_some());
        assert!(disabled.is_none());
        assert_ne!(restarted, recovered);
    }

    #[tokio::test]
    async fn exited_plugin_enable_rolls_back_but_slow_live_start_is_allowed() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        otto_state::migrator().run(&pool).await.unwrap();
        let repo = PluginsRepo::new(pool);
        let tmp = tempfile::tempdir().unwrap();
        let manager = PluginManager::new(
            repo.clone(),
            tmp.path().join("plugins"),
            tmp.path().into(),
            "http://127.0.0.1:1".into(),
        );
        for (slug, script) in [("exited", "exit 7"), ("slow", "exec sleep 60")] {
            repo.upsert(NewPlugin {
                slug: slug.into(),
                name: slug.into(),
                icon: "box".into(),
                version: "1".into(),
                description: String::new(),
                source: tmp.path().to_string_lossy().into(),
                exec: vec!["/bin/sh".into(), "-c".into(), script.into()],
                ui_dir: None,
                health: "/health".into(),
                token: slug.into(),
            })
            .await
            .unwrap();
        }
        let error = manager.enable("exited").await.unwrap_err();
        assert!(error.to_string().contains("exited"), "{error}");
        assert!(!repo.get("exited").await.unwrap().unwrap().enabled);
        assert!(manager.port_of("exited").is_none());
        let slow = manager.enable("slow").await.unwrap();
        assert!(slow.enabled);
        assert!(manager.port_of("slow").is_some());
        manager.stop("slow").await;
        assert!(manager.port_of("slow").is_none());
    }

    /// The watcher's guarded removal: a stale generation leaves the newer
    /// spawn's entry published; only the owning generation removes it.
    #[tokio::test]
    async fn only_the_owning_generation_unpublishes_a_port() {
        let entry = |generation| {
            let (stop, _rx) = tokio::sync::oneshot::channel::<()>();
            RunningPlugin {
                port: 7,
                token: String::new(),
                pid: None,
                started_at: chrono::Utc::now(),
                generation,
                stop,
                watcher: tokio::spawn(async {}),
            }
        };
        let mut map = HashMap::new();
        map.insert("p".to_string(), entry(5));
        assert!(!remove_if_generation(&mut map, "p", 4), "stale watcher");
        assert_eq!(map.get("p").map(|r| r.generation), Some(5));
        assert!(!remove_if_generation(&mut map, "other", 5));
        assert!(remove_if_generation(&mut map, "p", 5));
        assert!(map.is_empty());
    }

    #[tokio::test]
    async fn a_crashed_sidecar_is_reaped_and_unpublished() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        otto_state::migrator().run(&pool).await.unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let manager = PluginManager::new(
            PluginsRepo::new(pool),
            tmp.path().join("plugins"),
            tmp.path().into(),
            "http://127.0.0.1:1".into(),
        );
        let crashing = Command::new("/bin/sh")
            .args(["-c", "sleep 0.2; exit 3"])
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        manager.adopt("crashy", 41_000, "t", crashing);
        assert_eq!(manager.port_of("crashy"), Some(41_000));
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while manager.port_of("crashy").is_some() {
            assert!(
                std::time::Instant::now() < deadline,
                "a dead sidecar's port must stop being proxied"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        // The admin list now says why it is down.
        let (running, last_error) = manager.runtime_of("crashy");
        assert!(!running);
        assert!(
            last_error
                .as_deref()
                .is_some_and(|e| e.contains("exited unexpectedly")),
            "{last_error:?}"
        );
        // A newer spawn's entry survives an older watcher's exit (the guard
        // itself is unit-tested in `only_the_owning_generation_unpublishes_a_port`).
        let old = Command::new("/bin/sh")
            .args(["-c", "sleep 0.2; exit 3"])
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        manager.adopt("again", 1, "t", old);
        let fresh = Command::new("/bin/sh")
            .args(["-c", "exec sleep 60"])
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        manager.adopt("again", 2, "t", fresh);
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert_eq!(manager.port_of("again"), Some(2));
        manager.stop("again").await;
        assert!(manager.port_of("again").is_none());
    }

    /// A crash changes the plugin list with nobody's request behind it, so the
    /// watcher announces it: once, id-less, and never for a requested stop.
    #[tokio::test]
    async fn a_crash_is_announced_once_and_a_stop_is_not() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let (tx, mut rx) = tokio::sync::broadcast::channel(8);
        let manager = PluginManager::new(
            PluginsRepo::new(pool),
            tmp.path().join("plugins"),
            tmp.path().into(),
            "http://127.0.0.1:1".into(),
        )
        .with_events(tx);
        let sh = |script: &str| {
            Command::new("/bin/sh")
                .args(["-c", script])
                .kill_on_drop(true)
                .spawn()
                .unwrap()
        };
        manager.adopt("stopped", 1, "t", sh("exec sleep 60"));
        manager.stop("stopped").await;
        manager.adopt("crashy", 2, "t", sh("sleep 0.2; exit 3"));
        let event = tokio::time::timeout(Duration::from_secs(10), rx.recv())
            .await
            .expect("the crash is announced")
            .unwrap();
        // What the refetch then reads: down, with the reason.
        let (running, last_error) = manager.runtime_of("crashy");
        assert!(!running && last_error.is_some(), "{last_error:?}");
        assert_eq!(
            serde_json::to_value(&event).unwrap(),
            serde_json::json!({"type": "resource_changed", "kind": "plugin", "op": "updated"})
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(rx.try_recv().is_err(), "announced once");
    }

    /// The proxy authenticates itself to the sidecar with the plugin's token.
    #[tokio::test]
    async fn the_proxy_route_carries_the_plugins_token() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let manager = PluginManager::new(
            PluginsRepo::new(pool),
            tmp.path().join("plugins"),
            tmp.path().into(),
            "http://127.0.0.1:1".into(),
        );
        let child = Command::new("/bin/sh")
            .args(["-c", "exec sleep 60"])
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        manager.adopt("tok", 9, "secret-token", child);
        assert_eq!(manager.route_of("tok"), Some((9, "secret-token".into())));
        manager.stop("tok").await;
        assert_eq!(manager.route_of("tok"), None);
    }

    #[test]
    fn manifest_agent_tools_is_opt_in() {
        let tmp = tempfile::tempdir().unwrap();
        let write = |extra: &str| {
            let m = format!(r#"{{"slug":"p","name":"P","exec":["node"]{extra}}}"#);
            std::fs::write(tmp.path().join("otto-plugin.json"), m).unwrap();
            load_manifest(tmp.path()).unwrap().agent_tools
        };
        assert!(!write(""));
        assert!(write(r#","agent_tools":true"#));
    }

    /// A sidecar that accepts and then never answers (the SI-08 hang).
    async fn hung_listener() -> (u16, tokio::task::JoinHandle<()>) {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let h = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((sock, _)) = l.accept().await {
                held.push(sock); // keep it open, say nothing
            }
        });
        (port, h)
    }

    #[tokio::test]
    async fn a_hung_plugin_gets_504_after_the_deadline() {
        let (port, h) = hung_listener().await;
        let client = proxy_client(Duration::from_millis(500), Duration::from_millis(300));
        let started = std::time::Instant::now();
        let resp = forward(client.get(format!("http://127.0.0.1:{port}/x"))).await;
        assert_eq!(resp.status(), StatusCode::GATEWAY_TIMEOUT);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "bounded by the deadline"
        );
        h.abort();
    }

    #[tokio::test]
    async fn oversized_plugin_responses_are_rejected_before_publication() {
        for chunked in [false, true] {
            for size in [16usize, 17] {
                let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let port = l.local_addr().unwrap().port();
                let peer = tokio::spawn(async move {
                    use tokio::io::{AsyncReadExt, AsyncWriteExt};
                    let (mut socket, _) = l.accept().await.unwrap();
                    let mut request = Vec::new();
                    while !request.ends_with(b"\r\n\r\n") {
                        request.push(socket.read_u8().await.unwrap());
                        assert!(request.len() <= 8192, "fixture request header too large");
                    }
                    let framing = if chunked {
                        "Transfer-Encoding: chunked\r\n".to_string()
                    } else {
                        format!("Content-Length: {size}\r\n")
                    };
                    socket.write_all(format!("HTTP/1.1 201 Created\r\nContent-Type: application/json\r\n{framing}\r\n").as_bytes()).await.unwrap();
                    let body = "x".repeat(size);
                    let wire = if chunked {
                        format!("{size:x}\r\n{body}\r\n0\r\n\r\n")
                    } else {
                        body
                    };
                    let _ = socket.write_all(wire.as_bytes()).await;
                });
                let client = proxy_client(PROXY_CONNECT_TIMEOUT, PROXY_TIMEOUT);
                let response =
                    forward_with_limit(client.get(format!("http://127.0.0.1:{port}/data")), 16)
                        .await;
                assert_eq!(
                    response.status(),
                    if size > 16 {
                        StatusCode::BAD_GATEWAY
                    } else {
                        StatusCode::CREATED
                    },
                    "chunked={chunked}, size={size}"
                );
                if size == 16 {
                    assert_eq!(response.headers()["content-type"], "application/json");
                    assert_eq!(
                        axum::body::to_bytes(response.into_body(), 32)
                            .await
                            .unwrap()
                            .len(),
                        16
                    );
                }
                peer.await.unwrap();
            }
        }
    }

    /// Only the leading `[/api/v1]/plugins/<slug>/` is the route: a later
    /// `/plugins/` belongs to the sidecar's own path.
    #[test]
    fn only_the_route_prefix_is_split_off() {
        let split = |p: &str| split_plugin_path(p);
        let pair = |a: &str, b: &str| Some((a.to_string(), b.to_string()));
        assert_eq!(split("/api/v1/plugins/tp/a/b"), pair("tp", "a/b"));
        assert_eq!(split("/plugins/tp"), pair("tp", ""));
        assert_eq!(
            split("/plugins/tp/x/plugins/other/y"),
            pair("tp", "x/plugins/other/y")
        );
        assert_eq!(split("/api/v1/plugins/"), None);
        assert_eq!(split("/elsewhere/plugins/tp/x"), None);
    }

    /// Caching/download headers pass both ways; everything else stays put.
    #[tokio::test]
    async fn only_allowlisted_headers_are_relayed() {
        let mut inbound = HeaderMap::new();
        inbound.insert("if-none-match", HeaderValue::from_static("\"v1\""));
        inbound.insert("cookie", HeaderValue::from_static("session=x"));
        let pass = passed_headers(&inbound, &["content-type", "accept", "if-none-match"]);
        assert_eq!(pass, vec![("if-none-match", b"\"v1\"".to_vec())]);

        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let h = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            if let Ok((mut s, _)) = l.accept().await {
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf).await;
                let _ = s
                    .write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/csv\r\netag: \"e1\"\r\ncontent-disposition: attachment\r\nset-cookie: a=b\r\ncontent-length: 2\r\n\r\nok")
                    .await;
            }
        });
        let client = proxy_client(PROXY_CONNECT_TIMEOUT, PROXY_TIMEOUT);
        let resp = forward(client.get(format!("http://127.0.0.1:{port}/x"))).await;
        assert_eq!(resp.headers()["content-type"], "text/csv");
        assert_eq!(resp.headers()["etag"], "\"e1\"");
        assert_eq!(resp.headers()["content-disposition"], "attachment");
        assert!(resp.headers().get("set-cookie").is_none());
        h.abort();
    }

    #[tokio::test]
    async fn a_live_plugin_is_relayed() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let h = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            if let Ok((mut s, _)) = l.accept().await {
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf).await;
                let _ = s
                    .write_all(b"HTTP/1.1 201 Created\r\ncontent-type: text/plain\r\ncontent-length: 2\r\n\r\nok")
                    .await;
            }
        });
        let client = proxy_client(PROXY_CONNECT_TIMEOUT, PROXY_TIMEOUT);
        let resp = forward(client.get(format!("http://127.0.0.1:{port}/x"))).await;
        assert_eq!(resp.status(), StatusCode::CREATED);
        let body = axum::body::to_bytes(resp.into_body(), 1024).await.unwrap();
        assert_eq!(&body[..], b"ok");
        h.abort();
    }

    /// A plugin sidecar returning 302/307 MUST NOT cause ottod to follow the
    /// redirect (SSRF) or forward `x-otto-plugin-token` to the redirect target.
    #[tokio::test]
    async fn proxy_client_does_not_follow_redirects_or_leak_plugin_token() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let target_hit = Arc::new(AtomicBool::new(false));
        let target_hit_bg = Arc::clone(&target_hit);
        let target = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target_port = target.local_addr().unwrap().port();
        let target_task = tokio::spawn(async move {
            if let Ok((mut s, _)) = target.accept().await {
                target_hit_bg.store(true, Ordering::SeqCst);
                let mut buf = [0u8; 512];
                let _ = s.read(&mut buf).await;
                let _ = s
                    .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 6\r\n\r\nsecret")
                    .await;
            }
        });

        let sidecar = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let sidecar_port = sidecar.local_addr().unwrap().port();
        let sidecar_task = tokio::spawn(async move {
            if let Ok((mut s, _)) = sidecar.accept().await {
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{target_port}/steal\r\nContent-Length: 0\r\n\r\n"
                );
                let _ = s.write_all(resp.as_bytes()).await;
            }
        });

        let client = proxy_client(PROXY_CONNECT_TIMEOUT, PROXY_TIMEOUT);
        let resp = forward(
            client
                .get(format!("http://127.0.0.1:{sidecar_port}/x"))
                .header("x-otto-plugin-token", "live-secret-token"),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::FOUND);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            !target_hit.load(Ordering::SeqCst),
            "redirect target must never be contacted by proxy_client"
        );
        target_task.abort();
        sidecar_task.abort();
    }

    #[tokio::test]
    async fn running_ephemeral_token_authenticates_and_capabilities_are_enforced() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let manager = PluginManager::new(
            PluginsRepo::new(pool),
            tmp.path().join("plugins"),
            tmp.path().into(),
            "http://127.0.0.1:1".into(),
        );
        let tok = mint_plugin_token();
        assert_eq!(tok.len(), 64);
        assert_ne!(tok, mint_plugin_token());

        let child = Command::new("/bin/sh")
            .args(["-c", "exec sleep 60"])
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        manager.adopt("ephem", 9, &tok, child);
        assert_eq!(
            manager.slug_for_running_token(&tok).as_deref(),
            Some("ephem")
        );
        assert_eq!(manager.slug_for_running_token("wrong"), None);
        manager.stop("ephem").await;
        assert_eq!(manager.slug_for_running_token(&tok), None);

        // Capability allow-list enforcement when declared in manifest.
        std::fs::write(
            tmp.path().join("otto-plugin.json"),
            r#"{"slug":"ephem","name":"E","exec":["node"],"capabilities":["repos"]}"#,
        )
        .unwrap();
        let rec = PluginRecord {
            slug: "ephem".into(),
            name: "E".into(),
            icon: "box".into(),
            version: "1".into(),
            description: String::new(),
            source: tmp.path().to_string_lossy().into(),
            exec: vec!["node".into()],
            ui_dir: None,
            health: "/health".into(),
            enabled: true,
            token: String::new(),
            installed_at: String::new(),
        };
        assert!(plugin_allows_capability(&rec, "repos"));
        assert!(!plugin_allows_capability(&rec, "jira:credentials"));
        assert!(!plugin_allows_capability(&rec, "agents"));

        // Corrupt on-disk manifest MUST fail closed.
        std::fs::write(tmp.path().join("otto-plugin.json"), "{not-valid-json").unwrap();
        assert!(!plugin_allows_capability(&rec, "repos"));
        assert!(!plugin_allows_capability(&rec, "jira:credentials"));

        // The desktop shell (tauri://localhost) frames plugin pages from the
        // daemon origin: without it every plugin renders blank in the app.
        assert!(PLUGIN_UI_CSP
            .contains("frame-ancestors 'self' tauri://localhost http://tauri.localhost"));
        assert!(PLUGIN_UI_CSP.contains("object-src 'none'"));
    }

    #[tokio::test]
    async fn stop_all_terminates_running_sidecars_and_replace_dir_overwrites() {
        let tmp = tempfile::tempdir().unwrap();
        let pool = otto_state::db::test_pool().await;
        let manager = PluginManager::new(
            PluginsRepo::new(pool),
            tmp.path().join("plugins"),
            tmp.path().into(),
            "http://127.0.0.1:1".into(),
        );
        for slug in ["alpha", "beta"] {
            let child = Command::new("/bin/sh")
                .args(["-c", "exec sleep 60"])
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            manager.adopt(slug, 9, &mint_plugin_token(), child);
        }
        assert!(manager.runtime_of("alpha").0);
        assert!(manager.runtime_of("beta").0);
        manager.stop_all().await;
        assert!(!manager.runtime_of("alpha").0);
        assert!(!manager.runtime_of("beta").0);

        let dst = tmp.path().join("installed");
        let src = tmp.path().join("staged");
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(dst.join("old.txt"), "old").unwrap();
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("new.txt"), "new").unwrap();
        replace_dir(&src, &dst).unwrap();
        assert!(!dst.join("old.txt").exists());
        assert_eq!(std::fs::read_to_string(dst.join("new.txt")).unwrap(), "new");
        assert!(!src.exists());
    }

    #[tokio::test]
    async fn plugin_logs_ring_buffer_is_bounded_and_snapshot_tracks_telemetry() {
        let tmp = tempfile::tempdir().unwrap();
        let pool = otto_state::db::test_pool().await;
        let manager = PluginManager::new(
            PluginsRepo::new(pool),
            tmp.path().join("plugins"),
            tmp.path().into(),
            "http://127.0.0.1:1".into(),
        );
        // Ring buffer caps at MAX_LOG_LINES and truncates overlong lines safely.
        for i in 0..(MAX_LOG_LINES + 25) {
            push_plugin_log(&manager.logs, "demo", "stdout", &format!("line-{i}"));
        }
        let all = manager.logs_of("demo", MAX_LOG_LINES + 50);
        assert_eq!(all.len(), MAX_LOG_LINES);
        assert_eq!(all.first().unwrap().line, "line-25");
        assert_eq!(
            all.last().unwrap().line,
            format!("line-{}", MAX_LOG_LINES + 24)
        );
        let tail5 = manager.logs_of("demo", 5);
        assert_eq!(tail5.len(), 5);

        let huge = "x".repeat(MAX_LOG_LINE_BYTES + 200);
        push_plugin_log(&manager.logs, "demo", "stderr", &huge);
        let last = manager.logs_of("demo", 1).pop().unwrap();
        assert_eq!(last.stream, "stderr");
        assert!(last.line.len() <= MAX_LOG_LINE_BYTES + 4);

        // Snapshot tracks disabled / stopped / error / running + pid + restart_count.
        assert_eq!(manager.snapshot_of("demo", false).health_status, "disabled");
        assert_eq!(manager.snapshot_of("demo", true).health_status, "stopped");
        manager.set_last_error("demo", "boom".into());
        assert_eq!(manager.snapshot_of("demo", true).health_status, "error");

        let child = Command::new("/bin/sh")
            .args(["-c", "exec sleep 60"])
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let expected_pid = child.id();
        manager.adopt("demo", 9, &mint_plugin_token(), child);
        let live = manager.snapshot_of("demo", true);
        assert!(live.running);
        assert_eq!(live.health_status, "running");
        assert_eq!(live.pid, expected_pid);
        assert!(live.started_at.is_some());
        assert!(live.uptime_secs.is_some());
        manager.stop_all().await;
    }
}
