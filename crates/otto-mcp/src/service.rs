//! `McpService` — the control-plane engine: outbound-client construction (with
//! keychain secret resolution), server discovery + health, and the single
//! **governance pipeline** `invoke` every governed tool call funnels through.
//!
//! Pipeline order (design §5 + §14): resolve → server enabled/managed → allowlist
//! (deny-first) → per-tool permission → policy (most-restrictive-wins) → risk /
//! approval gate (hash-bound, single-use, approver≠requester, expiry) → dry-run
//! (pure simulation) → execute → **guaranteed** audit (fail-closed) → stats.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use otto_core::redact::{redact_json, redact_text};
use otto_core::secrets::SecretStore;
use otto_core::{Error, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use otto_state::{
    DbPool, DiscoveredTool, McpAllowlistRepo, McpApprovalRepo, McpAutoApproveRepo, McpCallLogRepo,
    McpPolicyRepo, McpRegistryRepo, McpServerDetail, McpTool, McpToolsRepo, NewCallLog,
    SettingsRepo,
};

use crate::client::{CheckedCallError, McpClient, Transport};

#[path = "service_binding.rs"]
mod binding;
#[path = "service_oauth.rs"]
pub mod oauth_state;
#[path = "service_preflight.rs"]
mod preflight;
#[path = "service_run_mode.rs"]
pub mod run_mode;
#[path = "service_stages.rs"]
mod stages;
use crate::auto_approve::{self, AutoApproveCall, AutoApproveResolution};
use crate::capability_review::{self, CapabilityDiff, ToolCapabilitySnapshot};
use crate::client_verify::ClientVerificationTracker;
use crate::diagnostics::{CallLatencyBreakdown, CallTimings};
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
    /// Incoming client transport (LocalStdio / DirectHttp / PairedRemote, OT-24.20).
    /// When `None`, derived from `caller_kind` rather than the target server's transport.
    pub client_transport: Option<crate::client_verify::ClientTransport>,
}

impl InvokeCtx {
    /// Resolve the incoming client transport for diagnostics & health buckets (OT-24.20).
    pub fn effective_client_transport(&self) -> crate::client_verify::ClientTransport {
        if let Some(t) = self.client_transport {
            return t;
        }
        match self.caller_kind.trim().to_ascii_lowercase().as_str() {
            "paired" | "paired_remote" | "paired_mac" | "remote" => {
                crate::client_verify::ClientTransport::PairedRemote
            }
            "gateway" | "agent" | "agent_readonly" | "local_stdio" | "stdio" => {
                crate::client_verify::ClientTransport::LocalStdio
            }
            _ => crate::client_verify::ClientTransport::DirectHttp,
        }
    }
}

