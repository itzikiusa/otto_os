//! External plugin lifecycle, installation, and in-memory session state.
//! The server authorizes requests before entering the management lifecycle.

use std::collections::{HashMap, HashSet};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use tokio::process::{Child, Command};

use otto_agent_run::offload;
use otto_core::paths::copy_dir;
use otto_core::Error;
use otto_state::{NewPlugin, PluginRecord, PluginsRepo};

use crate::transport::{proxy_client, PROXY_CONNECT_TIMEOUT, PROXY_TIMEOUT};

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
    /// Explicit capability allow-list for `/plugin-host/*` endpoints
    /// (e.g. `"repos:read"`, `"repos:prs:read"`, `"jira:accounts:read"`,
    /// `"jira:proxy:read"`, `"jira:proxy"`, `"agents:run"`).
    ///
    /// **Fail-closed (OT-24.27):** when omitted or empty, NO host-API
    /// capabilities are granted. Raw `"jira:credentials"` is never implied by
    /// `"jira"` or `"jira:proxy"` and must be explicitly declared.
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

/// Prefix for short-lived, single-plugin iframe tokens (OT-24.27).
/// Distinct from master Otto bearer tokens so an iframe token can NEVER be
/// replayed against `/api/v1/*` or another plugin's proxy.
const IFRAME_TOKEN_PREFIX: &str = "otto_pf_";
const IFRAME_TOKEN_TTL: Duration = Duration::from_secs(30 * 60);
const MAX_IFRAME_TOKENS: usize = 512;

