//! Independent per-client post-upgrade verification for connected MCP clients
//! (OT-24.01).
//!
//! After a daemon upgrade or restart, a single healthy catalog read inside Otto
//! does NOT prove that every connected MCP client (local stdio bridges, paired
//! remote Macs, direct HTTP clients) re-established its handshake, can read the
//! catalog, and can execute a harmless read against the upgraded daemon.
//!
//! This module tracks each connected client independently against the daemon's
//! active `(daemon_version, daemon_boot_id)`:
//! - A client that was verified before an upgrade flips to `Stale` as soon as
//!   the daemon version or boot generation advances.
//! - Each client must independently prove:
//!   1. **Handshake** on the current daemon version + boot generation,
//!   2. **Catalog access** (`tools/list` succeeding on the current generation),
//!   3. **Harmless read** (`ping` or a read-only tool call succeeding on the
//!      current generation).
//! - Any client that is not `Verified` gets an exact, transport-specific
//!   [`ClientRepair`] naming the concrete remediation for THAT client without
//!   implying other clients are affected.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use otto_core::Result;
use otto_state::SettingsRepo;
use serde::{Deserialize, Serialize};

/// How an MCP client connects to Otto.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientTransport {
    /// Local stdio bridge (`ottod mcp-server` on this Mac).
    LocalStdio,
    /// Direct Streamable HTTP / HTTPS (`POST /api/v1/mcp/http`).
    DirectHttp,
    /// Paired remote Mac bridge (`Settings → Remote computers`).
    PairedRemote,
}

impl ClientTransport {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::LocalStdio => "local_stdio",
            Self::DirectHttp => "direct_http",
            Self::PairedRemote => "paired_remote",
        }
    }

    pub fn parse_loose(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "local" | "local_stdio" | "stdio" | "bridge" => Self::LocalStdio,
            "paired" | "paired_remote" | "remote" | "paired_mac" => Self::PairedRemote,
            _ => Self::DirectHttp,
        }
    }
}

/// Independent post-upgrade verification state of one MCP client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientVerificationStatus {
    /// Handshake + catalog access + harmless read all proved on the current
    /// daemon version and boot generation.
    Verified,
    /// Connected to the current daemon generation, but still missing catalog
    /// access or a harmless read proof.
    Partial,
    /// Last verified/connected against an older daemon version or prior boot
    /// generation — must reconnect and re-verify.
    Stale,
    /// Active probe or recent request failed with a concrete error.
    Failed,
    /// Known/registered client with no observed handshake yet.
    Unverified,
}

/// Exact, actionable repair steps for a client that is not yet `Verified`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientRepair {
    /// Stable machine-readable repair code (e.g. `reconnect_claude_bridge`).
    pub code: String,
    /// Short summary naming the exact action needed for this client.
    pub title: String,
    /// Ordered, concrete steps tailored to this client's transport and failure.
    pub steps: Vec<String>,
    /// Optional CLI command the operator can copy directly.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

/// Registration / observation identity for a connected MCP client.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientIdentity {
    pub client_id: String,
    pub client_name: String,
    #[serde(default)]
    pub client_version: Option<String>,
    pub transport: ClientTransport,
    #[serde(default)]
    pub peer_label: Option<String>,
}

/// Result of an active per-client verification probe.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientProbeOutcome {
    pub handshake_ok: bool,
    pub protocol_version: Option<String>,
    pub catalog_ok: bool,
    pub catalog_tool_count: Option<usize>,
    pub read_ok: bool,
    pub read_tool_name: Option<String>,
    pub latency_ms: Option<u64>,
    pub error: Option<String>,
}

impl ClientProbeOutcome {
    /// A completely successful probe: handshake + catalog + harmless read.
    pub fn verified(
        protocol_version: impl Into<String>,
        catalog_tool_count: usize,
        read_tool_name: impl Into<String>,
        latency_ms: u64,
    ) -> Self {
        Self {
            handshake_ok: true,
            protocol_version: Some(protocol_version.into()),
            catalog_ok: true,
            catalog_tool_count: Some(catalog_tool_count),
            read_ok: true,
            read_tool_name: Some(read_tool_name.into()),
            latency_ms: Some(latency_ms),
            error: None,
        }
    }