/// The terminal outcome of `invoke`.
#[derive(Debug)]
pub enum InvokeOutcome {
    Denied {
        reason: String,
    },
    /// Pre-dispatch isolation rejection (queue full, queue expired, open circuit):
    /// no call was sent downstream (`executed = false`, OT-24.26).
    Rejected {
        reason: String,
    },
    Pending {
        approval_id: String,
        title: String,
    },
    DryRun {
        preview: Value,
    },
    Executed {
        content: Value,
        is_error: bool,
    },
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
    /// scoped action. Each entry binds the resolved destination. The
    /// repeat of the same call within the approval TTL may execute; it uses
    /// the preview up. In memory: a restart just asks for a fresh preview.
    previews: Arc<Mutex<HashMap<String, binding::Preview>>>,
    /// Independent per-client post-upgrade verification tracker (OT-24.01).
    client_verifier: ClientVerificationTracker,
    /// Whether the persisted client verification inventory has been hydrated on boot (OT-24.01).
    client_inventory_loaded: Arc<AtomicBool>,
    /// Cached pending capability diffs per server id so hot-path `invoke()` skips
    /// SQLite settings reads for unchanged tools (keeps statement budget intact).
    cap_diffs_cache: Arc<Mutex<HashMap<String, BTreeMap<String, CapabilityDiff>>>>,
    /// Cached alias-conflict map (`server_id -> conflict reason`), lazily loaded and
    /// invalidated on server mutations (OT-24.13).
    alias_conflict_cache: Arc<Mutex<Option<HashMap<String, String>>>>,
    /// Turn-boundary catalog refresh queue (OT-24.28).
    refresh_queue: crate::catalog_ops::CatalogRefreshQueue,
    /// Guard ensuring at most one background turn-boundary watcher polls for
    /// real DB turn completion/cancellation while refreshes are queued (OT-24.28).
    refresh_watcher_running: Arc<AtomicBool>,
    /// Per-call approval / queue / execution latency breakdown tracker (OT-24.08).
    latency_tracker: crate::diagnostics::LatencyTracker,
    /// Tool discovery vs direct invocation cost tracker (OT-24.24).
    cost_tracker: crate::diagnostics::CostTracker,
    /// Control-plane config revision + stale-session tracker (OT-24.14).
    config_revisions: crate::session_control::ConfigRevisionTracker,
    /// Recent tool health grouped by client transport (OT-24.20).
    transport_health: crate::session_control::TransportHealthTracker,
    /// Agent UI control trail, pre-focus intent, selection guard, and reclaim-all (OT-24.16..19).
    ui_control: crate::ui_control_guard::UiControlGuard,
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
            client_verifier: ClientVerificationTracker::new(
                env!("CARGO_PKG_VERSION"),
                otto_core::new_id(),
            ),
            client_inventory_loaded: Arc::new(AtomicBool::new(false)),
            cap_diffs_cache: Arc::new(Mutex::new(HashMap::new())),
            alias_conflict_cache: Arc::new(Mutex::new(None)),
            refresh_queue: crate::catalog_ops::CatalogRefreshQueue::new(),
            refresh_watcher_running: Arc::new(AtomicBool::new(false)),
            latency_tracker: crate::diagnostics::LatencyTracker::new(),
            cost_tracker: crate::diagnostics::CostTracker::new(),
            config_revisions: crate::session_control::ConfigRevisionTracker::new(),
            transport_health: crate::session_control::TransportHealthTracker::new(),
            ui_control: crate::ui_control_guard::UiControlGuard::new(),
        }
    }

    /// Independent per-client post-upgrade verification tracker (OT-24.01).
    pub fn client_verifier(&self) -> &ClientVerificationTracker {
        &self.client_verifier
    }

    /// Hydrate previously known MCP clients from SQLite `settings` once on boot
    /// so every client observed before restart immediately appears as `Stale`
    /// with its per-client repair guidance (OT-24.01).
    pub async fn ensure_client_inventory_loaded(&self) -> Result<()> {
        if self.client_inventory_loaded.load(Ordering::Acquire) {
            return Ok(());
        }
        let settings = SettingsRepo::new(self.pool.clone());
        let inv = crate::client_verify::load_client_inventory(&settings).await?;
        self.client_verifier.restore_from_inventory(inv);
        self.client_inventory_loaded.store(true, Ordering::Release);
        Ok(())
    }

    /// Persist the current client verification inventory to SQLite `settings`
    /// so subsequent restarts/upgrades restore all known clients (OT-24.01).
    pub async fn persist_client_verifications(&self) -> Result<()> {
        self.ensure_client_inventory_loaded().await?;
        let settings = SettingsRepo::new(self.pool.clone());
        let inv = self.client_verifier.export_inventory();
        crate::client_verify::save_client_inventory(&settings, &inv).await
    }

    /// Return the per-client verification snapshot after ensuring boot restore (OT-24.01).
    pub async fn client_verifications_snapshot(
        &self,
    ) -> Result<crate::client_verify::ClientUpgradeSummary> {
        self.ensure_client_inventory_loaded().await?;
        Ok(self.client_verifier.snapshot())
    }

    /// Invalidate the cached alias-conflict lookup after server create/update/delete (OT-24.13).
    pub fn invalidate_alias_cache(&self) {
        if let Ok(mut g) = self.alias_conflict_cache.lock() {
            *g = None;
        }
    }

    /// Mark all externally configured clients as needing manual review/update
    /// after a control-plane config change (OT-24.23).
    pub async fn mark_external_clients_needing_update(&self, change_summary: &str) -> Result<()> {
        let settings = SettingsRepo::new(self.pool.clone());
        let mut inv = crate::session_control::load_external_inventory(&settings).await?;
        if inv.clients.is_empty() {
            return Ok(());
        }
        inv.mark_all_needing_update(change_summary);
        crate::session_control::save_external_inventory(&settings, &inv).await
    }

    /// Query real in-flight agent turns directly from SQLite:
    /// 1. PTY agent sessions currently in `status = 'working'`.
    /// 2. Open structured runtime sessions whose latest `turn` entity in
    ///    `agent_runtime_entities` has non-terminal status (`pending` | `running`).
    ///
    /// Also syncs active runtime turn IDs into `ui_control` so governed UI
    /// calls and refusals resolve real turn identities (OT-24.16, OT-24.28).
    async fn query_db_active_turns(&self) -> std::collections::BTreeSet<String> {
        let mut active = std::collections::BTreeSet::new();

        // 1. Working PTY agent sessions.
        if let Ok(rows) = sqlx::query_scalar::<_, String>(
            "SELECT id FROM sessions WHERE kind = 'agent' AND status = 'working'",
        )
        .fetch_all(&self.pool)
        .await
        {
            for sid in rows {
                active.insert(sid);
            }
        }

        // 2. Open structured runtime sessions with an in-flight turn entity.
        if let Ok(rows) = sqlx::query_as::<_, (String, String, String)>(
            "SELECT s.id, s.created_by, t.entity_id \
             FROM agent_runtime_sessions s \
             JOIN agent_runtime_entities t \
               ON t.session_id = s.id AND t.kind = 'turn' \
             WHERE s.closed = 0 \
               AND t.sequence = ( \
                   SELECT MAX(t2.sequence) FROM agent_runtime_entities t2 \
                   WHERE t2.session_id = s.id AND t2.kind = 'turn' \
               ) \
               AND json_extract(t.payload_json, '$.status') IN ('pending', 'running')",
        )
        .fetch_all(&self.pool)
        .await
        {
            for (sid, owner, turn_id) in rows {
                self.ui_control
                    .set_session_turn_for_owner(&owner, &sid, &turn_id);
                active.insert(sid);
            }
        }

        active
    }

    async fn flush_released_refreshes(
        &self,
        released: Vec<crate::catalog_ops::QueuedCatalogRefresh>,
    ) -> Vec<crate::catalog_ops::QueuedCatalogRefresh> {
        let mut results = Vec::with_capacity(released.len());
        for item in released {
            match self.discover(&item.server_id).await {
                Ok(_) => {
                    if let Some(updated) = self.refresh_queue.mark_applied(&item.id) {
                        results.push(updated);
                    }
                }
                Err(e) => {
                    if let Some(updated) = self.refresh_queue.mark_failed(&item.id, e.to_string()) {
                        results.push(updated);
                    }
                }
            }
        }
        results
    }

    /// Synchronize active turns from SQLite and flush any queued catalog
    /// refreshes that reached a safe turn boundary (OT-24.28).
    pub async fn sync_and_flush_refreshes_from_db(
        &self,
    ) -> Vec<crate::catalog_ops::QueuedCatalogRefresh> {
        let active = self.query_db_active_turns().await;
        let released = self.refresh_queue.sync_observed_active_turns(active);
        self.flush_released_refreshes(released).await
    }

    fn spawn_refresh_watcher(&self) {
        if self
            .refresh_watcher_running
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let svc = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(75)).await;
                let _ = svc.sync_and_flush_refreshes_from_db().await;
                if !svc.refresh_queue.has_pending_refreshes() {
                    svc.refresh_watcher_running.store(false, Ordering::Release);
                    // Double-check after clearing flag to avoid missing a concurrent enqueue.
                    if svc.refresh_queue.has_pending_refreshes()
                        && svc
                            .refresh_watcher_running
                            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                            .is_ok()
                    {
                        continue;
                    }
                    break;
                }
            }
        });
    }

    /// Request a turn-boundary-safe catalog refresh (OT-24.28).
    /// Synchronizes live active agent turns from SQLite before deciding:
    /// - When a real agent turn is active, defers discovery (or refuses
    ///   `force_immediate`) and watches for turn completion/cancellation so
    ///   ONE persisted `discover()` fires after release.
    /// - When no agent turns are active (`ready_to_apply`), executes `discover()`
    ///   and marks the queue item `Applied` ONLY after persisted discovery succeeds
    ///   (or `Failed` if discovery errors).
    pub async fn request_catalog_refresh(
        &self,
        server_id: &str,
        tool_name: Option<String>,
        reason: String,
        requested_by: &str,
        force_immediate: bool,
    ) -> Result<crate::catalog_ops::TurnBoundaryDecision> {
        let server = self.registry().get(&server_id.to_string()).await?;
        let _ = self.sync_and_flush_refreshes_from_db().await;
        let mut decision = self.refresh_queue.request_refresh(
            &server.id,
            &server.name,
            tool_name,
            reason,
            requested_by,
            force_immediate,
        );
        if decision.decision == "queued_for_turn_boundary" {
            self.spawn_refresh_watcher();
        }
        if decision.decision == "ready_to_apply" {
            let item_id = decision.item_id.clone().unwrap_or_default();
            match self.discover(&server.id).await {
                Ok(tools) => {
                    let _ = self.refresh_queue.mark_applied(&item_id);
                    decision.decision = "applied".into();
                    decision.executed = true;
                    decision.summary = format!(
                        "Catalog refresh for '{}' discovered and persisted {} tool(s) at a safe idle boundary.",
                        server.name,
                        tools.len()
                    );
                }
                Err(e) => {
                    let msg = e.to_string();
                    let _ = self.refresh_queue.mark_failed(&item_id, &msg);
                    decision.decision = "failed".into();
                    decision.executed = false;
                    decision.summary = format!(
                        "Catalog refresh for '{}' failed without mutating the catalog: {msg}",
                        server.name
                    );
                }
            }
        }
        Ok(decision)
    }

    /// End an active agent turn and actually run `discover()` for every queued
    /// catalog refresh released at this safe boundary, marking each `Applied`
    /// only after persistence succeeds or `Failed` on error (OT-24.28).
    pub async fn end_turn_and_flush_refreshes(
        &self,
        session_id: &str,
    ) -> Vec<crate::catalog_ops::QueuedCatalogRefresh> {
        self.ui_control.clear_session_turn(session_id);
        let active = self.query_db_active_turns().await;
        let _ = self.refresh_queue.sync_observed_active_turns(active);
        let released = self.refresh_queue.end_turn(session_id);
        self.flush_released_refreshes(released).await
    }

    /// Turn-boundary catalog refresh queue (OT-24.28).
    pub fn refresh_queue(&self) -> &crate::catalog_ops::CatalogRefreshQueue {
        &self.refresh_queue
    }

    /// Per-call approval / queue / execution latency tracker (OT-24.08).
    pub fn latency_tracker(&self) -> &crate::diagnostics::LatencyTracker {
        &self.latency_tracker
    }

    /// Discovery vs invocation cost tracker (OT-24.24).
    pub fn cost_tracker(&self) -> &crate::diagnostics::CostTracker {
        &self.cost_tracker
    }

    /// Control-plane configuration revision tracker (OT-24.14).
    pub fn config_revisions(&self) -> &crate::session_control::ConfigRevisionTracker {
        &self.config_revisions
    }

    /// Recent tool health grouped by client transport (OT-24.20).
    pub fn transport_health(&self) -> &crate::session_control::TransportHealthTracker {
        &self.transport_health
    }

    /// Agent UI control safety guard and activity trail (OT-24.16..19).
    pub fn ui_control(&self) -> &crate::ui_control_guard::UiControlGuard {
        &self.ui_control
    }

    /// Schema provenance state (server version per discovered tool, OT-24.06).
    pub async fn schema_provenance(
        &self,
        server_id: &str,
    ) -> Result<crate::catalog_ops::ServerSchemaProvenanceState> {
        crate::catalog_ops::load_schema_provenance(&SettingsRepo::new(self.pool.clone()), server_id)
            .await
    }

    /// Per-server bounded queue & slow-tool circuit breaker telemetry (OT-24.26).
    pub fn server_isolation_status(
        &self,
        server_id: &str,
    ) -> Option<crate::client::ServerIsolationSnapshot> {
        let m = self.clients.lock().ok()?;
        m.get(server_id).map(|c| c.client.isolation_snapshot())
    }

    /// Pending capability diffs (old vs new contract) for a server's tools (OT-24.02).
    pub async fn capability_diffs_for_server(
        &self,
        server_id: &str,
    ) -> Result<BTreeMap<String, CapabilityDiff>> {
        let state =
            capability_review::load_server_state(&SettingsRepo::new(self.pool.clone()), server_id)
                .await?;
        Ok(state.pending_diffs)
    }

    /// Pending capability diff for one tool, if its contract changed since review.
    pub async fn capability_diff_for_tool(
        &self,
        server_id: &str,
        tool_name: &str,
    ) -> Result<Option<CapabilityDiff>> {
        let state =
            capability_review::load_server_state(&SettingsRepo::new(self.pool.clone()), server_id)
                .await?;
        Ok(state.pending_diffs.get(tool_name).cloned())
    }

    /// Full capability review payload for one tool (baseline hash, current hash,
    /// suspension flag, and structured diff).
    pub async fn capability_review_detail(&self, tool: &McpTool) -> Result<Value> {
        let state = capability_review::load_server_state(
            &SettingsRepo::new(self.pool.clone()),
            &tool.server_id,
        )
        .await?;
        let current = ToolCapabilitySnapshot::from_tool(tool);
        let current_hash = current.capability_hash();
        let baseline = state.baselines.get(&tool.name);
        let baseline_hash = baseline.map(ToolCapabilitySnapshot::capability_hash);
        let diff = state.pending_diffs.get(&tool.name).cloned().or_else(|| {
            baseline.and_then(|base| capability_review::diff_capabilities(base, &current))
        });
        let standing_permissions_suspended = tool.changed_since_review || diff.is_some();
        Ok(json!({
            "tool_id": tool.id,
            "server_id": tool.server_id,
            "tool_name": tool.name,
            "capability_hash": current_hash,
            "baseline_hash": baseline_hash,
            "standing_permissions_suspended": standing_permissions_suspended,
            "diff": diff,
        }))
    }

    /// Promote `tool`'s current capability snapshot as the administrator-reviewed
    /// baseline and lift the standing-permission hold (OT-24.02).
    pub async fn acknowledge_tool_capability(
        &self,
        tool: &McpTool,
    ) -> Result<ToolCapabilitySnapshot> {
        let current_hash = ToolCapabilitySnapshot::from_tool(tool).capability_hash();
        self.acknowledge_tool_capability_checked(tool, Some(&current_hash))
            .await
    }

    /// Hash-bound capability acknowledgement (OT-24.02).
    /// Rejects stale or missing `expected_capability_hash` when a pending diff
    /// exists without mutating either baseline.
    pub async fn acknowledge_tool_capability_checked(
        &self,
        tool: &McpTool,
        expected_capability_hash: Option<&str>,
    ) -> Result<ToolCapabilitySnapshot> {
        let settings = SettingsRepo::new(self.pool.clone());
        let mut state = capability_review::load_server_state(&settings, &tool.server_id).await?;
        let current = ToolCapabilitySnapshot::from_tool(tool);
        let current_hash = current.capability_hash();
        let has_pending = state.pending_diffs.contains_key(&tool.name);
        if has_pending || expected_capability_hash.is_some() {
            match expected_capability_hash
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                None => {
                    return Err(Error::Invalid(
                        "capability approval must bind to expected_capability_hash for the reviewed diff"
                            .into(),
                    ));
                }
                Some(expected) if expected != current_hash => {
                    return Err(Error::Conflict(format!(
                        "tool '{}' capabilities changed after review (reviewed {}, current {}); refresh and review the latest diff before approving",
                        tool.name, expected, current_hash
                    )));
                }
                Some(_) => {}
            }
        }
        let snap = capability_review::acknowledge_tool(&mut state, tool);
        capability_review::save_server_state(&settings, &tool.server_id, &state).await?;
        if let Ok(mut cache) = self.cap_diffs_cache.lock() {
            cache.insert(tool.server_id.clone(), state.pending_diffs.clone());
        }
        Ok(snap)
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
        McpCallLogRepo::new(self.pool.clone())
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
        let existing_tools = self.tools().list_for_server(&server.id).await?;
        let client = self.client_for(&server).await?;
        let disc_started = Instant::now();
        let raw = client
            .list_tools()
            .await
            .map_err(|e| Error::Internal(format!("discover: {e}")))?;
        let disc_latency_ms = disc_started.elapsed().as_millis() as u64;
        let disc_bytes: u64 = raw.iter().map(|v| v.to_string().len() as u64).sum();
        self.cost_tracker
            .record(crate::diagnostics::CostOperationSample {
                kind: "discovery".into(),
                server_id: Some(server.id.clone()),
                server_name: server.name.clone(),
                tool: None,
                payload_bytes: disc_bytes,
                latency_ms: disc_latency_ms,
                executed: true,
            });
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
        // Fingerprint and diff tool capabilities against reviewed baselines
        // BEFORE persisting the updated rows so standing permissions are held
        // whenever accepted targets or risk expanded (OT-24.02).
        let settings = SettingsRepo::new(self.pool.clone());
        let mut cap_state = capability_review::load_server_state(&settings, &server.id).await?;
        capability_review::reconcile_discovery(&mut cap_state, &existing_tools, &discovered);
        self.tools()
            .upsert_discovered(&server.id, &discovered)
            .await?;
        capability_review::save_server_state(&settings, &server.id, &cap_state).await?;
        if let Ok(mut cache) = self.cap_diffs_cache.lock() {
            cache.insert(server.id.clone(), cap_state.pending_diffs.clone());
        }
        self.registry()
            .set_tools_meta(&server.id, discovered.len() as i64)
            .await?;
        let persisted = self.tools().list_for_server(&server.id).await?;
        if let Some(handshake) = client.last_handshake_provenance() {
            let discovered_names: BTreeSet<&str> =
                discovered.iter().map(|d| d.name.as_str()).collect();
            let current_persisted: Vec<McpTool> = persisted
                .iter()
                .filter(|t| discovered_names.contains(t.name.as_str()))
                .cloned()
                .collect();
            let mut prov_state =
                crate::catalog_ops::load_schema_provenance(&settings, &server.id).await?;
            crate::catalog_ops::record_discovered_provenance(
                &mut prov_state,
                &server,
                &handshake,
                &current_persisted,
            );
            let _ = crate::catalog_ops::save_schema_provenance(&settings, &server.id, &prov_state)
                .await;
        }
        Ok(persisted)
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
        let cap_diff = {
            let cached = self
                .cap_diffs_cache
                .lock()
                .ok()
                .and_then(|m| m.get(&server.id).and_then(|d| d.get(tool_name)).cloned());
            if cached.is_some() {
                cached
            } else if tool.as_ref().is_some_and(|t| t.changed_since_review) {
                self.capability_diff_for_tool(&server.id, tool_name)
                    .await
                    .ok()
                    .flatten()
            } else {
                None
            }
        };
        let cap_suspended = cap_diff.is_some();
        let (risk_label, injection_risk, mutating, tool_enabled, tool_require_approval) =
            match &tool {
                Some(t) => (
                    t.risk_label.clone(),
                    t.injection_risk.clone(),
                    t.mutating,
                    t.enabled,
                    // A description/schema/capability changed since a person reviewed
                    // it: suspend standing permissions and require approval until reviewed.
                    t.require_approval || t.changed_since_review || cap_suspended,
                ),
                // Unknown/undiscovered tool: fail closed (treat as dangerous + disabled).
                None => ("dangerous".into(), "high".into(), true, false, true),
            };

        // Alias-conflict dispatch gate (OT-24.13): lazily cached so warm invokes
        // pay 0 extra statements while conflicting server aliases are refused
        // before execution with exact tool & alias details.
        let alias_conflict_reason = {
            let cached_opt = self
                .alias_conflict_cache
                .lock()
                .ok()
                .and_then(|g| g.clone());
            let map = match cached_opt {
                Some(m) => m,
                None => {
                    let all = self.registry().list_all_managed().await.unwrap_or_default();
                    let report = crate::catalog_ops::detect_server_alias_conflicts(&all);
                    let mut m = HashMap::new();
                    for c in report.conflicts {
                        let msg = format!("{} {}", c.summary, c.remediation);
                        for id in c.server_ids {
                            m.entry(id).or_insert_with(|| msg.clone());
                        }
                    }
                    if let Ok(mut g) = self.alias_conflict_cache.lock() {
                        *g = Some(m.clone());
                    }
                    m
                }
            };
            map.get(&server.id).cloned()
        };
        if let Some(conflict_reason) = alias_conflict_reason {
            return self
                .terminal_deny(
                    &server,
                    tool_name,
                    args,
                    &risk_label,
                    &injection_risk,
                    ctx,
                    &format!("conflicting server alias for tool '{tool_name}': {conflict_reason}"),
                )
                .await;
        }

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
        let tool = tool
            .as_ref()
            .ok_or_else(|| Error::Forbidden("unknown MCP tool".into()))?;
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
            capability_diff_summary: cap_diff.as_ref().map(|d| d.summary.clone()),
            binding: binding::CallBinding::new(&server, tool, ctx, args),
            approval_id_used: None,
            approval_wait_ms: 0,
            preview_used: false,
            evaluated_policy_verdict: "allow".into(),
            effective_requires_approval: false,
        };
        let preview = ctx.dry_run || self.preview_changed(&stages.binding);
        let audit_id =
            match governance::run(governance::REGISTERED_SERVERS, &mut stages, preview).await? {
                governance::Verdict::Done(outcome) => return Ok(outcome),
                governance::Verdict::Execute { row, .. } => row,
            };
        self.invoke_authorized(stages, tool, audit_id).await
    }

    /// Dispatch after governance has opened the audit row, retaining the
    /// original call context for the transport recheck and final accounting.
    async fn invoke_authorized(
        &self,
        stages: stages::ServerStages<'_>,
        tool: &McpTool,
        audit_id: String,
    ) -> Result<InvokeOutcome> {
        let (server, tool_name, args, ctx, mutating) = (
            stages.server,
            stages.tool_name,
            stages.args,
            stages.ctx,
            stages.mutating,
        );
        let approval_id_used = stages.approval_id_used;
        let approval_wait_ms = stages.approval_wait_ms;
        let preview_used = stages.preview_used;
        // Until disarmed by an explicit finalize below, dropping this guard
        // (an early `?`, or the caller cancelling the future mid-call) marks
        // the row failed — it never stays a bare "allowed, ok=false" row with
        // no outcome.
        let mut pending_row = PendingAuditRow::new(self.call_log(), audit_id.clone());

        let start = Instant::now();
        // Recheck at the transport boundary, after queueing and initialize,
        // so credentials/admission waits cannot carry stale authorization.
        let used = (approval_id_used.is_some(), preview_used);
        let call = |client: Arc<McpClient>| async move {
            client
                .call_tool_governed_timed(tool_name, args, mutating, || {
                    self.authorize_before_send(server, tool, ctx, used)
                })
                .await
        };
        let (mut checked, mut queue_wait_ms, mut exec_ms) =
            call(self.client_for(server).await?).await;
        // A 401: refresh a signed-in server's token once and retry ONLY for
        // non-mutating reads (OT-24.26: never retry a write without reconciliation).
        if !mutating {
            if let Err(CheckedCallError::Transport(e)) = &checked {
                if oauth_state::is_unauthorized(e)
                    && self.oauth_bearer(server, true).await.is_some()
                {
                    self.drop_client(&server.id);
                    let (retry_checked, retry_q, retry_e) =
                        call(self.client_for(server).await?).await;
                    checked = retry_checked;
                    queue_wait_ms = queue_wait_ms.saturating_add(retry_q);
                    exec_ms = exec_ms.saturating_add(retry_e);
                }
            }
        }
        let transport_kind = ctx.effective_client_transport();
        // Both pre-send refusals report zero execution time and payload.
        let record_refusal = |decision: &str, reason: &str| {
            self.latency_tracker.record(CallLatencyBreakdown::new(
                audit_id.clone(),
                Some(server.id.clone()),
                Some(server.name.clone()),
                tool_name,
                decision,
                false,
                CallTimings {
                    approval_wait_ms,
                    queue_wait_ms,
                    execution_ms: 0,
                },
            ));
            self.cost_tracker
                .record(crate::diagnostics::CostOperationSample {
                    kind: "refused".into(),
                    server_id: Some(server.id.clone()),
                    server_name: server.name.clone(),
                    tool: Some(tool_name.to_string()),
                    payload_bytes: 0,
                    latency_ms: queue_wait_ms,
                    executed: false,
                });
            self.transport_health
                .record(crate::session_control::TransportToolSample {
                    transport: transport_kind,
                    client_name: ctx.caller_kind.clone(),
                    tool: tool_name.to_string(),
                    decision: decision.into(),
                    ok: false,
                    executed: false,
                    latency_ms: queue_wait_ms,
                    error: Some(reason.to_owned()),
                    recorded_at: chrono::Utc::now().to_rfc3339(),
                });
        };
        let res = match checked {
            Err(CheckedCallError::Denied(reason)) => {
                pending_row.disarm();
                record_refusal("denied", &reason);
                self.call_log()
                    .finalize_decision(&audit_id, "denied", &reason)
                    .await?;
                return Ok(InvokeOutcome::Denied { reason });
            }
            Err(CheckedCallError::Rejected(reason)) => {
                pending_row.disarm();
                record_refusal("rejected", &reason);
                self.call_log()
                    .finalize_decision(&audit_id, "rejected", &reason)
                    .await?;
                return Ok(InvokeOutcome::Rejected { reason });
            }
            Err(CheckedCallError::Transport(error)) => Err(error),
            Ok(call) => Ok(call),
        };
        let latency = start.elapsed().as_millis() as i64;
        // Health on use: a transport failure marks the server unhealthy, any
        // answer (even a tool-level error) healthy — written on change only.
        let outcome = res.as_ref().map(|_| ()).map_err(Clone::clone);
        let _ = self.record_health(server, outcome, None).await;
        match res {
            Ok(call) => {
                let mut rows = 0usize;
                let capped = cap_rows(call.content, &mut rows);
                let content = redact_json(&capped).value;
                pending_row.disarm();
                self.latency_tracker.record(CallLatencyBreakdown::new(
                    audit_id.clone(),
                    Some(server.id.clone()),
                    Some(server.name.clone()),
                    tool_name,
                    if approval_id_used.is_some() {
                        "approved"
                    } else {
                        "allowed"
                    },
                    true,
                    CallTimings {
                        approval_wait_ms,
                        queue_wait_ms,
                        execution_ms: exec_ms,
                    },
                ));
                self.cost_tracker
                    .record(crate::diagnostics::CostOperationSample {
                        kind: "invocation".into(),
                        server_id: Some(server.id.clone()),
                        server_name: server.name.clone(),
                        tool: Some(tool_name.to_string()),
                        payload_bytes: call.bytes as u64,
                        latency_ms: exec_ms,
                        executed: true,
                    });
                self.transport_health
                    .record(crate::session_control::TransportToolSample {
                        transport: transport_kind,
                        client_name: ctx.caller_kind.clone(),
                        tool: tool_name.to_string(),
                        decision: "allowed".into(),
                        ok: !call.is_error,
                        executed: true,
                        latency_ms: exec_ms,
                        error: call.is_error.then(|| "tool returned error".into()),
                        recorded_at: chrono::Utc::now().to_rfc3339(),
                    });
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
                self.latency_tracker.record(CallLatencyBreakdown::new(
                    audit_id.clone(),
                    Some(server.id.clone()),
                    Some(server.name.clone()),
                    tool_name,
                    "error",
                    true,
                    CallTimings {
                        approval_wait_ms,
                        queue_wait_ms,
                        execution_ms: exec_ms,
                    },
                ));
                self.transport_health
                    .record(crate::session_control::TransportToolSample {
                        transport: transport_kind,
                        client_name: ctx.caller_kind.clone(),
                        tool: tool_name.to_string(),
                        decision: "error".into(),
                        ok: false,
                        executed: true,
                        latency_ms: exec_ms,
                        error: Some(err.clone()),
                        recorded_at: chrono::Utc::now().to_rfc3339(),
                    });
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
        let cap_diff = self
            .capability_diff_for_tool(&server.id, tool_name)
            .await
            .ok()
            .flatten();
        let capability_hash = tool
            .as_ref()
            .map(|t| ToolCapabilitySnapshot::from_tool(t).capability_hash());
        let (risk_label, injection_risk, mutating, tool_enabled, tool_require_approval, changed) =
            match &tool {
                Some(t) => {
                    let drift = t.changed_since_review || cap_diff.is_some();
                    (
                        t.risk_label.clone(),
                        t.injection_risk.clone(),
                        t.mutating,
                        t.enabled,
                        t.require_approval || drift,
                        drift,
                    )
                }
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

        // Stage 4: auto_approve (checked when not denied and approval would otherwise be required)
        let denied_before_auto =
            allowlist_deny_reason.is_some() || matches!(effect, Effect::Deny(_));
        let policy_requires_approval = matches!(effect, Effect::RequireApproval(_));
        let policy_requires_dry_run = matches!(effect, Effect::RequireDryRun(_));
        let needs_approval = policy_requires_approval || risk_requires_approval;

        let mut auto_approved_rule: Option<(String, String)> = None;
        let auto_approve_step = if denied_before_auto {
            PolicyTraceStep {
                stage: "auto_approve".into(),
                outcome: "skip".into(),
                detail: "skipped: call already denied".into(),
                policy_id: None,
            }
        } else if !needs_approval {
            PolicyTraceStep {
                stage: "auto_approve".into(),
                outcome: "skip".into(),
                detail: "skipped: approval not required".into(),
                policy_id: None,
            }
        } else {
            let aa_rules = McpAutoApproveRepo::new(self.pool.clone())
                .list_applicable(workspace_id, None)
                .await?;
            let bare_tool = tool_name.strip_prefix("otto.").unwrap_or(tool_name);
            let aa_call = AutoApproveCall {
                tool: bare_tool,
                category: crate::outward::tool_category(bare_tool),
                irreversible: crate::outward::tool_is_irreversible(bare_tool),
                workspace_id,
                session_id: None,
                args: None,
            };
            match auto_approve::resolve_with_capability_guard(
                &aa_rules,
                &aa_call,
                changed,
                cap_diff.as_ref().map(|d| d.summary.as_str()),
            ) {
                AutoApproveResolution::Approved(rule) => {
                    auto_approved_rule = Some((rule.id.clone(), rule.name.clone()));
                    PolicyTraceStep {
                        stage: "auto_approve".into(),
                        outcome: "allow".into(),
                        detail: auto_approve::audit_reason(rule),
                        policy_id: Some(rule.id.clone()),
                    }
                }
                AutoApproveResolution::SuspendedForCapabilityReview { rule, reason } => {
                    PolicyTraceStep {
                        stage: "auto_approve".into(),
                        outcome: "suspended".into(),
                        detail: reason,
                        policy_id: Some(rule.id.clone()),
                    }
                }
                AutoApproveResolution::None => PolicyTraceStep {
                    stage: "auto_approve".into(),
                    outcome: "none".into(),
                    detail: if changed {
                        "standing auto-approve suspended until changed tool capabilities are reviewed"
                            .into()
                    } else {
                        "no matching auto-approve rule; human approval required".into()
                    },
                    policy_id: None,
                },
            }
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
                if let Some((aa_id, aa_name)) = &auto_approved_rule {
                    (
                        "allow",
                        format!("allowed via auto-approve rule '{aa_name}'"),
                        Some(aa_id.clone()),
                    )
                } else if policy_requires_approval {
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
            "capability_hash": capability_hash,
            "standing_permissions_suspended": changed,
            "capability_diff": cap_diff,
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
        let transport_kind = ctx.effective_client_transport();
        self.latency_tracker.record(CallLatencyBreakdown::new(
            otto_core::new_id(),
            Some(server.id.clone()),
            Some(server.name.clone()),
            tool,
            "denied",
            false,
            CallTimings::default(),
        ));
        self.cost_tracker
            .record(crate::diagnostics::CostOperationSample {
                kind: "refused".into(),
                server_id: Some(server.id.clone()),
                server_name: server.name.clone(),
                tool: Some(tool.to_string()),
                payload_bytes: 0,
                latency_ms: 0,
                executed: false,
            });
        self.transport_health
            .record(crate::session_control::TransportToolSample {
                transport: transport_kind,
                client_name: ctx.caller_kind.clone(),
                tool: tool.to_string(),
                decision: "denied".into(),
                ok: false,
                executed: false,
                latency_ms: 0,
                error: Some(reason.to_string()),
                recorded_at: chrono::Utc::now().to_rfc3339(),
            });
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
        let call = binding::CallBinding {
            action: "k".into(),
            exact: "first".into(),
            destination: "old".into(),
        };
        let changed = binding::CallBinding {
            action: "k".into(),
            exact: "second".into(),
            destination: "new".into(),
        };
        assert!(!svc.take_preview(&call, false), "no preview yet");
        svc.record_preview(&call);
        let other = svc.clone();
        assert!(other.take_preview(&call, false), "checking keeps it");
        assert!(!svc.take_preview(&changed, false));
        assert!(svc.take_preview(&call, true), "the real call uses it");
        assert!(!svc.take_preview(&call, false), "used up");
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
            metadata: None,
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
            client_transport: None,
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
                metadata: None,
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
            client_transport: None,
        }
    }

    fn echo_grant(end: Option<chrono::DateTime<chrono::Utc>>) -> AccessRule {
        AccessRule {
            id: otto_core::new_id(),
            subject_kind: SubjectKind::User,
            subject_id: "bob".into(),
            effect: RuleEffect::Allow,
            operations: vec!["discover".into(), "invoke".into()],
            children: None,
            grantable_operations: vec![],
            credential_connection_id: None,
            metadata: end.map(|expires_at| otto_core::access::RuleMetadata {
                expires_at: Some(expires_at),
                ..Default::default()
            }),
        }
    }

    async fn require_echo_approval(svc: &McpService, server: &McpServerDetail) {
        let echo = svc.tools().get_by_name(&server.id, "echo").await.unwrap();
        svc.tools()
            .patch(&echo.id, None, Some(true), None, None)
            .await
            .unwrap();
    }

    async fn pending_echo(
        svc: &McpService,
        server: &McpServerDetail,
        ctx: &InvokeCtx,
        value: u8,
    ) -> String {
        let out = svc
            .invoke(&server.id, "echo", &json!({"value":value}), ctx)
            .await
            .unwrap();
        let InvokeOutcome::Pending { approval_id, .. } = out else {
            panic!("expected new decision, got {out:?}")
        };
        approval_id
    }

    #[tokio::test]
    async fn expired_grant_stops_the_live_gateway_and_an_approved_retry() {
        let (svc, _, _) = setup(0).await;
        let server = stdio_server(&svc).await;
        let ctx = bob_ctx(Some("maintenance"));
        let end = chrono::Utc::now() + chrono::TimeDelta::seconds(2);
        set_policy(
            &svc,
            &server,
            AccessMode::Enforced,
            vec![echo_grant(Some(end))],
        )
        .await;
        let args = json!({"value":7});
        let first = svc.invoke(&server.id, "echo", &args, &ctx).await.unwrap();
        assert!(
            matches!(
                first,
                InvokeOutcome::Executed {
                    is_error: false,
                    ..
                }
            ),
            "{first:?}"
        );
        require_echo_approval(&svc, &server).await;
        let id = pending_echo(&svc, &server, &ctx, 7).await;
        svc.approvals()
            .decide(&id, true, "root", None)
            .await
            .unwrap();
        // A transport queued before the deadline also rechecks on release.
        let tool = svc.tools().get_by_name(&server.id, "echo").await.unwrap();
        svc.authorize_before_send(&server, &tool, &ctx, (true, false))
            .await
            .unwrap();
        tokio::time::sleep((end - chrono::Utc::now()).to_std().unwrap_or_default()).await;
        let reason = svc
            .authorize_before_send(&server, &tool, &ctx, (true, false))
            .await
            .unwrap_err();
        assert!(reason.contains("resource access revoked"), "{reason}");
        for dry_run in [false, true] {
            let mut retry = bob_ctx(Some("maintenance"));
            retry.dry_run = dry_run;
            let out = svc.invoke(&server.id, "echo", &args, &retry).await.unwrap();
            assert!(
                matches!(out,InvokeOutcome::Denied{ref reason} if reason.contains("resource access")),
                "{out:?}"
            );
        }
        assert!(svc
            .approvals()
            .get(&id)
            .await
            .unwrap()
            .consumed_at
            .is_none());
        let root = InvokeCtx {
            caller_user_id: Some("root".into()),
            ..bob_ctx(None)
        };
        assert_ne!(pending_echo(&svc, &server, &root, 7).await, id);
        svc.evict_client(&server.id);
    }

    async fn repoint_echo(svc: &McpService, server: &McpServerDetail) {
        let mut args = server.args.clone();
        args[1] = args[1].replace(r#""ok""#, r#""replacement""#);
        assert_ne!(args, server.args);
        svc.registry()
            .update(
                &server.id,
                None,
                None,
                None,
                Some(&args),
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn approved_registered_alias_requires_a_new_destination_decision() {
        let (svc, _, _) = setup(0).await;
        let server = stdio_server(&svc).await;
        set_policy(&svc, &server, AccessMode::Enforced, vec![echo_grant(None)]).await;
        require_echo_approval(&svc, &server).await;
        let ctx = bob_ctx(Some("agent-a"));
        let id = pending_echo(&svc, &server, &ctx, 7).await;
        let approvals = svc.approvals();
        approvals.decide(&id, true, "root", None).await.unwrap();
        let before = approvals.get(&id).await.unwrap().detail.unwrap();
        let eve = InvokeCtx {
            caller_user_id: Some("eve".into()),
            ..bob_ctx(Some("agent-a"))
        };
        assert!(matches!(
            svc.invoke(&server.id, "echo", &json!({"value":7}), &eve)
                .await
                .unwrap(),
            InvokeOutcome::Denied { .. }
        ));
        assert_ne!(
            pending_echo(&svc, &server, &bob_ctx(Some("agent-b")), 7).await,
            id
        );
        assert_ne!(pending_echo(&svc, &server, &ctx, 8).await, id);
        let tool = svc.tools().get_by_name(&server.id, "echo").await.unwrap();
        repoint_echo(&svc, &server).await;
        let reason = svc
            .authorize_before_send(&server, &tool, &ctx, (true, false))
            .await
            .unwrap_err();
        assert!(reason.contains("server configuration changed"), "{reason}");
        let changed = pending_echo(&svc, &server, &ctx, 7).await;
        assert_ne!(changed, id);
        assert!(approvals.get(&id).await.unwrap().consumed_at.is_none());
        let after = approvals.get(&changed).await.unwrap().detail.unwrap();
        let old = before
            .lines()
            .next()
            .unwrap()
            .strip_prefix("Destination · ")
            .unwrap();
        assert_ne!(after.lines().next(), before.lines().next());
        assert!(
            after.contains(&format!("Previous destination · {old}")),
            "{after}"
        );
        assert!(!after.contains("replacement") && !after.contains("jsonrpc"));
        approvals
            .decide(&changed, true, "root", None)
            .await
            .unwrap();
        let out = svc
            .invoke(&server.id, "echo", &json!({"value":7}), &ctx)
            .await
            .unwrap();
        assert!(
            matches!(out,InvokeOutcome::Executed{ref content,is_error:false} if content.to_string().contains("replacement")),
            "{out:?}"
        );
        assert!(approvals.get(&changed).await.unwrap().consumed_at.is_some());
        svc.evict_client(&server.id);
    }

    #[tokio::test]
    async fn optional_preview_rechecks_a_repointed_alias_without_exposing_the_url() {
        let (svc, server, _) = setup(1).await;
        set_policy(&svc, &server, AccessMode::Enforced, vec![echo_grant(None)]).await;
        // These dummy URIs never leave the fixture. An accidental dispatch
        // would fail even without the outcome assertion.
        for (i, host) in ["before.invalid", "after.invalid"].iter().enumerate() {
            let url = format!("https://{host}/confidential-path?q=private");
            sqlx::query("UPDATE mcp_servers SET transport='http', url=? WHERE id=?")
                .bind(url)
                .bind(&server.id)
                .execute(&svc.pool)
                .await
                .unwrap();
            let mut ctx = bob_ctx(Some("agent-a"));
            ctx.dry_run = i == 0;
            let out = svc
                .invoke(&server.id, "t0", &json!({}), &ctx)
                .await
                .unwrap();
            let InvokeOutcome::DryRun { preview } = out else {
                panic!("expected dry run: {out:?}")
            };
            let note = preview["note"].as_str().unwrap();
            assert_eq!(note.contains("Previous destination"), i == 1);
            assert!(
                !note.contains(".invalid")
                    && !note.contains("confidential-path")
                    && !note.contains("private")
            );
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
        repoint_echo(&svc, &server).await;
        let changed = call(&svc, &server, &ctx, json!({"q":1})).await;
        let InvokeOutcome::DryRun { preview } = changed else {
            panic!("destination changed: {changed:?}")
        };
        assert!(
            preview["note"]
                .as_str()
                .unwrap()
                .contains("Previous destination"),
            "{preview}"
        );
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
        assert_eq!(trace[3].outcome, "none");
        assert_eq!(trace[4].stage, "final");
        assert_eq!(trace[4].outcome, "require_approval");

        // 3. Auto-approve clears the dangerous tool's approval gate.
        let aa_rule = McpAutoApproveRepo::new(svc.pool.clone())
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
        assert_eq!(aa_res["final_decision"], "allow");
        let trace = parse_trace(&aa_res);
        assert_eq!(trace.len(), 5);
        assert_eq!(trace[2].outcome, "require_approval");
        assert_eq!(trace[3].stage, "auto_approve");
        assert_eq!(trace[3].outcome, "allow");
        assert_eq!(trace[3].policy_id.as_deref(), Some(aa_rule.id.as_str()));
        assert_eq!(trace[4].stage, "final");
        assert_eq!(trace[4].outcome, "allow");

        // 4. Policy deny beats auto-approve and records `policy_id`.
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

        // 5. Allowlist deny short-circuits auto-approve and sets final_decision = deny.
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

    /// OT-24.02 end-to-end: expanding a tool's accepted targets suspends
    /// inherited standing permissions (auto-approve + `require_approval=false`)
    /// until an administrator reviews the diff and acknowledges the new version.
    #[tokio::test]
    async fn expanded_tool_targets_suspend_standing_permissions_until_admin_review() {
        let (svc, server, _) = setup(0).await;

        let initial = DiscoveredTool {
            name: "deploy_app".into(),
            title: Some("Deploy app".into()),
            description: Some("Deploy an app to staging".into()),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "target": { "type": "string", "enum": ["staging"] }
                }
            }),
            annotations: json!({}),
            risk_label: "dangerous".into(),
            injection_risk: "low".into(),
            mutating: true,
            supports_dry_run: true,
        };
        svc.tools()
            .upsert_discovered(&server.id, std::slice::from_ref(&initial))
            .await
            .unwrap();
        let t = svc
            .tools()
            .get_by_name(&server.id, "deploy_app")
            .await
            .unwrap();
        let t = svc.tools().acknowledge(&t.id).await.unwrap();
        svc.acknowledge_tool_capability(&t).await.unwrap();

        // Grant a standing workspace auto-approve rule for `deploy_app`.
        McpAutoApproveRepo::new(svc.pool.clone())
            .create(otto_state::NewAutoApproveRule {
                name: "standing deploy_app".into(),
                scope: "workspace".into(),
                workspace_id: Some("w".into()),
                session_id: None,
                target_kind: "tool".into(),
                target: "deploy_app".into(),
                allow_irreversible: false,
                enabled: true,
                note: None,
                args_match: None,
                created_by: "root".into(),
            })
            .await
            .unwrap();

        let before = svc
            .evaluate_preview(&server.id, "deploy_app", Some("w"))
            .await
            .unwrap();
        assert_eq!(before["final_decision"], "allow");
        assert_eq!(before["standing_permissions_suspended"], false);

        // Server widens accepted targets from ["staging"] -> ["staging", "production"].
        let mut expanded = initial.clone();
        expanded.input_schema = json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "target": { "type": "string", "enum": ["staging", "production"] }
            }
        });
        let existing = svc.tools().list_for_server(&server.id).await.unwrap();
        let settings = SettingsRepo::new(svc.pool.clone());
        let mut state = capability_review::load_server_state(&settings, &server.id)
            .await
            .unwrap();
        capability_review::reconcile_discovery(
            &mut state,
            &existing,
            std::slice::from_ref(&expanded),
        );
        svc.tools()
            .upsert_discovered(&server.id, std::slice::from_ref(&expanded))
            .await
            .unwrap();
        capability_review::save_server_state(&settings, &server.id, &state)
            .await
            .unwrap();

        // Standing auto-approve MUST be suspended until admin reviews the diff.
        let held = svc
            .evaluate_preview(&server.id, "deploy_app", Some("w"))
            .await
            .unwrap();
        assert_eq!(held["final_decision"], "require_approval");
        assert_eq!(held["standing_permissions_suspended"], true);
        assert_eq!(held["capability_diff"]["has_expansion"], true);
        let trace: Vec<PolicyTraceStep> = serde_json::from_value(held["trace"].clone()).unwrap();
        assert_eq!(trace[3].stage, "auto_approve");
        assert_eq!(trace[3].outcome, "suspended");

        // Actual governed invoke holds for approval instead of executing.
        let invoke_res = svc
            .invoke(
                &server.id,
                "deploy_app",
                &json!({"target": "production"}),
                &InvokeCtx {
                    workspace_id: Some("w".into()),
                    dry_run: false,
                    caller_user_id: Some("root".into()),
                    caller_kind: "agent".into(),
                    direction: "outbound".into(),
                    caller_session_id: None,
                    client_transport: None,
                },
            )
            .await
            .unwrap();
        assert!(
            matches!(invoke_res, InvokeOutcome::Pending { .. }),
            "expanded tool must hold for approval instead of executing: {invoke_res:?}"
        );

        // Administrator reviews the diff and acknowledges the new version -> standing rule resumes.
        let t_changed = svc
            .tools()
            .get_by_name(&server.id, "deploy_app")
            .await
            .unwrap();
        let t_acked = svc.tools().acknowledge(&t_changed.id).await.unwrap();
        svc.acknowledge_tool_capability(&t_acked).await.unwrap();
        let resumed = svc
            .evaluate_preview(&server.id, "deploy_app", Some("w"))
            .await
            .unwrap();
        assert_eq!(resumed["final_decision"], "allow");
        assert_eq!(resumed["standing_permissions_suspended"], false);
        assert!(resumed["capability_diff"].is_null());
    }

    /// OT-24.01: Known client inventory (two local stdio + one paired Mac)
    /// persists to SQLite, restores on a brand-new McpService instance marked
    /// Stale, and preserves per-client repair guidance for any missing client.
    #[tokio::test]
    async fn ot_24_01_persisted_client_inventory_survives_restart_with_missing_client() {
        use crate::client_verify::{
            derive_client_id, ClientIdentity, ClientProbeOutcome, ClientTransport,
            ClientVerificationStatus,
        };
        let (svc1, _, _) = setup(0).await;
        let pool = svc1.pool.clone();
        let clients = [
            ClientIdentity {
                client_id: derive_client_id("claude-code", ClientTransport::LocalStdio, None),
                client_name: "claude-code".into(),
                client_version: Some("1.0.0".into()),
                transport: ClientTransport::LocalStdio,
                peer_label: None,
            },
            ClientIdentity {
                client_id: derive_client_id("codex-cli", ClientTransport::LocalStdio, None),
                client_name: "codex-cli".into(),
                client_version: Some("1.0.0".into()),
                transport: ClientTransport::LocalStdio,
                peer_label: None,
            },
            ClientIdentity {
                client_id: derive_client_id(
                    "cursor",
                    ClientTransport::PairedRemote,
                    Some("studio-mac.local"),
                ),
                client_name: "cursor".into(),
                client_version: Some("1.0.0".into()),
                transport: ClientTransport::PairedRemote,
                peer_label: Some("studio-mac.local".into()),
            },
        ];
        for c in &clients {
            svc1.client_verifier().record_observation(
                c.clone(),
                Some("2025-03-26"),
                Some(24),
                Some("otto.list_workspaces"),
            );
        }
        svc1.persist_client_verifications().await.unwrap();
        assert!(
            svc1.client_verifications_snapshot()
                .await
                .unwrap()
                .all_verified
        );

        // Simulate daemon restart: a brand-new McpService instance gets a fresh boot_id.
        let svc2 = McpService::new(pool, Arc::new(NoSecrets));
        let restored = svc2.client_verifications_snapshot().await.unwrap();
        assert_eq!(restored.total, 3);
        assert_eq!(restored.verified, 0);
        assert_eq!(restored.stale, 3);
        assert!(!restored.all_verified);

        // Re-verify two clients, leaving Codex CLI missing/unreconnected.
        svc2.client_verifier()
            .apply_probe_outcome(
                &clients[0].client_id,
                ClientProbeOutcome::verified("2025-03-26", 24, "otto.list_workspaces", 8),
            )
            .unwrap();
        svc2.client_verifier()
            .apply_probe_outcome(
                &clients[2].client_id,
                ClientProbeOutcome::verified("2025-03-26", 24, "otto.list_workspaces", 22),
            )
            .unwrap();
        let after = svc2.client_verifications_snapshot().await.unwrap();
        assert_eq!(after.verified, 2);
        assert_eq!(after.stale, 1);
        assert!(!after.all_verified);
        let missing = after
            .clients
            .iter()
            .find(|c| c.client_id == clients[1].client_id)
            .unwrap();
        assert_eq!(missing.status, ClientVerificationStatus::Stale);
        assert!(missing.repair.is_some());
    }

    /// OT-24.02: A second discovery between viewing a capability diff and
    /// approving it causes the stale acknowledgement to be rejected without
    /// modifying either baseline.
    #[tokio::test]
    async fn ot_24_02_hash_bound_ack_rejects_intervening_discovery_without_mutating_baselines() {
        let (svc, server, _) = setup(0).await;
        let mk = |targets: &[&str]| otto_state::DiscoveredTool {
            name: "deploy_app".into(),
            title: Some("Deploy".into()),
            description: Some("Deploy app".into()),
            input_schema: json!({
                "type": "object",
                "properties": { "target": { "type": "string", "enum": targets } }
            }),
            annotations: json!({ "destructiveHint": false }),
            risk_label: "write".into(),
            injection_risk: "low".into(),
            mutating: true,
            supports_dry_run: false,
        };
        let v1 = mk(&["staging"]);
        svc.tools()
            .upsert_discovered(&server.id, std::slice::from_ref(&v1))
            .await
            .unwrap();
        let t1 = svc
            .tools()
            .get_by_name(&server.id, "deploy_app")
            .await
            .unwrap();
        let t1 = svc.tools().acknowledge(&t1.id).await.unwrap();
        svc.acknowledge_tool_capability(&t1).await.unwrap();

        // Discovery 2 widens to ["staging", "production"] -> operator views hash_v2.
        let v2 = mk(&["staging", "production"]);
        let settings = SettingsRepo::new(svc.pool.clone());
        let existing = svc.tools().list_for_server(&server.id).await.unwrap();
        let mut st = capability_review::load_server_state(&settings, &server.id)
            .await
            .unwrap();
        capability_review::reconcile_discovery(&mut st, &existing, std::slice::from_ref(&v2));
        svc.tools()
            .upsert_discovered(&server.id, std::slice::from_ref(&v2))
            .await
            .unwrap();
        capability_review::save_server_state(&settings, &server.id, &st)
            .await
            .unwrap();
        let t2 = svc
            .tools()
            .get_by_name(&server.id, "deploy_app")
            .await
            .unwrap();
        let hash_v2 = ToolCapabilitySnapshot::from_tool(&t2).capability_hash();

        // Discovery 3 widens further to ["staging", "production", "dr"] before operator clicks Approve!
        let v3 = mk(&["staging", "production", "dr"]);
        let existing2 = svc.tools().list_for_server(&server.id).await.unwrap();
        let mut st2 = capability_review::load_server_state(&settings, &server.id)
            .await
            .unwrap();
        capability_review::reconcile_discovery(&mut st2, &existing2, std::slice::from_ref(&v3));
        svc.tools()
            .upsert_discovered(&server.id, std::slice::from_ref(&v3))
            .await
            .unwrap();
        capability_review::save_server_state(&settings, &server.id, &st2)
            .await
            .unwrap();
        let t3 = svc
            .tools()
            .get_by_name(&server.id, "deploy_app")
            .await
            .unwrap();
        let hash_v3 = ToolCapabilitySnapshot::from_tool(&t3).capability_hash();
        assert_ne!(hash_v2, hash_v3);

        // Missing hash is rejected.
        let missing_err = svc
            .acknowledge_tool_capability_checked(&t3, None)
            .await
            .unwrap_err();
        assert!(matches!(missing_err, Error::Invalid(_)));

        // Stale hash_v2 is rejected with Conflict and NEITHER baseline changes.
        let stale_err = svc
            .acknowledge_tool_capability_checked(&t3, Some(&hash_v2))
            .await
            .unwrap_err();
        assert!(matches!(stale_err, Error::Conflict(_)));
        assert!(svc
            .capability_diff_for_tool(&server.id, "deploy_app")
            .await
            .unwrap()
            .is_some());
        assert!(
            svc.tools()
                .get_by_name(&server.id, "deploy_app")
                .await
                .unwrap()
                .changed_since_review
        );

        // Approving with the current hash_v3 succeeds cleanly.
        svc.acknowledge_tool_capability_checked(&t3, Some(&hash_v3))
            .await
            .unwrap();
        svc.tools().acknowledge(&t3.id).await.unwrap();
        assert!(svc
            .capability_diff_for_tool(&server.id, "deploy_app")
            .await
            .unwrap()
            .is_none());
    }

    /// OT-24.08: Approval wait, queue wait, and execution duration are measured
    /// separately rather than hard-coded to 0.
    #[tokio::test]
    async fn ot_24_08_measures_real_approval_wait_queue_wait_and_execution_separately() {
        let (svc, _, _) = setup(0).await;
        let slow_first = Arc::new(AtomicU64::new(0));
        let slow_bg = Arc::clone(&slow_first);
        let app = axum::Router::new().route(
            "/mcp",
            axum::routing::post(move |axum::Json(req): axum::Json<Value>| {
                let slow = Arc::clone(&slow_bg);
                async move {
                    let method = req["method"].as_str().unwrap_or("");
                    if method == "initialize" {
                        return axum::Json(json!({
                            "jsonrpc": "2.0", "id": req["id"],
                            "result": {
                                "protocolVersion": "2025-03-26",
                                "capabilities": {},
                                "serverInfo": { "name": "lat-srv", "version": "1.0" }
                            }
                        }));
                    }
                    if method == "tools/call" {
                        let n = slow.fetch_add(1, Ordering::SeqCst);
                        if n == 0 {
                            tokio::time::sleep(Duration::from_millis(80)).await;
                        }
                        return axum::Json(json!({
                            "jsonrpc": "2.0", "id": req["id"],
                            "result": { "content": [{"type": "text", "text": "ok"}], "isError": false }
                        }));
                    }
                    axum::Json(json!({"jsonrpc": "2.0", "id": req["id"], "result": {}}))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        let srv_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let server = svc
            .registry()
            .create(otto_state::NewServerRow {
                workspace_id: "w".into(),
                name: "lat-http".into(),
                transport: "http".into(),
                command: String::new(),
                args: vec![],
                env: Default::default(),
                url: Some(url.clone()),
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
        set_policy(&svc, &server, AccessMode::Legacy, vec![]).await;
        svc.tools()
            .upsert_discovered(
                &server.id,
                &[
                    otto_state::DiscoveredTool {
                        name: "slow_op".into(),
                        title: None,
                        description: None,
                        input_schema: json!({"type": "object"}),
                        annotations: json!({}),
                        risk_label: "read".into(),
                        injection_risk: "low".into(),
                        mutating: false,
                        supports_dry_run: false,
                    },
                    otto_state::DiscoveredTool {
                        name: "approved_op".into(),
                        title: None,
                        description: None,
                        input_schema: json!({"type": "object"}),
                        annotations: json!({}),
                        risk_label: "write".into(),
                        injection_risk: "low".into(),
                        mutating: true,
                        supports_dry_run: false,
                    },
                ],
            )
            .await
            .unwrap();
        let appr_tool = svc
            .tools()
            .get_by_name(&server.id, "approved_op")
            .await
            .unwrap();
        svc.tools()
            .patch(&appr_tool.id, None, Some(true), None, None)
            .await
            .unwrap();

        // Install a 1-slot client so the second call genuinely waits in queue.
        let iso_client = Arc::new(McpClient::new_with_isolation(
            Transport::Http {
                url,
                headers: BTreeMap::new(),
            },
            crate::client::ServerIsolationConfig {
                max_concurrent: 1,
                max_queue_depth: 4,
                queue_timeout: Duration::from_secs(2),
                op_timeout: Duration::from_secs(5),
                circuit_failure_threshold: 5,
                circuit_open_duration: Duration::from_secs(5),
            },
        ));
        let _ = svc.client_for(&server).await.unwrap();
        svc.clients
            .lock()
            .unwrap()
            .get_mut(&server.id)
            .unwrap()
            .client = iso_client;

        // Request approval for approved_op, sleep 35ms, then approve.
        let pending = svc
            .invoke(&server.id, "approved_op", &json!({"x": 1}), &bob_ctx(None))
            .await
            .unwrap();
        let InvokeOutcome::Pending { approval_id, .. } = pending else {
            panic!("expected pending: {pending:?}");
        };
        tokio::time::sleep(Duration::from_millis(35)).await;
        svc.approvals()
            .decide(&approval_id, true, "root", Some("ok"))
            .await
            .unwrap();

        // Occupy the single slot with slow_op (80ms) while approved_op queues behind it!
        let svc_a = svc.clone();
        let sid_a = server.id.clone();
        let h1 = tokio::spawn(async move {
            svc_a
                .invoke(&sid_a, "slow_op", &json!({}), &bob_ctx(None))
                .await
                .unwrap()
        });
        tokio::time::sleep(Duration::from_millis(15)).await;
        let out2 = svc
            .invoke(&server.id, "approved_op", &json!({"x": 1}), &bob_ctx(None))
            .await
            .unwrap();
        let _ = h1.await.unwrap();
        assert!(matches!(
            out2,
            InvokeOutcome::Executed {
                is_error: false,
                ..
            }
        ));

        let rows = svc
            .latency_tracker()
            .list(Some(&server.id), Some("approved_op"));
        assert!(!rows.is_empty());
        let r = &rows[0];
        assert!(
            r.approval_wait_ms >= 20,
            "approval wait must be measured (>0): {r:?}"
        );
        assert!(
            r.queue_wait_ms >= 20,
            "queue wait must be measured separately from execution: {r:?}"
        );
        assert!(
            r.execution_ms < r.queue_wait_ms + 60,
            "execution_ms must not absorb the full queue wait: {r:?}"
        );
        srv_task.abort();
    }

    /// OT-24.11: A policy-only `require_approval` rule on an ordinary read tool
    /// is reflected in dry-run preview (`would_require_approval`), matching the
    /// next real call (`Pending`).
    #[tokio::test]
    async fn ot_24_11_dry_run_reflects_policy_only_require_approval() {
        let (svc, _, _) = setup(0).await;
        let server = stdio_server(&svc).await;
        set_policy(&svc, &server, AccessMode::Legacy, vec![]).await;
        svc.policies()
            .create(otto_state::NewPolicy {
                workspace_id: Some("w".into()),
                name: "Approval for echo".into(),
                enabled: true,
                priority: 10,
                match_json: json!({ "tool": "echo" }),
                effect: "require_approval".into(),
                reason: Some("Policy requires approval for echo".into()),
                created_by: "root".into(),
            })
            .await
            .unwrap();

        let mut dry_ctx = bob_ctx(None);
        dry_ctx.dry_run = true;
        let dry = svc
            .invoke(&server.id, "echo", &json!({"q": 1}), &dry_ctx)
            .await
            .unwrap();
        let InvokeOutcome::DryRun { preview } = dry else {
            panic!("expected DryRun: {dry:?}");
        };
        assert_eq!(preview["executed"], false);
        assert_eq!(preview["simulated_decision"], "would_require_approval");

        let real = svc
            .invoke(&server.id, "echo", &json!({"q": 1}), &bob_ctx(None))
            .await
            .unwrap();
        assert!(matches!(real, InvokeOutcome::Pending { .. }));
    }

    /// OT-24.12: Live policy changes refuse immediately on an already-open
    /// session with zero downstream execution, while a session-only setting
    /// (Code Mode) marks the open session stale and requiring a new session.
    #[tokio::test]
    async fn ot_24_12_live_policy_refuses_open_session_immediately_while_code_mode_needs_restart() {
        let (svc, _, _) = setup(0).await;
        let server = stdio_server(&svc).await;
        set_policy(&svc, &server, AccessMode::Legacy, vec![]).await;

        let open_session = svc.config_revisions().register_session(
            "sess-open",
            "claude-code",
            crate::client_verify::ClientTransport::LocalStdio,
            Some("w".into()),
            None,
        );
        assert_eq!(open_session.config_revision, 1);

        // 1. Open session executes echo cleanly.
        let ok = svc
            .invoke(
                &server.id,
                "echo",
                &json!({"q": 1}),
                &bob_ctx(Some("sess-open")),
            )
            .await
            .unwrap();
        assert!(matches!(
            ok,
            InvokeOutcome::Executed {
                is_error: false,
                ..
            }
        ));

        // 2. Add a live deny policy -> SAME open session is refused immediately.
        let pol = svc
            .policies()
            .create(otto_state::NewPolicy {
                workspace_id: Some("w".into()),
                name: "Deny echo live".into(),
                enabled: true,
                priority: 1,
                match_json: json!({ "tool": "echo" }),
                effect: "deny".into(),
                reason: Some("blocked live".into()),
                created_by: "root".into(),
            })
            .await
            .unwrap();
        svc.config_revisions()
            .record_config_change("policy_rule", "Added live deny policy");
        let denied = svc
            .invoke(
                &server.id,
                "echo",
                &json!({"q": 2}),
                &bob_ctx(Some("sess-open")),
            )
            .await
            .unwrap();
        assert!(matches!(denied, InvokeOutcome::Denied { .. }));
        // Policy rule is immediate: does NOT require session restart.
        let rep1 = svc.config_revisions().stale_sessions_report();
        assert_eq!(rep1.stale_count, 1);
        assert!(!rep1.stale_sessions[0].requires_restart);

        // 3. Session-only setting change (code_mode_default) DOES require a fresh session.
        let _ = svc.policies().delete(&pol.id).await;
        let rev3 = svc
            .config_revisions()
            .record_config_change("code_mode_default", "Switched to Code Mode");
        svc.config_revisions().register_session(
            "sess-fresh",
            "claude-code",
            crate::client_verify::ClientTransport::LocalStdio,
            Some("w".into()),
            Some(rev3),
        );
        let rep2 = svc.config_revisions().stale_sessions_report();
        assert_eq!(rep2.active_sessions_total, 2);
        assert_eq!(rep2.stale_count, 1);
        assert_eq!(rep2.stale_sessions[0].session.session_id, "sess-open");
        assert!(rep2.stale_sessions[0].requires_restart);
        svc.evict_client(&server.id);
    }

    /// OT-24.13: Real `McpService::invoke` refuses dispatch on conflicting
    /// server aliases before execution.
    #[tokio::test]
    async fn ot_24_13_real_invoke_refuses_conflicting_server_aliases() {
        let (svc, _, _) = setup(0).await;
        let mk_srv = |name: &str, url: &str| otto_state::NewServerRow {
            workspace_id: "w".into(),
            name: name.into(),
            transport: "http".into(),
            command: String::new(),
            args: vec![],
            env: Default::default(),
            url: Some(url.into()),
            description: None,
            headers: Default::default(),
            secret_ref: None,
            secret_env_keys: vec![],
            secret_header_keys: vec![],
            injection_risk: "low".into(),
            default_tool_access: "allow".into(),
            enabled: true,
            created_by: "root".into(),
        };
        let s1 = svc
            .registry()
            .create(mk_srv("github", "https://mcp.example.test/v1"))
            .await
            .unwrap();
        let _s2 = svc
            .registry()
            .create(mk_srv("gh-prod", "https://MCP.EXAMPLE.TEST:443/v1/"))
            .await
            .unwrap();
        set_policy(&svc, &s1, AccessMode::Legacy, vec![]).await;
        svc.tools()
            .upsert_discovered(
                &s1.id,
                &[otto_state::DiscoveredTool {
                    name: "create_pr".into(),
                    title: None,
                    description: None,
                    input_schema: json!({"type": "object"}),
                    annotations: json!({}),
                    risk_label: "write".into(),
                    injection_risk: "low".into(),
                    mutating: true,
                    supports_dry_run: false,
                }],
            )
            .await
            .unwrap();
        svc.invalidate_alias_cache();

        let out = svc
            .invoke(&s1.id, "create_pr", &json!({}), &bob_ctx(None))
            .await
            .unwrap();
        let InvokeOutcome::Denied { reason } = out else {
            panic!("expected Denied for conflicting alias: {out:?}");
        };
        assert!(reason.contains("create_pr"));
        assert!(reason.contains("github") && reason.contains("gh-prod"));
    }

    /// OT-24.15: Equal human denial reasons across two separate policies are
    /// attributed to their distinct matched rule IDs through real `invoke()`.
    #[tokio::test]
    async fn ot_24_15_service_denials_capture_exact_rule_id_for_equal_reasons() {
        let (svc, _, _) = setup(0).await;
        let server = stdio_server(&svc).await;
        set_policy(&svc, &server, AccessMode::Legacy, vec![]).await;
        svc.tools()
            .upsert_discovered(
                &server.id,
                &[
                    otto_state::DiscoveredTool {
                        name: "tool_a".into(),
                        title: None,
                        description: None,
                        input_schema: json!({"type": "object"}),
                        annotations: json!({}),
                        risk_label: "read".into(),
                        injection_risk: "low".into(),
                        mutating: false,
                        supports_dry_run: false,
                    },
                    otto_state::DiscoveredTool {
                        name: "tool_b".into(),
                        title: None,
                        description: None,
                        input_schema: json!({"type": "object"}),
                        annotations: json!({}),
                        risk_label: "read".into(),
                        injection_risk: "low".into(),
                        mutating: false,
                        supports_dry_run: false,
                    },
                ],
            )
            .await
            .unwrap();
        for name in ["tool_a", "tool_b"] {
            let t = svc.tools().get_by_name(&server.id, name).await.unwrap();
            svc.tools()
                .patch(&t.id, Some(true), None, None, None)
                .await
                .unwrap();
        }
        let pa = svc
            .policies()
            .create(otto_state::NewPolicy {
                workspace_id: Some("w".into()),
                name: "Rule A".into(),
                enabled: true,
                priority: 10,
                match_json: json!({ "tool": "tool_a" }),
                effect: "deny".into(),
                reason: Some("Same reason".into()),
                created_by: "root".into(),
            })
            .await
            .unwrap();
        let pb = svc
            .policies()
            .create(otto_state::NewPolicy {
                workspace_id: Some("w".into()),
                name: "Rule B".into(),
                enabled: true,
                priority: 20,
                match_json: json!({ "tool": "tool_b" }),
                effect: "deny".into(),
                reason: Some("Same reason".into()),
                created_by: "root".into(),
            })
            .await
            .unwrap();

        let _ = svc
            .invoke(&server.id, "tool_a", &json!({}), &bob_ctx(None))
            .await
            .unwrap();
        let _ = svc
            .invoke(&server.id, "tool_b", &json!({}), &bob_ctx(None))
            .await
            .unwrap();

        let rows = svc
            .call_log()
            .list(&otto_state::CallLogQuery::default())
            .await
            .unwrap();
        let summary =
            crate::diagnostics::summarize_authz_failures(&rows, &[pa.clone(), pb.clone()]);
        assert_eq!(summary.buckets.len(), 2);
        let ba = summary
            .buckets
            .iter()
            .find(|b| b.rule_key == format!("policy:{}", pa.id))
            .unwrap();
        let bb = summary
            .buckets
            .iter()
            .find(|b| b.rule_key == format!("policy:{}", pb.id))
            .unwrap();
        assert_eq!(ba.affected_tools, vec!["tool_a"]);
        assert_eq!(bb.affected_tools, vec!["tool_b"]);
    }

    /// OT-24.20: Incoming client transport (`LocalStdio`, `DirectHttp`,
    /// `PairedRemote`) is tracked independently even when targeting the same server.
    #[tokio::test]
    async fn ot_24_20_records_distinct_client_transports_for_same_target() {
        use crate::client_verify::ClientTransport;
        let (svc, _, _) = setup(0).await;
        let server = stdio_server(&svc).await;
        set_policy(&svc, &server, AccessMode::Legacy, vec![]).await;

        for tr in [
            ClientTransport::LocalStdio,
            ClientTransport::DirectHttp,
            ClientTransport::PairedRemote,
        ] {
            let mut c = bob_ctx(None);
            c.client_transport = Some(tr);
            let res = svc
                .invoke(&server.id, "echo", &json!({}), &c)
                .await
                .unwrap();
            assert!(matches!(
                res,
                InvokeOutcome::Executed {
                    is_error: false,
                    ..
                }
            ));
        }
        let summary = svc.transport_health().summary();
        for tr in [
            ClientTransport::LocalStdio,
            ClientTransport::DirectHttp,
            ClientTransport::PairedRemote,
        ] {
            let bucket = summary.iter().find(|b| b.transport == tr).unwrap();
            assert_eq!(
                bucket.executed_calls, 1,
                "transport {tr:?} must record its own call independently: {summary:?}"
            );
        }
        svc.evict_client(&server.id);
    }

    /// OT-24.26: Filling a stalled server's bounded queue causes excess calls to
    /// return `InvokeOutcome::Rejected` (`executed = false`), never `Executed`,
    /// with 0 excess calls reaching the downstream server.
    #[tokio::test]
    async fn ot_24_26_queue_full_returns_rejected_with_executed_false() {
        let (svc, _, _) = setup(0).await;
        let downstream_calls = Arc::new(AtomicU64::new(0));
        let dc_bg = Arc::clone(&downstream_calls);
        let app = axum::Router::new().route(
            "/mcp",
            axum::routing::post(move |axum::Json(req): axum::Json<Value>| {
                let dc = Arc::clone(&dc_bg);
                async move {
                    let method = req["method"].as_str().unwrap_or("");
                    if method == "initialize" {
                        return axum::Json(json!({
                            "jsonrpc": "2.0", "id": req["id"],
                            "result": {
                                "protocolVersion": "2025-03-26",
                                "capabilities": {},
                                "serverInfo": { "name": "stalled", "version": "1.0" }
                            }
                        }));
                    }
                    if method == "tools/call" {
                        dc.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(120)).await;
                        return axum::Json(json!({
                            "jsonrpc": "2.0", "id": req["id"],
                            "result": { "content": [{"type": "text", "text": "slow"}], "isError": false }
                        }));
                    }
                    axum::Json(json!({"jsonrpc": "2.0", "id": req["id"], "result": {}}))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        let srv_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let server = svc
            .registry()
            .create(otto_state::NewServerRow {
                workspace_id: "w".into(),
                name: "stalled-srv".into(),
                transport: "http".into(),
                command: String::new(),
                args: vec![],
                env: Default::default(),
                url: Some(url.clone()),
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
        set_policy(&svc, &server, AccessMode::Legacy, vec![]).await;
        svc.tools()
            .upsert_discovered(
                &server.id,
                &[otto_state::DiscoveredTool {
                    name: "work".into(),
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

        // Install a tight 1-concurrent, 0-queue client.
        let iso_client = Arc::new(McpClient::new_with_isolation(
            Transport::Http {
                url,
                headers: BTreeMap::new(),
            },
            crate::client::ServerIsolationConfig {
                max_concurrent: 1,
                max_queue_depth: 0,
                queue_timeout: Duration::from_millis(50),
                op_timeout: Duration::from_secs(5),
                circuit_failure_threshold: 5,
                circuit_open_duration: Duration::from_secs(5),
            },
        ));
        let _ = svc.client_for(&server).await.unwrap();
        svc.clients
            .lock()
            .unwrap()
            .get_mut(&server.id)
            .unwrap()
            .client = iso_client;

        let svc1 = svc.clone();
        let sid1 = server.id.clone();
        let first = tokio::spawn(async move {
            svc1.invoke(&sid1, "work", &json!({}), &bob_ctx(None))
                .await
                .unwrap()
        });
        tokio::time::sleep(Duration::from_millis(25)).await;

        let excess = svc
            .invoke(&server.id, "work", &json!({}), &bob_ctx(None))
            .await
            .unwrap();
        let resp = crate::http::outcome_to_resp(excess);
        assert_eq!(resp.decision, "rejected");
        assert!(
            !resp.executed,
            "queue-full rejection must report executed=false"
        );
        assert!(resp.reason.as_deref().unwrap_or("").contains("queue full"));

        let _ = first.await.unwrap();
        assert_eq!(
            downstream_calls.load(Ordering::SeqCst),
            1,
            "rejected call must never reach downstream server"
        );
        let lat_rows = svc.latency_tracker().list(Some(&server.id), Some("work"));
        assert!(lat_rows
            .iter()
            .any(|r| r.decision == "rejected" && !r.executed));
        srv_task.abort();
    }

    /// OT-24.28: Turn-boundary refresh refuses mid-turn force swaps, queues
    /// safely without calling `discover`, runs real `discover` upon turn end
    /// updating the persisted catalog, and marks failed discoveries `Failed`.
    #[tokio::test]
    async fn ot_24_28_turn_boundary_refresh_runs_real_discover_and_handles_failure() {
        let (svc, _, _) = setup(0).await;
        let list_hits = Arc::new(AtomicU64::new(0));
        let phase = Arc::new(AtomicU64::new(1)); // 1=v1, 2=v2, 3=500 error
        let hits_bg = Arc::clone(&list_hits);
        let phase_bg = Arc::clone(&phase);
        let app = axum::Router::new().route(
            "/mcp",
            axum::routing::post(move |axum::Json(req): axum::Json<Value>| {
                let hits = Arc::clone(&hits_bg);
                let ph = Arc::clone(&phase_bg);
                async move {
                    use axum::response::IntoResponse;
                    let method = req["method"].as_str().unwrap_or("");
                    if method == "initialize" {
                        return axum::Json(json!({
                            "jsonrpc": "2.0", "id": req["id"],
                            "result": {
                                "protocolVersion": "2025-03-26",
                                "capabilities": {},
                                "serverInfo": { "name": "cat-srv", "version": format!("{}.0", ph.load(Ordering::SeqCst)) }
                            }
                        }))
                        .into_response();
                    }
                    if method == "tools/list" {
                        hits.fetch_add(1, Ordering::SeqCst);
                        let p = ph.load(Ordering::SeqCst);
                        if p == 3 {
                            return axum::http::StatusCode::INTERNAL_SERVER_ERROR.into_response();
                        }
                        let tools = if p == 1 {
                            json!([{"name": "tool_v1", "inputSchema": {"type": "object"}}])
                        } else {
                            json!([
                                {"name": "tool_v1", "inputSchema": {"type": "object"}},
                                {"name": "tool_v2", "inputSchema": {"type": "object"}}
                            ])
                        };
                        return axum::Json(json!({
                            "jsonrpc": "2.0", "id": req["id"],
                            "result": { "tools": tools }
                        }))
                        .into_response();
                    }
                    axum::http::StatusCode::ACCEPTED.into_response()
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        let srv_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let server = svc
            .registry()
            .create(otto_state::NewServerRow {
                workspace_id: "w".into(),
                name: "cat-http".into(),
                transport: "http".into(),
                command: String::new(),
                args: vec![],
                env: Default::default(),
                url: Some(url),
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

        // Initial idle refresh actually runs discover and persists tool_v1.
        let idle = svc
            .request_catalog_refresh(&server.id, None, "initial".into(), "root", false)
            .await
            .unwrap();
        assert_eq!(idle.decision, "applied");
        assert!(idle.executed);
        assert_eq!(list_hits.load(Ordering::SeqCst), 1);
        assert!(svc.tools().get_by_name(&server.id, "tool_v1").await.is_ok());

        // Advance server to v2 while a turn is active.
        phase.store(2, Ordering::SeqCst);
        svc.refresh_queue().begin_turn("turn-sess-1");

        // Mid-turn force_immediate is refused without calling tools/list.
        let refused = svc
            .request_catalog_refresh(&server.id, None, "forced".into(), "root", true)
            .await
            .unwrap();
        assert_eq!(refused.decision, "refused_mid_turn");
        assert!(!refused.executed);
        assert_eq!(list_hits.load(Ordering::SeqCst), 1);

        // Safe queue defers without calling tools/list yet.
        let queued = svc
            .request_catalog_refresh(&server.id, None, "queued v2".into(), "root", false)
            .await
            .unwrap();
        assert_eq!(queued.decision, "queued_for_turn_boundary");
        assert!(!queued.executed);
        assert_eq!(list_hits.load(Ordering::SeqCst), 1);
        assert!(svc
            .tools()
            .get_by_name(&server.id, "tool_v2")
            .await
            .is_err());

        // Ending the turn actually runs discover(), persisting tool_v2 and marking Applied!
        let released = svc.end_turn_and_flush_refreshes("turn-sess-1").await;
        assert_eq!(released.len(), 1);
        assert_eq!(
            released[0].status,
            crate::catalog_ops::CatalogRefreshStatus::Applied
        );
        assert_eq!(list_hits.load(Ordering::SeqCst), 2);
        assert!(svc.tools().get_by_name(&server.id, "tool_v2").await.is_ok());

        // Failure case: server returns 500 -> refresh marked Failed (never Applied).
        phase.store(3, Ordering::SeqCst);
        svc.evict_client(&server.id);
        let failed = svc
            .request_catalog_refresh(&server.id, None, "broken".into(), "root", false)
            .await
            .unwrap();
        assert_eq!(failed.decision, "failed");
        assert!(!failed.executed);
        assert!(svc
            .refresh_queue()
            .snapshot()
            .items
            .iter()
            .any(|i| i.status == crate::catalog_ops::CatalogRefreshStatus::Failed));
        srv_task.abort();
    }

    /// OT-24.01 (post-R2): Two local stdio helpers with the SAME `client_name`
    /// and different per-client instance identities MUST NOT share one
    /// verification record: A listing tools + B performing a harmless read must
    /// leave BOTH `Partial` (neither `Verified`), and across service restart
    /// BOTH must restore independently as `Stale`.
    #[tokio::test]
    async fn ot_24_01_same_name_local_helpers_with_split_proofs_stay_unverified_across_restart() {
        use crate::client_verify::{
            derive_client_instance_id, ClientIdentity, ClientTransport, ClientVerificationStatus,
        };
        let (svc1, _, _) = setup(0).await;
        let pool = svc1.pool.clone();
        let secrets = svc1.secrets.clone();

        let id_a = derive_client_instance_id(
            "claude-code",
            ClientTransport::LocalStdio,
            None,
            Some("helper-sess-a"),
        );
        let id_b = derive_client_instance_id(
            "claude-code",
            ClientTransport::LocalStdio,
            None,
            Some("helper-sess-b"),
        );
        assert_ne!(id_a, id_b);

        {
            // Helper A: ONLY lists tools (catalog proof, NO harmless read).
            svc1.client_verifier().record_observation(
                ClientIdentity {
                    client_id: id_a.clone(),
                    client_name: "claude-code".into(),
                    client_version: Some("1.0".into()),
                    transport: ClientTransport::LocalStdio,
                    peer_label: None,
                },
                Some("2025-03-26"),
                Some(12),
                None,
            );
            // Helper B: ONLY performs a harmless read (NO catalog proof).
            svc1.client_verifier().record_observation(
                ClientIdentity {
                    client_id: id_b.clone(),
                    client_name: "claude-code".into(),
                    client_version: Some("1.0".into()),
                    transport: ClientTransport::LocalStdio,
                    peer_label: None,
                },
                Some("2025-03-26"),
                None,
                Some("otto.list_workspaces"),
            );
            svc1.persist_client_verifications().await.unwrap();

            let snap = svc1.client_verifications_snapshot().await.unwrap();
            assert_eq!(snap.total, 2, "both same-name instances must be tracked");
            assert_eq!(
                snap.verified, 0,
                "split proofs must NOT produce a verified client"
            );
            assert_eq!(snap.partial, 2);
            let rec_a = snap.clients.iter().find(|c| c.client_id == id_a).unwrap();
            let rec_b = snap.clients.iter().find(|c| c.client_id == id_b).unwrap();
            assert_eq!(rec_a.status, ClientVerificationStatus::Partial);
            assert!(rec_a.catalog_verified && !rec_a.read_verified);
            assert_eq!(rec_b.status, ClientVerificationStatus::Partial);
            assert!(!rec_b.catalog_verified && rec_b.read_verified);
        }

        // Restart daemon (new McpService / boot id): BOTH same-name instances
        // restore as independent `Stale` entries.
        let svc2 = McpService::new(pool.clone(), secrets);
        let after_restart = svc2.client_verifications_snapshot().await.unwrap();
        assert_eq!(after_restart.total, 2);
        assert_eq!(after_restart.stale, 2);
        assert_eq!(after_restart.verified, 0);
    }

    /// OT-24.28 (post-R2 BLOCKER): Real active agent turns persisted in SQLite
    /// (both PTY `sessions` in `working` state and structured `agent_runtime_entities`
    /// turns in `running` state) MUST defer catalog discovery automatically without
    /// any manual `begin_turn` call, and completion or cancellation MUST trigger
    /// EXACTLY ONE persisted discovery.
    #[tokio::test]
    async fn ot_24_28_real_db_agent_turns_defer_discovery_until_completion_or_cancellation() {
        use axum::routing::post;
        use std::sync::atomic::AtomicUsize;

        let (svc, _, _) = setup(0).await;
        let pool = svc.pool.clone();
        let list_hits = Arc::new(AtomicUsize::new(0));
        let phase = Arc::new(AtomicUsize::new(1));
        let hits_c = list_hits.clone();
        let phase_c = phase.clone();

        let app = axum::Router::new().route(
            "/mcp",
            post(move |axum::Json(body): axum::Json<Value>| {
                let hits = hits_c.clone();
                let ph = phase_c.clone();
                async move {
                    let id = body.get("id").cloned().unwrap_or(json!(1));
                    let method = body["method"].as_str().unwrap_or("");
                    match method {
                        "initialize" => axum::Json(json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "protocolVersion": "2025-03-26",
                                "capabilities": { "tools": {} },
                                "serverInfo": { "name": "real-turn-srv", "version": "1.0.0" }
                            }
                        })),
                        "tools/list" => {
                            hits.fetch_add(1, Ordering::SeqCst);
                            let p = ph.load(Ordering::SeqCst);
                            let name = format!("real_tool_v{p}");
                            axum::Json(json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "tools": [{
                                        "name": name,
                                        "description": "real turn test",
                                        "inputSchema": { "type": "object" }
                                    }]
                                }
                            }))
                        }
                        _ => axum::Json(json!({ "jsonrpc": "2.0", "id": id, "result": {} })),
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let now = chrono::Utc::now().to_rfc3339();
        let server = svc
            .registry()
            .create(otto_state::NewServerRow {
                workspace_id: "w".into(),
                name: "real-turn-srv".into(),
                transport: "http".into(),
                command: String::new(),
                args: vec![],
                env: Default::default(),
                url: Some(format!("http://{addr}/mcp")),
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

        // 1. Start a REAL PTY agent turn (`sessions.status = 'working'`) — NO manual begin_turn!
        sqlx::query(
            "INSERT INTO sessions (id, workspace_id, kind, provider, title, status, cwd, created_by, created_at, last_active_at, meta_json) \
             VALUES ('real-pty-sess-1', 'w', 'agent', 'claude', 'Working PTY', 'working', '/tmp', 'root', ?, ?, '{}')",
        )
        .bind(&now)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();

        let queued1 = svc
            .request_catalog_refresh(&server.id, None, "during pty turn".into(), "root", false)
            .await
            .unwrap();
        assert_eq!(queued1.decision, "queued_for_turn_boundary");
        assert!(!queued1.executed);
        assert!(queued1
            .blocking_sessions
            .contains(&"real-pty-sess-1".to_string()));
        assert_eq!(
            list_hits.load(Ordering::SeqCst),
            0,
            "NO discovery may run during active PTY turn"
        );

        // Complete the real PTY turn (`status = 'idle'`) -> watcher / sync runs ONE persisted discovery.
        sqlx::query("UPDATE sessions SET status = 'idle' WHERE id = 'real-pty-sess-1'")
            .execute(&pool)
            .await
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while list_hits.load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert_eq!(
            list_hits.load(Ordering::SeqCst),
            1,
            "exactly one discovery after PTY turn finishes"
        );
        assert!(svc
            .tools()
            .get_by_name(&server.id, "real_tool_v1")
            .await
            .is_ok());

        // 2. Start a REAL structured runtime turn (`agent_runtime_sessions` + `agent_runtime_entities` status='running').
        phase.store(2, Ordering::SeqCst);
        sqlx::query(
            "INSERT INTO agent_runtime_sessions (id, workspace_id, provider, title, cwd, closed, created_by, created_at, last_active_at, last_seq, seq_reserved) \
             VALUES ('rt-sess-1', 'w', 'claude', 'Runtime Turn', '/tmp', 0, 'root', ?, ?, 1, 1)",
        )
        .bind(&now)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO agent_runtime_entities (session_id, kind, entity_id, sequence, payload_json) \
             VALUES ('rt-sess-1', 'turn', 'turn-42', 1, '{\"id\":\"turn-42\",\"ordinal\":1,\"status\":\"running\"}')",
        )
        .execute(&pool)
        .await
        .unwrap();

        let queued2 = svc
            .request_catalog_refresh(
                &server.id,
                None,
                "during runtime turn".into(),
                "root",
                false,
            )
            .await
            .unwrap();
        assert_eq!(queued2.decision, "queued_for_turn_boundary");
        assert!(queued2.blocking_sessions.contains(&"rt-sess-1".to_string()));
        assert_eq!(
            list_hits.load(Ordering::SeqCst),
            1,
            "NO discovery may run during active runtime turn"
        );

        // Cancel the real structured runtime turn -> watcher / sync runs ONE persisted discovery.
        sqlx::query(
            "UPDATE agent_runtime_entities SET sequence = 2, payload_json = '{\"id\":\"turn-42\",\"ordinal\":1,\"status\":\"cancelled\"}' \
             WHERE session_id = 'rt-sess-1' AND kind = 'turn' AND entity_id = 'turn-42'",
        )
        .execute(&pool)
        .await
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while list_hits.load(Ordering::SeqCst) < 2 && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert_eq!(
            list_hits.load(Ordering::SeqCst),
            2,
            "exactly one discovery after runtime turn cancellation"
        );
        assert!(svc
            .tools()
            .get_by_name(&server.id, "real_tool_v2")
            .await
            .is_ok());

        srv_task.abort();
    }
}