fn mint_iframe_token_secret() -> String {
    format!("{IFRAME_TOKEN_PREFIX}{}", mint_plugin_token())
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

pub fn evict_plugin_cache(slug: &str) {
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

/// Check whether a declared capability list permits `operation` (OT-24.27).
///
/// Fine-grained operation names (`repos:read`, `repos:prs:read`,
/// `jira:accounts:read`, `jira:proxy:read`, `jira:proxy:write`, `agents:run`)
/// allow scoping a plugin down to a single read-only operation. Coarse names
/// (`repos`, `jira`, `jira:proxy`, `agents`) cover their respective operations
/// EXCEPT raw `"jira:credentials"`, which is ONLY permitted when explicitly
/// declared verbatim.
fn operation_permitted(declared: &[String], operation: &str) -> bool {
    let has = |cap: &str| declared.iter().any(|c| c == cap);
    if has(operation) {
        return true;
    }
    match operation {
        "repos:read" | "repos:prs:read" => has("repos"),
        "jira:accounts:read" => has("jira"),
        "jira:proxy:read" => has("jira:proxy") || has("jira:proxy:write"),
        "jira:proxy:write" => has("jira:proxy"),
        "agents:run" => has("agents"),
        // Raw credential export is NEVER implied by coarse capabilities.
        "jira:credentials" => false,
        _ => false,
    }
}

/// Parent coarse capability for revocation matching (revoking `"jira"` or
/// `"jira:proxy"` also immediately revokes its child operations).
fn parent_capability(operation: &str) -> Option<&'static str> {
    match operation {
        "repos:read" | "repos:prs:read" => Some("repos"),
        "jira:accounts:read" => Some("jira"),
        "jira:proxy:read" | "jira:proxy:write" => Some("jira:proxy"),
        "agents:run" => Some("agents"),
        _ => None,
    }
}

/// Fail-closed manifest capability check (OT-24.27): when `capabilities` is
/// omitted, empty, or the manifest is missing/corrupt, EVERY capability is
/// denied.
fn plugin_allows_capability(rec: &PluginRecord, capability: &str) -> bool {
    plugin_meta_for(rec)
        .capabilities
        .as_deref()
        .is_some_and(|caps| operation_permitted(caps, capability))
}

/// Live capability check combining fail-closed manifest declarations with
/// live administrator revocations (no restart required).
pub fn plugin_allows_capability_live(
    manager: &PluginManager,
    rec: &PluginRecord,
    capability: &str,
) -> bool {
    if manager.is_capability_revoked(&rec.slug, capability) {
        return false;
    }
    plugin_allows_capability(rec, capability)
}

fn default_icon() -> String {
    "box".into()
}

pub fn valid_slug(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && s.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
}

pub fn load_manifest(dir: &Path) -> Result<PluginManifestFile, String> {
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
type RevokedCapabilities = std::sync::Arc<Mutex<HashMap<String, HashSet<String>>>>;

#[derive(Clone, Debug)]
pub struct IframeSession {
    slug: String,
    pub user_id: String,
    pub user_display_name: String,
    can_edit: bool,
    expires_at: chrono::DateTime<chrono::Utc>,
}

type IframeTokens = std::sync::Arc<Mutex<HashMap<String, IframeSession>>>;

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
    /// Per-plugin live capability revocations (take effect immediately without restart).
    revoked_capabilities: RevokedCapabilities,
    /// Short-lived, single-plugin iframe session tokens (isolated from master Otto tokens).
    iframe_tokens: IframeTokens,
    /// Source of [`RunningPlugin::generation`].
    generations: std::sync::atomic::AtomicU64,
    /// Serialize management transitions, including copying replacement files.
    lifecycle: tokio::sync::Mutex<()>,
    http: reqwest::Client,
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
            revoked_capabilities: RevokedCapabilities::default(),
            iframe_tokens: IframeTokens::default(),
            generations: std::sync::atomic::AtomicU64::new(0),
            lifecycle: tokio::sync::Mutex::new(()),
            http: proxy_client(PROXY_CONNECT_TIMEOUT, PROXY_TIMEOUT),
        }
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
        let data_dir = self.plugin_data_dir(&p.slug);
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

    /// Revoke one or more capabilities (or `"*"` for all) for `slug` live,
    /// without restarting the sidecar (OT-24.27).
    pub fn revoke_capabilities<I, S>(&self, slug: &str, caps: I)
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut map = self
            .revoked_capabilities
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let entry = map.entry(slug.to_string()).or_default();
        for c in caps {
            entry.insert(c.into());
        }
    }

    /// Clear live capability revocations for `slug` (e.g. on explicit re-enable).
    pub fn clear_revoked_capabilities(&self, slug: &str) {
        self.revoked_capabilities
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(slug);
    }

    /// Whether `capability` has been revoked live for `slug`.
    pub fn is_capability_revoked(&self, slug: &str, capability: &str) -> bool {
        let map = self
            .revoked_capabilities
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let Some(revoked) = map.get(slug) else {
            return false;
        };
        if revoked.contains("*") || revoked.contains(capability) {
            return true;
        }
        parent_capability(capability).is_some_and(|p| revoked.contains(p))
    }

    /// Mint a short-lived, slug-scoped token for the plugin's UI iframe
    /// (OT-24.27). The iframe receives ONLY this token — never the viewer's
    /// master Otto bearer token.
    pub fn mint_iframe_token(
        &self,
        slug: &str,
        user: &otto_core::domain::User,
        can_edit: bool,
    ) -> (String, chrono::DateTime<chrono::Utc>) {
        let token = mint_iframe_token_secret();
        let now = chrono::Utc::now();
        let expires_at = now
            + chrono::Duration::from_std(IFRAME_TOKEN_TTL)
                .unwrap_or_else(|_| chrono::Duration::minutes(30));
        let session = IframeSession {
            slug: slug.to_string(),
            user_id: user.id.clone(),
            user_display_name: user.display_name.clone(),
            can_edit,
            expires_at,
        };
        let mut map = self.iframe_tokens.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, s| s.expires_at > now);
        if map.len() >= MAX_IFRAME_TOKENS {
            if let Some(oldest_key) = map
                .iter()
                .min_by_key(|(_, s)| s.expires_at)
                .map(|(k, _)| k.clone())
            {
                map.remove(&oldest_key);
            }
        }
        map.insert(token.clone(), session);
        (token, expires_at)
    }

    /// Verify a plugin iframe token for `slug` using constant-time comparison,
    /// enforcing slug binding, expiration, and read-only (`can_edit`) scope.
    pub fn verify_iframe_token(
        &self,
        slug: &str,
        token: &str,
        is_write: bool,
    ) -> Result<IframeSession, StatusCode> {
        if !token.starts_with(IFRAME_TOKEN_PREFIX) {
            return Err(StatusCode::UNAUTHORIZED);
        }
        let now = chrono::Utc::now();
        let map = self.iframe_tokens.lock().unwrap_or_else(|e| e.into_inner());
        let mut matched: Option<IframeSession> = None;
        for (stored, session) in map.iter() {
            if ct_eq(stored.as_bytes(), token.as_bytes()) {
                matched = Some(session.clone());
            }
        }
        let Some(session) = matched else {
            return Err(StatusCode::UNAUTHORIZED);
        };
        if session.slug != slug || session.expires_at <= now {
            return Err(StatusCode::UNAUTHORIZED);
        }
        if is_write && !session.can_edit {
            return Err(StatusCode::FORBIDDEN);
        }
        Ok(session)
    }

    /// Immediately invalidate every live iframe session token for `slug`.
    pub fn revoke_iframe_tokens(&self, slug: &str) -> usize {
        let mut map = self.iframe_tokens.lock().unwrap_or_else(|e| e.into_inner());
        let before = map.len();
        map.retain(|_, s| s.slug != slug);
        before.saturating_sub(map.len())
    }

    /// Caller holds the lifecycle lock. Enable only survives a viable startup.
    async fn enable(&self, slug: &str) -> otto_core::Result<PluginRecord> {
        let rec = self
            .repo
            .get(slug)
            .await?
            .ok_or_else(|| Error::NotFound(format!("plugin {slug}")))?;
        self.clear_revoked_capabilities(slug);
        evict_plugin_cache(slug);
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
        self.revoke_iframe_tokens(slug);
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
        self.iframe_tokens
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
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
    pub fn slug_for_running_token(&self, token: &str) -> Option<String> {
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
pub const PLUGIN_UI_CSP: &str = "default-src 'self'; \
    script-src 'self' 'unsafe-inline'; \
    style-src 'self' 'unsafe-inline'; \
    img-src 'self' data: blob:; \
    font-src 'self' data:; \
    connect-src 'self' blob: data:; \
    object-src 'none'; \
    base-uri 'self'; \
    form-action 'self'; \
    frame-ancestors 'self' tauri://localhost http://tauri.localhost";

/// Resolve UI content only within the canonical source directory. Call on a blocking worker.
pub fn resolve_plugin_asset(
    rec: &PluginRecord,
    rel: &str,
) -> Result<(PathBuf, std::fs::Metadata), StatusCode> {
    let (c_base, inside) = plugin_meta_for(rec)
        .canon_ui_dir
        .ok_or(StatusCode::NOT_FOUND)?;
    let c_target = c_base
        .join(rel)
        .canonicalize()
        .map_err(|_| StatusCode::NOT_FOUND)?;
    if !inside || !c_target.starts_with(&c_base) {
        return Err(StatusCode::FORBIDDEN);
    }
    let meta = std::fs::metadata(&c_target).map_err(|_| StatusCode::NOT_FOUND)?;

    Ok((c_target, meta))
}

#[derive(Serialize)]
pub struct PluginNav {
    slug: String,
    name: String,
    icon: String,
    has_ui: bool,
    /// Whether its service (sidecar) is up. The page is served statically
    /// either way, so the frame uses this to show "service stopped" instead
    /// of a page whose every call 502s. (The cause is admin-only.)
    running: bool,
}

/// One `GET /api/v1/plugin-admin` row: the stored record plus the sidecar's
/// live state, so an enabled plugin whose service failed to start or died is
/// shown as "not running — <cause>" instead of just "Enabled".
#[derive(Serialize)]
pub struct PluginAdminRow {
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
    pub fn from_record(manager: &PluginManager, record: PluginRecord) -> Self {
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

#[derive(Serialize)]
pub struct PluginLogsResp {
    slug: String,
    running: bool,
    pid: Option<u32>,
    lines: Vec<PluginLogLine>,
}

impl PluginManager {
    pub async fn enabled_plugins(&self) -> otto_core::Result<Vec<PluginNav>> {
        let list = self.repo().list_enabled().await?;
        Ok(list
            .into_iter()
            .map(|p| PluginNav {
                running: self.runtime_of(&p.slug).0,
                slug: p.slug,
                name: p.name,
                icon: p.icon,
                has_ui: p.ui_dir.is_some(),
            })
            .collect())
    }

    pub async fn plugin_logs(
        &self,
        slug: String,
        limit: Option<usize>,
    ) -> otto_core::Result<PluginLogsResp> {
        let rec = self
            .repo
            .get(&slug)
            .await?
            .ok_or_else(|| Error::NotFound(format!("plugin {slug}")))?;
        let snap = self.snapshot_of(&slug, rec.enabled);
        let lines = self.logs_of(&slug, limit.unwrap_or(MAX_LOG_LINES));
        Ok(PluginLogsResp {
            slug,
            running: snap.running,
            pid: snap.pid,
            lines,
        })
    }

    pub fn plugin_data_dir(&self, slug: &str) -> PathBuf {
        self.data_dir.join("plugins").join(slug)
    }

    /// Forward an authorized request to a live sidecar without exporting its token.
    pub async fn forward_request(
        &self,
        slug: &str,
        rest: &str,
        req: axum::extract::Request,
        user: Option<(String, String)>,
    ) -> axum::response::Response {
        use axum::response::IntoResponse;
        let Some((port, token)) = self.route_of(slug) else {
            return (StatusCode::BAD_GATEWAY, "plugin not running").into_response();
        };
        crate::transport::relay(&self.http, port, token, rest, req, user).await
    }

    /// Serialize changes through the end of the caller's audit, including file staging.
    pub async fn manage(&self) -> PluginManagement<'_> {
        PluginManagement {
            manager: self,
            _guard: self.lifecycle.lock().await,
        }
    }
}

/// Only the holder of the lifecycle lock may replace, enable, restart or remove a plugin.
pub struct PluginManagement<'a> {
    manager: &'a PluginManager,
    _guard: tokio::sync::MutexGuard<'a, ()>,
}

impl PluginManagement<'_> {
    pub async fn restart(&self, slug: &str) -> otto_core::Result<PluginRecord> {
        self.manager.restart(slug).await
    }

    pub async fn enable(&self, slug: &str) -> otto_core::Result<PluginRecord> {
        self.manager.enable(slug).await
    }

    pub async fn disable(&self, slug: &str) -> otto_core::Result<()> {
        self.manager.repo.set_enabled(slug, false).await?;
        self.manager.stop(slug).await;
        evict_plugin_cache(slug);
        Ok(())
    }

    pub async fn remove(&self, slug: &str) -> otto_core::Result<()> {
        self.manager.stop(slug).await;
        self.manager.repo.delete(slug).await?;
        evict_plugin_cache(slug);
        Ok(())
    }

    /// Stage a source and validate its preview before stopping the current sidecar.
    pub async fn install<const PREVIEW: bool>(
        &self,
        req: &InstallReq,
    ) -> otto_core::Result<InstallOutcome> {
        let manager = self.manager;
        let home = manager.plugins_home().to_path_buf();
        tokio::fs::create_dir_all(&home).await.ok();

        // Resolve the source into home/<slug>.
        let src = req.source.trim();
        let dir =
            if src.starts_with("http://") || src.starts_with("https://") || src.ends_with(".git") {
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
                    .ok_or_else(|| Error::Invalid(format!("unsafe repo name '{name}'")))?;
                let dest = home.join(name);
                // Clone into a fresh staging directory first so a failed network clone
                // never clobbers an existing installation, and reinstalling an existing
                // git-URL plugin cleanly replaces `home/<name>` (matching local-path).
                static CLONE_SEQ: std::sync::atomic::AtomicU64 =
                    std::sync::atomic::AtomicU64::new(0);
                let seq = CLONE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let staging = home.join(format!(".clone-{name}-{}-{seq}", std::process::id()));
                let _ = tokio::fs::remove_dir_all(&staging).await;
                let clone_url = otto_netguard::check_https_url(src)
                    .await
                    .map_err(|e| Error::Invalid(format!("plugin source: {e}")))?;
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
                let failed =
                    match tokio::time::timeout(std::time::Duration::from_secs(60), clone).await {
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
                    return Err(e);
                }
                let staged_manifest = match load_manifest(&staging) {
                    Ok(m) => m,
                    Err(e) => {
                        let _ = tokio::fs::remove_dir_all(&staging).await;
                        return Err(Error::Invalid(e));
                    }
                };
                if PREVIEW || req.expected_preview.is_some() {
                    let preview = install_preview(manager.repo(), &staged_manifest, req).await;
                    if PREVIEW || preview.is_err() {
                        let _ = tokio::fs::remove_dir_all(&staging).await;
                        return preview.map(InstallOutcome::Preview);
                    }
                }
                // Stop/disable any existing plugin under this slug before swapping files.
                let _ = manager
                    .repo()
                    .set_enabled(&staged_manifest.slug, false)
                    .await;
                manager.stop(&staged_manifest.slug).await;
                let (st, dst) = (staging.clone(), dest.clone());
                if let Err(e) = offload::blocking(move || replace_dir(&st, &dst)).await {
                    let _ = tokio::fs::remove_dir_all(&staging).await;
                    return Err(Error::Internal(e));
                }
                dest
            } else {
                let srcp = PathBuf::from(src);
                let m = load_manifest(&srcp).map_err(Error::Invalid)?;
                if PREVIEW {
                    return install_preview(manager.repo(), &m, req)
                        .await
                        .map(InstallOutcome::Preview);
                }
                if req.expected_preview.is_some() {
                    install_preview(manager.repo(), &m, req).await?;
                }
                // Disable credentials and stop the old process before replacing files
                // it may still execute. A failed copy leaves an honestly disabled row.
                manager.repo().set_enabled(&m.slug, false).await?;
                manager.stop(&m.slug).await;
                let dest = home.join(&m.slug);
                if srcp.canonicalize().ok() != dest.canonicalize().ok() {
                    let (from, to) = (srcp.clone(), dest.clone());
                    offload::blocking(move || copy_dir(&from, &to))
                        .await
                        .map_err(Error::Internal)?;
                }
                dest
            };

        let m = load_manifest(&dir).map_err(Error::Invalid)?;
        let rec = manager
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
            .await?;

        Ok(InstallOutcome::Installed(Box::new(rec)))
    }
}

pub enum InstallOutcome {
    Preview(serde_json::Value),
    Installed(Box<PluginRecord>),
}

#[derive(Deserialize)]
pub struct InstallReq {
    /// A local directory path or a git URL.
    pub source: String,
    /// Optional for older clients. Refuse a changed manifest or replacement
    /// after a person reviewed it, before stopping an existing helper.
    expected_preview: Option<String>,
}

async fn install_preview(
    repo: &PluginsRepo,
    m: &PluginManifestFile,
    req: &InstallReq,
) -> otto_core::Result<serde_json::Value> {
    use sha2::{Digest, Sha256};
    let installed = repo.get(&m.slug).await?;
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
        return Err(Error::Conflict(
            "Plugin or installed version changed. Review the source again.".into(),
        ));
    }
    preview["preview_id"] = digest.into();
    Ok(preview)
}