    /// A failed probe naming the concrete transport or protocol failure.
    pub fn failed(error: impl Into<String>) -> Self {
        Self {
            handshake_ok: false,
            protocol_version: None,
            catalog_ok: false,
            catalog_tool_count: None,
            read_ok: false,
            read_tool_name: None,
            latency_ms: None,
            error: Some(error.into()),
        }
    }
}

/// Wire snapshot for one connected MCP client.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientVerificationRecord {
    pub client_id: String,
    pub client_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_version: Option<String>,
    pub transport: ClientTransport,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peer_label: Option<String>,
    pub status: ClientVerificationStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub daemon_version_seen: Option<String>,
    pub daemon_version_matches: bool,
    pub handshake_verified: bool,
    pub catalog_verified: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub catalog_tool_count: Option<usize>,
    pub read_verified: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read_tool_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_probe_latency_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handshake_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub catalog_verified_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read_verified_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repair: Option<ClientRepair>,
}

/// Persisted inventory of known MCP clients stored in SQLite `settings` so a
/// daemon restart or upgrade restores every previously connected local stdio,
/// direct HTTP, and paired remote client and immediately marks them `Stale`
/// until each independently re-verifies against the new boot generation (OT-24.01).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PersistedClientInventory {
    #[serde(default)]
    pub last_daemon_version: Option<String>,
    #[serde(default)]
    pub last_daemon_boot_id: Option<String>,
    #[serde(default)]
    clients: BTreeMap<String, ClientEntry>,
}

const CLIENT_INVENTORY_KEY: &str = "mcp_client_verification_inventory";

pub async fn load_client_inventory(settings: &SettingsRepo) -> Result<PersistedClientInventory> {
    let raw = settings.get(CLIENT_INVENTORY_KEY).await?;
    Ok(raw
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default())
}

pub async fn save_client_inventory(
    settings: &SettingsRepo,
    inv: &PersistedClientInventory,
) -> Result<()> {
    let val = serde_json::to_value(inv).unwrap_or_else(|_| serde_json::json!({}));
    settings.put(CLIENT_INVENTORY_KEY, &val).await
}

/// Summary of every tracked MCP client against the current daemon build.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientUpgradeSummary {
    pub daemon_version: String,
    pub daemon_boot_id: String,
    pub upgraded_at: String,
    pub total: usize,
    pub verified: usize,
    pub partial: usize,
    pub stale: usize,
    pub failed: usize,
    pub unverified: usize,
    pub all_verified: bool,
    pub clients: Vec<ClientVerificationRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ClientEntry {
    identity: ClientIdentity,
    protocol_version: Option<String>,
    daemon_version_seen: Option<String>,
    daemon_boot_id_seen: Option<String>,
    handshake_at: Option<DateTime<Utc>>,
    catalog_boot_id: Option<String>,
    catalog_verified_at: Option<DateTime<Utc>>,
    catalog_tool_count: Option<usize>,
    read_boot_id: Option<String>,
    read_verified_at: Option<DateTime<Utc>>,
    read_tool_name: Option<String>,
    last_probe_latency_ms: Option<u64>,
    last_error: Option<String>,
}

impl ClientEntry {
    fn new(identity: ClientIdentity) -> Self {
        Self {
            identity,
            protocol_version: None,
            daemon_version_seen: None,
            daemon_boot_id_seen: None,
            handshake_at: None,
            catalog_boot_id: None,
            catalog_verified_at: None,
            catalog_tool_count: None,
            read_boot_id: None,
            read_verified_at: None,
            read_tool_name: None,
            last_probe_latency_ms: None,
            last_error: None,
        }
    }

