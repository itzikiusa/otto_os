//! `McpService` — the control-plane engine: outbound-client construction (with
//! keychain secret resolution), server discovery + health, and the single
//! **governance pipeline** `invoke` every governed tool call funnels through.
//!
//! Pipeline order (design §5 + §14): resolve → server enabled/managed → allowlist
//! (deny-first) → per-tool permission → policy (most-restrictive-wins) → risk /
//! approval gate (hash-bound, single-use, approver≠requester, expiry) → dry-run
//! (pure simulation) → execute → **guaranteed** audit (fail-closed) → stats.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use otto_core::redact::{redact_json, redact_text};
use otto_core::secrets::SecretStore;
use otto_core::{Error, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use otto_state::{
    DbPool, DiscoveredTool, McpAllowlistRepo, McpApprovalRepo, McpCallLogRepo, McpPolicyRepo,
    McpRegistryRepo, McpServerDetail, McpTool, McpToolsRepo, NewCallLog, SettingsRepo,
};

use crate::client::{CheckedCallError, McpClient, Transport};

#[path = "service_effects.rs"]
pub mod effects;
#[path = "service_oauth.rs"]
pub mod oauth_state;
#[path = "service_preflight.rs"]
mod preflight;
#[path = "service_run_mode.rs"]
pub mod run_mode;
#[path = "service_stages.rs"]
mod stages;
use crate::governance;
use crate::policy::{self, Effect, PolicyCtx, PolicyTraceStep};
use crate::risk;

const MAX_ROWS: usize = 500;
const APPROVAL_TTL_MINS: i64 = 120;

/// The caller context for one governed invoke.
#[derive(Debug, Clone)]
pub struct InvokeCtx {
    pub workspace_id: Option<String>,
    pub dry_run: bool,
    pub caller_user_id: Option<String>,
    pub caller_kind: String, // ui|agent|agent_readonly|mcp_server|gateway
    pub direction: String,   // outbound|inbound
    /// The agent session making the call (the live-agent gateway knows it):
    /// recorded on the approval card and every audit row, so a reviewer can
    /// see which session asked.
    pub caller_session_id: Option<String>,
}

/// The terminal outcome of `invoke`.
#[derive(Debug)]
pub enum InvokeOutcome {
    Denied { reason: String },
    Pending { approval_id: String, title: String },
    DryRun { preview: Value },
    Executed { content: Value, is_error: bool },
}

/// Pooled outbound clients (SE-14): one per server, reused while its effective
/// config (transport + plaintext config + keychain secrets) hashes the same.
/// An entry idle past [`CLIENT_IDLE_TTL`] is dropped — which kills a parked
/// stdio child — on the next checkout or health sweep.
const CLIENT_IDLE_TTL: Duration = Duration::from_secs(5 * 60);
const CLIENT_POOL_CAP: usize = 32;
/// The background sweep re-probes a server only if something used it this
/// recently. Stdio (r3-08-05): probing = spawning the server, e.g. an `npx`
/// package, for every enabled server every 5 min whether or not anything uses
/// MCP. HTTP (perf2/10-mcp R5): a probe built a fresh client — DNS, TCP, TLS
/// and an `initialize` — per server per sweep. Unused servers keep their last
/// health until used or probed from the UI; a used one with a parked session
/// is pinged over it (no spawn, no new connection).
const SWEEP_RECENT: Duration = Duration::from_secs(6 * 3600);

/// The caller-level inputs of an Enforced resource check, loaded lazily and
/// at most once per request: the MCP feature capability, the access-group
/// membership, and workspace membership per workspace. Holds no policy —
/// policies are always read live per server.
#[derive(Debug, Default)]
pub struct CallerAccess {
    capability: Option<otto_core::domain::Capability>,
    groups: Option<Vec<otto_core::Id>>,
    member_of: HashMap<String, bool>,
    /// Per server: reached through a workspace it was shared with.
    reach: HashMap<String, bool>,
}

struct PooledClient {
    config_hash: String,
    plaintext_hash: String,
    updated_at: String,
    secret_epoch: u64,
    oauth_refresh_at: Option<i64>,
    client: Arc<McpClient>,
    last_used: Instant,
}

#[derive(Clone)]
pub struct McpService {
    pool: DbPool,
    secrets: Arc<dyn SecretStore>,
    clients: Arc<Mutex<HashMap<String, PooledClient>>>,
    /// Monotonic counter bumped whenever secrets/OAuth/clients are mutated or
    /// evicted so warm pool hits skip Keychain XPCs safely (ID-5).
    secret_epoch: Arc<AtomicU64>,
    /// server id → last time a governed op checked out its client. Outlives
    /// the pool entry (reaped after 5 min idle); decides which stdio servers
    /// the sweep still probes (stdio and HTTP alike).
    last_use: Arc<Mutex<HashMap<String, Instant>>>,
    /// Per-server lock over the Keychain secret blob `mcp-{id}`. Two surfaces
    /// read-modify-write halves of the same blob (this crate's `update_server`
    /// owns `headers`, the workspace MCP-servers route owns `env`): each holds
    /// [`Self::lock_secrets`] from its read through `set_secret_meta`, so one
    /// save can't silently revert the other's map (CA-5-03).
    secret_locks: Arc<otto_core::keyed_lock::KeyedLocks<String>>,
    /// Previews returned under a policy's require-dry-run, keyed by
    /// `stages::preview_key` (caller, server, tool, args hash) → when. The
    /// repeat of the same call within the approval TTL may execute; it uses
    /// the preview up. In memory: a restart just asks for a fresh preview.
    previews: Arc<Mutex<HashMap<String, Instant>>>,
    /// Who to tell when the audit log or a server's health changed (the
    /// daemon's event bus). Set once at boot; shared by every clone.
    live: Arc<std::sync::OnceLock<McpLiveHooks>>,
}

/// See [`McpService::set_live_hooks`].
struct McpLiveHooks {
    audit: otto_state::McpWriteHook,
    health: otto_state::McpWriteHook,
}

/// The save-time rule for an MCP server's env keys (plain and secret): a POSIX
/// shell variable name (`[A-Za-z_][A-Za-z0-9_]*`). Agent sessions deliver a
/// server's env through an `sh`-sourced env file (`otto-sessions::mcp`), so a
/// key like `LINEAR-API-KEY` can never reach the server there — the session
/// launcher would leave the whole server out with only a daemon log line.
/// Refusing it at save (400 with the rule) keeps an "On" server deliverable.
/// `None` = every key is fine; else the message naming the first bad key.
pub fn env_key_error<'a>(keys: impl IntoIterator<Item = &'a String>) -> Option<String> {
    let is_shell_name = |k: &str| {
        let mut c = k.chars();
        c.next()
            .is_some_and(|f| f.is_ascii_alphabetic() || f == '_')
            && c.all(|x| x.is_ascii_alphanumeric() || x == '_')
    };
    keys.into_iter().find(|k| !is_shell_name(k)).map(|k| {
        format!(
            "env key {k:?} must be a shell variable name: letters, digits and '_', \
             not starting with a digit"
        )
    })
}

/// What the background sweep does for one enabled server.
#[derive(Debug, PartialEq, Eq)]
enum SweepAction {
    /// A server in recent use with no live session.
    Probe,
    /// A recently used server with a parked, initialized session: a
    /// `tools/list` on it (no spawn, no new connection).
    PingLive,
    /// A server nothing used recently: no process, no request.
    Skip,
}

fn sweep_action(has_live_session: bool, used_ago: Option<Duration>) -> SweepAction {
    match used_ago {
        Some(ago) if ago < SWEEP_RECENT => {
            if has_live_session {
                SweepAction::PingLive
            } else {
                SweepAction::Probe
            }
        }
        _ => SweepAction::Skip,
    }
}

impl McpService {
    pub fn new(pool: impl Into<DbPool>, secrets: Arc<dyn SecretStore>) -> Self {
        let pool: DbPool = pool.into();
        Self {
            pool,
            secrets,
            clients: Arc::new(Mutex::new(HashMap::new())),
            secret_epoch: Arc::new(AtomicU64::new(0)),
            last_use: Arc::new(Mutex::new(HashMap::new())),
            secret_locks: Arc::new(otto_core::keyed_lock::KeyedLocks::new()),
            previews: Arc::new(Mutex::new(HashMap::new())),
            live: Arc::new(std::sync::OnceLock::new()),
        }
    }

    /// Install the listeners open pages depend on (first call wins): `audit`
    /// after every audit row written or finalized, `health` after a server's
    /// health status or error changed.
    pub fn set_live_hooks(
        &self,
        audit: otto_state::McpWriteHook,
        health: otto_state::McpWriteHook,
    ) {
        let _ = self.live.set(McpLiveHooks { audit, health });
    }

    /// Hold `id`'s secret-blob lock: every writer of `mcp-{id}` takes it before
    /// reading the stored blob and keeps it until the row's secret metadata is
    /// written (see the `secret_locks` field).
    pub async fn lock_secrets(&self, id: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let guard = self.secret_locks.lock(id).await;
        self.secret_epoch.fetch_add(1, Ordering::Release);
        guard
    }

    /// Number of pooled clients (diagnostics / tests).
    pub fn pooled_clients(&self) -> usize {
        self.clients.lock().map(|m| m.len()).unwrap_or(0)
    }

    /// Drop a server's pooled client now (config edit, disable, delete).
    pub fn evict_client(&self, server_id: &str) {
        self.secret_epoch.fetch_add(1, Ordering::Release);
        if let Ok(mut m) = self.clients.lock() {
            m.remove(server_id);
        }
    }

    /// Drop pooled clients idle past the TTL (their stdio children die with them).
    pub fn reap_idle_clients(&self) {
        if let Ok(mut m) = self.clients.lock() {
            m.retain(|_, c| {
                Arc::strong_count(&c.client) > 1 || c.last_used.elapsed() < CLIENT_IDLE_TTL
            });
        }
    }

    /// Current identity and resource policy are checked again at execution, so
    /// API, gateway and agent callers share the same authorization boundary.
    ///
    /// One reader statement proves the server still exists AND loads its live
    /// policy ([`otto_state::ResourceAccessRepo::get_live_policy`]); a Legacy
    /// server answers from that alone. (A separate `registry().get` used to
    /// re-prove existence first — the live-policy read already does.)
    pub async fn resource_allowed(
        &self,
        server: &otto_state::McpServerDetail,
        user: &otto_core::domain::User,
        operation: &str,
        child: Option<&str>,
    ) -> Result<bool> {
        let policy = otto_state::ResourceAccessRepo::new(self.pool.clone())
            .get_live_policy(otto_core::access::ResourceKind::McpServer, &server.id)
            .await?;
        self.resource_allowed_under(&policy, server, user, &[(operation, child)])
            .await
            .map(|v| v[0])
    }

    /// [`Self::resource_allowed`] for several `(operation, child)` checks of
    /// ONE server under a policy the caller just loaded live: the policy, the
    /// caller's MCP capability and workspace role are read once, not once per
    /// check (the per-tool loops used to repeat all of them per tool × op).
    /// Each answer is exactly what [`Self::resource_allowed`] returns for that
    /// pair.
    pub async fn resource_allowed_under(
        &self,
        policy: &otto_core::access::AccessPolicy,
        server: &otto_state::McpServerDetail,
        user: &otto_core::domain::User,
        checks: &[(&str, Option<&str>)],
    ) -> Result<Vec<bool>> {
        let mut access = CallerAccess::default();
        self.resource_allowed_with(&mut access, policy, server, user, checks)
            .await
    }