/// Atomically replace `dst` with staged directory `src` (both under `plugins_home`),
/// falling back to `copy_dir` if cross-device. Runs inside `offload::blocking`.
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
            Err(Error::Conflict(_))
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

    /// OT-24.27: Omitted capabilities fail closed, and a sample read-only
    /// plugin with one permitted operation cannot invoke unrelated operations
    /// or obtain raw credentials.
    #[test]
    fn omitted_capabilities_fail_closed_and_read_only_plugin_allows_only_declared_operation() {
        let tmp = tempfile::tempdir().unwrap();
        let make_rec = |slug: &str| PluginRecord {
            slug: slug.into(),
            name: slug.into(),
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

        // 1. Omitted `capabilities` MUST fail closed (deny everything).
        std::fs::write(
            tmp.path().join("otto-plugin.json"),
            r#"{"slug":"no-caps","name":"No Caps","exec":["node"]}"#,
        )
        .unwrap();
        let no_caps = make_rec("no-caps");
        evict_plugin_cache("no-caps");
        for op in [
            "repos",
            "repos:read",
            "repos:prs:read",
            "jira",
            "jira:accounts:read",
            "jira:proxy:read",
            "jira:proxy:write",
            "jira:credentials",
            "agents",
            "agents:run",
        ] {
            assert!(
                !plugin_allows_capability(&no_caps, op),
                "omitted capabilities must deny '{op}'"
            );
        }

        // 2. Sample read-only plugin with ONE permitted operation: `jira:proxy:read`.
        std::fs::write(
            tmp.path().join("otto-plugin.json"),
            r#"{"slug":"ro-jira","name":"RO Jira","exec":["node"],"capabilities":["jira:proxy:read"]}"#,
        )
        .unwrap();
        let ro_jira = make_rec("ro-jira");
        evict_plugin_cache("ro-jira");
        assert!(plugin_allows_capability(&ro_jira, "jira:proxy:read"));
        for forbidden in [
            "jira:proxy:write",
            "jira:credentials",
            "jira:accounts:read",
            "repos:read",
            "repos:prs:read",
            "agents:run",
        ] {
            assert!(
                !plugin_allows_capability(&ro_jira, forbidden),
                "read-only plugin must NOT have '{forbidden}'"
            );
        }

        // 3. Coarse `jira` / `jira:proxy` NEVER implies raw `jira:credentials`.
        std::fs::write(
            tmp.path().join("otto-plugin.json"),
            r#"{"slug":"broker-only","name":"Broker","exec":["node"],"capabilities":["jira","jira:proxy"]}"#,
        )
        .unwrap();
        let broker = make_rec("broker-only");
        evict_plugin_cache("broker-only");
        assert!(plugin_allows_capability(&broker, "jira:accounts:read"));
        assert!(plugin_allows_capability(&broker, "jira:proxy:read"));
        assert!(plugin_allows_capability(&broker, "jira:proxy:write"));
        assert!(!plugin_allows_capability(&broker, "jira:credentials"));
    }

    /// OT-24.27: Live revocation revokes both capabilities and active iframe
    /// session tokens immediately, and iframe tokens are strictly isolated from
    /// master bearer tokens and cross-plugin access.
    #[tokio::test]
    async fn live_capability_revocation_and_iframe_token_isolation_take_effect_immediately() {
        let tmp = tempfile::tempdir().unwrap();
        let pool = otto_state::db::test_pool().await;
        let manager = PluginManager::new(
            PluginsRepo::new(pool),
            tmp.path().join("plugins"),
            tmp.path().into(),
            "http://127.0.0.1:1".into(),
        );
        std::fs::write(
            tmp.path().join("otto-plugin.json"),
            r#"{"slug":"ro-demo","name":"RO Demo","exec":["node"],"capabilities":["repos:read","jira:proxy:read"]}"#,
        )
        .unwrap();
        let rec = PluginRecord {
            slug: "ro-demo".into(),
            name: "RO Demo".into(),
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
        evict_plugin_cache("ro-demo");

        // Declared ops allowed before revocation.
        assert!(plugin_allows_capability_live(&manager, &rec, "repos:read"));
        assert!(plugin_allows_capability_live(
            &manager,
            &rec,
            "jira:proxy:read"
        ));

        // Revoke ONE capability live -> takes effect immediately without restart.
        manager.revoke_capabilities("ro-demo", ["jira:proxy:read"]);
        assert!(!plugin_allows_capability_live(
            &manager,
            &rec,
            "jira:proxy:read"
        ));
        assert!(plugin_allows_capability_live(&manager, &rec, "repos:read"));

        // Wildcard live revocation blocks everything.
        manager.revoke_capabilities("ro-demo", ["*"]);
        assert!(!plugin_allows_capability_live(&manager, &rec, "repos:read"));

        // Iframe token isolation: distinct prefix, slug-bound, read-only enforcement, live revocation.
        let user = otto_core::domain::User {
            id: "u1".into(),
            username: "alice".into(),
            display_name: "Alice".into(),
            is_root: false,
            disabled: false,
            created_at: chrono::Utc::now(),
        };
        let (ro_tok, _) = manager.mint_iframe_token("ro-demo", &user, false);
        assert!(ro_tok.starts_with(IFRAME_TOKEN_PREFIX));
        // Valid for GET on `ro-demo`.
        assert!(manager
            .verify_iframe_token("ro-demo", &ro_tok, false)
            .is_ok());
        // Denied for write (POST/PUT/DELETE) on read-only viewer token.
        assert_eq!(
            manager
                .verify_iframe_token("ro-demo", &ro_tok, true)
                .unwrap_err(),
            StatusCode::FORBIDDEN
        );
        // Cross-plugin replay rejected.
        assert_eq!(
            manager
                .verify_iframe_token("other-plugin", &ro_tok, false)
                .unwrap_err(),
            StatusCode::UNAUTHORIZED
        );
        // Raw master bearer token rejected by iframe proxy.
        assert_eq!(
            manager
                .verify_iframe_token("ro-demo", "otto_master_bearer_secret", false)
                .unwrap_err(),
            StatusCode::UNAUTHORIZED
        );
        // Live revocation immediately invalidates the iframe token.
        assert_eq!(manager.revoke_iframe_tokens("ro-demo"), 1);
        assert_eq!(
            manager
                .verify_iframe_token("ro-demo", &ro_tok, false)
                .unwrap_err(),
            StatusCode::UNAUTHORIZED
        );
    }
}
