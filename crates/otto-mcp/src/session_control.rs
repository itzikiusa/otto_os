//! Control-plane session reload semantics, stale configuration revision
//! tracking, per-transport tool health, helper-exit vs daemon-reachability
//! diagnosis, paired certificate rotation impact preview, and external client
//! manual-update inventory.
//!
//! Covers:
//! - **OT-24.12**: Show which control-plane settings need a new client session
//! - **OT-24.14**: List sessions still using a previous configuration revision
//! - **OT-24.20**: Show recent tool health by client transport
//! - **OT-24.21**: Distinguish helper exit from lost daemon reachability
//! - **OT-24.22**: Preview the impact of rotating a paired computer certificate
//! - **OT-24.23**: Keep an inventory of externally configured clients needing manual updates

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use chrono::Utc;
use otto_core::Result;
use otto_state::SettingsRepo;
use serde::{Deserialize, Serialize};

use crate::client_verify::{ClientTransport, ClientVerificationRecord};

// ===========================================================================
// OT-24.12 — Control-plane settings reload scope matrix
// ===========================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingReloadScope {
    /// Takes effect on the very next call inside already-open client sessions.
    Immediate,
    /// Requires starting or reconnecting a client session to pick up.
    NewClientSession,
    /// Requires daemon restart or re-handshake across paired bridges.
    DaemonRestart,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlPlaneSettingSpec {
    pub key: String,
    pub label: String,
    pub scope: SettingReloadScope,
    pub summary: String,
    pub affects_policy_enforcement: bool,
}

/// Complete catalog of Otto MCP control-plane settings showing which ones take
/// effect immediately versus which ones require a new client session.
pub fn control_plane_settings_matrix() -> Vec<ControlPlaneSettingSpec> {
    vec![
        ControlPlaneSettingSpec {
            key: "policy_rule".into(),
            label: "Policy-as-code rules".into(),
            scope: SettingReloadScope::Immediate,
            summary: "Evaluated live on every governed call; refusals take effect immediately with zero tool execution.".into(),
            affects_policy_enforcement: true,
        },
        ControlPlaneSettingSpec {
            key: "workspace_allowlist".into(),
            label: "Workspace allowlist".into(),
            scope: SettingReloadScope::Immediate,
            summary: "Checked live at the governance boundary for every open and new session.".into(),
            affects_policy_enforcement: true,
        },
        ControlPlaneSettingSpec {
            key: "tool_enabled".into(),
            label: "Per-tool enable / require approval".into(),
            scope: SettingReloadScope::Immediate,
            summary: "Disabling a tool or requiring approval takes effect immediately on the next call.".into(),
            affects_policy_enforcement: true,
        },
        ControlPlaneSettingSpec {
            key: "require_approval_dangerous".into(),
            label: "Require approval for dangerous tools".into(),
            scope: SettingReloadScope::Immediate,
            summary: "Applies immediately across all connected clients and sessions.".into(),
            affects_policy_enforcement: true,
        },
        ControlPlaneSettingSpec {
            key: "session_attach".into(),
            label: "Attach Otto MCP to agent sessions".into(),
            scope: SettingReloadScope::NewClientSession,
            summary: "Only sessions started after this change receive the updated MCP launch config.".into(),
            affects_policy_enforcement: false,
        },
        ControlPlaneSettingSpec {
            key: "code_mode_default".into(),
            label: "Code Mode vs Classic tool surface".into(),
            scope: SettingReloadScope::NewClientSession,
            summary: "Changes the advertised MCP tool list shape; existing clients keep their current tool list until a new session starts.".into(),
            affects_policy_enforcement: false,
        },
        ControlPlaneSettingSpec {
            key: "server_run_mode".into(),
            label: "Server run mode (native vs governed)".into(),
            scope: SettingReloadScope::NewClientSession,
            summary: "Rewrites `.mcp.json` / gateway routing for sessions launched from now on.".into(),
            affects_policy_enforcement: true,
        },
        ControlPlaneSettingSpec {
            key: "server_env_or_command".into(),
            label: "Stdio server command / env".into(),
            scope: SettingReloadScope::NewClientSession,
            summary: "New managed spawns pick up changes immediately; native agent sessions need a restart.".into(),
            affects_policy_enforcement: false,
        },
        ControlPlaneSettingSpec {
            key: "paired_tls_certificate".into(),
            label: "Paired computer TLS certificate".into(),
            scope: SettingReloadScope::DaemonRestart,
            summary: "Requires paired remote Macs to update the pinned fingerprint and reconnect.".into(),
            affects_policy_enforcement: true,
        },
    ]
}

/// Classify whether changing `key` requires a new client session.
pub fn setting_reload_scope(key: &str) -> ControlPlaneSettingSpec {
    control_plane_settings_matrix()
        .into_iter()
        .find(|s| s.key == key)
        .unwrap_or_else(|| ControlPlaneSettingSpec {
            key: key.to_string(),
            label: key.to_string(),
            scope: SettingReloadScope::NewClientSession,
            summary:
                "Unknown setting key; start a new client session to be certain changes are active."
                    .into(),
            affects_policy_enforcement: false,
        })
}