    /// [`Self::resource_allowed_under`] reusing the caller-level inputs in
    /// `access` (MCP capability, group membership, the role per workspace)
    /// across MANY servers / (server, tool) pairs of one request — a 200-row
    /// Enforced audit page or the stats table no longer re-reads them per
    /// distinct pair (perf2/10-mcp R1). `access` must belong to `user` and
    /// live no longer than one request.
    pub async fn resource_allowed_with(
        &self,
        access: &mut CallerAccess,
        policy: &otto_core::access::AccessPolicy,
        server: &otto_state::McpServerDetail,
        user: &otto_core::domain::User,
        checks: &[(&str, Option<&str>)],
    ) -> Result<Vec<bool>> {
        use otto_core::access::{AccessMode, ResourceKind, ResourceRef};
        if policy.mode == AccessMode::Legacy {
            return Ok(vec![!user.disabled; checks.len()]);
        }
        let feature = match access.capability {
            Some(c) => c,
            None => {
                let c = otto_state::GrantsRepo::new(self.pool.clone())
                    .capability_of(user, otto_core::domain::Feature::Mcp)
                    .await?;
                access.capability = Some(c);
                c
            }
        };
        if feature < otto_core::domain::Capability::View {
            return Ok(vec![false; checks.len()]);
        }
        if !self.reaches(access, user, server).await? {
            return Ok(vec![false; checks.len()]);
        }
        if access.groups.is_none() {
            access.groups = Some(
                otto_state::ResourceAccessRepo::new(self.pool.clone())
                    .groups_for_user(&user.id)
                    .await?,
            );
        }
        let groups = access.groups.as_deref().unwrap_or_default();
        // Each check runs the pure deny-wins evaluator over the live policy
        // loaded above — the same inputs `ResourceAccess::evaluate` reads per
        // call.
        let mut memo: std::collections::HashMap<(String, Option<String>), bool> =
            std::collections::HashMap::new();
        let mut out = Vec::with_capacity(checks.len());
        for (operation, child) in checks {
            let resource = ResourceRef {
                kind: ResourceKind::McpServer,
                id: server.id.clone(),
                child: child.map(str::to_string),
            };
            // `discover` gates every other operation (as in the single check).
            let ops: &[&str] = if *operation == "discover" {
                &["discover"]
            } else {
                &["discover", operation]
            };
            let mut allowed = true;
            for op in ops {
                let key = (op.to_string(), child.map(str::to_string));
                let v = match memo.get(&key) {
                    Some(v) => *v,
                    None => {
                        let v = otto_rbac::ResourceAccess::evaluate_policy(
                            &user.id,
                            user.is_root,
                            user.disabled,
                            groups,
                            policy,
                            &resource,
                            op,
                        )?
                        .allowed;
                        memo.insert(key, v);
                        v
                    }
                };
                if !v {
                    allowed = false;
                    break;
                }
            }
            out.push(allowed);
        }
        Ok(out)
    }

    /// Whether `user` belongs to workspace `ws` (cached in `access`).
    pub async fn member_of(
        &self,
        access: &mut CallerAccess,
        user: &otto_core::domain::User,
        ws: &str,
    ) -> Result<bool> {
        if let Some(m) = access.member_of.get(ws) {
            return Ok(*m);
        }
        let m = otto_state::WorkspacesRepo::new(self.pool.clone())
            .role_of(user, &ws.to_string())
            .await?
            .is_some();
        access.member_of.insert(ws.to_string(), m);
        Ok(m)
    }

    /// Whether `user` is a member of a workspace `server` is available in
    /// (`otto_state::mcp_scope`): its home, or by real membership one it is
    /// shared with (never Scratch or an archived workspace).
    pub async fn reaches(
        &self,
        access: &mut CallerAccess,
        user: &otto_core::domain::User,
        server: &otto_state::McpServerDetail,
    ) -> Result<bool> {
        if self.member_of(access, user, &server.workspace_id).await? {
            return Ok(true);
        }
        if !server.is_shared() {
            return Ok(false);
        }
        if let Some(r) = access.reach.get(&server.id) {
            return Ok(*r);
        }
        let r = !self
            .registry()
            .reach_workspaces(&server.id, &user.id)
            .await?
            .is_empty();
        access.reach.insert(server.id.clone(), r);
        Ok(r)
    }

    pub async fn visible_tools(
        &self,
        server: &otto_state::McpServerDetail,
        user: &otto_core::domain::User,
    ) -> Result<Vec<otto_state::McpTool>> {
        let policy = otto_state::ResourceAccessRepo::new(self.pool.clone())
            .get_live_policy(otto_core::access::ResourceKind::McpServer, &server.id)
            .await?;
        self.visible_tools_under(&policy, server, user).await
    }

    /// [`Self::visible_tools`] under an already-loaded live policy. A tool is
    /// visible when the caller may `discover` it AND `invoke` or `configure`
    /// it — evaluated with the policy / capability / role read ONCE per server.
    pub async fn visible_tools_under(
        &self,
        policy: &otto_core::access::AccessPolicy,
        server: &otto_state::McpServerDetail,
        user: &otto_core::domain::User,
    ) -> Result<Vec<otto_state::McpTool>> {
        let mut access = CallerAccess::default();
        self.visible_tools_with(&mut access, policy, server, user)
            .await
    }

    /// [`Self::visible_tools_under`] sharing the caller-level inputs across
    /// the servers of one request (see [`Self::resource_allowed_with`]).
    pub async fn visible_tools_with(
        &self,
        access: &mut CallerAccess,
        policy: &otto_core::access::AccessPolicy,
        server: &otto_state::McpServerDetail,
        user: &otto_core::domain::User,
    ) -> Result<Vec<otto_state::McpTool>> {
        let tools = self.tools().list_for_server(&server.id).await?;
        let mut checks: Vec<(&str, Option<&str>)> = Vec::with_capacity(tools.len() * 3);
        for tool in &tools {
            checks.push(("discover", Some(&tool.name)));
            checks.push(("invoke", Some(&tool.name)));
            checks.push(("configure", Some(&tool.name)));
        }
        let verdicts = self
            .resource_allowed_with(access, policy, server, user, &checks)
            .await?;
        Ok(tools
            .into_iter()
            .enumerate()
            .filter(|(i, _)| verdicts[i * 3] && (verdicts[i * 3 + 1] || verdicts[i * 3 + 2]))
            .map(|(_, t)| t)
            .collect())
    }

    pub fn registry(&self) -> McpRegistryRepo {
        McpRegistryRepo::new(self.pool.clone())
            .on_health_flip(self.live.get().map(|l| l.health.clone()))
    }
    pub fn tools(&self) -> McpToolsRepo {
        McpToolsRepo::new(self.pool.clone())
    }
    pub fn allowlist(&self) -> McpAllowlistRepo {
        McpAllowlistRepo::new(self.pool.clone())
    }
    pub fn policies(&self) -> McpPolicyRepo {
        McpPolicyRepo::new(self.pool.clone())
    }
    pub fn call_log(&self) -> McpCallLogRepo {
        McpCallLogRepo::new(self.pool.clone()).on_write(self.live.get().map(|l| l.audit.clone()))
    }
    pub fn approvals(&self) -> McpApprovalRepo {
        McpApprovalRepo::new(self.pool.clone())
    }

    /// The keychain ref for a server's secret blob.
    pub fn secret_ref(id: &str) -> String {
        format!("mcp-{id}")
    }

    /// Resolve the keychain secret blob `{env:{},headers:{}}` for a server.
    pub(crate) async fn resolve_secrets(
        &self,
        server: &McpServerDetail,
    ) -> Result<(BTreeMap<String, String>, BTreeMap<String, String>)> {
        if !server.has_secret {
            if !server.secret_env_keys.is_empty() || !server.secret_header_keys.is_empty() {
                return Err(Error::Conflict(
                    "MCP credentials were not saved. Save the server credentials again.".into(),
                ));
            }
            return Ok((BTreeMap::new(), BTreeMap::new()));
        }
        // Never silently fall back to an uncredentialed client or a command's
        // default account when the configured credential cannot be recovered.
        let blob = otto_core::secrets::get_async(&self.secrets, &Self::secret_ref(&server.id))
            .await
            .map_err(|_| {
                Error::Conflict(
                    "MCP credentials are unavailable. Unlock the secret store and retry.".into(),
                )
            })?
            .ok_or_else(|| {
                Error::Conflict(
                    "MCP credentials are missing. Save the server credentials again.".into(),
                )
            })?;
        #[derive(serde::Deserialize)]
        struct SavedSecrets {
            #[serde(default)]
            env: BTreeMap<String, String>,
            #[serde(default)]
            headers: BTreeMap<String, String>,
        }
        let saved: SavedSecrets = serde_json::from_str(&blob).map_err(|_| {
            Error::Conflict(
                "Saved MCP credentials are invalid. Save the server credentials again.".into(),
            )
        })?;
        if server
            .secret_env_keys
            .iter()
            .any(|k| !saved.env.contains_key(k))
            || server
                .secret_header_keys
                .iter()
                .any(|k| !saved.headers.contains_key(k))
        {
            return Err(Error::Conflict(
                "Saved MCP credentials are incomplete. Save the server credentials again.".into(),
            ));
        }
        Ok((saved.env, saved.headers))
    }

    /// The pooled outbound client for a server (SE-14): reused while the
    /// server's effective config is unchanged, so governed calls stop paying a
    /// spawn + `initialize` each (1–3 s for an `npx` server). A config or
    /// secret change hashes differently and replaces the entry.
    async fn client_for(&self, server: &McpServerDetail) -> Result<Arc<McpClient>> {
        self.client_for_with_demand(server, true).await
    }

    async fn client_for_with_demand(
        &self,
        server: &McpServerDetail,
        record_demand: bool,
    ) -> Result<Arc<McpClient>> {
        if record_demand {
            if let Ok(mut m) = self.last_use.lock() {
                m.insert(server.id.clone(), Instant::now());
            }
        }
        let epoch = self.secret_epoch.load(Ordering::Acquire);
        let pt_hash = client_plaintext_hash(server);
        let needs_sign_in = server
            .health_error
            .as_deref()
            .is_some_and(|e| e.starts_with(oauth_state::NEEDS_SIGN_IN));
        // ID-5 warm fast-path: check `self.clients` BEFORE calling Keychain
        // (`resolve_secrets` / `oauth_bearer`). Eviction/secret writes bump
        // `secret_epoch` and config edits change `updated_at` / `pt_hash`.
        if !needs_sign_in {
            let now_ts = chrono::Utc::now().timestamp();
            if let Ok(mut m) = self.clients.lock() {
                m.retain(|_, c| {
                    Arc::strong_count(&c.client) > 1 || c.last_used.elapsed() < CLIENT_IDLE_TTL
                });
                if let Some(entry) = m.get_mut(&server.id) {
                    let oauth_fresh = entry
                        .oauth_refresh_at
                        .is_none_or(|refresh_at| now_ts < refresh_at);
                    if entry.updated_at == server.updated_at
                        && entry.secret_epoch == epoch
                        && entry.plaintext_hash == pt_hash
                        && oauth_fresh
                    {
                        entry.last_used = Instant::now();
                        return Ok(entry.client.clone());
                    }
                }
            }
        }
        let (secret_env, mut secret_headers) = self.resolve_secrets(server).await?;
        let has_auth = |h: &BTreeMap<String, String>| {
            h.keys().any(|k| k.eq_ignore_ascii_case("authorization"))
        };
        let mut oauth_refresh_at: Option<i64> = None;
        if !has_auth(&server.headers) && !has_auth(&secret_headers) {
            if let Some(bearer) = self.oauth_bearer(server, false).await {
                secret_headers.insert("Authorization".into(), bearer);
                oauth_refresh_at = self
                    .oauth_tokens(&server.id)
                    .await
                    .and_then(|t| t.expires_at)
                    .map(|exp| exp.saturating_sub(60));
            }
        }
        let hash = client_config_hash(server, &secret_env, &secret_headers);
        let post_epoch = self.secret_epoch.load(Ordering::Acquire);
        if let Ok(mut m) = self.clients.lock() {
            m.retain(|_, c| {
                Arc::strong_count(&c.client) > 1 || c.last_used.elapsed() < CLIENT_IDLE_TTL
            });
            if let Some(entry) = m.get_mut(&server.id) {
                if entry.config_hash == hash {
                    entry.updated_at = server.updated_at.clone();
                    entry.secret_epoch = post_epoch;
                    entry.plaintext_hash = pt_hash;
                    entry.oauth_refresh_at = oauth_refresh_at;
                    entry.last_used = Instant::now();
                    return Ok(entry.client.clone());
                }
            }
        }
        let client = Arc::new(Self::build_client(server, secret_env, secret_headers));
        if let Ok(mut m) = self.clients.lock() {
            // Another caller may have installed the same client while secrets
            // were resolved. Share its admission slots instead of a second pool.
            if let Some(entry) = m.get_mut(&server.id) {
                if entry.config_hash == hash {
                    entry.updated_at = server.updated_at.clone();
                    entry.secret_epoch = post_epoch;
                    entry.plaintext_hash = pt_hash;
                    entry.oauth_refresh_at = oauth_refresh_at;
                    entry.last_used = Instant::now();
                    return Ok(entry.client.clone());
                }
            }
            if m.len() >= CLIENT_POOL_CAP && !m.contains_key(&server.id) {
                // Evict the least recently used entry.
                if let Some(oldest) = m
                    .iter()
                    .filter(|(_, c)| Arc::strong_count(&c.client) == 1)
                    .min_by_key(|(_, c)| c.last_used)
                    .map(|(k, _)| k.clone())
                {
                    m.remove(&oldest);
                }
            }
            m.insert(
                server.id.clone(),
                PooledClient {
                    config_hash: hash,
                    plaintext_hash: pt_hash,
                    updated_at: server.updated_at.clone(),
                    secret_epoch: post_epoch,
                    oauth_refresh_at,
                    client: client.clone(),
                    last_used: Instant::now(),
                },
            );
        }
        Ok(client)
    }