    fn evaluate(&self, current_version: &str, current_boot_id: &str) -> ClientVerificationRecord {
        let version_matches = self.daemon_version_seen.as_deref() == Some(current_version)
            && self.daemon_boot_id_seen.as_deref() == Some(current_boot_id);
        let handshake_ok = version_matches && self.handshake_at.is_some();
        let catalog_ok = handshake_ok
            && self.catalog_boot_id.as_deref() == Some(current_boot_id)
            && self.catalog_verified_at.is_some();
        let read_ok = handshake_ok
            && self.read_boot_id.as_deref() == Some(current_boot_id)
            && self.read_verified_at.is_some();

        let status = if self.last_error.is_some() {
            ClientVerificationStatus::Failed
        } else if handshake_ok && catalog_ok && read_ok {
            ClientVerificationStatus::Verified
        } else if handshake_ok {
            ClientVerificationStatus::Partial
        } else if self.daemon_boot_id_seen.is_some() || self.daemon_version_seen.is_some() {
            ClientVerificationStatus::Stale
        } else {
            ClientVerificationStatus::Unverified
        };

        let repair = if status == ClientVerificationStatus::Verified {
            None
        } else {
            Some(build_repair(
                &self.identity,
                status,
                catalog_ok,
                read_ok,
                self.daemon_version_seen.as_deref(),
                current_version,
                self.last_error.as_deref(),
            ))
        };

        ClientVerificationRecord {
            client_id: self.identity.client_id.clone(),
            client_name: self.identity.client_name.clone(),
            client_version: self.identity.client_version.clone(),
            transport: self.identity.transport,
            peer_label: self.identity.peer_label.clone(),
            status,
            protocol_version: self.protocol_version.clone(),
            daemon_version_seen: self.daemon_version_seen.clone(),
            daemon_version_matches: version_matches,
            handshake_verified: handshake_ok,
            catalog_verified: catalog_ok,
            catalog_tool_count: if catalog_ok {
                self.catalog_tool_count
            } else {
                None
            },
            read_verified: read_ok,
            read_tool_name: if read_ok {
                self.read_tool_name.clone()
            } else {
                None
            },
            last_probe_latency_ms: self.last_probe_latency_ms,
            handshake_at: self.handshake_at.map(|t| t.to_rfc3339()),
            catalog_verified_at: if catalog_ok {
                self.catalog_verified_at.map(|t| t.to_rfc3339())
            } else {
                None
            },
            read_verified_at: if read_ok {
                self.read_verified_at.map(|t| t.to_rfc3339())
            } else {
                None
            },
            last_error: self.last_error.clone(),
            repair,
        }
    }
}