// ===========================================================================
// OT-24.14 — List sessions still using a previous configuration revision
// ===========================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigRevisionChange {
    pub revision: u64,
    pub changed_at: String,
    pub setting_key: String,
    pub summary: String,
    pub requires_new_session: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveMcpSessionRecord {
    pub session_id: String,
    pub client_name: String,
    pub transport: ClientTransport,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_id: Option<String>,
    pub config_revision: u64,
    pub started_at: String,
    pub last_seen_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StaleSessionEntry {
    pub session: ActiveMcpSessionRecord,
    pub revisions_behind: u64,
    pub missed_changes: Vec<ConfigRevisionChange>,
    pub requires_restart: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StaleSessionReport {
    pub current_revision: u64,
    pub active_sessions_total: usize,
    pub stale_count: usize,
    /// `"tracked"` | `"no_active_sessions"` | `"unavailable"` (OT-24.14).
    #[serde(default)]
    pub tracking_status: String,
    pub stale_sessions: Vec<StaleSessionEntry>,
}

const DEFAULT_SESSION_LEASE_TTL_SECS: i64 = 300;

#[derive(Debug)]
struct RevisionState {
    current_revision: u64,
    lease_ttl_secs: i64,
    changes: Vec<ConfigRevisionChange>,
    sessions: BTreeMap<String, ActiveMcpSessionRecord>,
}

impl Default for RevisionState {
    fn default() -> Self {
        Self {
            current_revision: 1,
            lease_ttl_secs: DEFAULT_SESSION_LEASE_TTL_SECS,
            changes: Vec::new(),
            sessions: BTreeMap::new(),
        }
    }
}

/// Tracks control-plane configuration revisions and active client sessions so
/// operators can list every session still running an older configuration revision.
#[derive(Clone, Default)]
pub struct ConfigRevisionTracker {
    inner: Arc<Mutex<RevisionState>>,
}

impl ConfigRevisionTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_lease_ttl_secs(lease_ttl_secs: i64) -> Self {
        Self {
            inner: Arc::new(Mutex::new(RevisionState {
                lease_ttl_secs: lease_ttl_secs.max(1),
                ..Default::default()
            })),
        }
    }

    pub fn set_lease_ttl_secs(&self, lease_ttl_secs: i64) {
        if let Ok(mut g) = self.inner.lock() {
            g.lease_ttl_secs = lease_ttl_secs.max(1);
        }
    }

    pub fn current_revision(&self) -> u64 {
        self.inner.lock().map(|g| g.current_revision).unwrap_or(1)
    }

    pub fn record_config_change(
        &self,
        setting_key: impl Into<String>,
        summary: impl Into<String>,
    ) -> u64 {
        let key = setting_key.into();
        let spec = setting_reload_scope(&key);
        let requires_new = spec.scope != SettingReloadScope::Immediate;
        let Ok(mut g) = self.inner.lock() else {
            return 1;
        };
        g.current_revision += 1;
        let rev = g.current_revision;
        g.changes.push(ConfigRevisionChange {
            revision: rev,
            changed_at: Utc::now().to_rfc3339(),
            setting_key: key,
            summary: summary.into(),
            requires_new_session: requires_new,
        });
        if g.changes.len() > 200 {
            let drop_n = g.changes.len() - 200;
            g.changes.drain(0..drop_n);
        }
        rev
    }

    pub fn register_session(
        &self,
        session_id: impl Into<String>,
        client_name: impl Into<String>,
        transport: ClientTransport,
        workspace_id: Option<String>,
        config_revision: Option<u64>,
    ) -> ActiveMcpSessionRecord {
        self.register_session_with_connection(
            session_id,
            client_name,
            transport,
            workspace_id,
            config_revision,
            None,
            false,
        )
    }

    /// Record a brand-new client connection/handshake (e.g. a restarted helper
    /// sending MCP `initialize`), distinguishing it from continuing traffic on
    /// an already-open session so a reused session ID picks up `current_revision`
    /// and clears its stale status (OT-24.14).
    pub fn register_new_connection(
        &self,
        session_id: impl Into<String>,
        client_name: impl Into<String>,
        transport: ClientTransport,
        workspace_id: Option<String>,
        connection_id: Option<String>,
    ) -> ActiveMcpSessionRecord {
        self.register_session_with_connection(
            session_id,
            client_name,
            transport,
            workspace_id,
            None,
            connection_id,
            true,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn register_session_with_connection(
        &self,
        session_id: impl Into<String>,
        client_name: impl Into<String>,
        transport: ClientTransport,
        workspace_id: Option<String>,
        config_revision: Option<u64>,
        connection_id: Option<String>,
        is_new_connection: bool,
    ) -> ActiveMcpSessionRecord {
        let now_dt = Utc::now();
        let now = now_dt.to_rfc3339();
        let sid = session_id.into();
        let cname = client_name.into();
        let norm_conn = connection_id
            .map(|c| c.trim().to_string())
            .filter(|c| !c.is_empty());
        let Ok(mut g) = self.inner.lock() else {
            return ActiveMcpSessionRecord {
                session_id: sid,
                client_name: cname,
                transport,
                workspace_id,
                connection_id: norm_conn,
                config_revision: config_revision.unwrap_or(1),
                started_at: now.clone(),
                last_seen_at: now,
            };
        };
        Self::prune_expired_locked(&mut g, now_dt);

        // Continuing traffic on an active session keeps its original
        // `config_revision` so pre-change clients stay visibly stale.
        // A new connection (`is_new_connection == true`, OR a distinct
        // `connection_id` on a reused session ID) replaces the entry at
        // `current_revision` (OT-24.14).
        if config_revision.is_none() && !is_new_connection {
            if let Some(existing) = g.sessions.get_mut(&sid) {
                let same_connection = match (&existing.connection_id, &norm_conn) {
                    (Some(old_c), Some(new_c)) => old_c == new_c,
                    _ => true,
                };
                if same_connection {
                    existing.last_seen_at = now;
                    if existing.connection_id.is_none() && norm_conn.is_some() {
                        existing.connection_id = norm_conn;
                    }
                    if existing.workspace_id.is_none() && workspace_id.is_some() {
                        existing.workspace_id = workspace_id;
                    }
                    return existing.clone();
                }
            }
        }
        let rev = config_revision.unwrap_or(g.current_revision);
        let rec = ActiveMcpSessionRecord {
            session_id: sid.clone(),
            client_name: cname,
            transport,
            workspace_id,
            connection_id: norm_conn,
            config_revision: rev,
            started_at: now.clone(),
            last_seen_at: now,
        };
        g.sessions.insert(sid, rec.clone());
        rec
    }

    pub fn remove_session(&self, session_id: &str) {
        let _ = self.retire_session(session_id);
    }

    /// Explicitly retire a disconnected MCP client session so it disappears
    /// from the stale-session list immediately (OT-24.14).
    pub fn retire_session(&self, session_id: &str) -> bool {
        self.inner
            .lock()
            .ok()
            .and_then(|mut g| g.sessions.remove(session_id))
            .is_some()
    }

    fn prune_expired_locked(g: &mut RevisionState, now: chrono::DateTime<Utc>) -> usize {
        let ttl = chrono::Duration::seconds(g.lease_ttl_secs.max(1));
        let before = g.sessions.len();
        g.sessions.retain(|_, rec| {
            chrono::DateTime::parse_from_rfc3339(&rec.last_seen_at)
                .map(|dt| now.signed_duration_since(dt.with_timezone(&Utc)) < ttl)
                .unwrap_or(true)
        });
        before.saturating_sub(g.sessions.len())
    }

    /// Expire disconnected sessions whose lease has elapsed at `now` (OT-24.14).
    pub fn expire_stale_leases_at(&self, now: chrono::DateTime<Utc>) -> usize {
        self.inner
            .lock()
            .ok()
            .map(|mut g| Self::prune_expired_locked(&mut g, now))
            .unwrap_or(0)
    }

    pub fn stale_sessions_report(&self) -> StaleSessionReport {
        self.stale_sessions_report_at(Utc::now())
    }

    pub fn stale_sessions_report_at(&self, now: chrono::DateTime<Utc>) -> StaleSessionReport {
        let Ok(mut g) = self.inner.lock() else {
            return StaleSessionReport {
                current_revision: 1,
                active_sessions_total: 0,
                stale_count: 0,
                tracking_status: "unavailable".into(),
                stale_sessions: Vec::new(),
            };
        };
        Self::prune_expired_locked(&mut g, now);
        let mut stale = Vec::new();
        for s in g.sessions.values() {
            if s.config_revision < g.current_revision {
                let missed: Vec<ConfigRevisionChange> = g
                    .changes
                    .iter()
                    .filter(|c| c.revision > s.config_revision)
                    .cloned()
                    .collect();
                let requires_restart = missed.iter().any(|c| c.requires_new_session);
                stale.push(StaleSessionEntry {
                    session: s.clone(),
                    revisions_behind: g.current_revision - s.config_revision,
                    missed_changes: missed,
                    requires_restart,
                });
            }
        }
        stale.sort_by(|a, b| {
            b.revisions_behind
                .cmp(&a.revisions_behind)
                .then_with(|| a.session.session_id.cmp(&b.session.session_id))
        });
        let tracking_status = if g.sessions.is_empty() {
            "no_active_sessions"
        } else {
            "tracked"
        };
        StaleSessionReport {
            current_revision: g.current_revision,
            active_sessions_total: g.sessions.len(),
            stale_count: stale.len(),
            tracking_status: tracking_status.into(),
            stale_sessions: stale,
        }
    }
}

// ===========================================================================
// OT-24.20 — Recent tool health by client transport
// ===========================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransportToolSample {
    pub transport: ClientTransport,
    pub client_name: String,
    pub tool: String,
    pub decision: String, // "allowed" | "denied" | "error"
    pub ok: bool,
    pub executed: bool,
    pub latency_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub recorded_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TransportHealthBucket {
    pub transport: ClientTransport,
    pub total_calls: usize,
    pub executed_calls: usize,
    pub succeeded_calls: usize,
    pub failed_calls: usize,
    pub refused_calls: usize,
    pub success_rate_pct: f64,
    pub p95_latency_ms: u64,
    pub health_status: String, // "healthy" | "degraded" | "failing" | "idle"
    pub tools_observed: Vec<String>,
    pub recent_errors: Vec<String>,
}

/// Aggregate recent tool outcomes grouped by MCP client transport.
/// Policy refusals (`decision == "denied"`, `executed == false`) are tracked
/// separately so they never falsely mark a healthy transport as degraded.
pub fn summarize_tool_health_by_transport(
    samples: &[TransportToolSample],
) -> Vec<TransportHealthBucket> {
    let transports = [
        ClientTransport::LocalStdio,
        ClientTransport::DirectHttp,
        ClientTransport::PairedRemote,
    ];
    transports
        .into_iter()
        .map(|tr| {
            let mut total = 0usize;
            let mut executed = 0usize;
            let mut succeeded = 0usize;
            let mut failed = 0usize;
            let mut refused = 0usize;
            let mut latencies = Vec::new();
            let mut tools = BTreeSet::new();
            let mut errors = Vec::new();

            for s in samples.iter().filter(|s| s.transport == tr) {
                total += 1;
                tools.insert(s.tool.clone());
                if s.decision == "denied" || !s.executed {
                    refused += 1;
                    continue;
                }
                executed += 1;
                latencies.push(s.latency_ms);
                if s.ok {
                    succeeded += 1;
                } else {
                    failed += 1;
                    if let Some(err) = &s.error {
                        if errors.len() < 5 {
                            errors.push(format!("{}: {err}", s.tool));
                        }
                    }
                }
            }
            latencies.sort_unstable();
            let p95 = if latencies.is_empty() {
                0
            } else {
                let rank = ((0.95 * latencies.len() as f64).ceil() as usize)
                    .saturating_sub(1)
                    .min(latencies.len() - 1);
                latencies[rank]
            };
            let success_rate_pct = if executed == 0 {
                100.0
            } else {
                ((succeeded as f64 / executed as f64) * 1000.0).round() / 10.0
            };
            let health_status = if executed == 0 {
                "idle"
            } else if success_rate_pct >= 95.0 {
                "healthy"
            } else if success_rate_pct >= 70.0 {
                "degraded"
            } else {
                "failing"
            };
            TransportHealthBucket {
                transport: tr,
                total_calls: total,
                executed_calls: executed,
                succeeded_calls: succeeded,
                failed_calls: failed,
                refused_calls: refused,
                success_rate_pct,
                p95_latency_ms: p95,
                health_status: health_status.into(),
                tools_observed: tools.into_iter().collect(),
                recent_errors: errors,
            }
        })
        .collect()
}

const DEFAULT_HELPER_STATUS_TTL_SECS: i64 = 300;

/// Observed live status or exit signal for an external/stdio helper process,
/// strictly scoped by `(owner_id, helper_lease_id)` with TTL expiration so two
/// owners or two helper processes on the same transport NEVER cross-contaminate
/// exit codes or client names (OT-24.21).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservedHelperStatus {
    pub owner_id: String,
    pub helper_lease_id: String,
    pub transport: ClientTransport,
    pub client_name: String,
    pub alive: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    pub observed_at: String,
}

#[derive(Debug)]
struct HelperStatusState {
    ttl_secs: i64,
    /// Keyed by `(owner_id, helper_lease_id)`.
    entries: BTreeMap<(String, String), ObservedHelperStatus>,
}

impl Default for HelperStatusState {
    fn default() -> Self {
        Self {
            ttl_secs: DEFAULT_HELPER_STATUS_TTL_SECS,
            entries: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Default)]
pub struct TransportHealthTracker {
    samples: Arc<Mutex<Vec<TransportToolSample>>>,
    helper_status: Arc<Mutex<HelperStatusState>>,
}

impl TransportHealthTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_helper_ttl_secs(&self, ttl_secs: i64) {
        if let Ok(mut g) = self.helper_status.lock() {
            g.ttl_secs = ttl_secs.max(1);
        }
    }

    pub fn record(&self, sample: TransportToolSample) {
        if let Ok(mut g) = self.samples.lock() {
            g.push(sample);
            if g.len() > 1000 {
                let drop_n = g.len() - 1000;
                g.drain(0..drop_n);
            }
        }
    }

    fn prune_expired_helpers_locked(g: &mut HelperStatusState, now: chrono::DateTime<Utc>) {
        let ttl = chrono::Duration::seconds(g.ttl_secs.max(1));
        g.entries.retain(|_, obs| {
            chrono::DateTime::parse_from_rfc3339(&obs.observed_at)
                .map(|dt| now.signed_duration_since(dt.with_timezone(&Utc)) < ttl)
                .unwrap_or(false)
        });
    }

    /// Record an observed helper process exit scoped strictly to
    /// `(owner_id, helper_lease_id)` (OT-24.21).
    #[allow(clippy::too_many_arguments)]
    pub fn record_helper_exit_for_owner(
        &self,
        owner_id: &str,
        helper_lease_id: &str,
        transport: ClientTransport,
        client_name: impl Into<String>,
        exit_code: Option<i32>,
        signal: Option<String>,
        error_message: Option<String>,
    ) {
        let owner = owner_id.trim();
        let lease = helper_lease_id.trim();
        if owner.is_empty() || lease.is_empty() {
            return;
        }
        let now = Utc::now();
        if let Ok(mut g) = self.helper_status.lock() {
            Self::prune_expired_helpers_locked(&mut g, now);
            g.entries.insert(
                (owner.to_string(), lease.to_string()),
                ObservedHelperStatus {
                    owner_id: owner.to_string(),
                    helper_lease_id: lease.to_string(),
                    transport,
                    client_name: client_name.into(),
                    alive: false,
                    exit_code,
                    signal,
                    error_message,
                    observed_at: now.to_rfc3339(),
                },
            );
        }
    }

    /// Record an observed live helper heartbeat/handshake scoped strictly to
    /// `(owner_id, helper_lease_id)` (OT-24.21).
    pub fn record_helper_alive_for_owner(
        &self,
        owner_id: &str,
        helper_lease_id: &str,
        transport: ClientTransport,
        client_name: impl Into<String>,
    ) {
        let owner = owner_id.trim();
        let lease = helper_lease_id.trim();
        if owner.is_empty() || lease.is_empty() {
            return;
        }
        let now = Utc::now();
        if let Ok(mut g) = self.helper_status.lock() {
            Self::prune_expired_helpers_locked(&mut g, now);
            g.entries.insert(
                (owner.to_string(), lease.to_string()),
                ObservedHelperStatus {
                    owner_id: owner.to_string(),
                    helper_lease_id: lease.to_string(),
                    transport,
                    client_name: client_name.into(),
                    alive: true,
                    exit_code: None,
                    signal: None,
                    error_message: None,
                    observed_at: now.to_rfc3339(),
                },
            );
        }
    }

    /// Explicitly retire/drop a helper lease observation for `(owner_id, helper_lease_id)`.
    pub fn retire_helper_for_owner(&self, owner_id: &str, helper_lease_id: &str) -> bool {
        let owner = owner_id.trim();
        let lease = helper_lease_id.trim();
        self.helper_status
            .lock()
            .ok()
            .and_then(|mut g| g.entries.remove(&(owner.to_string(), lease.to_string())))
            .is_some()
    }

    /// Look up the non-expired helper observation for `owner_id` + optional
    /// `helper_lease_id` on `transport`:
    /// - When `helper_lease_id` is `Some(lease)`, returns ONLY the exact
    ///   `(owner_id, lease)` entry if present, matching `transport`, and unexpired.
    /// - When `helper_lease_id` is `None`, returns the entry ONLY when `owner_id`
    ///   has an unambiguous single non-expired observation on `transport` (never
    ///   guessing between multiple helper processes or crossing owners).
    pub fn latest_helper_status_for_owner(
        &self,
        owner_id: &str,
        helper_lease_id: Option<&str>,
        transport: ClientTransport,
    ) -> Option<ObservedHelperStatus> {
        self.latest_helper_status_for_owner_at(owner_id, helper_lease_id, transport, Utc::now())
    }

    pub fn latest_helper_status_for_owner_at(
        &self,
        owner_id: &str,
        helper_lease_id: Option<&str>,
        transport: ClientTransport,
        now: chrono::DateTime<Utc>,
    ) -> Option<ObservedHelperStatus> {
        let owner = owner_id.trim();
        if owner.is_empty() {
            return None;
        }
        let mut g = self.helper_status.lock().ok()?;
        Self::prune_expired_helpers_locked(&mut g, now);
        if let Some(lease) = helper_lease_id.map(str::trim) {
            return g
                .entries
                .get(&(owner.to_string(), lease.to_string()))
                .filter(|obs| obs.transport == transport)
                .cloned();
        }
        let mut matches = g
            .entries
            .values()
            .filter(|obs| obs.owner_id == owner && obs.transport == transport);
        let first = matches.next()?.clone();
        if matches.next().is_some() {
            // Multiple helper leases exist for this owner on this transport:
            // require an explicit `helper_lease_id` instead of guessing!
            return None;
        }
        Some(first)
    }

    /// Return all non-expired helper observations belonging strictly to `owner_id`.
    pub fn list_helper_statuses_for_owner(&self, owner_id: &str) -> Vec<ObservedHelperStatus> {
        let owner = owner_id.trim();
        if owner.is_empty() {
            return Vec::new();
        }
        let now = Utc::now();
        let Ok(mut g) = self.helper_status.lock() else {
            return Vec::new();
        };
        Self::prune_expired_helpers_locked(&mut g, now);
        g.entries
            .values()
            .filter(|obs| obs.owner_id == owner)
            .cloned()
            .collect()
    }

    pub fn summary(&self) -> Vec<TransportHealthBucket> {
        let Ok(g) = self.samples.lock() else {
            return summarize_tool_health_by_transport(&[]);
        };
        summarize_tool_health_by_transport(&g)
    }
}

// ===========================================================================
// OT-24.21 — Distinguish helper exit from lost daemon reachability
// ===========================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectivitySignal {
    pub transport: ClientTransport,
    pub tool_name: String,
    pub daemon_health_ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub helper_lease_id: Option<String>,
    #[serde(default)]
    pub helper_alive: Option<bool>,
    #[serde(default)]
    pub helper_exit_code: Option<i32>,
    #[serde(default)]
    pub helper_signal: Option<String>,
    #[serde(default)]
    pub error_message: Option<String>,
    #[serde(default)]
    pub policy_denied: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectivityCause {
    Healthy,
    HelperExited,
    HelperStateUnknown,
    DaemonUnreachable,
    PolicyRefused,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectivityDiagnosis {
    pub cause: ConnectivityCause,
    pub tool_name: String,
    pub executed: bool,
    pub title: String,
    pub explanation: String,
    pub next_steps: Vec<String>,
}

/// Deterministically separate a dead local/paired stdio helper process from
/// an unreachable Otto daemon, an unprobed/unknown helper state, or a policy refusal.
pub fn diagnose_client_connectivity(sig: &ConnectivitySignal) -> ConnectivityDiagnosis {
    if sig.policy_denied {
        return ConnectivityDiagnosis {
            cause: ConnectivityCause::PolicyRefused,
            tool_name: sig.tool_name.clone(),
            executed: false,
            title: format!("Policy refused '{}'", sig.tool_name),
            explanation: sig.error_message.clone().unwrap_or_else(|| {
                "Otto reachable; governance policy refused this tool call.".into()
            }),
            next_steps: vec![
                "No tool action was executed. Check MCP Policies / Approvals for this tool.".into(),
                "Do not restart the client bridge — both helper and daemon are healthy.".into(),
            ],
        };
    }

    let err_lower = sig
        .error_message
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase();
    let looks_like_pipe_exit = sig.helper_alive == Some(false)
        || sig.helper_exit_code.is_some()
        || sig.helper_signal.is_some()
        || err_lower.contains("broken pipe")
        || err_lower.contains("eof")
        || err_lower.contains("process exited")
        || err_lower.contains("closed stdin");

    if !sig.daemon_health_ok {
        return ConnectivityDiagnosis {
            cause: ConnectivityCause::DaemonUnreachable,
            tool_name: sig.tool_name.clone(),
            executed: false,
            title: "Lost daemon reachability".into(),
            explanation: format!(
                "Otto daemon health check failed while attempting '{}'. The client cannot reach ottod.",
                sig.tool_name
            ),
            next_steps: vec![
                "Check that Otto is awake and ottod is running on the host Mac.".into(),
                "For paired Macs, verify LAN/Tailscale reachability and Settings → Remote computers.".into(),
                "Once ottod responds healthy, retry the tool call.".into(),
            ],
        };
    }

    if sig.transport != ClientTransport::DirectHttp {
        if looks_like_pipe_exit {
            let exit_detail = match (sig.helper_exit_code, sig.helper_signal.as_deref()) {
                (Some(code), _) => format!("exit code {code}"),
                (_, Some(signal)) => format!("signal {signal}"),
                _ => "closed stdio pipe".into(),
            };
            return ConnectivityDiagnosis {
                cause: ConnectivityCause::HelperExited,
                tool_name: sig.tool_name.clone(),
                executed: false,
                title: format!("MCP helper process exited ({exit_detail})"),
                explanation: format!(
                    "Otto daemon is healthy and reachable, but the local stdio bridge helper exited ({exit_detail}) before '{}' could complete.",
                    sig.tool_name
                ),
                next_steps: vec![
                    "Reconnect ONLY the affected client session (other clients remain unaffected).".into(),
                    "In Claude Code run `/mcp` → Reconnect; in Codex CLI run `codex resume`.".into(),
                    "Check Activity before re-running mutating tools.".into(),
                ],
            };
        }

        if sig.helper_alive != Some(true) {
            return ConnectivityDiagnosis {
                cause: ConnectivityCause::HelperStateUnknown,
                tool_name: sig.tool_name.clone(),
                executed: false,
                title: "Daemon reachable; helper status unknown".into(),
                explanation: format!(
                    "Otto daemon responded healthy, but no live helper probe or exit signal was observed for the {} bridge while checking '{}'.",
                    sig.transport.as_str(),
                    sig.tool_name
                ),
                next_steps: vec![
                    "Run a client verification probe or harmless read from the affected client to confirm the stdio helper is alive.".into(),
                    "If the helper exited, reconnect ONLY that client (`/mcp` → Reconnect or `codex resume`) without restarting ottod.".into(),
                ],
            };
        }
    }

    ConnectivityDiagnosis {
        cause: ConnectivityCause::Healthy,
        tool_name: sig.tool_name.clone(),
        executed: true,
        title: "Daemon and client transport healthy".into(),
        explanation: format!(
            "Both Otto daemon and client transport responded cleanly for '{}'.",
            sig.tool_name
        ),
        next_steps: Vec::new(),
    }
}

// ===========================================================================
// OT-24.22 — Preview impact of rotating a paired computer certificate
// ===========================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedCertClientImpact {
    pub client_id: String,
    pub client_name: String,
    pub peer_label: String,
    pub transport: ClientTransport,
    pub impact: String, // "will_disconnect" | "grace_overlap" | "offline_will_fail_reconnect" | "unaffected_local"
    pub active_sessions: usize,
    #[serde(default)]
    pub peer_online: bool,
    pub action_required: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CertRotationImpactPreview {
    pub executed: bool,
    pub decision: String, // "preview" | "refused_unconfirmed" | "unknown_target" | "unknown_fingerprint"
    pub current_fingerprint: String,
    pub next_fingerprint: String,
    #[serde(default)]
    pub fingerprint_known: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_peer: Option<String>,
    pub grace_window_secs: u64,
    pub affected_paired_clients: usize,
    pub unaffected_local_clients: usize,
    pub will_disconnect_immediately: usize,
    #[serde(default)]
    pub offline_paired_clients: usize,
    pub clients: Vec<PairedCertClientImpact>,
    pub summary: String,
}

pub fn is_placeholder_fingerprint(fp: &str) -> bool {
    let trimmed = fp.trim();
    trimmed.is_empty()
        || matches!(
            trimmed.to_ascii_lowercase().as_str(),
            "unknown"
                | "sha256:active-host-cert"
                | "sha256:staged-rotation-cert"
                | "sha256:placeholder"
        )
}

/// Preview which paired remote computers and MCP clients will disconnect or
/// need fingerprint updates before rotating a paired computer TLS certificate.
/// Never performs rotation (`executed: false`); refuses unconfirmed immediate
/// cutover with zero grace window if paired clients are active.
pub fn preview_paired_cert_rotation(
    clients: &[ClientVerificationRecord],
    current_fingerprint: &str,
    next_fingerprint: &str,
    grace_window_secs: u64,
    confirmed: bool,
) -> CertRotationImpactPreview {
    preview_paired_cert_rotation_full(
        clients,
        &[],
        None,
        current_fingerprint,
        next_fingerprint,
        grace_window_secs,
        confirmed,
    )
}

/// Full paired certificate rotation impact preview (OT-24.22):
/// - Merges verified/persisted client records with stored external paired entries
///   (including offline paired peers that have not connected since boot).
/// - Resolves an optional `target_peer` and explicitly reports `"unknown_target"`
///   if the requested paired computer is not registered.
/// - Refuses placeholder/empty fingerprints (`"unknown_fingerprint"`) instead of
///   repeating fake strings as pin instructions.
#[allow(clippy::too_many_arguments)]
pub fn preview_paired_cert_rotation_full(
    clients: &[ClientVerificationRecord],
    external_clients: &[ExternalClientEntry],
    target_peer: Option<&str>,
    current_fingerprint: &str,
    next_fingerprint: &str,
    grace_window_secs: u64,
    confirmed: bool,
) -> CertRotationImpactPreview {
    let cur_known = !is_placeholder_fingerprint(current_fingerprint);
    let next_known = !is_placeholder_fingerprint(next_fingerprint);
    let fingerprint_known = cur_known && next_known;
    let display_cur = if cur_known {
        current_fingerprint.trim().to_string()
    } else {
        "unknown".to_string()
    };
    let display_next = if next_known {
        next_fingerprint.trim().to_string()
    } else {
        "unknown".to_string()
    };
    let target_filter = target_peer
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all"));

    let mut impacts = Vec::new();
    let mut seen_ids: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut affected = 0usize;
    let mut unaffected = 0usize;
    let mut immediate_disconnect = 0usize;
    let mut offline_paired = 0usize;

    let mut push_paired = |impacts: &mut Vec<PairedCertClientImpact>,
                           client_id: String,
                           client_name: String,
                           peer_label: String,
                           peer_online: bool| {
        if let Some(filter) = target_filter {
            if !peer_label.eq_ignore_ascii_case(filter)
                && !client_id.eq_ignore_ascii_case(filter)
                && !client_name.eq_ignore_ascii_case(filter)
            {
                return;
            }
        }
        affected += 1;
        let pin_target = if next_known {
            display_next.as_str()
        } else {
            "<new host SHA-256 fingerprint>"
        };
        let (impact, action) = if !peer_online {
            offline_paired += 1;
            immediate_disconnect += usize::from(grace_window_secs == 0);
            (
                "offline_will_fail_reconnect",
                format!(
                    "{peer_label} is currently offline; when it reconnects, it will fail TLS pin verification until updated to {pin_target}."
                ),
            )
        } else if grace_window_secs == 0 {
            immediate_disconnect += 1;
            (
                "will_disconnect",
                format!(
                    "Immediately disconnects {peer_label} until its pinned fingerprint is updated to {pin_target}."
                ),
            )
        } else {
            (
                "grace_overlap",
                format!(
                    "Stays connected for {}s grace window; update Settings → Remote computers on {peer_label} to {pin_target}.",
                    grace_window_secs
                ),
            )
        };
        impacts.push(PairedCertClientImpact {
            client_id,
            client_name,
            peer_label,
            transport: ClientTransport::PairedRemote,
            impact: impact.into(),
            active_sessions: usize::from(peer_online),
            peer_online,
            action_required: action,
        });
    };

    for c in clients {
        seen_ids.insert(c.client_id.clone());
        if c.transport == ClientTransport::PairedRemote {
            let peer_online = matches!(
                c.status,
                crate::client_verify::ClientVerificationStatus::Verified
                    | crate::client_verify::ClientVerificationStatus::Partial
            );
            push_paired(
                &mut impacts,
                c.client_id.clone(),
                c.client_name.clone(),
                c.peer_label
                    .clone()
                    .unwrap_or_else(|| c.client_name.clone()),
                peer_online,
            );
        } else if target_filter.is_none() {
            unaffected += 1;
            impacts.push(PairedCertClientImpact {
                client_id: c.client_id.clone(),
                client_name: c.client_name.clone(),
                peer_label: c.peer_label.clone().unwrap_or_else(|| "local".into()),
                transport: c.transport,
                impact: "unaffected_local".into(),
                active_sessions: 1,
                peer_online: true,
                action_required: "Local or non-paired client — no certificate update needed."
                    .into(),
            });
        }
    }

    for ext in external_clients {
        if seen_ids.contains(&ext.client_id) {
            continue;
        }
        if ext.transport == ClientTransport::PairedRemote {
            push_paired(
                &mut impacts,
                ext.client_id.clone(),
                ext.client_name.clone(),
                ext.config_path.clone(),
                false,
            );
        } else if target_filter.is_none() {
            unaffected += 1;
            impacts.push(PairedCertClientImpact {
                client_id: ext.client_id.clone(),
                client_name: ext.client_name.clone(),
                peer_label: "local".into(),
                transport: ext.transport,
                impact: "unaffected_local".into(),
                active_sessions: 0,
                peer_online: false,
                action_required: "Local external client — no certificate update needed.".into(),
            });
        }
    }

    if let Some(target) = target_filter {
        if affected == 0 {
            return CertRotationImpactPreview {
                executed: false,
                decision: "unknown_target".into(),
                current_fingerprint: display_cur,
                next_fingerprint: display_next,
                fingerprint_known,
                target_peer: Some(target.to_string()),
                grace_window_secs,
                affected_paired_clients: 0,
                unaffected_local_clients: unaffected,
                will_disconnect_immediately: 0,
                offline_paired_clients: 0,
                clients: impacts,
                summary: format!(
                    "Unknown paired computer target '{target}': no stored pairing or paired client matches."
                ),
            };
        }
    }

    if !fingerprint_known {
        return CertRotationImpactPreview {
            executed: false,
            decision: "unknown_fingerprint".into(),
            current_fingerprint: display_cur,
            next_fingerprint: display_next,
            fingerprint_known: false,
            target_peer: target_filter.map(str::to_string),
            grace_window_secs,
            affected_paired_clients: affected,
            unaffected_local_clients: unaffected,
            will_disconnect_immediately: immediate_disconnect,
            offline_paired_clients: offline_paired,
            clients: impacts,
            summary: format!(
                "Cannot confirm certificate rotation without real current and proposed SHA-256 fingerprints ({affected} paired client(s) would be affected, {offline_paired} offline)."
            ),
        };
    }

    let refused = !confirmed && immediate_disconnect > 0;
    let decision = if refused {
        "refused_unconfirmed"
    } else {
        "preview"
    };
    let summary = if refused {
        format!(
            "Refused unconfirmed certificate rotation: {immediate_disconnect} paired client(s) would disconnect immediately with 0s grace window ({offline_paired} offline)."
        )
    } else if affected == 0 {
        "No paired remote clients are currently registered or affected by this certificate rotation.".into()
    } else {
        format!(
            "{affected} paired client(s) affected ({immediate_disconnect} immediate disconnect, {offline_paired} offline, {} grace overlap); {unaffected} local client(s) unaffected.",
            affected.saturating_sub(immediate_disconnect).saturating_sub(offline_paired)
        )
    };

    CertRotationImpactPreview {
        executed: false,
        decision: decision.into(),
        current_fingerprint: display_cur,
        next_fingerprint: display_next,
        fingerprint_known: true,
        target_peer: target_filter.map(str::to_string),
        grace_window_secs,
        affected_paired_clients: affected,
        unaffected_local_clients: unaffected,
        will_disconnect_immediately: immediate_disconnect,
        offline_paired_clients: offline_paired,
        clients: impacts,
        summary,
    }
}

// ===========================================================================
// OT-24.23 — Inventory of externally configured clients needing manual updates
// ===========================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalClientEntry {
    pub client_id: String,
    pub client_name: String,
    pub config_path: String,
    pub transport: ClientTransport,
    pub configured_revision: u64,
    pub current_revision: u64,
    pub needs_manual_update: bool,
    pub pending_updates: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_confirmed_at: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ExternalClientInventory {
    pub current_revision: u64,
    #[serde(default)]
    pub clients: BTreeMap<String, ExternalClientEntry>,
}

const EXTERNAL_INVENTORY_KEY: &str = "mcp_external_client_inventory";

impl ExternalClientInventory {
    pub fn upsert_client(
        &mut self,
        client_id: impl Into<String>,
        client_name: impl Into<String>,
        config_path: impl Into<String>,
        transport: ClientTransport,
        configured_revision: u64,
        pending_updates: Vec<String>,
    ) -> ExternalClientEntry {
        let id = client_id.into();
        let prev_current = self.current_revision;
        let current = self.current_revision.max(configured_revision).max(1);
        self.current_revision = current;
        // Reconcile every existing client whenever the inventory's current
        // revision advances so older entries immediately show needing update (OT-24.23).
        if current > prev_current {
            let note = format!("Control-plane config revision advanced to v{current}");
            for existing in self.clients.values_mut() {
                existing.current_revision = current;
                if existing.configured_revision < current {
                    existing.needs_manual_update = true;
                    existing.last_confirmed_at = None;
                    if !existing.pending_updates.contains(&note) {
                        existing.pending_updates.push(note.clone());
                    }
                }
            }
        }
        let needs = configured_revision < current || !pending_updates.is_empty();
        let entry = ExternalClientEntry {
            client_id: id.clone(),
            client_name: client_name.into(),
            config_path: config_path.into(),
            transport,
            configured_revision,
            current_revision: current,
            needs_manual_update: needs,
            pending_updates,
            last_confirmed_at: (!needs).then(|| Utc::now().to_rfc3339()),
        };
        self.clients.insert(id, entry.clone());
        entry
    }

    pub fn mark_all_needing_update(&mut self, change_summary: impl Into<String>) {
        let change = change_summary.into();
        self.current_revision = self.current_revision.max(1) + 1;
        let current = self.current_revision;
        for entry in self.clients.values_mut() {
            entry.current_revision = current;
            entry.needs_manual_update = true;
            if !entry.pending_updates.contains(&change) {
                entry.pending_updates.push(change.clone());
            }
        }
    }

    pub fn acknowledge_updated(&mut self, client_id: &str) -> Option<ExternalClientEntry> {
        let current = self.current_revision.max(1);
        let entry = self.clients.get_mut(client_id)?;
        entry.configured_revision = current;
        entry.current_revision = current;
        entry.needs_manual_update = false;
        entry.pending_updates.clear();
        entry.last_confirmed_at = Some(Utc::now().to_rfc3339());
        Some(entry.clone())
    }

    pub fn list(&self) -> Vec<ExternalClientEntry> {
        let mut items: Vec<ExternalClientEntry> = self.clients.values().cloned().collect();
        items.sort_by(|a, b| {
            b.needs_manual_update
                .cmp(&a.needs_manual_update)
                .then_with(|| a.client_name.cmp(&b.client_name))
        });
        items
    }
}

pub async fn load_external_inventory(settings: &SettingsRepo) -> Result<ExternalClientInventory> {
    let raw = settings.get(EXTERNAL_INVENTORY_KEY).await?;
    Ok(raw
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default())
}

pub async fn save_external_inventory(
    settings: &SettingsRepo,
    inv: &ExternalClientInventory,
) -> Result<()> {
    let val = serde_json::to_value(inv).unwrap_or_else(|_| serde_json::json!({}));
    settings.put(EXTERNAL_INVENTORY_KEY, &val).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client_verify::ClientVerificationStatus;

    #[test]
    fn ot_24_12_classifies_immediate_vs_new_session_settings() {
        assert_eq!(
            setting_reload_scope("policy_rule").scope,
            SettingReloadScope::Immediate
        );
        assert_eq!(
            setting_reload_scope("code_mode_default").scope,
            SettingReloadScope::NewClientSession
        );
        assert_eq!(
            setting_reload_scope("paired_tls_certificate").scope,
            SettingReloadScope::DaemonRestart
        );
    }

    #[test]
    fn ot_24_14_lists_sessions_on_previous_config_revision() {
        let tracker = ConfigRevisionTracker::new();
        tracker.register_session(
            "sess-old",
            "claude-code",
            ClientTransport::LocalStdio,
            Some("ws-1".into()),
            Some(1),
        );
        let rev2 = tracker.record_config_change("code_mode_default", "Switched to Code Mode");
        tracker.register_session(
            "sess-new",
            "cursor",
            ClientTransport::DirectHttp,
            Some("ws-1".into()),
            Some(rev2),
        );
        let report = tracker.stale_sessions_report();
        assert_eq!(report.current_revision, 2);
        assert_eq!(report.active_sessions_total, 2);
        assert_eq!(report.stale_count, 1);
        assert_eq!(report.stale_sessions[0].session.session_id, "sess-old");
        assert!(report.stale_sessions[0].requires_restart);
    }

    #[test]
    fn ot_24_20_aggregates_tool_health_by_client_transport() {
        let samples = vec![
            TransportToolSample {
                transport: ClientTransport::LocalStdio,
                client_name: "claude-code".into(),
                tool: "get_pr".into(),
                decision: "allowed".into(),
                ok: true,
                executed: true,
                latency_ms: 25,
                error: None,
                recorded_at: "2026-12-20T18:00:00Z".into(),
            },
            TransportToolSample {
                transport: ClientTransport::LocalStdio,
                client_name: "claude-code".into(),
                tool: "delete_repo".into(),
                decision: "denied".into(),
                ok: false,
                executed: false,
                latency_ms: 1,
                error: None,
                recorded_at: "2026-12-20T18:00:01Z".into(),
            },
            TransportToolSample {
                transport: ClientTransport::PairedRemote,
                client_name: "cursor".into(),
                tool: "get_pr".into(),
                decision: "error".into(),
                ok: false,
                executed: true,
                latency_ms: 800,
                error: Some("TLS handshake timeout".into()),
                recorded_at: "2026-12-20T18:00:02Z".into(),
            },
        ];
        let buckets = summarize_tool_health_by_transport(&samples);
        let local = buckets
            .iter()
            .find(|b| b.transport == ClientTransport::LocalStdio)
            .unwrap();
        assert_eq!(local.health_status, "healthy");
        assert_eq!(local.refused_calls, 1);
        assert_eq!(local.executed_calls, 1);

        let paired = buckets
            .iter()
            .find(|b| b.transport == ClientTransport::PairedRemote)
            .unwrap();
        assert_eq!(paired.health_status, "failing");
        assert_eq!(paired.failed_calls, 1);
    }

    #[test]
    fn ot_24_14_retires_disconnected_sessions_and_distinguishes_reconnect() {
        let tracker = ConfigRevisionTracker::with_lease_ttl_secs(60);
        tracker.register_new_connection(
            "sess-helper-1",
            "claude-code",
            ClientTransport::LocalStdio,
            Some("ws-1".into()),
            Some("conn-1".into()),
        );
        tracker.record_config_change("code_mode_default", "Enabled Code Mode");

        // Continuing traffic on the same connection keeps old revision (still stale).
        tracker.register_session_with_connection(
            "sess-helper-1",
            "claude-code",
            ClientTransport::LocalStdio,
            Some("ws-1".into()),
            None,
            Some("conn-1".into()),
            false,
        );
        let stale = tracker.stale_sessions_report();
        assert_eq!(stale.stale_count, 1);
        assert_eq!(stale.stale_sessions[0].session.session_id, "sess-helper-1");

        // Case A: Reconnect reusing the same session ID with a new connection clears staleness.
        tracker.register_new_connection(
            "sess-helper-1",
            "claude-code",
            ClientTransport::LocalStdio,
            Some("ws-1".into()),
            Some("conn-2".into()),
        );
        let after_reuse = tracker.stale_sessions_report();
        assert_eq!(after_reuse.stale_count, 0);
        assert_eq!(after_reuse.active_sessions_total, 1);

        // Case B: Change config again, helper disconnects without explicit retire,
        // new helper connects with a new ID -> old dead entry expires on lease TTL!
        tracker.record_config_change("code_mode_default", "Switched back to Classic");
        let stale_again = tracker.stale_sessions_report();
        assert_eq!(stale_again.stale_count, 1);

        tracker.register_new_connection(
            "sess-helper-2",
            "claude-code",
            ClientTransport::LocalStdio,
            Some("ws-1".into()),
            Some("conn-3".into()),
        );
        // Explicit retire removes dead session immediately.
        assert!(tracker.retire_session("sess-helper-1"));
        let after_retire = tracker.stale_sessions_report();
        assert_eq!(after_retire.stale_count, 0);
        assert_eq!(after_retire.active_sessions_total, 1);

        // Lease expiry also prunes unretired dead sessions automatically.
        tracker.record_config_change("server_run_mode", "Changed run mode");
        let future = Utc::now() + chrono::Duration::seconds(120);
        let after_expiry = tracker.stale_sessions_report_at(future);
        assert_eq!(after_expiry.stale_count, 0);
        assert_eq!(after_expiry.active_sessions_total, 0);
    }

    #[test]
    fn ot_24_21_distinguishes_helper_exit_from_daemon_unreachable_and_policy_refusal() {
        let helper_dead = diagnose_client_connectivity(&ConnectivitySignal {
            transport: ClientTransport::LocalStdio,
            tool_name: "get_pr".into(),
            daemon_health_ok: true,
            helper_lease_id: None,
            helper_alive: Some(false),
            helper_exit_code: Some(137),
            helper_signal: Some("SIGKILL".into()),
            error_message: Some("broken pipe".into()),
            policy_denied: false,
        });
        assert_eq!(helper_dead.cause, ConnectivityCause::HelperExited);
        assert!(!helper_dead.executed);

        // No helper signal at all while daemon is healthy MUST report unknown, NEVER healthy!
        let unknown_helper = diagnose_client_connectivity(&ConnectivitySignal {
            transport: ClientTransport::LocalStdio,
            tool_name: "get_pr".into(),
            daemon_health_ok: true,
            helper_lease_id: None,
            helper_alive: None,
            helper_exit_code: None,
            helper_signal: None,
            error_message: None,
            policy_denied: false,
        });
        assert_eq!(unknown_helper.cause, ConnectivityCause::HelperStateUnknown);
        assert!(!unknown_helper.executed);

        // Observed live helper + healthy daemon -> Healthy.
        let live_helper = diagnose_client_connectivity(&ConnectivitySignal {
            transport: ClientTransport::LocalStdio,
            tool_name: "get_pr".into(),
            daemon_health_ok: true,
            helper_lease_id: None,
            helper_alive: Some(true),
            helper_exit_code: None,
            helper_signal: None,
            error_message: None,
            policy_denied: false,
        });
        assert_eq!(live_helper.cause, ConnectivityCause::Healthy);
        assert!(live_helper.executed);

        let daemon_down = diagnose_client_connectivity(&ConnectivitySignal {
            transport: ClientTransport::LocalStdio,
            tool_name: "get_pr".into(),
            daemon_health_ok: false,
            helper_lease_id: None,
            helper_alive: None,
            helper_exit_code: None,
            helper_signal: None,
            error_message: Some("connection refused".into()),
            policy_denied: false,
        });
        assert_eq!(daemon_down.cause, ConnectivityCause::DaemonUnreachable);
        assert!(!daemon_down.executed);

        let refused = diagnose_client_connectivity(&ConnectivitySignal {
            transport: ClientTransport::LocalStdio,
            tool_name: "delete_repo".into(),
            daemon_health_ok: true,
            helper_lease_id: None,
            helper_alive: Some(true),
            helper_exit_code: None,
            helper_signal: None,
            error_message: Some("denied by policy".into()),
            policy_denied: true,
        });
        assert_eq!(refused.cause, ConnectivityCause::PolicyRefused);
        assert_eq!(refused.tool_name, "delete_repo");
        assert!(!refused.executed);
    }

    /// OT-24.21 (post-R2 isolation + TTL): Helper observations MUST be strictly
    /// scoped by `(owner_id, helper_lease_id)` with TTL expiration so two owners
    /// or two helper processes on the same transport never cross-contaminate.
    #[test]
    fn ot_24_21_helper_observations_isolated_by_owner_and_lease_with_ttl_expiry() {
        let tracker = TransportHealthTracker::new();
        tracker.set_helper_ttl_secs(60);

        // Owner A has two local_stdio helpers: lease-a1 exited (137), lease-a2 alive.
        tracker.record_helper_exit_for_owner(
            "alice",
            "lease-a1",
            ClientTransport::LocalStdio,
            "claude-a1",
            Some(137),
            Some("SIGKILL".into()),
            Some("helper a1 killed".into()),
        );
        tracker.record_helper_alive_for_owner(
            "alice",
            "lease-a2",
            ClientTransport::LocalStdio,
            "codex-a2",
        );

        // Owner B has one local_stdio helper: lease-b1 exited (143).
        tracker.record_helper_exit_for_owner(
            "bob",
            "lease-b1",
            ClientTransport::LocalStdio,
            "claude-b1",
            Some(143),
            Some("SIGTERM".into()),
            Some("helper b1 stopped".into()),
        );

        // Owner A selecting lease-a1 sees ONLY a1; selecting lease-a2 sees ONLY a2.
        let a1 = tracker
            .latest_helper_status_for_owner("alice", Some("lease-a1"), ClientTransport::LocalStdio)
            .expect("alice lease-a1");
        assert!(!a1.alive);
        assert_eq!(a1.exit_code, Some(137));
        assert_eq!(a1.client_name, "claude-a1");

        let a2 = tracker
            .latest_helper_status_for_owner("alice", Some("lease-a2"), ClientTransport::LocalStdio)
            .expect("alice lease-a2");
        assert!(a2.alive);
        assert_eq!(a2.client_name, "codex-a2");

        // Owner A omitting lease while 2 leases exist MUST NOT guess -> None!
        assert!(tracker
            .latest_helper_status_for_owner("alice", None, ClientTransport::LocalStdio)
            .is_none());

        // Cross-owner lookup MUST fail (alice cannot read bob's lease-b1).
        assert!(tracker
            .latest_helper_status_for_owner("alice", Some("lease-b1"), ClientTransport::LocalStdio)
            .is_none());

        // Bob has a single unambiguous lease -> sees ONLY bob's lease-b1.
        let b1 = tracker
            .latest_helper_status_for_owner("bob", None, ClientTransport::LocalStdio)
            .expect("bob unambiguous lease-b1");
        assert_eq!(b1.client_name, "claude-b1");
        assert_eq!(b1.exit_code, Some(143));

        // A supplied blank lease is invalid, not an instruction to auto-select.
        assert!(tracker
            .latest_helper_status_for_owner("bob", Some(" "), ClientTransport::LocalStdio)
            .is_none());
        assert!(tracker
            .latest_helper_status_for_owner("bob", Some("lease-b1"), ClientTransport::PairedRemote)
            .is_none());

        // Past TTL expiration -> observation is expired and NOT returned.
        let future = Utc::now() + chrono::Duration::seconds(120);
        assert!(tracker
            .latest_helper_status_for_owner_at(
                "bob",
                Some("lease-b1"),
                ClientTransport::LocalStdio,
                future
            )
            .is_none());
        assert!(tracker
            .latest_helper_status_for_owner_at(
                "alice",
                Some("lease-a1"),
                ClientTransport::LocalStdio,
                future
            )
            .is_none());
    }

    #[test]
    fn ot_24_22_previews_paired_certificate_rotation_impact() {
        let clients = vec![
            ClientVerificationRecord {
                client_id: "paired:1".into(),
                client_name: "cursor".into(),
                client_version: None,
                transport: ClientTransport::PairedRemote,
                peer_label: Some("studio-mac.local".into()),
                status: ClientVerificationStatus::Verified,
                protocol_version: None,
                daemon_version_seen: None,
                daemon_version_matches: true,
                handshake_verified: true,
                catalog_verified: true,
                catalog_tool_count: Some(12),
                read_verified: true,
                read_tool_name: None,
                last_probe_latency_ms: Some(10),
                handshake_at: None,
                catalog_verified_at: None,
                read_verified_at: None,
                last_error: None,
                repair: None,
            },
            ClientVerificationRecord {
                client_id: "local:1".into(),
                client_name: "claude-code".into(),
                client_version: None,
                transport: ClientTransport::LocalStdio,
                peer_label: None,
                status: ClientVerificationStatus::Verified,
                protocol_version: None,
                daemon_version_seen: None,
                daemon_version_matches: true,
                handshake_verified: true,
                catalog_verified: true,
                catalog_tool_count: Some(12),
                read_verified: true,
                read_tool_name: None,
                last_probe_latency_ms: Some(4),
                handshake_at: None,
                catalog_verified_at: None,
                read_verified_at: None,
                last_error: None,
                repair: None,
            },
        ];
        let refused = preview_paired_cert_rotation(&clients, "sha256:old", "sha256:new", 0, false);
        assert_eq!(refused.decision, "refused_unconfirmed");
        assert!(!refused.executed);
        assert_eq!(refused.will_disconnect_immediately, 1);
        assert_eq!(refused.unaffected_local_clients, 1);

        let grace = preview_paired_cert_rotation(&clients, "sha256:old", "sha256:new", 300, true);
        assert_eq!(grace.decision, "preview");
        assert_eq!(grace.will_disconnect_immediately, 0);
        assert_eq!(grace.affected_paired_clients, 1);
    }

    #[test]
    fn ot_24_23_tracks_external_client_manual_update_inventory() {
        let mut inv = ExternalClientInventory::default();
        inv.upsert_client(
            "claude-desktop",
            "Claude Desktop",
            "~/Library/Application Support/Claude/claude_desktop_config.json",
            ClientTransport::LocalStdio,
            1,
            vec![],
        );
        inv.mark_all_needing_update("Rotate MCP bearer token");
        let list = inv.list();
        assert_eq!(list.len(), 1);
        assert!(list[0].needs_manual_update);
        assert_eq!(list[0].pending_updates, vec!["Rotate MCP bearer token"]);

        let acked = inv.acknowledge_updated("claude-desktop").unwrap();
        assert!(!acked.needs_manual_update);
        assert!(acked.pending_updates.is_empty());
    }

    #[test]
    fn ot_24_23_reconciles_existing_clients_when_revision_advances_and_acks_independently() {
        let mut inv = ExternalClientInventory::default();
        inv.upsert_client(
            "client-a",
            "Claude Desktop",
            "~/claude_desktop_config.json",
            ClientTransport::LocalStdio,
            1,
            vec![],
        );
        inv.upsert_client(
            "client-c",
            "Cursor",
            "~/.cursor/mcp.json",
            ClientTransport::DirectHttp,
            1,
            vec![],
        );
        // Registering client B at rev 2 advances inventory revision to 2 and
        // reconciles A and C as needing manual update immediately.
        inv.upsert_client(
            "client-b",
            "Codex CLI",
            "~/.codex/config.toml",
            ClientTransport::LocalStdio,
            2,
            vec![],
        );
        let list = inv.list();
        let a = list.iter().find(|c| c.client_id == "client-a").unwrap();
        let b = list.iter().find(|c| c.client_id == "client-b").unwrap();
        let c = list.iter().find(|c| c.client_id == "client-c").unwrap();
        assert!(a.needs_manual_update);
        assert_eq!(a.current_revision, 2);
        assert!(!b.needs_manual_update);
        assert!(c.needs_manual_update);

        // Acknowledge client A independently; C must remain needing update.
        let ack_a = inv.acknowledge_updated("client-a").unwrap();
        assert!(!ack_a.needs_manual_update);
        assert_eq!(ack_a.configured_revision, 2);
        let after = inv.list();
        assert!(
            after
                .iter()
                .find(|x| x.client_id == "client-c")
                .unwrap()
                .needs_manual_update
        );
    }

    #[test]
    fn ot_24_22_includes_offline_stored_pairings_and_rejects_placeholder_fingerprints() {
        let ext = vec![ExternalClientEntry {
            client_id: "paired:offline-mac".into(),
            client_name: "studio-offline".into(),
            config_path: "studio-offline.local".into(),
            transport: ClientTransport::PairedRemote,
            configured_revision: 1,
            current_revision: 1,
            needs_manual_update: false,
            pending_updates: vec![],
            last_confirmed_at: None,
        }];
        let preview = preview_paired_cert_rotation_full(
            &[],
            &ext,
            Some("studio-offline.local"),
            "sha256:1111aaaa",
            "sha256:2222bbbb",
            300,
            false,
        );
        assert_eq!(preview.decision, "preview");
        assert_eq!(preview.affected_paired_clients, 1);
        assert_eq!(preview.offline_paired_clients, 1);
        assert_eq!(preview.clients[0].impact, "offline_will_fail_reconnect");
        assert!(!preview.clients[0].peer_online);

        let placeholder = preview_paired_cert_rotation_full(
            &[],
            &ext,
            None,
            "sha256:active-host-cert",
            "sha256:staged-rotation-cert",
            300,
            false,
        );
        assert_eq!(placeholder.decision, "unknown_fingerprint");
        assert!(!placeholder.fingerprint_known);

        let unknown = preview_paired_cert_rotation_full(
            &[],
            &ext,
            Some("nonexistent.local"),
            "sha256:1111aaaa",
            "sha256:2222bbbb",
            300,
            false,
        );
        assert_eq!(unknown.decision, "unknown_target");
    }
}