    /// Build an outbound client for a server, overlaying keychain secrets onto the
    /// plaintext config.
    fn build_client(
        server: &McpServerDetail,
        secret_env: BTreeMap<String, String>,
        secret_headers: BTreeMap<String, String>,
    ) -> McpClient {
        match server.transport.as_str() {
            "http" | "sse" => {
                let mut headers = server.headers.clone();
                headers.extend(secret_headers);
                let url = server.url.clone().unwrap_or_default();
                McpClient::new(if server.transport == "sse" {
                    Transport::Sse { url, headers }
                } else {
                    Transport::Http { url, headers }
                })
            }
            _ => {
                // Only the server's own config + secrets: the spawn adds an
                // allow-listed base (`client::stdio_base_env`), never the
                // daemon's whole environment (provider keys, AWS creds…).
                let mut env: BTreeMap<String, String> = server.env.clone();
                env.extend(secret_env);
                McpClient::new(Transport::Stdio {
                    command: server.command.clone(),
                    args: server.args.clone(),
                    env,
                })
            }
        }
    }

    // ---- discovery + health ----------------------------------------------

    /// Discover a server's tools, label their risk, and upsert the catalog.
    pub async fn discover(&self, server_id: &str) -> Result<Vec<McpTool>> {
        let server = self.registry().get(&server_id.to_string()).await?;
        let client = self.client_for(&server).await?;
        let raw = client
            .list_tools()
            .await
            .map_err(|e| Error::Internal(format!("discover: {e}")))?;
        let discovered: Vec<DiscoveredTool> = raw
            .iter()
            .filter_map(|t| {
                let name = t.get("name").and_then(Value::as_str)?.to_string();
                let description = t
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let annotations = t.get("annotations").cloned().unwrap_or(json!({}));
                let labels = risk::label_tool(&name, description.as_deref(), &annotations);
                Some(DiscoveredTool {
                    name,
                    title: t.get("title").and_then(Value::as_str).map(str::to_string),
                    description,
                    input_schema: t.get("inputSchema").cloned().unwrap_or(json!({})),
                    annotations,
                    risk_label: labels.risk_label,
                    injection_risk: labels.injection_risk,
                    mutating: labels.mutating,
                    supports_dry_run: labels.supports_dry_run,
                })
            })
            .collect();
        self.tools()
            .upsert_discovered(&server.id, &discovered)
            .await?;
        self.registry()
            .set_tools_meta(&server.id, discovered.len() as i64)
            .await?;
        self.tools().list_for_server(&server.id).await
    }

    /// Probe a server's health (initialize round-trip), recording status+latency.
    pub async fn health_check(&self, server_id: &str) -> Result<McpServerDetail> {
        let server = self.registry().get(&server_id.to_string()).await?;
        if !server.enabled {
            self.registry()
                .set_health(&server.id, "disabled", None, None)
                .await?;
            return self.registry().get(&server.id).await;
        }
        // Startup probes use the same server admission slots as discovery and
        // tool calls. The probe replaces one parked session while testing startup.
        // Probes never update `last_use` (user demand is tracked separately).
        let client = self.client_for_with_demand(&server, false).await?;
        let start = Instant::now();
        let res = client.health().await;
        let latency = start.elapsed().as_millis() as i64;
        match res {
            Ok(()) => {
                self.registry()
                    .set_health(&server.id, "healthy", Some(latency), None)
                    .await?;
            }
            // Every session has a call on it: its last known state stays.
            Err(e) if e == crate::client::BUSY => {}
            Err(e) => {
                let err = if oauth_state::is_unauthorized(&e) {
                    format!(
                        "{}: the server asked for authorization",
                        oauth_state::NEEDS_SIGN_IN
                    )
                } else {
                    redact_text(&e).value
                };
                self.registry()
                    .set_health(&server.id, "unhealthy", Some(latency), Some(&err))
                    .await?;
            }
        }
        self.registry().get(&server.id).await
    }

    /// Best-effort health sweep across all managed servers (background tick).
    ///
    /// Lazy (r3-08-05 for stdio, perf2/10-mcp R5 for HTTP): only servers
    /// used in the last [`SWEEP_RECENT`] are checked, over their parked
    /// session when one is live. An explicit
    /// [`health_check`](Self::health_check) (the UI's Health button) always
    /// probes. Governed calls also record health as they succeed or fail.
    pub async fn health_sweep(&self) {
        const SWEEP_CONCURRENCY: usize = 8;
        // Run approval expiry independently of transport probes so a slow
        // server health check never delays expiring stale approvals.
        let _ = self.approvals().expire_stale().await;
        self.reap_idle_clients();
        let servers = match self.registry().list_all_managed().await {
            Ok(s) => s,
            Err(_) => return,
        };
        let sem = Arc::new(tokio::sync::Semaphore::new(SWEEP_CONCURRENCY));
        let mut set = tokio::task::JoinSet::new();
        for s in servers {
            if !s.enabled {
                continue;
            }
            let used_ago = self
                .last_use
                .lock()
                .ok()
                .and_then(|m| m.get(&s.id).map(|t| t.elapsed()));
            let live = self.live_client(&s.id);
            let action = sweep_action(
                live.as_ref().is_some_and(|c| c.has_live_session()),
                used_ago,
            );
            if action == SweepAction::Skip {
                continue;
            }
            let svc = self.clone();
            let sem = sem.clone();
            set.spawn(async move {
                let Ok(_permit) = sem.acquire_owned().await else {
                    return;
                };
                match (action, live) {
                    (SweepAction::PingLive, Some(client)) => {
                        let start = Instant::now();
                        // Prefer cheap JSON-RPC `ping` over full `tools/list`; fall
                        // back to `list_tools` for servers that don't handle `ping`.
                        let res = match client.ping().await {
                            Ok(()) => Ok(()),
                            Err(_) => client.list_tools().await.map(|_| ()),
                        };
                        // Every session has a call on it: nothing to judge.
                        if matches!(&res, Err(e) if e == crate::client::BUSY) {
                            return;
                        }
                        let latency = start.elapsed().as_millis() as i64;
                        let _ = svc.record_health(&s, res, Some(latency)).await;
                    }
                    _ => {
                        let _ = svc.health_check(&s.id).await;
                    }
                }
            });
        }
        while set.join_next().await.is_some() {}
    }

    /// The pooled client for `server_id` when one is parked and not idle-expired
    /// (no checkout: the sweep must not keep an idle session alive).
    fn live_client(&self, server_id: &str) -> Option<Arc<McpClient>> {
        let m = self.clients.lock().ok()?;
        m.get(server_id)
            .filter(|c| c.last_used.elapsed() < CLIENT_IDLE_TTL)
            .map(|c| c.client.clone())
    }

    /// Write a health outcome. `latency` = `None` (a governed call's outcome)
    /// writes only when the status flips, so busy servers don't rewrite their
    /// row per call.
    async fn record_health(
        &self,
        server: &McpServerDetail,
        res: std::result::Result<(), String>,
        latency: Option<i64>,
    ) -> Result<()> {
        let (status, err) = match &res {
            Ok(()) => ("healthy", None),
            // A 401 is not an outage: the server wants a sign-in.
            Err(e) if oauth_state::is_unauthorized(e) => (
                "unhealthy",
                Some(format!(
                    "{}: the server asked for authorization",
                    oauth_state::NEEDS_SIGN_IN
                )),
            ),
            Err(e) => ("unhealthy", Some(redact_text(e).value)),
        };
        if latency.is_none() && server.health_status == status {
            return Ok(());
        }
        self.registry()
            .set_health(&server.id, status, latency, err.as_deref())
            .await
    }

    // ---- the governance pipeline -----------------------------------------