/// Produce an exact, transport- and symptom-specific repair plan for one
/// non-verified client.
pub fn build_repair(
    id: &ClientIdentity,
    status: ClientVerificationStatus,
    catalog_ok: bool,
    read_ok: bool,
    seen_version: Option<&str>,
    current_version: &str,
    last_error: Option<&str>,
) -> ClientRepair {
    let lower_name = id.client_name.to_ascii_lowercase();
    let lower_err = last_error.unwrap_or("").to_ascii_lowercase();
    let peer = id.peer_label.as_deref().unwrap_or("the paired Mac");

    if lower_err.contains("401")
        || lower_err.contains("unauthorized")
        || lower_err.contains("token")
    {
        return ClientRepair {
            code: "rotate_or_update_token".into(),
            title: format!("Refresh access token for {}", id.client_name),
            steps: vec![
                format!(
                    "Open Otto → MCP → Otto server and verify or rotate the token used by {}.",
                    id.client_name
                ),
                format!(
                    "Update the Authorization / OTTO_API_TOKEN configuration on {} and re-run Verify.",
                    match id.transport {
                        ClientTransport::PairedRemote => peer,
                        _ => "this client",
                    }
                ),
            ],
            command: None,
        };
    }

    if lower_err.contains("tls")
        || lower_err.contains("certificate")
        || lower_err.contains("fingerprint")
    {
        return ClientRepair {
            code: "update_paired_certificate".into(),
            title: format!("Re-verify TLS certificate on {peer}"),
            steps: vec![
                "Copy the active HTTPS address and SHA-256 fingerprint from Settings → Daemon on the Otto host.".into(),
                format!("On {peer}, open Settings → Remote computers, update the host fingerprint, and reconnect {}.", id.client_name),
                "Run Verify again to confirm catalog access and a harmless read.".into(),
            ],
            command: None,
        };
    }

    if status == ClientVerificationStatus::Partial {
        let missing = match (catalog_ok, read_ok) {
            (false, false) => "catalog access (tools/list) and a harmless read",
            (false, true) => "catalog access (tools/list)",
            (true, false) => "a harmless read (ping or read-only tool)",
            (true, true) => "verification",
        };
        return ClientRepair {
            code: "complete_client_probe".into(),
            title: format!("Complete {missing} check for {}", id.client_name),
            steps: vec![
                format!(
                    "{} completed its handshake with Otto v{current_version}, but has not yet proved {missing}.",
                    id.client_name
                ),
                "Refresh the client's MCP tool list and run a harmless read (such as ping or otto.list_workspaces), or click Verify.".into(),
            ],
            command: None,
        };
    }

    match id.transport {
        ClientTransport::LocalStdio => {
            let version_note = seen_version
                .map(|v| {
                    format!(" (last connected to Otto v{v}; daemon is now v{current_version})")
                })
                .unwrap_or_default();
            if lower_name.contains("codex") {
                ClientRepair {
                    code: "restart_codex_bridge".into(),
                    title: format!("Restart Codex CLI local bridge for {}", id.client_name),
                    steps: vec![
                        format!(
                            "This local stdio bridge is stale{version_note}. Other clients can stay open."
                        ),
                        "Finish any active turn in Codex CLI and exit that CLI process.".into(),
                        "Re-enter the project with `codex resume`, then confirm Otto's tools appear and run Verify.".into(),
                    ],
                    command: Some("codex resume".into()),
                }
            } else if lower_name.contains("claude") {
                ClientRepair {
                    code: "reconnect_claude_bridge".into(),
                    title: format!("Reconnect Claude Code MCP bridge for {}", id.client_name),
                    steps: vec![
                        format!(
                            "This local stdio bridge is stale{version_note}. Other clients can stay open."
                        ),
                        "In Claude Code, run `/mcp`, select the `otto` server, and choose Reconnect.".into(),
                        "Confirm Otto's tool catalog loads and run a harmless read (or click Verify).".into(),
                    ],
                    command: Some("/mcp".into()),
                }
            } else {
                ClientRepair {
                    code: "reconnect_local_bridge".into(),
                    title: format!("Reconnect local stdio bridge for {}", id.client_name),
                    steps: vec![
                        format!(
                            "{} has not re-handshaked after the upgrade to Otto v{current_version}{version_note}.",
                            id.client_name
                        ),
                        "Restart the `ottod mcp-server` stdio bridge in that client so it opens a fresh connection.".into(),
                        "Confirm `tools/list` and a harmless read succeed for this client.".into(),
                    ],
                    command: None,
                }
            }
        }
        ClientTransport::PairedRemote => {
            let version_note = seen_version
                .map(|v| format!(" (last seen on Otto v{v}, now v{current_version})"))
                .unwrap_or_default();
            ClientRepair {
                code: "reconnect_paired_mac".into(),
                title: format!("Reconnect paired Mac ({peer}) for {}", id.client_name),
                steps: vec![
                    format!(
                        "Paired remote client {} on {peer} has not verified against Otto v{current_version}{version_note}.",
                        id.client_name
                    ),
                    format!(
                        "On {peer}, open Settings → Remote computers and confirm the host address and fingerprint match Settings → Daemon on this Mac."
                    ),
                    format!(
                        "Reconnect the paired MCP bridge inside {} on {peer}, then verify catalog access and a harmless read.",
                        id.client_name
                    ),
                ],
                command: None,
            }
        }
        ClientTransport::DirectHttp => {
            let err_suffix = last_error
                .map(|e| format!(" Last error: {e}."))
                .unwrap_or_default();
            ClientRepair {
                code: "refresh_direct_http_client".into(),
                title: format!("Re-initialize direct HTTP client {}", id.client_name),
                steps: vec![
                    format!(
                        "{} has not verified against Otto v{current_version}.{err_suffix}",
                        id.client_name
                    ),
                    "Confirm the client points at Otto's active `/api/v1/mcp/http` URL (and TLS host/port if remote).".into(),
                    "Trigger a fresh MCP `initialize` + `tools/list` in the client, then run Verify.".into(),
                ],
                command: None,
            }
        }
    }
}

/// Stable client id derived from client metadata when no explicit id is supplied.
pub fn derive_client_id(
    client_name: &str,
    transport: ClientTransport,
    peer_label: Option<&str>,
) -> String {
    derive_client_instance_id(client_name, transport, peer_label, None)
}

/// Stable per-client-instance verification key (OT-24.01).
///
/// When two helpers share the same `client_name`, `transport`, and `peer_label`
/// (for example two local stdio bridges both named `claude-code` running in
/// different sessions), passing a stable per-client `instance_id` (such as the
/// helper's session ID or generated instance ID) guarantees their catalog and
/// harmless-read proofs are NEVER combined into a single falsely-verified record.
pub fn derive_client_instance_id(
    client_name: &str,
    transport: ClientTransport,
    peer_label: Option<&str>,
    instance_id: Option<&str>,
) -> String {
    let norm = |s: &str| {
        s.trim()
            .to_ascii_lowercase()
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '-'
                }
            })
            .collect::<String>()
    };
    let peer = peer_label
        .filter(|p| !p.trim().is_empty())
        .map(norm)
        .unwrap_or_else(|| "local".to_string());
    let base = format!("{}:{}:{}", transport.as_str(), norm(client_name), peer);
    match instance_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(inst) => format!("{base}:{}", norm(inst)),
        None => base,
    }
}