    /// Run one governed tool call. Every terminal path writes exactly one audit
    /// row (fail-closed: an audit-insert failure aborts before execution).
    pub async fn invoke(
        &self,
        server_id: &str,
        tool_name: &str,
        args: &Value,
        ctx: &InvokeCtx,
    ) -> Result<InvokeOutcome> {
        let sid = server_id.to_string();
        // Overlap independent SQLite reads on the split reader pool (ID-5).
        let reg = self.registry();
        let access_repo = otto_state::ResourceAccessRepo::new(self.pool.clone());
        let (server, tool, access_policy, allowlist_mode, caller_user) = tokio::try_join!(
            reg.get(&sid),
            async { Ok::<_, Error>(self.tools().get_by_name(&sid, tool_name).await.ok()) },
            access_repo.get_live_policy(otto_core::access::ResourceKind::McpServer, &sid),
            async {
                match ctx.workspace_id.as_deref() {
                    Some(ws) => {
                        self.allowlist()
                            .resolve(&ws.to_string(), &sid, tool_name)
                            .await
                    }
                    None => Ok(None),
                }
            },
            async {
                match ctx.caller_user_id.as_ref() {
                    Some(uid) => match otto_state::UsersRepo::new(self.pool.clone()).get(uid).await
                    {
                        Ok(u) => Ok(Some(u)),
                        Err(otto_core::Error::NotFound(_)) => Ok(None),
                        Err(e) => Err(e),
                    },
                    None => Ok(None),
                }
            }
        )?;
        // Called for a workspace the server doesn't (or no longer) reach —
        // e.g. narrowed while an approval was pending: refused, every time.
        if let Some(ws) = ctx
            .workspace_id
            .as_deref()
            .filter(|w| *w != server.workspace_id)
        {
            if !self.registry().is_available(&server.id, ws).await? {
                return Err(Error::Forbidden(
                    "this MCP server is not available in this workspace".into(),
                ));
            }
        }
        let (risk_label, injection_risk, mutating, tool_enabled, tool_require_approval) =
            match &tool {
                Some(t) => (
                    t.risk_label.clone(),
                    t.injection_risk.clone(),
                    t.mutating,
                    t.enabled,
                    // A description/schema changed since a person reviewed
                    // it: approval on every call until acknowledged.
                    t.require_approval || t.changed_since_review,
                ),
                // Unknown/undiscovered tool: fail closed (treat as dangerous + disabled).
                None => ("dangerous".into(), "high".into(), true, false, true),
            };

        if access_policy.mode == otto_core::access::AccessMode::Enforced {
            let permitted = match caller_user.as_ref() {
                Some(user) => {
                    self.resource_allowed_under(
                        &access_policy,
                        &server,
                        user,
                        &[("invoke", Some(tool_name))],
                    )
                    .await?[0]
                }
                None => false,
            };
            if !permitted {
                return self
                    .terminal_deny(
                        &server,
                        tool_name,
                        args,
                        &risk_label,
                        &injection_risk,
                        ctx,
                        "resource access denied",
                    )
                    .await;
            }
        }
        // 0. server gate.
        if !server.enabled
            || (!server.managed && access_policy.mode == otto_core::access::AccessMode::Legacy)
        {
            return self
                .terminal_deny(
                    &server,
                    tool_name,
                    args,
                    &risk_label,
                    &injection_risk,
                    ctx,
                    "server is disabled or not managed",
                )
                .await;
        }
        // 1. allowlist (per workspace), deny wins.
        if ctx.workspace_id.is_some() {
            match allowlist_mode {
                Some(mode) if mode == "deny" => {
                    return self
                        .terminal_deny(
                            &server,
                            tool_name,
                            args,
                            &risk_label,
                            &injection_risk,
                            ctx,
                            "workspace allowlist denies this tool",
                        )
                        .await;
                }
                Some(_) => {} // explicit allow
                None => {
                    if server.default_tool_access == "deny" {
                        return self
                            .terminal_deny(
                                &server,
                                tool_name,
                                args,
                                &risk_label,
                                &injection_risk,
                                ctx,
                                "not in workspace allowlist (server default = deny)",
                            )
                            .await;
                    }
                }
            }
        }
        // 2. per-tool permission.
        if !tool_enabled {
            return self
                .terminal_deny(
                    &server,
                    tool_name,
                    args,
                    &risk_label,
                    &injection_risk,
                    ctx,
                    "tool is disabled (per-tool permission)",
                )
                .await;
        }
        // 3-6. policy-as-code → approval gate → approval → dry-run → the
        //      fail-closed audit insert: the shared stage runner, with this
        //      entry point's stage set (`governance::REGISTERED_SERVERS`).
        let mut stages = stages::ServerStages {
            svc: self,
            server: &server,
            tool_name,
            args,
            ctx,
            risk_label: &risk_label,
            injection_risk: &injection_risk,
            mutating,
            tool_require_approval,
            args_hash: canonical_hash(args),
            approval_id_used: None,
            preview_used: false,
        };
        let audit_id = match governance::run(
            governance::REGISTERED_SERVERS,
            &mut stages,
            ctx.dry_run,
        )
        .await?
        {
            governance::Verdict::Done(outcome) => return Ok(outcome),
            governance::Verdict::Execute { row, .. } => row,
        };
        let approval_id_used = stages.approval_id_used;
        let preview_used = stages.preview_used;
        // Until disarmed by an explicit finalize below, dropping this guard
        // (an early `?`, or the caller cancelling the future mid-call) marks
        // the row failed — it never stays a bare "allowed, ok=false" row with
        // no outcome.
        let mut pending_row = PendingAuditRow::new(self.call_log(), audit_id.clone());

        let start = Instant::now();
        // Recheck at the transport boundary, after queueing and initialize,
        // so credentials/admission waits cannot carry stale authorization.
        let (server_ref, used) = (&server, (approval_id_used.is_some(), preview_used));
        let call = |client: Arc<McpClient>| async move {
            client
                .call_tool_checked(tool_name, args, || {
                    self.authorize_before_send(server_ref, tool_name, ctx, used)
                })
                .await
        };
        let mut checked = call(self.client_for(&server).await?).await;
        // A 401: refresh a signed-in server's token once and retry (still 401,
        // or not signed in: `record_health` notes it needs a sign-in).
        if let Err(CheckedCallError::Transport(e)) = &checked {
            if oauth_state::is_unauthorized(e) && self.oauth_bearer(&server, true).await.is_some() {
                self.drop_client(&server.id);
                checked = call(self.client_for(&server).await?).await;
            }
        }
        let res = match checked {
            Err(CheckedCallError::Denied(reason)) => {
                pending_row.disarm();
                self.call_log()
                    .finalize_decision(&audit_id, "denied", &reason)
                    .await?;
                return Ok(InvokeOutcome::Denied { reason });
            }
            Err(CheckedCallError::Transport(error)) => Err(error),
            Ok(call) => Ok(call),
        };
        let latency = start.elapsed().as_millis() as i64;
        // Health on use: a transport failure marks the server unhealthy, any
        // answer (even a tool-level error) healthy — written on change only.
        let outcome = res.as_ref().map(|_| ()).map_err(Clone::clone);
        let _ = self.record_health(&server, outcome, None).await;
        match res {
            Ok(call) => {
                let mut rows = 0usize;
                let capped = cap_rows(call.content, &mut rows);
                let content = redact_json(&capped).value;
                pending_row.disarm();
                self.call_log()
                    .finalize(
                        &audit_id,
                        !call.is_error,
                        None,
                        Some(latency),
                        Some(call.bytes as i64),
                        Some(rows as i64),
                    )
                    .await?;
                Ok(InvokeOutcome::Executed {
                    content,
                    is_error: call.is_error,
                })
            }
            Err(e) => {
                let err = redact_text(&e).value;
                pending_row.disarm();
                self.call_log()
                    .finalize(&audit_id, false, Some(&err), Some(latency), None, None)
                    .await?;
                Ok(InvokeOutcome::Executed {
                    content: json!({ "error": err }),
                    is_error: true,
                })
            }
        }
    }

    /// Read-only preview of the decision the pipeline would make (no side effects,
    /// no execution) — for the UI policy/evaluate view. Returns the legacy fields
    /// unchanged plus additive `final_decision` and the 5-stage `trace`.
    pub async fn evaluate_preview(
        &self,
        server_id: &str,
        tool_name: &str,
        workspace_id: Option<&str>,
    ) -> Result<Value> {
        let server = self.registry().get(&server_id.to_string()).await?;
        let tool = self.tools().get_by_name(&server.id, tool_name).await.ok();
        let (risk_label, injection_risk, mutating, tool_enabled, tool_require_approval, changed) =
            match &tool {
                Some(t) => (
                    t.risk_label.clone(),
                    t.injection_risk.clone(),
                    t.mutating,
                    t.enabled,
                    t.require_approval || t.changed_since_review,
                    t.changed_since_review,
                ),
                None => ("dangerous".into(), "high".into(), true, false, true, false),
            };

        // Stage 1: allowlist (server enabled + workspace allowlist + tool registered/enabled)
        let mut allowlist_deny_reason: Option<String> = None;
        if !server.enabled {
            allowlist_deny_reason = Some(format!("server '{}' is disabled", server.name));
        } else if let Some(ws) = workspace_id {
            match self
                .allowlist()
                .resolve(&ws.to_string(), &server.id, tool_name)
                .await?
            {
                Some(mode) if mode == "deny" => {
                    allowlist_deny_reason = Some("workspace allowlist denies this tool".into());
                }
                Some(_) => {}
                None if server.default_tool_access == "deny" => {
                    allowlist_deny_reason =
                        Some("not in workspace allowlist (server default = deny)".into());
                }
                None => {}
            }
        }
        if allowlist_deny_reason.is_none() {
            if tool.is_none() {
                allowlist_deny_reason = Some(format!(
                    "tool '{tool_name}' is not registered on server '{}'",
                    server.name
                ));
            } else if !tool_enabled {
                allowlist_deny_reason = Some(format!(
                    "tool '{tool_name}' is disabled (per-tool permission)"
                ));
            }
        }
        let allowlist_step = match &allowlist_deny_reason {
            Some(reason) => PolicyTraceStep {
                stage: "allowlist".into(),
                outcome: "deny".into(),
                detail: reason.clone(),
                policy_id: None,
            },
            None => PolicyTraceStep {
                stage: "allowlist".into(),
                outcome: "pass".into(),
                detail: format!(
                    "server '{}' enabled; tool '{tool_name}' registered and allowed",
                    server.name
                ),
                policy_id: None,
            },
        };

        // Stage 2: policy_rules (most-restrictive-wins)
        let rules = self
            .policies()
            .list_applicable(workspace_id.unwrap_or(""))
            .await?;
        let pctx = PolicyCtx {
            server_id: &server.id,
            server_name: &server.name,
            tool: tool_name,
            risk_label: &risk_label,
            injection_risk: &injection_risk,
            mutating,
            direction: "outbound",
            caller_kind: "ui",
            workspace_id,
        };
        let matched_rule = policy::matching_rule(&rules, &pctx);
        let (effect, matched_policy_id) = match matched_rule {
            Some(r) => (policy::effect_for_rule(r), Some(r.id.clone())),
            None => (Effect::Allow, None),
        };
        let (policy_decision, policy_reason) = match &effect {
            Effect::Allow => ("allow", None),
            Effect::Deny(r) => ("deny", Some(r.clone())),
            Effect::RequireApproval(r) => ("require_approval", Some(r.clone())),
            Effect::RequireDryRun(r) => ("require_dry_run", Some(r.clone())),
        };
        let policy_step = match matched_rule {
            Some(r) => {
                let (outcome, detail) = match &effect {
                    Effect::Allow => (
                        "pass",
                        format!("matched allow policy '{}' ({})", r.name, r.id),
                    ),
                    Effect::Deny(reason) => (
                        "deny",
                        format!("matched policy '{}' (deny): {reason}", r.name),
                    ),
                    Effect::RequireApproval(reason) => (
                        "require_approval",
                        format!("matched policy '{}' (require_approval): {reason}", r.name),
                    ),
                    Effect::RequireDryRun(reason) => (
                        "require_dry_run",
                        format!("matched policy '{}' (require_dry_run): {reason}", r.name),
                    ),
                };
                PolicyTraceStep {
                    stage: "policy_rules".into(),
                    outcome: outcome.into(),
                    detail,
                    policy_id: Some(r.id.clone()),
                }
            }
            None => PolicyTraceStep {
                stage: "policy_rules".into(),
                outcome: "pass".into(),
                detail: "no matching policy rule restricts this call".into(),
                policy_id: None,
            },
        };

        // Stage 3: tool_risk (risk label, injection risk, mutating, dangerous default, per-tool gate)
        let require_approval_dangerous = self.require_approval_dangerous().await;
        let dangerous_default = risk_label == "dangerous" && require_approval_dangerous;
        let risk_requires_approval = tool_require_approval || dangerous_default;
        let mut risk_notes: Vec<&str> = Vec::new();
        if changed {
            risk_notes.push("tool changed since last review");
        } else if tool.as_ref().is_some_and(|t| t.require_approval) {
            risk_notes.push("per-tool require_approval enabled");
        }
        if dangerous_default {
            risk_notes.push("dangerous tool requires approval");
        }
        let risk_suffix = if risk_notes.is_empty() {
            String::new()
        } else {
            format!("; {}", risk_notes.join(", "))
        };
        let risk_step = PolicyTraceStep {
            stage: "tool_risk".into(),
            outcome: if risk_requires_approval {
                "require_approval"
            } else {
                "pass"
            }
            .into(),
            detail: format!(
                "risk={risk_label}, injection={injection_risk}, mutating={mutating}, \
                 mcp_require_approval_dangerous={require_approval_dangerous}{risk_suffix}"
            ),
            policy_id: None,
        };

        // Stage 4: auto_approve. Never clears anything here: `invoke` runs the
        // `REGISTERED_SERVERS` stage set, which has no auto-approve stage.
        let denied_before_auto =
            allowlist_deny_reason.is_some() || matches!(effect, Effect::Deny(_));
        let policy_requires_approval = matches!(effect, Effect::RequireApproval(_));
        let policy_requires_dry_run = matches!(effect, Effect::RequireDryRun(_));
        let needs_approval = policy_requires_approval || risk_requires_approval;
        let auto_approve_step = PolicyTraceStep {
            stage: "auto_approve".into(),
            outcome: "skip".into(),
            detail: if denied_before_auto {
                "skipped: call already denied"
            } else if !needs_approval {
                "skipped: approval not required"
            } else {
                "skipped: auto-approve rules cover only Otto's own tools"
            }
            .into(),
            policy_id: None,
        };

        // Stage 5: final verdict
        let (final_decision, final_detail, final_policy_id) =
            if let Some(reason) = &allowlist_deny_reason {
                ("deny", format!("denied at allowlist: {reason}"), None)
            } else if let Effect::Deny(reason) = &effect {
                (
                    "deny",
                    format!("denied by policy: {reason}"),
                    matched_policy_id.clone(),
                )
            } else if policy_requires_dry_run {
                let reason = policy_reason.as_deref().unwrap_or("policy require_dry_run");
                (
                    "require_dry_run",
                    format!("dry-run preview required: {reason}"),
                    matched_policy_id.clone(),
                )
            } else if needs_approval {
                if policy_requires_approval {
                    let reason = policy_reason
                        .as_deref()
                        .unwrap_or("policy require_approval");
                    (
                        "require_approval",
                        format!("approval required by policy: {reason}"),
                        matched_policy_id.clone(),
                    )
                } else {
                    (
                        "require_approval",
                        format!("approval required by tool risk ({risk_label})"),
                        None,
                    )
                }
            } else {
                (
                    "allow",
                    "allowed: passed all governance checks".to_string(),
                    matched_policy_id.clone(),
                )
            };

        let final_step = PolicyTraceStep {
            stage: "final".into(),
            outcome: final_decision.into(),
            detail: final_detail,
            policy_id: final_policy_id,
        };

        let trace = vec![
            allowlist_step,
            policy_step,
            risk_step,
            auto_approve_step,
            final_step,
        ];

        Ok(json!({
            "server": server.name,
            "tool": tool_name,
            "risk_label": risk_label,
            "injection_risk": injection_risk,
            "policy_decision": policy_decision,
            "reason": policy_reason,
            "final_decision": final_decision,
            "trace": trace,
        }))
    }

    async fn require_approval_dangerous(&self) -> bool {
        SettingsRepo::new(self.pool.clone())
            .get_cached(
                "mcp_require_approval_dangerous",
                std::time::Duration::from_secs(2),
            )
            .await
            .ok()
            .flatten()
            .and_then(|v| v.as_bool())
            .unwrap_or(true)
    }

    // ---- audit helpers (every terminal path writes exactly one row) -------

    #[allow(clippy::too_many_arguments)]
    async fn terminal_deny(
        &self,
        server: &McpServerDetail,
        tool: &str,
        args: &Value,
        risk_label: &str,
        injection_risk: &str,
        ctx: &InvokeCtx,
        reason: &str,
    ) -> Result<InvokeOutcome> {
        self.audit_terminal(
            server,
            tool,
            args,
            risk_label,
            injection_risk,
            ctx,
            "denied",
            Some(reason),
            None,
        )
        .await?;
        Ok(InvokeOutcome::Denied {
            reason: reason.to_string(),
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn audit_terminal(
        &self,
        server: &McpServerDetail,
        tool: &str,
        args: &Value,
        risk_label: &str,
        injection_risk: &str,
        ctx: &InvokeCtx,
        decision: &str,
        reason: Option<&str>,
        approval_id: Option<&str>,
    ) -> Result<()> {
        self.call_log()
            .insert(NewCallLog {
                workspace_id: ctx.workspace_id.clone(),
                server_id: Some(server.id.clone()),
                server_name: Some(server.name.clone()),
                tool: tool.to_string(),
                direction: ctx.direction.clone(),
                caller_user_id: ctx.caller_user_id.clone(),
                caller_kind: Some(ctx.caller_kind.clone()),
                args_redacted_json: redact_json(args).value.to_string(),
                decision: decision.to_string(),
                decision_reason: reason.map(str::to_string),
                risk_label: Some(risk_label.to_string()),
                injection_risk: Some(injection_risk.to_string()),
                dry_run: decision == "dry_run",
                ok: decision == "dry_run", // denials/pending are not "ok" outcomes
                error: None,
                latency_ms: None,
                bytes: None,
                rows: None,
                approval_id: approval_id.map(str::to_string),
                caller_session_id: ctx.caller_session_id.clone(),
            })
            .await
            .map(|_| ())
    }
}

/// Canonical (sorted-key) JSON + sha256 hex. Binds an approval to exact args so a
/// post-approval argument swap is rejected by the gate.
pub fn canonical_hash(v: &Value) -> String {
    let mut hasher = Sha256::new();
    hasher.update(canonical_string(v).as_bytes());
    hex::encode(hasher.finalize())
}

/// Fail-closed audit row inserted before a tool runs, finalized on every exit.
/// Dropped while still armed (an early `?` between insert and finalize, or the
/// invoke future cancelled mid-call) it finalizes the row as failed off-thread.
pub struct PendingAuditRow {
    repo: McpCallLogRepo,
    id: String,
    armed: bool,
}

impl PendingAuditRow {
    pub fn new(repo: McpCallLogRepo, id: String) -> Self {
        Self {
            repo,
            id,
            armed: true,
        }
    }

    /// Finalize an outward operation under its own name, including in a program.
    pub async fn finish_outward(
        mut self,
        result: otto_core::Result<Value>,
        started: std::time::Instant,
        auto: Option<&Value>,
    ) -> Value {
        let latency = started.elapsed().as_millis() as i64;
        let mut env = match result {
            Ok(value) => {
                let bytes = serde_json::to_vec(&value)
                    .map(|v| v.len() as i64)
                    .unwrap_or(0);
                let _ = self
                    .repo
                    .finalize(&self.id, true, None, Some(latency), Some(bytes), None)
                    .await;
                self.disarm();
                serde_json::json!({"decision":"allowed","executed":true,"content":value})
            }
            Err(e) => {
                let err = otto_core::redact::redact_text(&e.to_string()).value;
                self.finish_error(&err, started).await;
                serde_json::json!({"decision":"error","executed":true,"is_error":true,"content":{"error":err}})
            }
        };
        if let Some(by) = auto {
            env["auto_approved_by"] = by.clone();
        }
        env
    }

    pub async fn finish_error(mut self, message: &str, started: std::time::Instant) {
        let latency = started.elapsed().as_millis() as i64;
        let _ = self
            .repo
            .finalize(&self.id, false, Some(message), Some(latency), None, None)
            .await;
        self.disarm();
    }

    /// The caller finalizes the row itself.
    pub fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PendingAuditRow {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let repo = self.repo.clone();
        let id = std::mem::take(&mut self.id);
        rt.spawn(async move {
            let _ = repo
                .finalize(
                    &id,
                    false,
                    Some("call aborted before completion"),
                    None,
                    None,
                    None,
                )
                .await;
        });
    }
}

fn canonical_string(v: &Value) -> String {
    match v {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let inner: Vec<String> = keys
                .into_iter()
                .map(|k| format!("{:?}:{}", k, canonical_string(&map[k])))
                .collect();
            format!("{{{}}}", inner.join(","))
        }
        Value::Array(items) => {
            let inner: Vec<String> = items.iter().map(canonical_string).collect();
            format!("[{}]", inner.join(","))
        }
        other => other.to_string(),
    }
}

/// Recursively cap every JSON array to `MAX_ROWS`, appending a marker; tracks the
/// largest array length seen (the audited row count).
fn cap_rows(v: Value, max_seen: &mut usize) -> Value {
    match v {
        Value::Array(items) => {
            let n = items.len();
            if n > *max_seen {
                *max_seen = n;
            }
            let truncated = n > MAX_ROWS;
            let mut out: Vec<Value> = items
                .into_iter()
                .take(MAX_ROWS)
                .map(|i| cap_rows(i, max_seen))
                .collect();
            if truncated {
                out.push(Value::String(format!(
                    "[otto: truncated — {n} items, showing first {MAX_ROWS}]"
                )));
            }
            Value::Array(out)
        }
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(k, val)| (k, cap_rows(val, max_seen)))
                .collect(),
        ),
        other => other,
    }
}

/// Hash of everything that shapes an outbound client: transport, command,
/// args, plaintext env/url/headers and the resolved secrets. Secrets are
/// hashed (never stored) so a rotated key replaces the pooled client.
/// Plaintext-only config fingerprint (no Keychain I/O) used for the warm
/// pool fast-path alongside `(updated_at, secret_epoch)`.
fn client_plaintext_hash(server: &McpServerDetail) -> String {
    let mut h = Sha256::new();
    let mut put = |tag: &str, v: &str| {
        h.update(tag.as_bytes());
        h.update((v.len() as u64).to_le_bytes());
        h.update(v.as_bytes());
    };
    put("transport", &server.transport);
    put("command", &server.command);
    for a in &server.args {
        put("arg", a);
    }
    put("url", server.url.as_deref().unwrap_or(""));
    for (k, v) in &server.env {
        put("env.k", k);
        put("env.v", v);
    }
    for (k, v) in &server.headers {
        put("hdr.k", k);
        put("hdr.v", v);
    }
    put("has_secret", if server.has_secret { "1" } else { "0" });
    for k in &server.secret_env_keys {
        put("sek", k);
    }
    for k in &server.secret_header_keys {
        put("shk", k);
    }
    hex::encode(h.finalize())
}