struct TrackerInner {
    daemon_version: String,
    daemon_boot_id: String,
    upgraded_at: DateTime<Utc>,
    clients: BTreeMap<String, ClientEntry>,
}

/// Thread-safe tracker of independent per-client post-upgrade verification.
#[derive(Clone)]
pub struct ClientVerificationTracker {
    inner: Arc<Mutex<TrackerInner>>,
}

impl ClientVerificationTracker {
    pub fn new(daemon_version: impl Into<String>, daemon_boot_id: impl Into<String>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(TrackerInner {
                daemon_version: daemon_version.into(),
                daemon_boot_id: daemon_boot_id.into(),
                upgraded_at: Utc::now(),
                clients: BTreeMap::new(),
            })),
        }
    }

    pub fn current_version(&self) -> (String, String) {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        (g.daemon_version.clone(), g.daemon_boot_id.clone())
    }

    /// Record a daemon upgrade / restart generation. Previously-verified
    /// clients remain tracked and immediately evaluate as `Stale` until each
    /// independently re-verifies against the new `(daemon_version, boot_id)`.
    pub fn mark_daemon_upgraded(
        &self,
        new_version: impl Into<String>,
        new_boot_id: impl Into<String>,
    ) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.daemon_version = new_version.into();
        g.daemon_boot_id = new_boot_id.into();
        g.upgraded_at = Utc::now();
    }

    /// Register or refresh a client's metadata without claiming it is verified.
    pub fn register_client(&self, identity: ClientIdentity) -> ClientVerificationRecord {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let id = identity.client_id.clone();
        let entry = g
            .clients
            .entry(id.clone())
            .or_insert_with(|| ClientEntry::new(identity.clone()));
        entry.identity = identity;
        let ver = g.daemon_version.clone();
        let boot = g.daemon_boot_id.clone();
        g.clients[&id].evaluate(&ver, &boot)
    }

    /// Record a completed MCP `initialize` handshake from a client.
    pub fn record_handshake(
        &self,
        identity: ClientIdentity,
        protocol_version: impl Into<String>,
    ) -> ClientVerificationRecord {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let ver = g.daemon_version.clone();
        let boot = g.daemon_boot_id.clone();
        let id = identity.client_id.clone();
        let entry = g
            .clients
            .entry(id.clone())
            .or_insert_with(|| ClientEntry::new(identity.clone()));
        entry.identity = identity;
        entry.protocol_version = Some(protocol_version.into());
        entry.daemon_version_seen = Some(ver.clone());
        entry.daemon_boot_id_seen = Some(boot.clone());
        entry.handshake_at = Some(Utc::now());
        entry.last_error = None;
        g.clients[&id].evaluate(&ver, &boot)
    }

    /// Record a successful `tools/list` catalog read for `client_id`.
    pub fn record_catalog_read(
        &self,
        client_id: &str,
        tool_count: usize,
    ) -> Option<ClientVerificationRecord> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let ver = g.daemon_version.clone();
        let boot = g.daemon_boot_id.clone();
        let entry = g.clients.get_mut(client_id)?;
        // Only counts as catalog verification on the current daemon generation
        // if this client already handshaked on it (or record current generation).
        if entry.daemon_boot_id_seen.as_deref() == Some(boot.as_str()) {
            entry.catalog_boot_id = Some(boot.clone());
            entry.catalog_verified_at = Some(Utc::now());
            entry.catalog_tool_count = Some(tool_count);
            entry.last_error = None;
        }
        Some(entry.evaluate(&ver, &boot))
    }

    /// Record a successful harmless read (`ping` or read-only tool call) for `client_id`.
    pub fn record_harmless_read(
        &self,
        client_id: &str,
        tool_name: impl Into<String>,
    ) -> Option<ClientVerificationRecord> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let ver = g.daemon_version.clone();
        let boot = g.daemon_boot_id.clone();
        let entry = g.clients.get_mut(client_id)?;
        if entry.daemon_boot_id_seen.as_deref() == Some(boot.as_str()) {
            entry.read_boot_id = Some(boot.clone());
            entry.read_verified_at = Some(Utc::now());
            entry.read_tool_name = Some(tool_name.into());
            entry.last_error = None;
        }
        Some(entry.evaluate(&ver, &boot))
    }

    /// Record an observed failure for `client_id`.
    pub fn record_failure(
        &self,
        client_id: &str,
        error: impl Into<String>,
    ) -> Option<ClientVerificationRecord> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let ver = g.daemon_version.clone();
        let boot = g.daemon_boot_id.clone();
        let entry = g.clients.get_mut(client_id)?;
        entry.last_error = Some(error.into());
        Some(entry.evaluate(&ver, &boot))
    }

    /// Apply the result of an active per-client verification probe.
    pub fn apply_probe_outcome(
        &self,
        client_id: &str,
        outcome: ClientProbeOutcome,
    ) -> Option<ClientVerificationRecord> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let ver = g.daemon_version.clone();
        let boot = g.daemon_boot_id.clone();
        let now = Utc::now();
        let entry = g.clients.get_mut(client_id)?;
        entry.last_probe_latency_ms = outcome.latency_ms;
        if let Some(err) = outcome.error {
            entry.last_error = Some(err);
        } else {
            entry.last_error = None;
        }
        if outcome.handshake_ok {
            entry.daemon_version_seen = Some(ver.clone());
            entry.daemon_boot_id_seen = Some(boot.clone());
            entry.handshake_at = Some(now);
            if let Some(proto) = outcome.protocol_version {
                entry.protocol_version = Some(proto);
            }
        }
        if outcome.catalog_ok && entry.daemon_boot_id_seen.as_deref() == Some(boot.as_str()) {
            entry.catalog_boot_id = Some(boot.clone());
            entry.catalog_verified_at = Some(now);
            entry.catalog_tool_count = outcome.catalog_tool_count;
        }
        if outcome.read_ok && entry.daemon_boot_id_seen.as_deref() == Some(boot.as_str()) {
            entry.read_boot_id = Some(boot.clone());
            entry.read_verified_at = Some(now);
            entry.read_tool_name = outcome.read_tool_name;
        }
        Some(entry.evaluate(&ver, &boot))
    }

    /// Evaluate a single client by id.
    pub fn get(&self, client_id: &str) -> Option<ClientVerificationRecord> {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.clients
            .get(client_id)
            .map(|e| e.evaluate(&g.daemon_version, &g.daemon_boot_id))
    }

    /// Export the current tracked client inventory for persistence across
    /// daemon restarts / upgrades (OT-24.01).
    pub fn export_inventory(&self) -> PersistedClientInventory {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        PersistedClientInventory {
            last_daemon_version: Some(g.daemon_version.clone()),
            last_daemon_boot_id: Some(g.daemon_boot_id.clone()),
            clients: g.clients.clone(),
        }
    }

    /// Restore previously known clients on boot (OT-24.01). Any client whose
    /// recorded boot generation does not match the current boot immediately
    /// evaluates as `Stale` (keeping its per-client repair guidance) until it
    /// independently re-verifies. Never overwrites a client that already
    /// verified on the current boot.
    pub fn restore_from_inventory(&self, inv: PersistedClientInventory) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let fallback_ver = inv
            .last_daemon_version
            .clone()
            .unwrap_or_else(|| "previous".into());
        let fallback_boot = inv
            .last_daemon_boot_id
            .clone()
            .unwrap_or_else(|| "prior-boot".into());
        for (id, mut entry) in inv.clients {
            // If this entry was persisted from a previous daemon instance without
            // a boot stamp, stamp it with the previous boot so it evaluates as
            // `Stale` rather than disappearing or looking brand-new.
            if entry.daemon_boot_id_seen.is_none() {
                entry.daemon_boot_id_seen = Some(fallback_boot.clone());
            }
            if entry.daemon_version_seen.is_none() {
                entry.daemon_version_seen = Some(fallback_ver.clone());
            }
            g.clients.entry(id).or_insert(entry);
        }
    }

    /// Record an observed local stdio, paired remote, or direct HTTP client
    /// interaction (handshake, optional catalog read, optional harmless read).
    pub fn record_observation(
        &self,
        identity: ClientIdentity,
        protocol_version: Option<&str>,
        catalog_tool_count: Option<usize>,
        harmless_read_tool: Option<&str>,
    ) -> ClientVerificationRecord {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let ver = g.daemon_version.clone();
        let boot = g.daemon_boot_id.clone();
        let now = Utc::now();
        let id = identity.client_id.clone();
        let entry = g
            .clients
            .entry(id.clone())
            .or_insert_with(|| ClientEntry::new(identity.clone()));
        entry.identity = identity;
        entry.daemon_version_seen = Some(ver.clone());
        entry.daemon_boot_id_seen = Some(boot.clone());
        if entry.handshake_at.is_none() || protocol_version.is_some() {
            entry.handshake_at = Some(now);
        }
        if let Some(proto) = protocol_version {
            entry.protocol_version = Some(proto.to_string());
        }
        if let Some(count) = catalog_tool_count {
            entry.catalog_boot_id = Some(boot.clone());
            entry.catalog_verified_at = Some(now);
            entry.catalog_tool_count = Some(count);
        }
        if let Some(tool) = harmless_read_tool {
            entry.read_boot_id = Some(boot.clone());
            entry.read_verified_at = Some(now);
            entry.read_tool_name = Some(tool.to_string());
        }
        entry.last_error = None;
        g.clients[&id].evaluate(&ver, &boot)
    }

    /// Evaluate every tracked client independently against the current daemon.
    pub fn snapshot(&self) -> ClientUpgradeSummary {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let clients: Vec<ClientVerificationRecord> = g
            .clients
            .values()
            .map(|e| e.evaluate(&g.daemon_version, &g.daemon_boot_id))
            .collect();
        let count = |s: ClientVerificationStatus| clients.iter().filter(|c| c.status == s).count();
        let verified = count(ClientVerificationStatus::Verified);
        let partial = count(ClientVerificationStatus::Partial);
        let stale = count(ClientVerificationStatus::Stale);
        let failed = count(ClientVerificationStatus::Failed);
        let unverified = count(ClientVerificationStatus::Unverified);
        let total = clients.len();
        ClientUpgradeSummary {
            daemon_version: g.daemon_version.clone(),
            daemon_boot_id: g.daemon_boot_id.clone(),
            upgraded_at: g.upgraded_at.to_rfc3339(),
            total,
            verified,
            partial,
            stale,
            failed,
            unverified,
            all_verified: total > 0 && verified == total,
            clients,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(name: &str, transport: ClientTransport, peer: Option<&str>) -> ClientIdentity {
        ClientIdentity {
            client_id: derive_client_id(name, transport, peer),
            client_name: name.into(),
            client_version: Some("1.0.0".into()),
            transport,
            peer_label: peer.map(str::to_string),
        }
    }

    /// OT-24.01 verification scenario:
    /// Upgrade with two local clients and one paired Mac. Prove catalog access
    /// and a harmless read per client or name the exact repair.
    #[test]
    fn upgrade_tracks_two_local_clients_and_paired_mac_independently() {
        let tracker = ClientVerificationTracker::new("0.9.0", "boot-1");
        let claude = id("claude-code", ClientTransport::LocalStdio, None);
        let codex = id("codex-cli", ClientTransport::LocalStdio, None);
        let paired = id(
            "claude-code",
            ClientTransport::PairedRemote,
            Some("studio-mac.local"),
        );

        // Before upgrade: all three clients verify cleanly on v0.9.0 / boot-1.
        for c in [&claude, &codex, &paired] {
            tracker.record_handshake(c.clone(), "2025-03-26");
            tracker.record_catalog_read(&c.client_id, 42);
            tracker.record_harmless_read(&c.client_id, "otto.list_workspaces");
        }
        let pre = tracker.snapshot();
        assert_eq!(pre.total, 3);
        assert_eq!(pre.verified, 3);
        assert!(pre.all_verified);

        // Daemon upgrades to v0.10.0 / boot-2 -> ALL three flip to Stale immediately.
        tracker.mark_daemon_upgraded("0.10.0", "boot-2");
        let after_upgrade = tracker.snapshot();
        assert_eq!(after_upgrade.verified, 0);
        assert_eq!(after_upgrade.stale, 3);
        assert!(!after_upgrade.all_verified);

        // 1) Local Claude Code reconnects and proves handshake + catalog + harmless read.
        let c1 = tracker
            .apply_probe_outcome(
                &claude.client_id,
                ClientProbeOutcome::verified("2025-03-26", 45, "otto.list_workspaces", 14),
            )
            .unwrap();
        assert_eq!(c1.status, ClientVerificationStatus::Verified);
        assert!(c1.catalog_verified);
        assert_eq!(c1.catalog_tool_count, Some(45));
        assert!(c1.read_verified);
        assert_eq!(c1.read_tool_name.as_deref(), Some("otto.list_workspaces"));
        assert!(c1.repair.is_none());

        // 2) Local Codex CLI stays stale -> must NOT inherit Claude's verified status;
        //    must name exact Codex repair (`codex resume`).
        let c2 = tracker.get(&codex.client_id).unwrap();
        assert_eq!(c2.status, ClientVerificationStatus::Stale);
        assert!(!c2.daemon_version_matches);
        let c2_repair = c2.repair.as_ref().expect("exact repair for stale codex");
        assert_eq!(c2_repair.code, "restart_codex_bridge");
        assert_eq!(c2_repair.command.as_deref(), Some("codex resume"));

        // 3) Paired Mac reconnects handshake + catalog only, missing harmless read -> Partial
        //    (not Verified yet!), and names the remaining harmless read check.
        let c3_partial = tracker
            .apply_probe_outcome(
                &paired.client_id,
                ClientProbeOutcome {
                    handshake_ok: true,
                    protocol_version: Some("2025-03-26".into()),
                    catalog_ok: true,
                    catalog_tool_count: Some(45),
                    read_ok: false,
                    read_tool_name: None,
                    latency_ms: Some(38),
                    error: None,
                },
            )
            .unwrap();
        assert_eq!(c3_partial.status, ClientVerificationStatus::Partial);
        assert!(c3_partial.catalog_verified);
        assert!(!c3_partial.read_verified);
        let c3_repair = c3_partial.repair.as_ref().unwrap();
        assert_eq!(c3_repair.code, "complete_client_probe");
        assert!(c3_repair.title.contains("harmless read"));

        // Summary reflects exact independent states: 1 verified, 1 stale, 1 partial.
        let mid = tracker.snapshot();
        assert_eq!(mid.verified, 1);
        assert_eq!(mid.stale, 1);
        assert_eq!(mid.partial, 1);
        assert!(!mid.all_verified);

        // Paired Mac now proves a harmless read -> Verified independently while Codex stays Stale.
        let c3_ok = tracker
            .record_harmless_read(&paired.client_id, "ping")
            .unwrap();
        assert_eq!(c3_ok.status, ClientVerificationStatus::Verified);
        assert!(c3_ok.repair.is_none());
        assert_eq!(
            tracker.get(&codex.client_id).unwrap().status,
            ClientVerificationStatus::Stale
        );
    }

    #[test]
    fn failed_probes_produce_specific_token_and_certificate_repairs() {
        let tracker = ClientVerificationTracker::new("0.10.0", "boot-2");
        let paired = id(
            "cursor",
            ClientTransport::PairedRemote,
            Some("design-mac.local"),
        );
        tracker.register_client(paired.clone());

        let cert_fail = tracker
            .apply_probe_outcome(
                &paired.client_id,
                ClientProbeOutcome::failed("TLS certificate fingerprint mismatch"),
            )
            .unwrap();
        assert_eq!(cert_fail.status, ClientVerificationStatus::Failed);
        assert_eq!(
            cert_fail.repair.as_ref().unwrap().code,
            "update_paired_certificate"
        );
        assert!(cert_fail
            .repair
            .as_ref()
            .unwrap()
            .title
            .contains("design-mac.local"));

        let auth_fail = tracker
            .apply_probe_outcome(
                &paired.client_id,
                ClientProbeOutcome::failed("401 Unauthorized: token revoked"),
            )
            .unwrap();
        assert_eq!(auth_fail.status, ClientVerificationStatus::Failed);
        assert_eq!(
            auth_fail.repair.as_ref().unwrap().code,
            "rotate_or_update_token"
        );
    }

    #[test]
    fn stale_client_catalog_read_without_new_handshake_does_not_verify() {
        let tracker = ClientVerificationTracker::new("0.9.0", "boot-1");
        let local = id("claude-code", ClientTransport::LocalStdio, None);
        tracker.record_handshake(local.clone(), "2025-03-26");
        tracker.mark_daemon_upgraded("0.10.0", "boot-2");
        // Without a fresh handshake on boot-2, recording a catalog read does not clear Stale.
        let rec = tracker.record_catalog_read(&local.client_id, 10).unwrap();
        assert_eq!(rec.status, ClientVerificationStatus::Stale);
        assert!(!rec.catalog_verified);
    }
}