fn client_config_hash(
    server: &McpServerDetail,
    secret_env: &BTreeMap<String, String>,
    secret_headers: &BTreeMap<String, String>,
) -> String {
    let mut h = Sha256::new();
    let mut put = |tag: &str, v: &str| {
        h.update(tag.as_bytes());
        h.update((v.len() as u64).to_le_bytes());
        h.update(v.as_bytes());
    };
    put("transport", &server.transport);
    put("command", &server.command);
    for a in &server.args {
        put("arg", a);
    }
    put("url", server.url.as_deref().unwrap_or(""));
    for (k, v) in &server.env {
        put("env.k", k);
        put("env.v", v);
    }
    for (k, v) in &server.headers {
        put("hdr.k", k);
        put("hdr.v", v);
    }
    for (k, v) in secret_env {
        put("senv.k", k);
        put("senv.v", v);
    }
    for (k, v) in secret_headers {
        put("shdr.k", k);
        put("shdr.v", v);
    }
    hex::encode(h.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sweep_probes_only_recently_used_servers() {
        // Transport-independent since R5: HTTP servers are lazy like stdio.
        let min = Duration::from_secs(60);
        assert_eq!(sweep_action(false, None), SweepAction::Skip);
        assert_eq!(sweep_action(true, None), SweepAction::Skip);
        assert_eq!(
            sweep_action(false, Some(SWEEP_RECENT + min)),
            SweepAction::Skip
        );
        assert_eq!(sweep_action(false, Some(min)), SweepAction::Probe);
        assert_eq!(sweep_action(true, Some(min)), SweepAction::PingLive);
    }

    #[test]
    fn canonical_hash_is_key_order_independent() {
        let a = json!({"a":1,"b":[1,2,{"x":1,"y":2}]});
        let b = json!({"b":[1,2,{"y":2,"x":1}],"a":1});
        assert_eq!(canonical_hash(&a), canonical_hash(&b));
        let c = json!({"a":1,"b":[1,2,{"x":1,"y":3}]});
        assert_ne!(canonical_hash(&a), canonical_hash(&c));
    }

    #[test]
    fn env_keys_must_be_shell_names_to_reach_sessions() {
        let k = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(env_key_error(&k(&["API_KEY", "_x", "LOG2"])), None);
        let err = env_key_error(&k(&["OK", "LINEAR-API-KEY"])).unwrap();
        assert!(err.contains("\"LINEAR-API-KEY\""), "{err}");
        assert!(env_key_error(&k(&["2FA"])).is_some());
        assert!(env_key_error(&k(&[""])).is_some());
    }

    /// The two secret-blob writers serialize on one per-server lock; other
    /// servers' saves don't wait on it.
    #[tokio::test]
    async fn secret_writers_share_one_lock_per_server() {
        struct NoSecrets;
        impl SecretStore for NoSecrets {
            fn put(&self, _: &str, _: &str) -> otto_core::Result<()> {
                Ok(())
            }
            fn get(&self, _: &str) -> otto_core::Result<Option<String>> {
                Ok(None)
            }
            fn delete(&self, _: &str) -> otto_core::Result<()> {
                Ok(())
            }
        }
        let pool: DbPool = sqlx::sqlite::SqlitePoolOptions::new()
            .connect_lazy("sqlite::memory:")
            .unwrap()
            .into();
        let svc = McpService::new(pool, Arc::new(NoSecrets));
        let other_surface = svc.clone();
        let held = svc.lock_secrets("s1").await;
        assert!(
            other_surface.secret_locks.try_lock("s1").is_none(),
            "a clone (the other route's handle) must see the same lock"
        );
        assert!(other_surface.secret_locks.try_lock("s2").is_some());
        drop(held);
        assert!(other_surface.secret_locks.try_lock("s1").is_some());
    }

    /// Require-dry-run: a preview licenses ONE repeat of the same call, the
    /// check alone does not use it up, and a clone sees the same previews.
    #[tokio::test]
    async fn a_preview_licenses_one_matching_call() {
        struct NoSecrets;
        impl SecretStore for NoSecrets {
            fn put(&self, _: &str, _: &str) -> otto_core::Result<()> {
                Ok(())
            }
            fn get(&self, _: &str) -> otto_core::Result<Option<String>> {
                Ok(None)
            }
            fn delete(&self, _: &str) -> otto_core::Result<()> {
                Ok(())
            }
        }
        let pool: DbPool = sqlx::sqlite::SqlitePoolOptions::new()
            .connect_lazy("sqlite::memory:")
            .unwrap()
            .into();
        let svc = McpService::new(pool, Arc::new(NoSecrets));
        assert!(!svc.take_preview("k", false), "no preview yet");
        svc.record_preview("k".into());
        let other = svc.clone();
        assert!(other.take_preview("k", false), "checking keeps it");
        assert!(!svc.take_preview("other-args", false));
        assert!(svc.take_preview("k", true), "the real call uses it");
        assert!(!svc.take_preview("k", false), "used up");
    }
}

/// Query budgets and verdict equivalence for the batched resource checks
/// (perf/10-mcp F4/F9): the per-server batch must answer exactly what the
/// single `resource_allowed` answers, for a fixed handful of statements.
#[cfg(test)]
mod batch_tests {
    use super::*;
    use otto_core::access::{AccessActor, AccessMode, AccessPolicy, AccessRule, ResourceKind};
    use otto_core::access::{RuleEffect, SubjectKind};

    struct NoSecrets;
    impl SecretStore for NoSecrets {
        fn put(&self, _: &str, _: &str) -> Result<()> {
            Ok(())
        }
        fn get(&self, _: &str) -> Result<Option<String>> {
            Ok(None)
        }
        fn delete(&self, _: &str) -> Result<()> {
            Ok(())
        }
    }

    async fn setup(tools: usize) -> (McpService, McpServerDetail, Vec<otto_core::domain::User>) {
        // One connection keeps the in-memory database alive and shared.
        let pool: otto_state::DbPool = {
            let p = sqlx::sqlite::SqlitePoolOptions::new()
                .max_connections(1)
                .connect("sqlite::memory:")
                .await
                .unwrap();
            otto_state::migrator().run(&p).await.unwrap();
            p.into()
        };
        let now = chrono::Utc::now().to_rfc3339();
        for (id, root) in [("root", 1), ("bob", 0), ("eve", 0)] {
            sqlx::query("INSERT INTO users (id, username, password_hash, display_name, is_root, created_at) VALUES (?, ?, 'x', ?, ?, ?)")
                .bind(id).bind(id).bind(id).bind(root).bind(&now)
                .execute(&pool).await.unwrap();
        }
        sqlx::query(
            "INSERT INTO workspaces (id, name, root_path, created_at) VALUES ('w', 'w', '/tmp', ?)",
        )
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
        for (u, role) in [("root", "admin"), ("bob", "editor")] {
            sqlx::query(
                "INSERT INTO workspace_members (workspace_id, user_id, role) VALUES ('w', ?, ?)",
            )
            .bind(u)
            .bind(role)
            .execute(&pool)
            .await
            .unwrap();
        }
        // bob may use MCP (View) and is a workspace member; eve is neither.
        sqlx::query(
            "INSERT INTO user_feature_grants (user_id, feature, capability) VALUES ('bob', 'mcp', 'view')",
        )
        .execute(&pool)
        .await
        .unwrap();
        let svc = McpService::new(pool.clone(), Arc::new(NoSecrets));
        let server = svc
            .registry()
            .create(otto_state::NewServerRow {
                workspace_id: "w".into(),
                name: "s".into(),
                transport: "stdio".into(),
                command: "true".into(),
                args: vec![],
                env: Default::default(),
                url: None,
                description: None,
                headers: Default::default(),
                secret_ref: None,
                secret_env_keys: vec![],
                secret_header_keys: vec![],
                injection_risk: "low".into(),
                default_tool_access: "allow".into(),
                enabled: true,
                created_by: "root".into(),
            })
            .await
            .unwrap();
        let discovered: Vec<otto_state::DiscoveredTool> = (0..tools)
            .map(|i| otto_state::DiscoveredTool {
                name: format!("t{i}"),
                title: None,
                description: None,
                input_schema: json!({"type": "object"}),
                annotations: json!({}),
                risk_label: "read".into(),
                injection_risk: "low".into(),
                mutating: false,
                supports_dry_run: false,
            })
            .collect();
        svc.tools()
            .upsert_discovered(&server.id, &discovered)
            .await
            .unwrap();
        let mut users = Vec::new();
        for u in ["root", "bob", "eve"] {
            users.push(
                otto_state::UsersRepo::new(pool.clone())
                    .get(&u.to_string())
                    .await
                    .unwrap(),
            );
        }
        (svc, server, users)
    }

    /// Replace the server's policy (creation may have initialized one).
    async fn set_policy(
        svc: &McpService,
        server: &McpServerDetail,
        mode: AccessMode,
        rules: Vec<AccessRule>,
    ) {
        let repo = otto_state::ResourceAccessRepo::new(svc.pool.clone());
        let current = repo
            .get_policy(ResourceKind::McpServer, &server.id)
            .await
            .unwrap();
        let policy = AccessPolicy {
            kind: ResourceKind::McpServer,
            resource_id: server.id.clone(),
            mode,
            revision: current.revision,
            rules,
        };
        repo.put_policy(
            &policy,
            current.revision,
            &AccessActor {
                real_user_id: "root".into(),
                effective_user_id: None,
            },
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn legacy_visible_tools_cost_a_fixed_handful_of_statements() {
        let (svc, server, users) = setup(50).await;
        set_policy(&svc, &server, AccessMode::Legacy, vec![]).await;
        let before = svc.pool.op_count();
        let visible = svc.visible_tools(&server, &users[1]).await.unwrap();
        let used = svc.pool.op_count() - before;
        assert_eq!(visible.len(), 50);
        // live policy + the tool list; it used to be 3 checks × ~2 statements
        // per tool (≈ 300 for 50 tools).
        assert!(used <= 3, "{used} statements for 50 tools");
    }

    #[tokio::test]
    async fn enforced_batch_verdicts_equal_the_single_checks() {
        let (svc, server, users) = setup(6).await;
        let rule = |op: Vec<&str>, children: Option<Vec<&str>>, effect| AccessRule {
            id: otto_core::new_id(),
            subject_kind: SubjectKind::User,
            subject_id: "bob".into(),
            effect,
            operations: op.into_iter().map(str::to_string).collect(),
            children: children.map(|c| c.into_iter().map(str::to_string).collect()),
            grantable_operations: vec![],
            credential_connection_id: None,
        };
        set_policy(
            &svc,
            &server,
            AccessMode::Enforced,
            vec![
                rule(
                    vec!["discover", "invoke"],
                    Some(vec!["t1", "t2", "t3"]),
                    RuleEffect::Allow,
                ),
                rule(vec!["configure"], Some(vec!["t4"]), RuleEffect::Allow),
                rule(vec!["invoke"], Some(vec!["t2"]), RuleEffect::Deny),
                rule(vec!["discover"], None, RuleEffect::Allow),
            ],
        )
        .await;
        let tools: Vec<String> = (0..6).map(|i| format!("t{i}")).collect();
        for user in &users {
            let mut single = Vec::new();
            let mut checks = Vec::new();
            for t in &tools {
                for op in ["discover", "invoke", "configure"] {
                    single.push(
                        svc.resource_allowed(&server, user, op, Some(t))
                            .await
                            .unwrap(),
                    );
                    checks.push((op, Some(t.as_str())));
                }
            }
            single.push(
                svc.resource_allowed(&server, user, "discover", None)
                    .await
                    .unwrap(),
            );
            checks.push(("discover", None));
            let live = otto_state::ResourceAccessRepo::new(svc.pool.clone())
                .get_live_policy(ResourceKind::McpServer, &server.id)
                .await
                .unwrap();
            let batch = svc
                .resource_allowed_under(&live, &server, user, &checks)
                .await
                .unwrap();
            assert_eq!(batch, single, "user {}", user.id);
            // visible_tools = discover && (invoke || configure), per tool.
            let expect: Vec<String> = tools
                .iter()
                .enumerate()
                .filter(|(i, _)| single[i * 3] && (single[i * 3 + 1] || single[i * 3 + 2]))
                .map(|(_, t)| t.clone())
                .collect();
            let got: Vec<String> = svc
                .visible_tools(&server, user)
                .await
                .unwrap()
                .into_iter()
                .map(|t| t.name)
                .collect();
            assert_eq!(got, expect, "user {}", user.id);
        }
        // The rules really discriminate (bob sees a strict subset), so the
        // equality above is not vacuous.
        let bob: Vec<String> = svc
            .visible_tools(&server, &users[1])
            .await
            .unwrap()
            .into_iter()
            .map(|t| t.name)
            .collect();
        assert!(!bob.is_empty() && bob.len() < 6, "{bob:?}");
    }

    /// A stdio MCP server (shell) answering `initialize`, `tools/list` and
    /// `tools/call` — enough for the full governed pipeline to EXECUTE.
    async fn stdio_server(svc: &McpService) -> McpServerDetail {
        let script = r#"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | grep -o '"id":[0-9]*' | head -n 1 | cut -d: -f2)
  case "$line" in
    *'"initialize"'*) printf '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2024-11-05","capabilities":{},"serverInfo":{"name":"mock","version":"1"}}}\n' ;;
    *'"tools/call"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"ok"}],"isError":false}}\n' "$id" ;;
    *'"tools/list"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[]}}\n' "$id" ;;
  esac
done
"#;
        let mut env = BTreeMap::new();
        env.insert(
            "PATH".to_string(),
            std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".into()),
        );
        let server = svc
            .registry()
            .create(otto_state::NewServerRow {
                workspace_id: "w".into(),
                name: "live".into(),
                transport: "stdio".into(),
                command: "sh".into(),
                args: vec!["-c".into(), script.into()],
                env,
                url: None,
                description: None,
                headers: Default::default(),
                secret_ref: None,
                secret_env_keys: vec![],
                secret_header_keys: vec![],
                injection_risk: "low".into(),
                default_tool_access: "allow".into(),
                enabled: true,
                created_by: "root".into(),
            })
            .await
            .unwrap();
        svc.tools()
            .upsert_discovered(
                &server.id,
                &[otto_state::DiscoveredTool {
                    name: "echo".into(),
                    title: None,
                    description: None,
                    input_schema: json!({"type": "object"}),
                    annotations: json!({}),
                    risk_label: "read".into(),
                    injection_risk: "low".into(),
                    mutating: false,
                    supports_dry_run: false,
                }],
            )
            .await
            .unwrap();
        server
    }

    /// Statements for one EXECUTED outbound call (perf2/10-mcp R6), measured
    /// on a warm client (the parked session is reused — no spawn).
    async fn executed_call_cost(svc: &McpService, server: &McpServerDetail) -> u64 {
        let ctx = InvokeCtx {
            workspace_id: Some("w".into()),
            dry_run: false,
            caller_user_id: Some("bob".into()),
            caller_kind: "ui".into(),
            direction: "outbound".into(),
            caller_session_id: None,
        };
        let args = json!({"q": 1});
        let run = || svc.invoke(&server.id, "echo", &args, &ctx);
        let warm = run().await.unwrap();
        assert!(
            matches!(
                warm,
                InvokeOutcome::Executed {
                    is_error: false,
                    ..
                }
            ),
            "{warm:?}"
        );
        let before = svc.pool.op_count();
        let out = run().await.unwrap();
        let used = svc.pool.op_count() - before;
        assert!(matches!(out, InvokeOutcome::Executed { .. }), "{out:?}");
        used
    }

    #[tokio::test]
    async fn an_executed_outbound_call_stays_within_its_statement_budget() {
        let (svc, _, _) = setup(0).await;
        let server = stdio_server(&svc).await;
        set_policy(&svc, &server, AccessMode::Legacy, vec![]).await;
        let legacy = executed_call_cost(&svc, &server).await;
        // Enforced: bob may invoke `echo`. Each of the two authorization
        // points (entry + the pre-execution re-check, a security property)
        // reads the user, capability, membership and groups LIVE.
        set_policy(
            &svc,
            &server,
            AccessMode::Enforced,
            vec![AccessRule {
                id: otto_core::new_id(),
                subject_kind: SubjectKind::User,
                subject_id: "bob".into(),
                effect: RuleEffect::Allow,
                operations: vec!["discover".into(), "invoke".into()],
                children: None,
                grantable_operations: vec![],
                credential_connection_id: None,
            }],
        )
        .await;
        let enforced = executed_call_cost(&svc, &server).await;
        eprintln!("executed outbound call: legacy={legacy} enforced={enforced} statements");
        assert!(legacy <= LEGACY_INVOKE_BUDGET, "legacy invoke: {legacy}");
        assert!(
            enforced <= ENFORCED_INVOKE_BUDGET,
            "enforced invoke: {enforced}"
        );
        svc.evict_client(&server.id);
    }
    fn bob_ctx(session: Option<&str>) -> InvokeCtx {
        InvokeCtx {
            workspace_id: Some("w".into()),
            dry_run: false,
            caller_user_id: Some("bob".into()),
            caller_kind: "gateway".into(),
            direction: "outbound".into(),
            caller_session_id: session.map(str::to_string),
        }
    }

    /// The calling agent session reaches the approval card and the audit row
    /// (it used to be dropped on the way in).
    #[tokio::test]
    async fn the_calling_session_is_kept_on_the_approval_and_the_audit_row() {
        let (svc, _, _) = setup(0).await;
        let server = stdio_server(&svc).await;
        set_policy(&svc, &server, AccessMode::Legacy, vec![]).await;
        let echo = svc.tools().get_by_name(&server.id, "echo").await.unwrap();
        svc.tools()
            .patch(&echo.id, None, Some(true), None, None)
            .await
            .unwrap();
        let out = svc
            .invoke(
                &server.id,
                "echo",
                &json!({"q": 1}),
                &bob_ctx(Some("sess-1")),
            )
            .await
            .unwrap();
        let InvokeOutcome::Pending { approval_id, .. } = out else {
            panic!("expected a pending approval, got {out:?}");
        };
        let approval = svc.approvals().get(&approval_id).await.unwrap();
        assert_eq!(approval.requested_by_session_id.as_deref(), Some("sess-1"));
        let (session,): (Option<String>,) =
            sqlx::query_as("SELECT caller_session_id FROM mcp_call_log WHERE approval_id = ?")
                .bind(&approval_id)
                .fetch_one(&svc.pool)
                .await
                .unwrap();
        assert_eq!(session.as_deref(), Some("sess-1"));
        svc.evict_client(&server.id);
    }

    /// Policy "require dry run", end to end: the first call is the preview,
    /// the identical repeat executes, the next one needs a fresh preview, and
    /// different arguments never ride on another call's preview.
    #[tokio::test]
    async fn require_dry_run_previews_then_runs_the_identical_repeat() {
        let (svc, _, _) = setup(0).await;
        let server = stdio_server(&svc).await;
        set_policy(&svc, &server, AccessMode::Legacy, vec![]).await;
        svc.policies()
            .create(otto_state::NewPolicy {
                workspace_id: None,
                name: "preview echo".into(),
                enabled: true,
                priority: 100,
                match_json: json!({"tool": "echo"}),
                effect: "require_dry_run".into(),
                reason: None,
                created_by: "root".into(),
            })
            .await
            .unwrap();
        let ctx = bob_ctx(None);
        async fn call(
            svc: &McpService,
            server: &McpServerDetail,
            ctx: &InvokeCtx,
            args: Value,
        ) -> InvokeOutcome {
            svc.invoke(&server.id, "echo", &args, ctx).await.unwrap()
        }
        let first = call(&svc, &server, &ctx, json!({"q": 1})).await;
        assert!(matches!(first, InvokeOutcome::DryRun { .. }), "{first:?}");
        let other = call(&svc, &server, &ctx, json!({"q": 2})).await;
        assert!(matches!(other, InvokeOutcome::DryRun { .. }), "{other:?}");
        let repeat = call(&svc, &server, &ctx, json!({"q": 1})).await;
        assert!(
            matches!(repeat, InvokeOutcome::Executed { .. }),
            "{repeat:?}"
        );
        let again = call(&svc, &server, &ctx, json!({"q": 1})).await;
        assert!(matches!(again, InvokeOutcome::DryRun { .. }), "{again:?}");
        svc.evict_client(&server.id);
    }

    /// Measured 12: entry server/tool/access/allowlist/policy, audit insert,
    /// the same five live reads AFTER transport admission, and audit finalize.
    /// Four extra reads close server/tool/allowlist/policy revocation races;
    /// their cost is constant in the number of tools (warm reused session).
    const LEGACY_INVOKE_BUDGET: u64 = 13;
    /// Measured 20: Legacy + user / capability / membership / groups at BOTH
    /// authorization points (deliberately live at the re-check).
    const ENFORCED_INVOKE_BUDGET: u64 = 22;
    async fn audit_row(
        svc: &McpService,
        id: &str,
    ) -> (String, Option<String>, i64, Option<String>) {
        sqlx::query_as("SELECT decision, decision_reason, ok, error FROM mcp_call_log WHERE id = ?")
            .bind(id)
            .fetch_one(&svc.pool)
            .await
            .unwrap()
    }

    fn pre_exec_row() -> NewCallLog {
        NewCallLog {
            workspace_id: None,
            server_id: None,
            server_name: None,
            tool: "echo".into(),
            direction: "outbound".into(),
            caller_user_id: Some("bob".into()),
            caller_kind: Some("ui".into()),
            args_redacted_json: "{}".into(),
            decision: "allowed".into(),
            decision_reason: None,
            risk_label: None,
            injection_risk: None,
            dry_run: false,
            ok: false,
            error: None,
            latency_ms: None,
            bytes: None,
            rows: None,
            approval_id: None,
            caller_session_id: None,
        }
    }

    #[tokio::test]
    async fn recheck_deny_rewrites_the_pre_exec_row_not_a_second_row() {
        let (svc, _, _) = setup(0).await;
        let id = svc.call_log().insert(pre_exec_row()).await.unwrap();
        // What the re-check deny path does: one row, decision "denied".
        let mut guard = PendingAuditRow::new(svc.call_log(), id.clone());
        guard.disarm();
        svc.call_log()
            .finalize_decision(&id, "denied", "resource access revoked before execution")
            .await
            .unwrap();
        drop(guard);
        let (decision, reason, ok, _) = audit_row(&svc, &id).await;
        assert_eq!(decision, "denied");
        assert_eq!(
            reason.as_deref(),
            Some("resource access revoked before execution")
        );
        assert_eq!(ok, 0);
        let (n,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM mcp_call_log")
            .fetch_one(&svc.pool)
            .await
            .unwrap();
        assert_eq!(n, 1, "no second audit row");
    }

    #[tokio::test]
    async fn dropped_armed_audit_guard_finalizes_the_row_as_failed() {
        let (svc, _, _) = setup(0).await;
        let id = svc.call_log().insert(pre_exec_row()).await.unwrap();
        // An early `?` / cancellation drops the guard still armed.
        drop(PendingAuditRow::new(svc.call_log(), id.clone()));
        let mut error = None;
        for _ in 0..200 {
            error = audit_row(&svc, &id).await.3;
            if error.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(error.as_deref(), Some("call aborted before completion"));
    }

    #[tokio::test]
    async fn evaluate_preview_emits_five_stage_trace_across_all_scenarios() {
        let (svc, server, _) = setup(0).await;
        svc.tools()
            .upsert_discovered(
                &server.id,
                &[
                    DiscoveredTool {
                        name: "list_repos".into(),
                        title: None,
                        description: None,
                        input_schema: json!({"type": "object"}),
                        annotations: json!({}),
                        risk_label: "read".into(),
                        injection_risk: "low".into(),
                        mutating: false,
                        supports_dry_run: false,
                    },
                    DiscoveredTool {
                        name: "delete_repo".into(),
                        title: None,
                        description: None,
                        input_schema: json!({"type": "object"}),
                        annotations: json!({}),
                        risk_label: "dangerous".into(),
                        injection_risk: "high".into(),
                        mutating: true,
                        supports_dry_run: false,
                    },
                ],
            )
            .await
            .unwrap();

        let parse_trace = |v: &Value| -> Vec<PolicyTraceStep> {
            serde_json::from_value(v["trace"].clone()).expect("trace deserializes")
        };

        // 1. Clean allow (read tool, no policy, auto_approve skipped).
        let allow_res = svc
            .evaluate_preview(&server.id, "list_repos", Some("w"))
            .await
            .unwrap();
        assert_eq!(allow_res["server"], "s");
        assert_eq!(allow_res["tool"], "list_repos");
        assert_eq!(allow_res["risk_label"], "read");
        assert_eq!(allow_res["injection_risk"], "low");
        assert_eq!(allow_res["policy_decision"], "allow");
        assert!(allow_res["reason"].is_null());
        assert_eq!(allow_res["final_decision"], "allow");
        let trace = parse_trace(&allow_res);
        assert_eq!(trace.len(), 5);
        assert_eq!(trace[0].stage, "allowlist");
        assert_eq!(trace[0].outcome, "pass");
        assert_eq!(trace[1].stage, "policy_rules");
        assert_eq!(trace[1].outcome, "pass");
        assert_eq!(trace[1].policy_id, None);
        assert_eq!(trace[2].stage, "tool_risk");
        assert_eq!(trace[2].outcome, "pass");
        assert_eq!(trace[3].stage, "auto_approve");
        assert_eq!(trace[3].outcome, "skip");
        assert_eq!(trace[4].stage, "final");
        assert_eq!(trace[4].outcome, "allow");

        // 2. Dangerous tool requires approval by default (`mcp_require_approval_dangerous` = true).
        let danger_res = svc
            .evaluate_preview(&server.id, "delete_repo", Some("w"))
            .await
            .unwrap();
        assert_eq!(danger_res["risk_label"], "dangerous");
        assert_eq!(danger_res["policy_decision"], "allow");
        assert_eq!(danger_res["final_decision"], "require_approval");
        let trace = parse_trace(&danger_res);
        assert_eq!(trace.len(), 5);
        assert_eq!(trace[0].outcome, "pass");
        assert_eq!(trace[1].outcome, "pass");
        assert_eq!(trace[2].stage, "tool_risk");
        assert_eq!(trace[2].outcome, "require_approval");
        assert!(trace[2].detail.contains("dangerous"));
        assert_eq!(trace[3].stage, "auto_approve");
        assert_eq!(trace[3].outcome, "skip");
        assert_eq!(trace[4].stage, "final");
        assert_eq!(trace[4].outcome, "require_approval");

        // 3. An auto-approve rule that names the tool changes nothing: the
        //    pipeline has no such stage for a registered server.
        otto_state::McpAutoApproveRepo::new(svc.pool.clone())
            .create(otto_state::NewAutoApproveRule {
                name: "auto approve delete_repo in w".into(),
                scope: "workspace".into(),
                workspace_id: Some("w".into()),
                session_id: None,
                target_kind: "tool".into(),
                target: "delete_repo".into(),
                allow_irreversible: false,
                enabled: true,
                note: None,
                args_match: None,
                created_by: "root".into(),
            })
            .await
            .unwrap();
        let aa_res = svc
            .evaluate_preview(&server.id, "delete_repo", Some("w"))
            .await
            .unwrap();
        assert_eq!(aa_res["final_decision"], "require_approval");
        let trace = parse_trace(&aa_res);
        assert_eq!(trace.len(), 5);
        assert_eq!(trace[2].outcome, "require_approval");
        assert_eq!(trace[3].stage, "auto_approve");
        assert_eq!(trace[3].outcome, "skip");
        assert!(trace[3].detail.contains("only Otto's own tools"));
        assert_eq!(trace[3].policy_id, None);
        assert_eq!(trace[4].stage, "final");
        assert_eq!(trace[4].outcome, "require_approval");

        // 4. Policy deny ends it before the approval gate and records `policy_id`.
        let deny_policy = svc
            .policies()
            .create(otto_state::NewPolicy {
                workspace_id: Some("w".into()),
                name: "block deletes".into(),
                enabled: true,
                priority: 10,
                match_json: json!({"tool_glob": "delete_*"}),
                effect: "deny".into(),
                reason: Some("deletes are prohibited".into()),
                created_by: "root".into(),
            })
            .await
            .unwrap();
        let deny_res = svc
            .evaluate_preview(&server.id, "delete_repo", Some("w"))
            .await
            .unwrap();
        assert_eq!(deny_res["policy_decision"], "deny");
        assert_eq!(deny_res["reason"], "deletes are prohibited");
        assert_eq!(deny_res["final_decision"], "deny");
        let trace = parse_trace(&deny_res);
        assert_eq!(trace.len(), 5);
        assert_eq!(trace[0].outcome, "pass");
        assert_eq!(trace[1].stage, "policy_rules");
        assert_eq!(trace[1].outcome, "deny");
        assert_eq!(trace[1].policy_id.as_deref(), Some(deny_policy.id.as_str()));
        assert!(trace[1].detail.contains("block deletes"));
        assert_eq!(trace[3].stage, "auto_approve");
        assert_eq!(trace[3].outcome, "skip");
        assert_eq!(trace[4].stage, "final");
        assert_eq!(trace[4].outcome, "deny");
        assert_eq!(trace[4].policy_id.as_deref(), Some(deny_policy.id.as_str()));

        // 5. Allowlist deny comes first and sets final_decision = deny.
        svc.allowlist()
            .replace_for_ws(
                &"w".into(),
                &[otto_state::NewAllowlistEntry {
                    server_id: server.id.clone(),
                    tool_name: Some("list_repos".into()),
                    mode: "deny".into(),
                }],
                &"root".into(),
            )
            .await
            .unwrap();
        let al_res = svc
            .evaluate_preview(&server.id, "list_repos", Some("w"))
            .await
            .unwrap();
        assert_eq!(al_res["policy_decision"], "allow");
        assert_eq!(al_res["final_decision"], "deny");
        let trace = parse_trace(&al_res);
        assert_eq!(trace.len(), 5);
        assert_eq!(trace[0].stage, "allowlist");
        assert_eq!(trace[0].outcome, "deny");
        assert_eq!(trace[3].stage, "auto_approve");
        assert_eq!(trace[3].outcome, "skip");
        assert_eq!(trace[4].stage, "final");
        assert_eq!(trace[4].outcome, "deny");
    }

    /// The preview and the real call agree, an auto-approve rule on every tool
    /// included: such a rule never lets a registered server's tool run.
    #[tokio::test]
    async fn preview_and_pipeline_reach_the_same_verdict() {
        let (svc, server, _) = setup(0).await;
        set_policy(&svc, &server, AccessMode::Legacy, vec![]).await;
        let tool = |name: &str, risk: &str| DiscoveredTool {
            name: name.into(),
            title: None,
            description: None,
            input_schema: json!({"type": "object"}),
            annotations: json!({}),
            risk_label: risk.into(),
            injection_risk: "low".into(),
            mutating: risk != "read",
            supports_dry_run: false,
        };
        svc.tools()
            .upsert_discovered(
                &server.id,
                &[
                    tool("create_pr", "dangerous"),
                    tool("asked", "read"),
                    tool("previewed", "read"),
                    tool("denied", "read"),
                ],
            )
            .await
            .unwrap();
        for (name, effect) in [
            ("asked", "require_approval"),
            ("previewed", "require_dry_run"),
            ("denied", "deny"),
        ] {
            svc.policies()
                .create(otto_state::NewPolicy {
                    workspace_id: Some("w".into()),
                    name: name.into(),
                    enabled: true,
                    priority: 10,
                    match_json: json!({"tool": name}),
                    effect: effect.into(),
                    reason: None,
                    created_by: "root".into(),
                })
                .await
                .unwrap();
        }
        for name in ["create_pr", "asked", "previewed", "denied"] {
            otto_state::McpAutoApproveRepo::new(svc.pool.clone())
                .create(otto_state::NewAutoApproveRule {
                    name: name.into(),
                    scope: "global".into(),
                    workspace_id: None,
                    session_id: None,
                    target_kind: "tool".into(),
                    target: name.into(),
                    allow_irreversible: true,
                    enabled: true,
                    note: None,
                    args_match: None,
                    created_by: "root".into(),
                })
                .await
                .unwrap();
        }
        for (name, expected) in [
            ("create_pr", "require_approval"),
            ("asked", "require_approval"),
            ("previewed", "require_dry_run"),
            ("denied", "deny"),
        ] {
            let preview = svc
                .evaluate_preview(&server.id, name, Some("w"))
                .await
                .unwrap();
            let real = match svc
                .invoke(&server.id, name, &json!({}), &bob_ctx(None))
                .await
                .unwrap()
            {
                InvokeOutcome::Denied { .. } => "deny",
                InvokeOutcome::Pending { .. } => "require_approval",
                InvokeOutcome::DryRun { .. } => "require_dry_run",
                InvokeOutcome::Executed { .. } => "allow",
            };
            assert_eq!(real, expected, "{name}");
            assert_eq!(preview["final_decision"], real, "{name}: {preview}");
        }
    }

    #[tokio::test]
    async fn warm_client_for_bypasses_keychain_until_evicted_or_updated() {
        struct CountingSecrets {
            gets: AtomicU64,
            data: Mutex<HashMap<String, String>>,
        }
        impl SecretStore for CountingSecrets {
            fn get(&self, key: &str) -> Result<Option<String>> {
                self.gets.fetch_add(1, Ordering::SeqCst);
                Ok(self.data.lock().unwrap().get(key).cloned())
            }
            fn put(&self, key: &str, value: &str) -> Result<()> {
                self.data
                    .lock()
                    .unwrap()
                    .insert(key.to_string(), value.to_string());
                Ok(())
            }
            fn delete(&self, key: &str) -> Result<()> {
                self.data.lock().unwrap().remove(key);
                Ok(())
            }
        }

        let opts = sqlx::sqlite::SqliteConnectOptions::new()
            .in_memory(true)
            .foreign_keys(true);
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .unwrap();
        otto_state::migrator().run(&pool).await.unwrap();
        let now = chrono::Utc::now().to_rfc3339();
        sqlx::query("INSERT INTO users (id, username, password_hash, display_name, is_root, created_at) VALUES ('root', 'root', 'x', 'Root', 1, ?)")
            .bind(&now).execute(&pool).await.unwrap();
        sqlx::query(
            "INSERT INTO workspaces (id, name, root_path, created_at) VALUES ('w', 'W', '/tmp', ?)",
        )
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();

        let counting = Arc::new(CountingSecrets {
            gets: AtomicU64::new(0),
            data: Mutex::new(HashMap::new()),
        });
        let svc = McpService::new(pool.clone(), counting.clone());
        let server = svc
            .registry()
            .create(otto_state::NewServerRow {
                workspace_id: "w".into(),
                name: "s-warm".into(),
                transport: "http".into(),
                command: String::new(),
                args: vec![],
                env: Default::default(),
                url: Some("https://example.invalid/mcp".into()),
                description: None,
                headers: Default::default(),
                secret_ref: None,
                secret_env_keys: vec![],
                secret_header_keys: vec![],
                injection_risk: "low".into(),
                default_tool_access: "allow".into(),
                enabled: true,
                created_by: "root".into(),
            })
            .await
            .unwrap();
        let key = McpService::secret_ref(&server.id);
        let store: Arc<dyn SecretStore> = counting.clone();
        otto_core::secrets::put_async(
            &store,
            &key,
            r#"{"env":{},"headers":{"X-Api-Key":"secret-1"}}"#,
        )
        .await
        .unwrap();
        svc.registry()
            .set_secret_meta(&server.id, Some(&key), &[], &["X-Api-Key".into()])
            .await
            .unwrap();
        let server = svc.registry().get(&server.id).await.unwrap();

        // Cold call resolves secrets + checks OAuth once.
        let c1 = svc.client_for(&server).await.unwrap();
        let cold_gets = counting.gets.load(Ordering::SeqCst);
        assert!(cold_gets >= 1, "cold checkout must read Keychain");

        // 50 warm calls must perform ZERO Keychain lookups!
        for _ in 0..50 {
            let c2 = svc.client_for(&server).await.unwrap();
            assert!(Arc::ptr_eq(&c1, &c2));
        }
        assert_eq!(
            counting.gets.load(Ordering::SeqCst),
            cold_gets,
            "warm client_for calls must execute 0 Keychain gets"
        );

        // Eviction bumps secret_epoch and forces fresh Keychain read on next call.
        svc.evict_client(&server.id);
        let _c3 = svc.client_for(&server).await.unwrap();
        assert!(
            counting.gets.load(Ordering::SeqCst) > cold_gets,
            "evict_client must invalidate warm cache"
        );
    }
}
