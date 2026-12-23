//! MCP Control Plane persistence: the rich server registry (over the augmented
//! `mcp_servers` columns), the discovered tool catalog (`mcp_tools`), per-workspace
//! allowlists (`mcp_allowlist`), policy-as-code rules (`mcp_policies`), the
//! append-only governed-call audit ledger + per-tool stats (`mcp_call_log`), and
//! the approval queue (`mcp_approvals`).
//!
//! Security-relevant invariants enforced here:
//! - Secret env/header *values* never live in these rows — only their key names
//!   (`secret_env_keys`/`secret_header_keys`) and a keychain `secret_ref`. The
//!   wire structs serialize plaintext config + `has_secret`, never a secret.
//! - Approvals bind to `args_hash` (sha256 of the canonical full arguments) and
//!   are single-use (`consume` flips `status='consumed'` once), so an approved id
//!   cannot be replayed or used with swapped arguments.

use std::collections::BTreeMap;

use crate::DbPool;
use chrono::Utc;
use otto_core::{new_id, Id, Result};
use serde::{Deserialize, Serialize};
use sqlx::Row;

use crate::convert::{dberr, dberr_unique, fmt, json};
use crate::mcp_scope::available_in;

// ===========================================================================
// Wire / domain structs
// ===========================================================================

/// Full registry view of an MCP server (the augmented `mcp_servers` row). Secret
/// values are never included — `has_secret` + the `secret_*_keys` name lists are.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpServerDetail {
    pub id: Id,
    pub workspace_id: Id,
    pub name: String,
    pub transport: String, // 'stdio' | 'http'
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>, // plaintext env only
    pub url: Option<String>,
    pub description: Option<String>,
    pub headers: BTreeMap<String, String>, // plaintext headers only
    pub secret_env_keys: Vec<String>,
    pub secret_header_keys: Vec<String>,
    pub has_secret: bool,
    pub injection_risk: String,
    pub managed: bool,
    pub default_tool_access: String, // 'allow' | 'deny'
    pub enabled: bool,
    pub health_status: String,
    pub health_checked_at: Option<String>,
    pub health_latency_ms: Option<i64>,
    pub health_error: Option<String>,
    pub tools_count: i64,
    pub tools_discovered_at: Option<String>,
    pub created_by: Id,
    pub created_at: String,
    pub updated_at: String,
    /// Available in every workspace, including ones created later
    /// ([`crate::mcp_scope`]).
    #[serde(default)]
    pub all_workspaces: bool,
    /// The other workspaces (besides the home `workspace_id`) it was shared
    /// with, sorted. Cleared for a caller who may not configure the server.
    #[serde(default)]
    pub shared_workspace_ids: Vec<Id>,
}

/// Fields to create a control-plane server. Secret values are handed to the
/// keychain by the caller (the route layer) before this is built; only the key
/// names land in the row.
pub struct NewServerRow {
    pub workspace_id: Id,
    pub name: String,
    pub transport: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub url: Option<String>,
    pub description: Option<String>,
    pub headers: BTreeMap<String, String>,
    pub secret_ref: Option<String>,
    pub secret_env_keys: Vec<String>,
    pub secret_header_keys: Vec<String>,
    pub injection_risk: String,
    pub default_tool_access: String,
    pub enabled: bool,
    pub created_by: Id,
}

/// A discovered tool plus its governance metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpTool {
    pub id: Id,
    pub server_id: Id,
    pub name: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub input_schema: serde_json::Value,
    pub annotations: serde_json::Value,
    pub risk_label: String,
    pub injection_risk: String,
    pub mutating: bool,
    pub supports_dry_run: bool,
    pub enabled: bool,
    pub require_approval: bool,
    pub risk_overridden: bool,
    /// A tool new to an already-reviewed server: it was discovered disabled
    /// and no person has enabled or acknowledged it yet.
    #[serde(default)]
    pub unreviewed: bool,
    /// The description / input schema / annotations changed since a person
    /// last reviewed the tool: every call needs approval until acknowledged.
    #[serde(default)]
    pub changed_since_review: bool,
    pub created_at: String,
    pub updated_at: String,
}

/// The review fingerprint of a tool's advertised contract: its description,
/// input schema and annotations, as stored (`*_json` columns).
pub fn tool_content_hash(description: Option<&str>, schema_json: &str, annot_json: &str) -> String {
    otto_core::text::content_sha256(&format!(
        "{}\u{0}{schema_json}\u{0}{annot_json}",
        description.unwrap_or("")
    ))
}

/// A tool as freshly discovered from a server (pre-persistence).
#[derive(Debug, Clone)]
pub struct DiscoveredTool {
    pub name: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub input_schema: serde_json::Value,
    pub annotations: serde_json::Value,
    pub risk_label: String,
    pub injection_risk: String,
    pub mutating: bool,
    pub supports_dry_run: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpAllowlistEntry {
    pub id: Id,
    pub workspace_id: Id,
    pub server_id: Id,
    pub tool_name: Option<String>,
    pub mode: String, // 'allow' | 'deny'
    pub created_by: Id,
    pub created_at: String,
}

pub struct NewAllowlistEntry {
    pub server_id: Id,
    pub tool_name: Option<String>,
    pub mode: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpPolicy {
    pub id: Id,
    pub workspace_id: Option<Id>,
    pub name: String,
    pub enabled: bool,
    pub priority: i64,
    #[serde(rename = "match")]
    pub match_json: serde_json::Value,
    pub effect: String,
    pub reason: Option<String>,
    pub created_by: Id,
    pub created_at: String,
    pub updated_at: String,
}

pub struct NewPolicy {
    pub workspace_id: Option<Id>,
    pub name: String,
    pub enabled: bool,
    pub priority: i64,
    pub match_json: serde_json::Value,
    pub effect: String,
    pub reason: Option<String>,
    pub created_by: Id,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpCallLogRow {
    pub id: Id,
    pub workspace_id: Option<String>,
    pub server_id: Option<String>,
    pub server_name: Option<String>,
    pub tool: String,
    pub direction: String,
    pub caller_user_id: Option<String>,
    pub caller_kind: Option<String>,
    pub args_redacted_json: String,
    pub decision: String,
    pub decision_reason: Option<String>,
    pub risk_label: Option<String>,
    pub injection_risk: Option<String>,
    pub dry_run: bool,
    pub ok: bool,
    pub error: Option<String>,
    pub latency_ms: Option<i64>,
    pub bytes: Option<i64>,
    pub rows: Option<i64>,
    pub approval_id: Option<String>,
    /// The agent session that made the call (governed `otto.*` calls from an
    /// Otto-minted session credential); `None` for humans / external clients.
    pub caller_session_id: Option<String>,
    pub created_at: String,
}

/// Input for one audit row. `id`/`created_at` owned by the repo.
#[derive(Debug, Clone, Default)]
pub struct NewCallLog {
    pub workspace_id: Option<String>,
    pub server_id: Option<String>,
    pub server_name: Option<String>,
    pub tool: String,
    pub direction: String,
    pub caller_user_id: Option<String>,
    pub caller_kind: Option<String>,
    pub args_redacted_json: String,
    pub decision: String,
    pub decision_reason: Option<String>,
    pub risk_label: Option<String>,
    pub injection_risk: Option<String>,
    pub dry_run: bool,
    pub ok: bool,
    pub error: Option<String>,
    pub latency_ms: Option<i64>,
    pub bytes: Option<i64>,
    pub rows: Option<i64>,
    pub approval_id: Option<String>,
    pub caller_session_id: Option<String>,
}

/// Filters for the audit list.
#[derive(Debug, Clone, Default)]
pub struct CallLogQuery {
    pub rule_id: Option<String>,
    pub workspace_ids: Option<Vec<String>>, // None = all (root); Some = restrict
    /// With `workspace_ids` set (a non-root caller): the caller's user id. A
    /// workspace-less `otto.*` row (`server_id IS NULL`) is then only visible
    /// to the user who made the call — another user's outward calls never
    /// leak through the NULL-workspace branch.
    pub caller_user_id: Option<String>,
    pub server_id: Option<String>,
    pub tool: Option<String>,
    pub decision: Option<String>,
    pub limit: i64,
    pub offset: i64,
}

/// Per-tool aggregate stats (cost=bytes proxy / latency / error).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpToolStats {
    pub server_id: Option<String>,
    pub server_name: Option<String>,
    pub tool: String,
    pub calls: i64,
    pub errors: i64,
    pub error_rate: f64,
    pub avg_latency_ms: f64,
    pub max_latency_ms: i64,
    pub total_bytes: i64,
    pub avg_bytes: f64,
    pub last_called_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpApproval {
    pub id: Id,
    pub workspace_id: Option<String>,
    pub kind: String,
    pub server_id: Option<String>,
    pub server_name: Option<String>,
    pub tool: Option<String>,
    pub title: String,
    pub detail: Option<String>,
    pub args_redacted_json: String,
    pub risk_label: Option<String>,
    pub status: String,
    pub requested_by: Option<String>,
    pub requested_by_kind: Option<String>,
    /// The agent session that raised the request, when known.
    pub requested_by_session_id: Option<String>,
    pub decided_by: Option<String>,
    pub decision_note: Option<String>,
    pub created_at: String,
    pub decided_at: Option<String>,
    pub consumed_at: Option<String>,
    pub expires_at: Option<String>,
}

/// `requested_by_kind` values that mean "an agent acting on the requester's
/// behalf" rather than the human themselves: the outward / in-session Otto MCP
/// server (`mcp_server` — also `otto.ask_human_approval`, which is literally
/// the agent asking its human), the live-agent gateway, and a bare agent
/// caller. Mirrored in `ui/src/modules/mcp/ApprovalsTab.svelte`.
pub const AGENT_REQUESTER_KINDS: &[&str] = &["mcp_server", "gateway", "agent"];

impl McpApproval {
    /// Whether the user recorded as the requester may decide this approval
    /// themselves. Separation of duties exists so a human can't rubber-stamp
    /// their OWN direct request (the UI tester, `requested_by_kind = "ui"`).
    /// An approval raised by that user's agent session or MCP client is the
    /// opposite case: the human-in-the-loop check was created precisely so the
    /// owning human could weigh in, and every Otto session authorizes as its
    /// owner, so refusing them would leave no one able to approve.
    pub fn requester_may_decide(&self) -> bool {
        self.requested_by_kind
            .as_deref()
            .is_some_and(|k| AGENT_REQUESTER_KINDS.contains(&k))
    }
}

pub struct NewApproval {
    pub workspace_id: Option<String>,
    pub kind: String,
    pub server_id: Option<String>,
    pub server_name: Option<String>,
    pub tool: Option<String>,
    pub title: String,
    pub detail: Option<String>,
    pub args_redacted_json: String,
    pub args_hash: Option<String>,
    pub risk_label: Option<String>,
    pub requested_by: Option<String>,
    pub requested_by_kind: Option<String>,
    pub requested_by_session_id: Option<String>,
    pub expires_at: Option<String>,
}

// ===========================================================================
// Registry repo
// ===========================================================================

macro_rules! mcp_tool_cols {
    () => {
        "id, server_id, name, title, description, input_schema_json, \
         annotations_json, risk_label, injection_risk, mutating, supports_dry_run, enabled, \
         require_approval, risk_overridden, reviewed_hash, created_at, updated_at"
    };
}
macro_rules! mcp_allowlist_cols {
    () => {
        "id, workspace_id, server_id, tool_name, mode, created_by, created_at"
    };
}
macro_rules! mcp_policy_cols {
    () => {
        "id, workspace_id, name, enabled, priority, match_json, effect, \
         reason, created_by, created_at, updated_at"
    };
}
const MCP_CALL_LOG_COLS: &str = "id, workspace_id, server_id, server_name, tool, direction, \
    caller_user_id, caller_kind, args_redacted_json, decision, decision_reason, risk_label, \
    injection_risk, dry_run, ok, error, latency_ms, bytes, rows, approval_id, caller_session_id, \
    created_at";
macro_rules! mcp_approval_cols {
    () => {
        "id, workspace_id, kind, server_id, server_name, tool, title, \
         detail, args_redacted_json, risk_label, status, requested_by, requested_by_kind, \
         requested_by_session_id, decided_by, decision_note, created_at, decided_at, consumed_at, \
         expires_at"
    };
}
const MCP_APPROVAL_COLS: &str = mcp_approval_cols!();

fn parse_vec(s: &str) -> Vec<String> {
    serde_json::from_str(s).unwrap_or_default()
}
fn parse_map(s: &str) -> BTreeMap<String, String> {
    serde_json::from_str(s).unwrap_or_default()
}

fn row_to_detail(r: &sqlx::sqlite::SqliteRow) -> McpServerDetail {
    let secret_ref: Option<String> = r.get("secret_ref");
    McpServerDetail {
        id: r.get("id"),
        workspace_id: r.get("workspace_id"),
        name: r.get("name"),
        transport: r.get("transport"),
        command: r.get("command"),
        args: parse_vec(&r.get::<String, _>("args_json")),
        env: parse_map(&r.get::<String, _>("env_json")),
        url: r.get("url"),
        description: r.get("description"),
        headers: parse_map(&r.get::<String, _>("headers_json")),
        secret_env_keys: parse_vec(&r.get::<String, _>("secret_env_keys")),
        secret_header_keys: parse_vec(&r.get::<String, _>("secret_header_keys")),
        has_secret: secret_ref.is_some(),
        injection_risk: r.get("injection_risk"),
        managed: r.get::<i64, _>("managed") != 0,
        default_tool_access: r.get("default_tool_access"),
        enabled: r.get::<i64, _>("enabled") != 0,
        health_status: r.get("health_status"),
        health_checked_at: r.get("health_checked_at"),
        health_latency_ms: r.get("health_latency_ms"),
        health_error: r.get("health_error"),
        tools_count: r.get("tools_count"),
        tools_discovered_at: r.get("tools_discovered_at"),
        created_by: r.get("created_by"),
        created_at: r.get("created_at"),
        updated_at: r.get("updated_at"),
        all_workspaces: r.get::<i64, _>("all_workspaces") != 0,
        shared_workspace_ids: {
            let mut ids = parse_vec(&r.get::<String, _>("shared_json"));
            ids.sort();
            ids
        },
    }
}

/// Every registry read: the row plus the workspaces it was shared with.
pub(crate) const DETAIL_SELECT: &str = "SELECT s.id, s.workspace_id, s.name, s.transport, \
     s.command, s.args_json, s.env_json, s.url, s.description, s.headers_json, \
     s.secret_env_keys, s.secret_header_keys, s.secret_ref, s.injection_risk, s.managed, \
     s.default_tool_access, s.enabled, s.health_status, s.health_checked_at, \
     s.health_latency_ms, s.health_error, s.tools_count, s.tools_discovered_at, s.created_by, \
     s.created_at, s.updated_at, s.all_workspaces, \
     (SELECT json_group_array(l.workspace_id) \
      FROM mcp_server_workspaces l WHERE l.server_id = s.id) AS shared_json FROM mcp_servers s";

/// Called after a repo wrote something open pages show (no payload: the
/// listener only tells clients to re-read).
pub type WriteHook = std::sync::Arc<dyn Fn() + Send + Sync>;

#[derive(Clone)]
pub struct McpRegistryRepo {
    pub(crate) pool: DbPool,
    on_health_flip: Option<WriteHook>,
}

impl McpRegistryRepo {
    pub fn new(pool: impl Into<DbPool>) -> Self {
        let pool: DbPool = pool.into();
        Self {
            pool,
            on_health_flip: None,
        }
    }

    /// Call `hook` whenever [`Self::set_health`] changes a server's status
    /// or error (not on a repeated result: the sweep would then tell every
    /// client about each unchanged probe).
    pub fn on_health_flip(mut self, hook: Option<WriteHook>) -> Self {
        self.on_health_flip = hook;
        self
    }

    pub async fn create(&self, n: NewServerRow) -> Result<McpServerDetail> {
        let id = new_id();
        let now = fmt(Utc::now());
        let args = serde_json::to_string(&n.args).unwrap_or_else(|_| "[]".into());
        let env = serde_json::to_string(&n.env).unwrap_or_else(|_| "{}".into());
        let headers = serde_json::to_string(&n.headers).unwrap_or_else(|_| "{}".into());
        let se_keys = serde_json::to_string(&n.secret_env_keys).unwrap_or_else(|_| "[]".into());
        let sh_keys = serde_json::to_string(&n.secret_header_keys).unwrap_or_else(|_| "[]".into());
        sqlx::query(
            "INSERT INTO mcp_servers
               (id, workspace_id, name, command, args_json, env_json, enabled, created_by,
                created_at, updated_at, transport, url, description, headers_json, secret_ref,
                secret_env_keys, secret_header_keys, injection_risk, managed, default_tool_access)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?)",
        )
        .bind(&id)
        .bind(&n.workspace_id)
        .bind(&n.name)
        .bind(&n.command)
        .bind(&args)
        .bind(&env)
        .bind(n.enabled as i64)
        .bind(&n.created_by)
        .bind(&now)
        .bind(&now)
        .bind(&n.transport)
        .bind(&n.url)
        .bind(&n.description)
        .bind(&headers)
        .bind(&n.secret_ref)
        .bind(&se_keys)
        .bind(&sh_keys)
        .bind(&n.injection_risk)
        .bind(&n.default_tool_access)
        .execute(&self.pool)
        .await
        .map_err(dberr_unique(
            "create mcp server",
            "an MCP server with this name already exists in the workspace",
        ))?;
        self.get(&id).await
    }

    pub async fn get(&self, id: &Id) -> Result<McpServerDetail> {
        let r = sqlx::query(sqlx::AssertSqlSafe(format!(
            "{DETAIL_SELECT} WHERE s.id = ?"
        )))
        .bind(id)
        .fetch_one(&self.pool)
        .await
        .map_err(dberr("mcp server"))?;
        Ok(row_to_detail(&r))
    }

    /// The servers workspace `ws` has: its own and the ones shared with it
    /// ([`crate::mcp_scope::available_in`]).
    pub async fn list_for_ws(&self, ws: &Id) -> Result<Vec<McpServerDetail>> {
        let sql = format!(
            "{DETAIL_SELECT} WHERE {} ORDER BY s.name",
            available_in("?1")
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(ws)
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("mcp servers"))?;
        Ok(rows.iter().map(row_to_detail).collect())
    }

    /// All managed servers across all workspaces (for the background health sweep).
    pub async fn list_all_managed(&self) -> Result<Vec<McpServerDetail>> {
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "{DETAIL_SELECT} WHERE s.managed = 1 ORDER BY s.name"
        )))
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("mcp servers"))?;
        Ok(rows.iter().map(row_to_detail).collect())
    }

    /// How a server runs: `managed = true` is GOVERNED (Otto's gateway runs it
    /// under policy, approval and audit), `false` is NATIVE (the agent CLI
    /// launches it from `.mcp.json`). One column, one statement: a server is
    /// never both.
    pub async fn set_managed(&self, id: &Id, managed: bool) -> Result<McpServerDetail> {
        sqlx::query("UPDATE mcp_servers SET managed = ?, updated_at = ? WHERE id = ?")
            .bind(i64::from(managed))
            .bind(fmt(Utc::now()))
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("set mcp server run mode"))?;
        self.get(id).await
    }

    /// A workspace's enabled NATIVE servers: the set written into each
    /// session's `.mcp.json`. Native = unmanaged stdio, and never a server
    /// under an Enforced access policy: its per-user rules can't follow raw
    /// credentials into a file every session in the workspace reads. Never
    /// shared (`crate::mcp_scope`): always the workspace's own.
    pub async fn list_native_enabled(&self, ws: &Id) -> Result<Vec<McpServerDetail>> {
        let sql = format!(
            "{DETAIL_SELECT} WHERE s.workspace_id = ?1 AND s.enabled = 1 AND s.managed = 0
               AND s.transport = 'stdio'
               AND NOT EXISTS (SELECT 1 FROM resource_access_policies p
                 WHERE p.resource_kind = 'mcp_server' AND p.resource_id = s.id
                   AND p.mode = 'enforced')
             ORDER BY s.name"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(ws)
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("mcp servers"))?;
        Ok(rows.iter().map(row_to_detail).collect())
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn update(
        &self,
        id: &Id,
        name: Option<&str>,
        description: Option<&str>,
        command: Option<&str>,
        args: Option<&[String]>,
        env: Option<&BTreeMap<String, String>>,
        url: Option<&str>,
        headers: Option<&BTreeMap<String, String>>,
        injection_risk: Option<&str>,
        default_tool_access: Option<&str>,
        enabled: Option<bool>,
    ) -> Result<McpServerDetail> {
        // ONE statement (`COALESCE(?, col)` keeps an omitted field): the
        // per-column autocommits used to leave a half-applied server behind
        // when a later write failed, and a concurrent reader (the WAL read
        // pool) could see the new command with the old env.
        let args_json = args.map(|v| serde_json::to_string(v).unwrap_or_else(|_| "[]".into()));
        let env_json = env.map(|v| serde_json::to_string(v).unwrap_or_else(|_| "{}".into()));
        let headers_json =
            headers.map(|v| serde_json::to_string(v).unwrap_or_else(|_| "{}".into()));
        sqlx::query(
            "UPDATE mcp_servers SET
                name = COALESCE(?, name),
                description = COALESCE(?, description),
                command = COALESCE(?, command),
                url = COALESCE(?, url),
                injection_risk = COALESCE(?, injection_risk),
                default_tool_access = COALESCE(?, default_tool_access),
                args_json = COALESCE(?, args_json),
                env_json = COALESCE(?, env_json),
                headers_json = COALESCE(?, headers_json),
                enabled = COALESCE(?, enabled),
                updated_at = ?
             WHERE id = ?",
        )
        .bind(name)
        .bind(description)
        .bind(command)
        .bind(url)
        .bind(injection_risk)
        .bind(default_tool_access)
        .bind(args_json)
        .bind(env_json)
        .bind(headers_json)
        .bind(enabled.map(i64::from))
        .bind(fmt(Utc::now()))
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr_unique(
            "update mcp server",
            "an MCP server with this name already exists in the workspace",
        ))?;
        self.get(id).await
    }

    /// Replace the keychain secret-key name lists + ref (after writing keychain).
    pub async fn set_secret_meta(
        &self,
        id: &Id,
        secret_ref: Option<&str>,
        env_keys: &[String],
        header_keys: &[String],
    ) -> Result<()> {
        let ek = serde_json::to_string(env_keys).unwrap_or_else(|_| "[]".into());
        let hk = serde_json::to_string(header_keys).unwrap_or_else(|_| "[]".into());
        sqlx::query(
            "UPDATE mcp_servers SET secret_ref = ?, secret_env_keys = ?, secret_header_keys = ?, updated_at = ? WHERE id = ?",
        )
        .bind(secret_ref).bind(&ek).bind(&hk).bind(fmt(Utc::now())).bind(id)
        .execute(&self.pool).await.map_err(dberr("update mcp secret meta"))?;
        Ok(())
    }

    pub async fn set_health(
        &self,
        id: &Id,
        status: &str,
        latency_ms: Option<i64>,
        error: Option<&str>,
    ) -> Result<()> {
        let before: Option<(String, Option<String>)> = match &self.on_health_flip {
            Some(_) => {
                sqlx::query_as("SELECT health_status, health_error FROM mcp_servers WHERE id = ?")
                    .bind(id)
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(dberr("read mcp health"))?
            }
            None => None,
        };
        sqlx::query(
            "UPDATE mcp_servers SET health_status = ?, health_checked_at = ?, health_latency_ms = ?, health_error = ? WHERE id = ?",
        )
        .bind(status).bind(fmt(Utc::now())).bind(latency_ms).bind(error).bind(id)
        .execute(&self.pool).await.map_err(dberr("set mcp health"))?;
        if let (Some(hook), Some((was, was_err))) = (&self.on_health_flip, before) {
            if was != status || was_err.as_deref() != error {
                hook();
            }
        }
        Ok(())
    }

    pub async fn set_tools_meta(&self, id: &Id, count: i64) -> Result<()> {
        sqlx::query("UPDATE mcp_servers SET tools_count = ?, tools_discovered_at = ? WHERE id = ?")
            .bind(count)
            .bind(fmt(Utc::now()))
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("set mcp tools meta"))?;
        Ok(())
    }

    pub async fn delete(&self, id: &Id) -> Result<()> {
        sqlx::query("DELETE FROM mcp_servers WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("delete mcp server"))?;
        Ok(())
    }
}

// ===========================================================================
// Tools catalog repo
// ===========================================================================

fn row_to_tool(r: &sqlx::sqlite::SqliteRow) -> Result<McpTool> {
    let description: Option<String> = r.get("description");
    let schema: String = r.get("input_schema_json");
    let annot: String = r.get("annotations_json");
    let reviewed: Option<String> = r.get("reviewed_hash");
    let current = tool_content_hash(description.as_deref(), &schema, &annot);
    Ok(McpTool {
        unreviewed: reviewed.as_deref() == Some(""),
        changed_since_review: reviewed
            .as_deref()
            .is_some_and(|h| !h.is_empty() && h != current),
        id: r.get("id"),
        server_id: r.get("server_id"),
        name: r.get("name"),
        title: r.get("title"),
        description,
        input_schema: json(&schema)?,
        annotations: json(&annot)?,
        risk_label: r.get("risk_label"),
        injection_risk: r.get("injection_risk"),
        mutating: r.get::<i64, _>("mutating") != 0,
        supports_dry_run: r.get::<i64, _>("supports_dry_run") != 0,
        enabled: r.get::<i64, _>("enabled") != 0,
        require_approval: r.get::<i64, _>("require_approval") != 0,
        risk_overridden: r.get::<i64, _>("risk_overridden") != 0,
        created_at: r.get("created_at"),
        updated_at: r.get("updated_at"),
    })
}

#[derive(Clone)]
pub struct McpToolsRepo {
    pool: DbPool,
}

impl McpToolsRepo {
    pub fn new(pool: impl Into<DbPool>) -> Self {
        let pool: DbPool = pool.into();
        Self { pool }
    }

    /// Upsert a freshly discovered catalog. New tools are inserted; existing ones
    /// have schema/description refreshed, but a human-pinned (`risk_overridden`)
    /// tool keeps its risk/injection labels. Tools no longer advertised are left
    /// in place (so their per-tool permission survives a transient discovery).
    ///
    /// Review (`reviewed_hash`, see its migration): a server's FIRST discovery
    /// is what the person adding it reviews, so those tools start enabled with
    /// their content as the baseline. A tool that appears LATER on a server
    /// that already has tools starts disabled and unreviewed. A rediscovered
    /// tool keeps its baseline, so a changed description/schema shows as
    /// `changed_since_review`; a row from before review tracking is baselined
    /// on the content Otto had stored for it.
    pub async fn upsert_discovered(&self, server_id: &Id, tools: &[DiscoveredTool]) -> Result<()> {
        let now = fmt(Utc::now());
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(dberr("upsert mcp tools tx"))?;
        let existing_rows = sqlx::query(
            "SELECT id, name, title, description, input_schema_json, annotations_json, \
             risk_label, injection_risk, mutating, supports_dry_run, risk_overridden, reviewed_hash \
             FROM mcp_tools WHERE server_id = ?",
        )
        .bind(server_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(dberr("lookup mcp tools"))?;
        let first_discovery = existing_rows.is_empty();
        struct ExistingTool {
            id: String,
            title: Option<String>,
            description: Option<String>,
            schema: String,
            annot: String,
            risk_label: String,
            injection_risk: String,
            mutating: bool,
            supports_dry_run: bool,
            risk_overridden: bool,
            reviewed_hash: Option<String>,
        }
        let mut existing_map: std::collections::HashMap<String, ExistingTool> =
            std::collections::HashMap::with_capacity(existing_rows.len());
        for row in existing_rows {
            let name: String = row.get("name");
            existing_map.insert(
                name,
                ExistingTool {
                    id: row.get("id"),
                    title: row.get("title"),
                    description: row.get("description"),
                    schema: row.get("input_schema_json"),
                    annot: row.get("annotations_json"),
                    risk_label: row.get("risk_label"),
                    injection_risk: row.get("injection_risk"),
                    mutating: row.get::<i64, _>("mutating") != 0,
                    supports_dry_run: row.get::<i64, _>("supports_dry_run") != 0,
                    risk_overridden: row.get::<i64, _>("risk_overridden") != 0,
                    reviewed_hash: row.get("reviewed_hash"),
                },
            );
        }
        let mut to_insert: Vec<(String, &DiscoveredTool, String, String, bool, String)> =
            Vec::new();
        for t in tools {
            let schema = serde_json::to_string(&t.input_schema).unwrap_or_else(|_| "{}".into());
            let annot = serde_json::to_string(&t.annotations).unwrap_or_else(|_| "{}".into());
            match existing_map.get(&t.name) {
                Some(ex) => {
                    let labels_match = ex.risk_overridden
                        || (ex.risk_label == t.risk_label && ex.injection_risk == t.injection_risk);
                    let unchanged = ex.reviewed_hash.is_some()
                        && ex.title == t.title
                        && ex.description == t.description
                        && ex.schema == schema
                        && ex.annot == annot
                        && ex.mutating == t.mutating
                        && ex.supports_dry_run == t.supports_dry_run
                        && labels_match;
                    if unchanged {
                        continue;
                    }
                    let reviewed: String = ex.reviewed_hash.clone().unwrap_or_else(|| {
                        tool_content_hash(ex.description.as_deref(), &ex.schema, &ex.annot)
                    });
                    // The pin guard lives IN the UPDATE: an admin `patch` landing
                    // between a separate read and this write would otherwise have
                    // its label overwritten while the row stays `risk_overridden`.
                    sqlx::query(
                        "UPDATE mcp_tools SET title=?, description=?, input_schema_json=?, annotations_json=?, \
                         risk_label = CASE WHEN risk_overridden = 1 THEN risk_label ELSE ? END, \
                         injection_risk = CASE WHEN risk_overridden = 1 THEN injection_risk ELSE ? END, \
                         mutating=?, supports_dry_run=?, reviewed_hash = COALESCE(reviewed_hash, ?), \
                         updated_at=? WHERE id=?",
                    )
                    .bind(&t.title).bind(&t.description).bind(&schema).bind(&annot)
                    .bind(&t.risk_label).bind(&t.injection_risk).bind(t.mutating as i64)
                    .bind(t.supports_dry_run as i64).bind(&reviewed).bind(&now).bind(&ex.id)
                    .execute(&mut *tx).await.map_err(dberr("update mcp tool"))?;
                }
                None => {
                    let (enabled, reviewed) = if first_discovery {
                        (
                            true,
                            tool_content_hash(t.description.as_deref(), &schema, &annot),
                        )
                    } else {
                        (false, String::new())
                    };
                    to_insert.push((new_id(), t, schema, annot, enabled, reviewed));
                }
            }
        }
        // Batch new tool inserts (16 binds per row -> 50 rows = 800 binds < SQLite 999 limit).
        for chunk in to_insert.chunks(50) {
            let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                "INSERT INTO mcp_tools (id, server_id, name, title, description, input_schema_json, annotations_json, risk_label, injection_risk, mutating, supports_dry_run, enabled, require_approval, risk_overridden, reviewed_hash, created_at, updated_at) ",
            );
            qb.push_values(chunk, |mut b, (id, t, schema, annot, enabled, reviewed)| {
                b.push_bind(id)
                    .push_bind(server_id)
                    .push_bind(&t.name)
                    .push_bind(&t.title)
                    .push_bind(&t.description)
                    .push_bind(schema)
                    .push_bind(annot)
                    .push_bind(&t.risk_label)
                    .push_bind(&t.injection_risk)
                    .push_bind(i64::from(t.mutating))
                    .push_bind(i64::from(t.supports_dry_run))
                    .push_bind(i64::from(*enabled))
                    // Dangerous tools default to require_approval on first discovery.
                    .push_bind(i64::from(t.risk_label == "dangerous"))
                    .push("0")
                    .push_bind(reviewed)
                    .push_bind(&now)
                    .push_bind(&now);
            });
            qb.build()
                .execute(&mut *tx)
                .await
                .map_err(dberr("insert mcp tools"))?;
        }
        tx.commit().await.map_err(dberr("commit mcp tools"))?;
        Ok(())
    }

    /// A person reviewed the tool's current description / schema: make it the
    /// baseline (clears `unreviewed` and `changed_since_review`).
    pub async fn acknowledge(&self, id: &Id) -> Result<McpTool> {
        // Hash the STORED text, exactly as discovery hashes it.
        let row = sqlx::query(
            "SELECT description, input_schema_json, annotations_json FROM mcp_tools WHERE id = ?",
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await
        .map_err(dberr("mcp tool"))?;
        let hash = tool_content_hash(
            row.get::<Option<String>, _>("description").as_deref(),
            &row.get::<String, _>("input_schema_json"),
            &row.get::<String, _>("annotations_json"),
        );
        sqlx::query("UPDATE mcp_tools SET reviewed_hash = ?, updated_at = ? WHERE id = ?")
            .bind(hash)
            .bind(fmt(Utc::now()))
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("acknowledge mcp tool"))?;
        self.get(id).await
    }

    pub async fn list_for_server(&self, server_id: &Id) -> Result<Vec<McpTool>> {
        let rows = sqlx::query(concat!(
            "SELECT ",
            mcp_tool_cols!(),
            " FROM mcp_tools WHERE server_id = ? ORDER BY name"
        ))
        .bind(server_id)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("mcp tools"))?;
        rows.iter().map(row_to_tool).collect()
    }

    pub async fn get(&self, id: &Id) -> Result<McpTool> {
        let r = sqlx::query(concat!(
            "SELECT ",
            mcp_tool_cols!(),
            " FROM mcp_tools WHERE id = ?"
        ))
        .bind(id)
        .fetch_one(&self.pool)
        .await
        .map_err(dberr("mcp tool"))?;
        row_to_tool(&r)
    }

    pub async fn get_by_name(&self, server_id: &Id, name: &str) -> Result<McpTool> {
        let r = sqlx::query(concat!(
            "SELECT ",
            mcp_tool_cols!(),
            " FROM mcp_tools WHERE server_id = ? AND name = ?"
        ))
        .bind(server_id)
        .bind(name)
        .fetch_one(&self.pool)
        .await
        .map_err(dberr("mcp tool"))?;
        row_to_tool(&r)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn patch(
        &self,
        id: &Id,
        enabled: Option<bool>,
        require_approval: Option<bool>,
        risk_label: Option<&str>,
        injection_risk: Option<&str>,
    ) -> Result<McpTool> {
        // ONE statement, so a failure never leaves the tool half-patched. A
        // human setting risk/injection pins it (risk_overridden=1) so
        // rediscovery never lowers it.
        sqlx::query(
            "UPDATE mcp_tools SET
                enabled = COALESCE(?, enabled),
                require_approval = COALESCE(?, require_approval),
                risk_label = COALESCE(?, risk_label),
                injection_risk = COALESCE(?, injection_risk),
                risk_overridden = CASE WHEN ? OR ? THEN 1 ELSE risk_overridden END,
                updated_at = ?
             WHERE id = ?",
        )
        .bind(enabled.map(i64::from))
        .bind(require_approval.map(i64::from))
        .bind(risk_label)
        .bind(injection_risk)
        .bind(risk_label.is_some())
        .bind(injection_risk.is_some())
        .bind(fmt(Utc::now()))
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("patch mcp tool"))?;
        let t = self.get(id).await?;
        // Switching on a tool that appeared after review IS its review.
        if enabled == Some(true) && t.unreviewed {
            return self.acknowledge(id).await;
        }
        Ok(t)
    }
}

// ===========================================================================
// Allowlist repo
// ===========================================================================

#[derive(Clone)]
pub struct McpAllowlistRepo {
    pool: DbPool,
}

impl McpAllowlistRepo {
    pub fn new(pool: impl Into<DbPool>) -> Self {
        let pool: DbPool = pool.into();
        Self { pool }
    }

    pub async fn list_for_ws(&self, ws: &Id) -> Result<Vec<McpAllowlistEntry>> {
        let rows = sqlx::query(concat!(
            "SELECT ",
            mcp_allowlist_cols!(),
            " FROM mcp_allowlist WHERE workspace_id = ?"
        ))
        .bind(ws)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("mcp allowlist"))?;
        Ok(rows
            .iter()
            .map(|r| McpAllowlistEntry {
                id: r.get("id"),
                workspace_id: r.get("workspace_id"),
                server_id: r.get("server_id"),
                tool_name: r.get("tool_name"),
                mode: r.get("mode"),
                created_by: r.get("created_by"),
                created_at: r.get("created_at"),
            })
            .collect())
    }

    /// Replace the entire allowlist for a workspace (bulk set from the UI).
    pub async fn replace_for_ws(
        &self,
        ws: &Id,
        entries: &[NewAllowlistEntry],
        created_by: &Id,
    ) -> Result<()> {
        let now = fmt(Utc::now());
        let mut tx = self.pool.begin().await.map_err(dberr("allowlist tx"))?;
        sqlx::query("DELETE FROM mcp_allowlist WHERE workspace_id = ?")
            .bind(ws)
            .execute(&mut *tx)
            .await
            .map_err(dberr("clear allowlist"))?;
        // 7 binds per row -> 120 rows = 840 binds (under SQLite's 999 limit).
        for chunk in entries.chunks(120) {
            let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                "INSERT INTO mcp_allowlist (id, workspace_id, server_id, tool_name, mode, created_by, created_at) ",
            );
            qb.push_values(chunk, |mut b, e| {
                b.push_bind(new_id())
                    .push_bind(ws)
                    .push_bind(&e.server_id)
                    .push_bind(&e.tool_name)
                    .push_bind(&e.mode)
                    .push_bind(created_by)
                    .push_bind(&now);
            });
            qb.build()
                .execute(&mut *tx)
                .await
                .map_err(dberr("insert allowlist"))?;
        }
        tx.commit().await.map_err(dberr("commit allowlist"))?;
        Ok(())
    }

    /// Resolve the effective allow/deny for (ws, server, tool). A `deny` (tool- or
    /// server-scoped) wins; else a matching `allow`; else `None` (caller falls back
    /// to the server's `default_tool_access`). Returns the matched mode.
    pub async fn resolve(&self, ws: &Id, server_id: &Id, tool: &str) -> Result<Option<String>> {
        let modes = self.modes_for(ws, server_id).await?;
        Ok(effective_mode(&modes, tool).map(str::to_string))
    }

    /// The `(tool, mode)` rows a workspace holds for one server, for
    /// [`effective_mode`] over several tools with one read.
    pub async fn modes_for(
        &self,
        ws: &Id,
        server_id: &Id,
    ) -> Result<Vec<(Option<String>, String)>> {
        let rows = sqlx::query(
            "SELECT tool_name, mode FROM mcp_allowlist WHERE workspace_id = ? AND server_id = ?",
        )
        .bind(ws)
        .bind(server_id)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("resolve allowlist"))?;
        Ok(rows
            .iter()
            .map(|r| (r.get("tool_name"), r.get("mode")))
            .collect())
    }
}

/// [`McpAllowlistRepo::resolve`] over rows already read: a `deny` wins, else a
/// matching `allow`, else `None`. A row without a tool names the whole server.
pub fn effective_mode(modes: &[(Option<String>, String)], tool: &str) -> Option<&'static str> {
    let mut allow = false;
    for (name, mode) in modes {
        if name.as_deref().is_some_and(|n| n != tool) {
            continue;
        }
        match mode.as_str() {
            "deny" => return Some("deny"),
            "allow" => allow = true,
            _ => {}
        }
    }
    allow.then_some("allow")
}

// ===========================================================================
// Policy repo
// ===========================================================================

fn row_to_policy(r: &sqlx::sqlite::SqliteRow) -> Result<McpPolicy> {
    Ok(McpPolicy {
        id: r.get("id"),
        workspace_id: r.get("workspace_id"),
        name: r.get("name"),
        enabled: r.get::<i64, _>("enabled") != 0,
        priority: r.get("priority"),
        match_json: json(&r.get::<String, _>("match_json"))?,
        effect: r.get("effect"),
        reason: r.get("reason"),
        created_by: r.get("created_by"),
        created_at: r.get("created_at"),
        updated_at: r.get("updated_at"),
    })
}

#[derive(Clone)]
pub struct McpPolicyRepo {
    pool: DbPool,
}

impl McpPolicyRepo {
    pub fn new(pool: impl Into<DbPool>) -> Self {
        let pool: DbPool = pool.into();
        Self { pool }
    }

    pub async fn create(&self, n: NewPolicy) -> Result<McpPolicy> {
        let id = new_id();
        let now = fmt(Utc::now());
        let m = serde_json::to_string(&n.match_json).unwrap_or_else(|_| "{}".into());
        sqlx::query(
            "INSERT INTO mcp_policies (id, workspace_id, name, enabled, priority, match_json, effect, reason, created_by, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id).bind(&n.workspace_id).bind(&n.name).bind(n.enabled as i64)
        .bind(n.priority).bind(&m).bind(&n.effect).bind(&n.reason).bind(&n.created_by)
        .bind(&now).bind(&now)
        .execute(&self.pool).await.map_err(dberr("create policy"))?;
        self.get(&id).await
    }

    pub async fn get(&self, id: &Id) -> Result<McpPolicy> {
        let r = sqlx::query(concat!(
            "SELECT ",
            mcp_policy_cols!(),
            " FROM mcp_policies WHERE id = ?"
        ))
        .bind(id)
        .fetch_one(&self.pool)
        .await
        .map_err(dberr("policy"))?;
        row_to_policy(&r)
    }

    /// Global policies (`workspace_id IS NULL`) plus, when `ws` is given, that
    /// workspace's rules. Ordered by priority for display.
    pub async fn list(&self, ws: Option<&Id>) -> Result<Vec<McpPolicy>> {
        let rows = match ws {
            Some(w) => sqlx::query(concat!(
                "SELECT ",
                mcp_policy_cols!(),
                " FROM mcp_policies WHERE workspace_id IS NULL OR workspace_id = ? ORDER BY priority, created_at"
            ))
            .bind(w)
            .fetch_all(&self.pool)
            .await,
            None => sqlx::query(concat!(
                "SELECT ",
                mcp_policy_cols!(),
                " FROM mcp_policies ORDER BY priority, created_at"
            ))
            .fetch_all(&self.pool)
            .await,
        }
        .map_err(dberr("policies"))?;
        rows.iter().map(row_to_policy).collect()
    }

    /// Rules that apply to a workspace's evaluation: global + that ws.
    pub async fn list_applicable(&self, ws: &str) -> Result<Vec<McpPolicy>> {
        let rows = sqlx::query(concat!(
            "SELECT ",
            mcp_policy_cols!(),
            " FROM mcp_policies WHERE enabled = 1 AND (workspace_id IS NULL OR workspace_id = ?) ORDER BY priority, created_at"
        ))
        .bind(ws)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("policies"))?;
        rows.iter().map(row_to_policy).collect()
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn update(
        &self,
        id: &Id,
        name: Option<&str>,
        enabled: Option<bool>,
        priority: Option<i64>,
        match_json: Option<&serde_json::Value>,
        effect: Option<&str>,
        reason: Option<&str>,
    ) -> Result<McpPolicy> {
        // ONE statement: a reader must never see the new `enabled`/`match_json`
        // with the old `effect` mid-PATCH, nor a failure leave it half-applied.
        let match_json =
            match_json.map(|v| serde_json::to_string(v).unwrap_or_else(|_| "{}".into()));
        sqlx::query(
            "UPDATE mcp_policies SET
                name = COALESCE(?, name),
                enabled = COALESCE(?, enabled),
                priority = COALESCE(?, priority),
                match_json = COALESCE(?, match_json),
                effect = COALESCE(?, effect),
                reason = COALESCE(?, reason),
                updated_at = ?
             WHERE id = ?",
        )
        .bind(name)
        .bind(enabled.map(i64::from))
        .bind(priority)
        .bind(match_json)
        .bind(effect)
        .bind(reason)
        .bind(fmt(Utc::now()))
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("update policy"))?;
        self.get(id).await
    }

    /// Import a ruleset in ONE transaction: when `replace`, first delete the
    /// rules of exactly the scopes the import targets (each policy's
    /// `workspace_id`; `None` = the global rules), then insert every policy.
    /// Any failure rolls the whole import back — the old ruleset stays.
    /// Workspaces the import does not mention keep their rules.
    pub async fn import(&self, policies: &[NewPolicy], replace: bool) -> Result<usize> {
        let now = fmt(Utc::now());
        let mut tx = self.pool.begin().await.map_err(dberr("policy import tx"))?;
        if replace {
            let mut scopes: Vec<Option<&Id>> =
                policies.iter().map(|p| p.workspace_id.as_ref()).collect();
            scopes.sort();
            scopes.dedup();
            for scope in scopes {
                sqlx::query("DELETE FROM mcp_policies WHERE workspace_id IS ?")
                    .bind(scope)
                    .execute(&mut *tx)
                    .await
                    .map_err(dberr("clear policies"))?;
            }
        }
        // 11 binds per row -> 80 rows = 880 binds (under SQLite's 999 limit).
        for chunk in policies.chunks(80) {
            let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                "INSERT INTO mcp_policies (id, workspace_id, name, enabled, priority, match_json, effect, reason, created_by, created_at, updated_at) ",
            );
            qb.push_values(chunk, |mut b, n| {
                let m = serde_json::to_string(&n.match_json).unwrap_or_else(|_| "{}".into());
                b.push_bind(new_id())
                    .push_bind(&n.workspace_id)
                    .push_bind(&n.name)
                    .push_bind(n.enabled as i64)
                    .push_bind(n.priority)
                    .push_bind(m)
                    .push_bind(&n.effect)
                    .push_bind(&n.reason)
                    .push_bind(&n.created_by)
                    .push_bind(&now)
                    .push_bind(&now);
            });
            qb.build()
                .execute(&mut *tx)
                .await
                .map_err(dberr("import policy"))?;
        }
        tx.commit().await.map_err(dberr("commit policy import"))?;
        Ok(policies.len())
    }

    pub async fn delete(&self, id: &Id) -> Result<()> {
        sqlx::query("DELETE FROM mcp_policies WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("delete policy"))?;
        Ok(())
    }
}

// ===========================================================================
// Call log (audit) repo + stats
// ===========================================================================

fn row_to_call_log(r: &sqlx::sqlite::SqliteRow) -> McpCallLogRow {
    McpCallLogRow {
        id: r.get("id"),
        workspace_id: r.get("workspace_id"),
        server_id: r.get("server_id"),
        server_name: r.get("server_name"),
        tool: r.get("tool"),
        direction: r.get("direction"),
        caller_user_id: r.get("caller_user_id"),
        caller_kind: r.get("caller_kind"),
        args_redacted_json: r.get("args_redacted_json"),
        decision: r.get("decision"),
        decision_reason: r.get("decision_reason"),
        risk_label: r.get("risk_label"),
        injection_risk: r.get("injection_risk"),
        dry_run: r.get::<i64, _>("dry_run") != 0,
        ok: r.get::<i64, _>("ok") != 0,
        error: r.get("error"),
        latency_ms: r.get("latency_ms"),
        bytes: r.get("bytes"),
        rows: r.get("rows"),
        approval_id: r.get("approval_id"),
        caller_session_id: r.get("caller_session_id"),
        created_at: r.get("created_at"),
    }
}

#[derive(Clone)]
pub struct McpCallLogRepo {
    pool: DbPool,
    on_write: Option<WriteHook>,
}

impl McpCallLogRepo {
    pub fn new(pool: impl Into<DbPool>) -> Self {
        let pool: DbPool = pool.into();
        Self {
            pool,
            on_write: None,
        }
    }

    /// Call `hook` after every row this repo inserts or finalizes, whichever
    /// caller did it (governed call, gateway, Otto's own outward tools).
    pub fn on_write(mut self, hook: Option<WriteHook>) -> Self {
        self.on_write = hook;
        self
    }

    fn written(&self) {
        if let Some(hook) = &self.on_write {
            hook();
        }
    }

    pub async fn insert(&self, e: NewCallLog) -> Result<String> {
        let id = new_id();
        let now = fmt(Utc::now());
        sqlx::query(
            "INSERT INTO mcp_call_log (id, workspace_id, server_id, server_name, tool, direction, caller_user_id, caller_kind, args_redacted_json, decision, decision_reason, risk_label, injection_risk, dry_run, ok, error, latency_ms, bytes, rows, approval_id, caller_session_id, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id).bind(&e.workspace_id).bind(&e.server_id).bind(&e.server_name)
        .bind(&e.tool).bind(&e.direction).bind(&e.caller_user_id).bind(&e.caller_kind)
        // Same bounded, tail-preserving shaping as `mcp_tool_calls` (r3-10-04):
        // this column had no cap at all.
        .bind(crate::mcp_audit::cap_args_json(&e.args_redacted_json)).bind(&e.decision).bind(&e.decision_reason)
        .bind(&e.risk_label).bind(&e.injection_risk).bind(e.dry_run as i64).bind(e.ok as i64)
        .bind(&e.error).bind(e.latency_ms).bind(e.bytes).bind(e.rows).bind(&e.approval_id)
        .bind(&e.caller_session_id).bind(&now)
        .execute(&self.pool).await.map_err(dberr("insert call log"))?;
        self.written();
        Ok(id)
    }

    /// Update an audit row with the execution outcome. Used by the invoke
    /// pipeline's fail-closed pattern: the row is inserted *before* the tool
    /// runs (so an audit-insert failure aborts the call), then finalized here.
    #[allow(clippy::too_many_arguments)]
    pub async fn finalize(
        &self,
        id: &str,
        ok: bool,
        error: Option<&str>,
        latency_ms: Option<i64>,
        bytes: Option<i64>,
        rows: Option<i64>,
    ) -> Result<()> {
        sqlx::query(
            "UPDATE mcp_call_log SET ok = ?, error = ?, latency_ms = ?, bytes = ?, rows = ? WHERE id = ?",
        )
        .bind(ok as i64)
        .bind(error)
        .bind(latency_ms)
        .bind(bytes)
        .bind(rows)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("finalize call log"))?;
        self.written();
        Ok(())
    }

    /// Rewrite a pre-execution audit row's decision — the invoke pipeline's
    /// pre-execution RE-CHECK denying a call that was inserted as
    /// `allowed`/`approved` must leave ONE row saying `denied`, not a false
    /// "allowed" row next to a second "denied" one.
    pub async fn finalize_decision(&self, id: &str, decision: &str, reason: &str) -> Result<()> {
        sqlx::query(
            "UPDATE mcp_call_log SET decision = ?, decision_reason = ?, ok = 0 WHERE id = ?",
        )
        .bind(decision)
        .bind(reason)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("finalize call log decision"))?;
        self.written();
        Ok(())
    }

    pub async fn list(&self, q: &CallLogQuery) -> Result<Vec<McpCallLogRow>> {
        // Build a parameterized query honoring the workspace restriction (so a
        // non-root caller only sees logs for workspaces they can access).
        let mut sql = format!("SELECT {MCP_CALL_LOG_COLS} FROM mcp_call_log WHERE 1=1");
        if let Some(ids) = &q.workspace_ids {
            if ids.is_empty() {
                return Ok(vec![]); // no accessible workspaces => nothing
            }
            let placeholders = ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
            sql.push_str(&format!(
                " AND (workspace_id IN ({placeholders}) OR {})",
                null_ws_clause(q.caller_user_id.is_some())
            ));
        }
        if q.server_id.is_some() {
            sql.push_str(" AND server_id = ?");
        }
        if q.tool.is_some() {
            sql.push_str(if q.rule_id.is_some() {
                " AND tool IN (?, ?)"
            } else {
                " AND tool = ?"
            });
        }
        if q.rule_id.is_some() {
            // audit_reason always ends in this exact marker. Substring or
            // LIKE matching would let one rule's name match a different ID.
            sql.push_str(
                " AND decision = 'auto_approved' AND substr(decision_reason, -length(?)) = ?",
            );
        }
        if q.decision.is_some() {
            sql.push_str(" AND decision = ?");
        }
        sql.push_str(" ORDER BY created_at DESC LIMIT ? OFFSET ?");
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()));
        if let Some(ids) = &q.workspace_ids {
            for id in ids {
                query = query.bind(id);
            }
            if let Some(me) = &q.caller_user_id {
                query = query.bind(me);
            }
        }
        if let Some(v) = &q.server_id {
            query = query.bind(v);
        }
        if let Some(v) = &q.tool {
            query = query.bind(v);
            if q.rule_id.is_some() {
                query = query.bind(v.trim_start_matches("otto."));
            }
        }
        if let Some(id) = &q.rule_id {
            let suffix = format!("[rule {id}]");
            query = query.bind(suffix.clone()).bind(suffix);
        }
        if let Some(v) = &q.decision {
            query = query.bind(v);
        }
        let limit = if q.limit <= 0 { 200 } else { q.limit.min(1000) };
        query = query.bind(limit).bind(q.offset.max(0));
        let rows = query
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("call log list"))?;
        Ok(rows.iter().map(row_to_call_log).collect())
    }

    /// Per-tool aggregates over the executed (non-denied) calls. With
    /// `workspace_ids` (a non-root caller), `caller_user_id` scopes the
    /// workspace-less `otto.*` rows to that user's own calls (see
    /// [`CallLogQuery::caller_user_id`]).
    pub async fn stats(
        &self,
        workspace_ids: Option<&[String]>,
        caller_user_id: Option<&str>,
    ) -> Result<Vec<McpToolStats>> {
        let mut sql = String::from(
            "SELECT server_id, server_name, tool,
                    COUNT(*) AS calls,
                    SUM(CASE WHEN ok = 0 THEN 1 ELSE 0 END) AS errors,
                    COALESCE(AVG(latency_ms), 0.0) AS avg_latency,
                    COALESCE(MAX(latency_ms), 0) AS max_latency,
                    SUM(COALESCE(bytes,0)) AS total_bytes,
                    COALESCE(AVG(bytes), 0.0) AS avg_bytes,
                    MAX(created_at) AS last_called
             FROM mcp_call_log
             WHERE decision != 'denied' AND decision != 'pending_approval' AND decision != 'dry_run' AND dry_run = 0",
        );
        if let Some(ids) = workspace_ids {
            if ids.is_empty() {
                return Ok(vec![]);
            }
            let ph = ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
            sql.push_str(&format!(
                " AND (workspace_id IN ({ph}) OR {})",
                null_ws_clause(caller_user_id.is_some())
            ));
        }
        sql.push_str(" GROUP BY server_id, tool ORDER BY calls DESC");
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()));
        if let Some(ids) = workspace_ids {
            for id in ids {
                query = query.bind(id);
            }
            if let Some(me) = caller_user_id {
                query = query.bind(me);
            }
        }
        let rows = query
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("call log stats"))?;
        Ok(rows
            .iter()
            .map(|r| {
                let calls: i64 = r.get("calls");
                let errors: i64 = r.get("errors");
                McpToolStats {
                    server_id: r.get("server_id"),
                    server_name: r.get("server_name"),
                    tool: r.get("tool"),
                    calls,
                    errors,
                    error_rate: if calls > 0 {
                        errors as f64 / calls as f64
                    } else {
                        0.0
                    },
                    avg_latency_ms: r.get::<f64, _>("avg_latency"),
                    max_latency_ms: r.get::<i64, _>("max_latency"),
                    total_bytes: r.get::<i64, _>("total_bytes"),
                    avg_bytes: r.get::<f64, _>("avg_bytes"),
                    last_called_at: r.get("last_called"),
                }
            })
            .collect())
    }
}

/// The NULL-workspace branch of a non-root audit/stats filter. Rows of a
/// managed server (`server_id` set) stay visible here — the handler checks the
/// server's own ACL per row; a workspace-less `otto.*` row (`server_id IS
/// NULL`) is the caller's own only (one `?` bound to the caller's user id).
fn null_ws_clause(scoped_to_caller: bool) -> &'static str {
    if scoped_to_caller {
        "(workspace_id IS NULL AND (server_id IS NOT NULL OR caller_user_id = ?))"
    } else {
        "workspace_id IS NULL"
    }
}

// ===========================================================================
// Approval queue repo
// ===========================================================================

fn row_to_approval(r: &sqlx::sqlite::SqliteRow) -> McpApproval {
    McpApproval {
        id: r.get("id"),
        workspace_id: r.get("workspace_id"),
        kind: r.get("kind"),
        server_id: r.get("server_id"),
        server_name: r.get("server_name"),
        tool: r.get("tool"),
        title: r.get("title"),
        detail: r.get("detail"),
        args_redacted_json: r.get("args_redacted_json"),
        risk_label: r.get("risk_label"),
        status: r.get("status"),
        requested_by: r.get("requested_by"),
        requested_by_kind: r.get("requested_by_kind"),
        requested_by_session_id: r.get("requested_by_session_id"),
        decided_by: r.get("decided_by"),
        decision_note: r.get("decision_note"),
        created_at: r.get("created_at"),
        decided_at: r.get("decided_at"),
        consumed_at: r.get("consumed_at"),
        expires_at: r.get("expires_at"),
    }
}

/// One `mcp_approvals` state change, handed to the process-wide hook (see
/// [`set_approval_change_hook`]). `approval_id` is `None` for a bulk expiry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalChange {
    pub approval_id: Option<Id>,
    pub workspace_id: Option<String>,
    pub status: String,
}

type ApprovalHook = Box<dyn Fn(ApprovalChange) + Send + Sync>;
static APPROVAL_HOOK: std::sync::OnceLock<ApprovalHook> = std::sync::OnceLock::new();

/// Install the process-wide approval-change hook (first call wins). `ottod`
/// points it at the event bus (`mcp_approval_changed`), so every writer —
/// the governance pipeline, the outward MCP server, the assistant, the live
/// browser — pushes the change without each call site knowing about events.
/// The repo is constructed ad hoc in many places, hence a hook, not a field.
pub fn set_approval_change_hook(f: impl Fn(ApprovalChange) + Send + Sync + 'static) {
    let _ = APPROVAL_HOOK.set(Box::new(f));
}

fn approval_changed(approval_id: Option<&str>, workspace_id: Option<&str>, status: &str) {
    if let Some(hook) = APPROVAL_HOOK.get() {
        hook(ApprovalChange {
            approval_id: approval_id.map(str::to_string),
            workspace_id: workspace_id.map(str::to_string),
            status: status.to_string(),
        });
    }
}

#[derive(Clone)]
pub struct McpApprovalRepo {
    pool: DbPool,
}

impl McpApprovalRepo {
    pub fn new(pool: impl Into<DbPool>) -> Self {
        let pool: DbPool = pool.into();
        Self { pool }
    }

    pub async fn create(&self, n: NewApproval) -> Result<McpApproval> {
        let id = new_id();
        let now = fmt(Utc::now());
        sqlx::query(
            "INSERT INTO mcp_approvals (id, workspace_id, kind, server_id, server_name, tool, title, detail, args_redacted_json, args_hash, risk_label, status, requested_by, requested_by_kind, requested_by_session_id, created_at, expires_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'pending', ?, ?, ?, ?, ?)",
        )
        .bind(&id).bind(&n.workspace_id).bind(&n.kind).bind(&n.server_id).bind(&n.server_name)
        .bind(&n.tool).bind(&n.title).bind(&n.detail).bind(&n.args_redacted_json).bind(&n.args_hash)
        .bind(&n.risk_label).bind(&n.requested_by).bind(&n.requested_by_kind)
        .bind(&n.requested_by_session_id).bind(&now)
        .bind(&n.expires_at)
        .execute(&self.pool).await.map_err(dberr("create approval"))?;
        let row = self.get(&id).await?;
        approval_changed(Some(&row.id), row.workspace_id.as_deref(), &row.status);
        Ok(row)
    }

    /// Atomically reuse an existing unexpired pending approval for the exact
    /// `(workspace_id, server_id, tool, args_hash, requested_by, requested_by_session_id)`
    /// tuple, or insert a new pending approval if none exists.
    /// Returns `(approval, created_new)`.
    pub async fn create_or_reuse_pending(&self, n: NewApproval) -> Result<(McpApproval, bool)> {
        let now = fmt(Utc::now());
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(dberr("create or reuse approval tx"))?;
        if let Some(existing) = sqlx::query(concat!(
            "SELECT ",
            mcp_approval_cols!(),
            " FROM mcp_approvals
             WHERE status = 'pending'
               AND tool IS ? AND args_hash IS ? AND requested_by IS ?
               AND requested_by_session_id IS ?
               AND server_id IS ?
               AND workspace_id IS ?
               AND (expires_at IS NULL OR expires_at > ?)
             ORDER BY created_at DESC LIMIT 1"
        ))
        .bind(&n.tool)
        .bind(&n.args_hash)
        .bind(&n.requested_by)
        .bind(&n.requested_by_session_id)
        .bind(&n.server_id)
        .bind(&n.workspace_id)
        .bind(&now)
        .fetch_optional(&mut *tx)
        .await
        .map_err(dberr("find pending approval"))?
        {
            let row = row_to_approval(&existing);
            tx.commit().await.map_err(dberr("commit reuse approval"))?;
            return Ok((row, false));
        }
        let id = new_id();
        sqlx::query(
            "INSERT INTO mcp_approvals (id, workspace_id, kind, server_id, server_name, tool, title, detail, args_redacted_json, args_hash, risk_label, status, requested_by, requested_by_kind, requested_by_session_id, created_at, expires_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'pending', ?, ?, ?, ?, ?)",
        )
        .bind(&id).bind(&n.workspace_id).bind(&n.kind).bind(&n.server_id).bind(&n.server_name)
        .bind(&n.tool).bind(&n.title).bind(&n.detail).bind(&n.args_redacted_json).bind(&n.args_hash)
        .bind(&n.risk_label).bind(&n.requested_by).bind(&n.requested_by_kind)
        .bind(&n.requested_by_session_id).bind(&now)
        .bind(&n.expires_at)
        .execute(&mut *tx).await.map_err(dberr("create approval"))?;
        let r = sqlx::query(concat!(
            "SELECT ",
            mcp_approval_cols!(),
            " FROM mcp_approvals WHERE id = ?"
        ))
        .bind(&id)
        .fetch_one(&mut *tx)
        .await
        .map_err(dberr("approval"))?;
        let row = row_to_approval(&r);
        tx.commit().await.map_err(dberr("commit create approval"))?;
        approval_changed(Some(&row.id), row.workspace_id.as_deref(), &row.status);
        Ok((row, true))
    }

    pub async fn get(&self, id: &Id) -> Result<McpApproval> {
        let r = sqlx::query(concat!(
            "SELECT ",
            mcp_approval_cols!(),
            " FROM mcp_approvals WHERE id = ?"
        ))
        .bind(id)
        .fetch_one(&self.pool)
        .await
        .map_err(dberr("approval"))?;
        Ok(row_to_approval(&r))
    }

    /// The pending approvals a session's calls are waiting on (a workflow
    /// step's thread shows "Needs you" for them), oldest first.
    pub async fn pending_for_session(&self, session_id: &str) -> Result<Vec<McpApproval>> {
        let now = fmt(Utc::now());
        let rows = sqlx::query(concat!(
            "SELECT ",
            mcp_approval_cols!(),
            " FROM mcp_approvals WHERE requested_by_session_id = ? \
             AND status = 'pending' AND (expires_at IS NULL OR expires_at > ?) \
             ORDER BY created_at"
        ))
        .bind(session_id)
        .bind(&now)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("pending approvals"))?;
        Ok(rows.iter().map(row_to_approval).collect())
    }

    /// Pending approvals across multiple sessions in one batched query
    /// (ordered oldest first by `created_at`).
    pub async fn pending_for_sessions(&self, session_ids: &[Id]) -> Result<Vec<McpApproval>> {
        if session_ids.is_empty() {
            return Ok(Vec::new());
        }
        let now = fmt(Utc::now());
        let mut out = Vec::new();
        for chunk in session_ids.chunks(400) {
            let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(concat!(
                "SELECT ",
                mcp_approval_cols!(),
                " FROM mcp_approvals WHERE status = 'pending' AND requested_by_session_id IN ("
            ));
            let mut sep = qb.separated(", ");
            for id in chunk {
                sep.push_bind(id.as_str());
            }
            qb.push(") AND (expires_at IS NULL OR expires_at > ")
                .push_bind(&now)
                .push(") ORDER BY created_at");
            let rows = qb
                .build()
                .fetch_all(&self.pool)
                .await
                .map_err(dberr("pending approvals"))?;
            out.extend(rows.iter().map(row_to_approval));
        }
        if session_ids.len() > 400 {
            out.sort_by(|a, b| a.created_at.cmp(&b.created_at));
        }
        Ok(out)
    }

    /// Read recent card statuses together with outstanding cards aged out of
    /// the activity ring. Both collections fit in one bounded statement.
    pub async fn personal_agent_activity_approvals(
        &self,
        workspace_id: &str,
        agent_id: &str,
        recent_ids: &[String],
    ) -> Result<Vec<McpApproval>> {
        const APPROVAL_P_COLS: &str = "p.id, p.workspace_id, p.kind, p.server_id, p.server_name, \
            p.tool, p.title, p.detail, p.args_redacted_json, p.risk_label, p.status, \
            p.requested_by, p.requested_by_kind, p.requested_by_session_id, p.decided_by, \
            p.decision_note, p.created_at, p.decided_at, p.consumed_at, p.expires_at";
        const APPROVAL_A_COLS: &str = "a.id, a.workspace_id, a.kind, a.server_id, a.server_name, \
            a.tool, a.title, a.detail, a.args_redacted_json, a.risk_label, a.status, \
            a.requested_by, a.requested_by_kind, a.requested_by_session_id, a.decided_by, \
            a.decision_note, a.created_at, a.decided_at, a.consumed_at, a.expires_at";
        let sql = format!(
            "WITH recent AS (SELECT value AS id FROM json_each(?)),
                  pending AS (
                      SELECT {APPROVAL_P_COLS} FROM mcp_approvals p
                      LEFT JOIN sessions s ON s.id = p.requested_by_session_id
                      LEFT JOIN agent_runtime_sessions r ON r.id = p.requested_by_session_id
                      WHERE p.workspace_id = ? AND p.status = 'pending'
                        AND (p.expires_at IS NULL OR p.expires_at > ?)
                        AND (CASE WHEN json_valid(s.meta_json) THEN json_extract(s.meta_json, '$.personal_agent') END = ?
                             OR CASE WHEN json_valid(r.meta) THEN json_extract(r.meta, '$.personal_agent') END = ?)
                      ORDER BY p.created_at DESC LIMIT 200
                  )
             SELECT {APPROVAL_A_COLS} FROM mcp_approvals a JOIN recent ON a.id = recent.id
             UNION ALL SELECT {MCP_APPROVAL_COLS} FROM pending WHERE id NOT IN (SELECT id FROM recent)
             ORDER BY created_at DESC"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(serde_json::json!(recent_ids).to_string())
            .bind(workspace_id)
            .bind(fmt(Utc::now()))
            .bind(agent_id)
            .bind(agent_id)
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("personal agent approvals"))?;
        Ok(rows.iter().map(row_to_approval).collect())
    }

    /// Several approvals in chunked statements (perf W4: the personal-agent
    /// activity feed did one `get` per waiting item; chunked at 500 so large
    /// lists never exceed SQLite's bind-variable limit). Missing ids are simply
    /// absent; order is unspecified.
    pub async fn get_many(&self, ids: &[String]) -> Result<Vec<McpApproval>> {
        if ids.is_empty() {
            return Ok(vec![]);
        }
        let mut out = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(500) {
            let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(concat!(
                "SELECT ",
                mcp_approval_cols!(),
                " FROM mcp_approvals WHERE id IN ("
            ));
            let mut sep = qb.separated(", ");
            for id in chunk {
                sep.push_bind(id.as_str());
            }
            qb.push(")");
            let rows = qb
                .build()
                .fetch_all(&self.pool)
                .await
                .map_err(dberr("approvals"))?;
            out.extend(rows.iter().map(row_to_approval));
        }
        Ok(out)
    }

    pub async fn list(
        &self,
        workspace_ids: Option<&[String]>,
        status: Option<&str>,
        limit: i64,
    ) -> Result<Vec<McpApproval>> {
        self.list_page(workspace_ids, status, limit, 0, None).await
    }

    pub async fn list_page(
        &self,
        workspace_ids: Option<&[String]>,
        status: Option<&str>,
        limit: i64,
        offset: i64,
        before: Option<(&str, &str)>,
    ) -> Result<Vec<McpApproval>> {
        if status == Some("expired") {
            let _ = self.expire_stale().await;
        }
        let now = fmt(Utc::now());
        let mut sql = format!("SELECT {MCP_APPROVAL_COLS} FROM mcp_approvals WHERE 1=1");
        if let Some(ids) = workspace_ids {
            if ids.is_empty() {
                return Ok(vec![]);
            }
            let ph = ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
            sql.push_str(&format!(
                " AND (workspace_id IN ({ph}) OR workspace_id IS NULL)"
            ));
        }
        if status.is_some() {
            sql.push_str(" AND status = ?");
        }
        if status == Some("pending") {
            sql.push_str(" AND (expires_at IS NULL OR expires_at > ?)");
        }
        if before.is_some() {
            sql.push_str(" AND (created_at, id) < (?, ?)");
        }
        sql.push_str(" ORDER BY created_at DESC, id DESC LIMIT ? OFFSET ?");
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()));
        if let Some(ids) = workspace_ids {
            for id in ids {
                query = query.bind(id);
            }
        }
        if let Some(s) = status {
            query = query.bind(s);
        }
        if status == Some("pending") {
            query = query.bind(&now);
        }
        if let Some((created_at, id)) = before {
            query = query.bind(created_at).bind(id);
        }
        query = query
            .bind(if limit <= 0 { 200 } else { limit.min(1000) })
            .bind(if before.is_some() { 0 } else { offset.max(0) });
        let rows = query
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("approvals"))?;
        Ok(rows.iter().map(row_to_approval).collect())
    }

    /// Approval counts grouped by `(server_id, tool)` — what
    /// `GET /mcp/approvals/count` needs to apply the per-(server, tool)
    /// visibility check without loading (up to 200) whole rows just to count
    /// them (perf2/10-mcp R7). Same workspace scoping as [`Self::list`]; no
    /// row cap (one group per distinct pair).
    pub async fn count_by_server_tool(
        &self,
        workspace_ids: Option<&[String]>,
        status: Option<&str>,
    ) -> Result<Vec<(Option<String>, Option<String>, i64)>> {
        if status == Some("expired") {
            let _ = self.expire_stale().await;
        }
        let now = fmt(Utc::now());
        let mut sql =
            String::from("SELECT server_id, tool, COUNT(*) AS n FROM mcp_approvals WHERE 1=1");
        if let Some(ids) = workspace_ids {
            if ids.is_empty() {
                return Ok(vec![]);
            }
            let ph = ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
            sql.push_str(&format!(
                " AND (workspace_id IN ({ph}) OR workspace_id IS NULL)"
            ));
        }
        if status.is_some() {
            sql.push_str(" AND status = ?");
        }
        if status == Some("pending") {
            sql.push_str(" AND (expires_at IS NULL OR expires_at > ?)");
        }
        sql.push_str(" GROUP BY server_id, tool");
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()));
        if let Some(ids) = workspace_ids {
            for id in ids {
                query = query.bind(id);
            }
        }
        if let Some(s) = status {
            query = query.bind(s);
        }
        if status == Some("pending") {
            query = query.bind(&now);
        }
        let rows = query
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("approval counts"))?;
        Ok(rows
            .iter()
            .map(|r| (r.get("server_id"), r.get("tool"), r.get("n")))
            .collect())
    }

    /// Decide an approval. Enforces: still pending, unexpired, and approver != requester
    /// (separation of duties) unless the request was raised by an agent acting
    /// on that user's behalf — see [`McpApproval::requester_may_decide`].
    /// Returns the updated row.
    pub async fn decide(
        &self,
        id: &Id,
        approved: bool,
        decided_by: &str,
        note: Option<&str>,
    ) -> Result<McpApproval> {
        let cur = self.get(id).await?;
        let now = fmt(Utc::now());
        if cur.status != "pending" {
            return Err(otto_core::Error::Conflict(format!(
                "approval is already {}",
                cur.status
            )));
        }
        if cur
            .expires_at
            .as_deref()
            .is_some_and(|exp| exp <= now.as_str())
        {
            let expired = sqlx::query(
                "UPDATE mcp_approvals SET status = 'expired' \
                 WHERE id = ? AND status = 'pending' AND expires_at IS NOT NULL AND expires_at <= ?",
            )
            .bind(id)
            .bind(&now)
            .execute(&self.pool)
            .await
            .map_err(dberr("expire approval"))?;
            if expired.rows_affected() == 1 {
                approval_changed(Some(&cur.id), cur.workspace_id.as_deref(), "expired");
            }
            return Err(otto_core::Error::Conflict("approval has expired".into()));
        }
        if cur.requested_by.as_deref() == Some(decided_by) && !cur.requester_may_decide() {
            return Err(otto_core::Error::Invalid(
                "the requester cannot approve their own request (separation of duties)".into(),
            ));
        }
        let status = if approved { "approved" } else { "denied" };
        let changed = sqlx::query(
            "UPDATE mcp_approvals SET status = ?, decided_by = ?, decision_note = ?, decided_at = ? \
             WHERE id = ? AND status = 'pending' AND (expires_at IS NULL OR expires_at > ?)",
        )
        .bind(status)
        .bind(decided_by)
        .bind(note)
        .bind(&now)
        .bind(id)
        .bind(&now)
        .execute(&self.pool)
        .await
        .map_err(dberr("decide approval"))?;
        if changed.rows_affected() != 1 {
            let latest = self.get(id).await?;
            if latest.status == "pending"
                && latest
                    .expires_at
                    .as_deref()
                    .is_some_and(|exp| exp <= now.as_str())
            {
                let expired = sqlx::query(
                    "UPDATE mcp_approvals SET status = 'expired' \
                     WHERE id = ? AND status = 'pending' AND expires_at IS NOT NULL AND expires_at <= ?",
                )
                .bind(id)
                .bind(&now)
                .execute(&self.pool)
                .await
                .map_err(dberr("expire approval"))?;
                if expired.rows_affected() == 1 {
                    approval_changed(Some(&latest.id), latest.workspace_id.as_deref(), "expired");
                }
                return Err(otto_core::Error::Conflict("approval has expired".into()));
            }
            return Err(otto_core::Error::Conflict(if latest.status == "expired" {
                "approval has expired".into()
            } else {
                "approval was already decided".into()
            }));
        }
        let row = self.get(id).await?;
        approval_changed(Some(&row.id), row.workspace_id.as_deref(), &row.status);
        Ok(row)
    }

    /// Find an approved-and-unconsumed approval that binds to exactly this call:
    /// same (server, tool, workspace), matching `args_hash`, not expired. Used by
    /// the invoke gate. Returns the approval id if a usable one exists.
    pub async fn find_usable(
        &self,
        workspace_id: Option<&str>,
        server_id: Option<&str>,
        tool: &str,
        args_hash: &str,
        requested_by: Option<&str>,
    ) -> Result<Option<String>> {
        self.find_usable_in(workspace_id, server_id, tool, args_hash, requested_by, None)
            .await
    }

    /// [`Self::find_usable`], additionally bound to the requesting agent
    /// SESSION when `session` is `Some(Some(id))` (`Some(None)`: a card no
    /// session raised — a human caller). A sibling session of the same owner
    /// must not spend an approval a human granted for another session's call.
    pub async fn find_usable_in(
        &self,
        workspace_id: Option<&str>,
        server_id: Option<&str>,
        tool: &str,
        args_hash: &str,
        requested_by: Option<&str>,
        session: Option<Option<&str>>,
    ) -> Result<Option<String>> {
        let now = fmt(Utc::now());
        let r = sqlx::query(
            "SELECT id FROM mcp_approvals
             WHERE status = 'approved' AND consumed_at IS NULL
               AND tool = ? AND args_hash = ? AND requested_by IS ?
               AND (? = 0 OR requested_by_session_id IS ?)
               AND (server_id IS ? OR server_id = ?)
               AND (workspace_id IS ? OR workspace_id = ?)
               AND (expires_at IS NULL OR expires_at > ?)
             ORDER BY decided_at DESC LIMIT 1",
        )
        .bind(tool)
        .bind(args_hash)
        .bind(requested_by)
        .bind(i64::from(session.is_some()))
        .bind(session.flatten())
        .bind(server_id)
        .bind(server_id)
        .bind(workspace_id)
        .bind(workspace_id)
        .bind(&now)
        .fetch_optional(&self.pool)
        .await
        .map_err(dberr("find approval"))?;
        Ok(r.map(|row| row.get::<String, _>("id")))
    }

    /// Find a still-PENDING, unexpired approval for exactly this call — same
    /// (server, tool, workspace, args hash) raised by the same requester. The
    /// invoke gate reuses it instead of filing a duplicate card every time a
    /// waiting agent retries (the `pending_approval` envelope tells it to
    /// resubmit), so one call is one card however often it is polled.
    pub async fn find_pending(
        &self,
        workspace_id: Option<&str>,
        server_id: Option<&str>,
        tool: &str,
        args_hash: &str,
        requested_by: &str,
    ) -> Result<Option<String>> {
        self.find_pending_in(workspace_id, server_id, tool, args_hash, requested_by, None)
            .await
    }

    /// [`Self::find_pending`] bound to the requesting session (see
    /// [`Self::find_usable_in`]): one session's retry reuses ITS card, never
    /// a sibling session's.
    pub async fn find_pending_in(
        &self,
        workspace_id: Option<&str>,
        server_id: Option<&str>,
        tool: &str,
        args_hash: &str,
        requested_by: &str,
        session: Option<Option<&str>>,
    ) -> Result<Option<String>> {
        let now = fmt(Utc::now());
        let r = sqlx::query(
            "SELECT id FROM mcp_approvals
             WHERE status = 'pending'
               AND tool = ? AND args_hash = ? AND requested_by = ?
               AND (? = 0 OR requested_by_session_id IS ?)
               AND (server_id IS ? OR server_id = ?)
               AND (workspace_id IS ? OR workspace_id = ?)
               AND (expires_at IS NULL OR expires_at > ?)
             ORDER BY created_at DESC LIMIT 1",
        )
        .bind(tool)
        .bind(args_hash)
        .bind(requested_by)
        .bind(i64::from(session.is_some()))
        .bind(session.flatten())
        .bind(server_id)
        .bind(server_id)
        .bind(workspace_id)
        .bind(workspace_id)
        .bind(&now)
        .fetch_optional(&self.pool)
        .await
        .map_err(dberr("find pending approval"))?;
        Ok(r.map(|row| row.get::<String, _>("id")))
    }

    /// Mark an approval consumed (single-use). Returns true if it transitioned
    /// from `approved` to `consumed` (false if it was already consumed — a replay).
    pub async fn consume(&self, id: &str) -> Result<bool> {
        let res = sqlx::query(
            "UPDATE mcp_approvals SET status = 'consumed', consumed_at = ? WHERE id = ? AND status = 'approved' AND consumed_at IS NULL AND (expires_at IS NULL OR expires_at > ?)",
        )
        .bind(fmt(Utc::now()))
        .bind(id)
        .bind(fmt(Utc::now()))
        .execute(&self.pool)
        .await
        .map_err(dberr("consume approval"))?;
        let consumed = res.rows_affected() == 1;
        if consumed {
            approval_changed(Some(id), None, "consumed");
        }
        Ok(consumed)
    }

    /// Expire pending approvals past their `expires_at` (best-effort housekeeping).
    pub async fn expire_stale(&self) -> Result<u64> {
        let now = fmt(Utc::now());
        let res = sqlx::query(
            "UPDATE mcp_approvals SET status = 'expired' WHERE status = 'pending' AND expires_at IS NOT NULL AND expires_at <= ?",
        )
        .bind(&now)
        .execute(&self.pool)
        .await
        .map_err(dberr("expire approvals"))?;
        let n = res.rows_affected();
        if n > 0 {
            approval_changed(None, None, "expired");
        }
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

    async fn mem_pool() -> DbPool {
        let opts = SqliteConnectOptions::new()
            .in_memory(true)
            .foreign_keys(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .unwrap();
        crate::migrator().run(&pool).await.unwrap();
        pool.into()
    }

    async fn seed(pool: &DbPool) -> (Id, Id) {
        let user = new_id();
        let ws = new_id();
        let now = fmt(Utc::now());
        sqlx::query("INSERT INTO users (id, username, password_hash, display_name, is_root, created_at) VALUES (?, 'u', 'x', 'U', 0, ?)")
            .bind(&user).bind(&now).execute(pool).await.unwrap();
        sqlx::query(
            "INSERT INTO workspaces (id, name, root_path, created_at) VALUES (?, 'w', '/tmp', ?)",
        )
        .bind(&ws)
        .bind(&now)
        .execute(pool)
        .await
        .unwrap();
        (ws, user)
    }

    async fn mk_server(pool: &DbPool, ws: &Id, user: &Id) -> McpServerDetail {
        let repo = McpRegistryRepo::new(pool.clone());
        repo.create(NewServerRow {
            workspace_id: ws.clone(),
            name: "test".into(),
            transport: "stdio".into(),
            command: "echo".into(),
            args: vec!["hi".into()],
            env: BTreeMap::new(),
            url: None,
            description: None,
            headers: BTreeMap::new(),
            secret_ref: None,
            secret_env_keys: vec![],
            secret_header_keys: vec![],
            injection_risk: "low".into(),
            default_tool_access: "allow".into(),
            enabled: true,
            created_by: user.clone(),
        })
        .await
        .unwrap()
    }

    fn policy(ws: Option<&Id>, name: &str, by: &Id) -> NewPolicy {
        NewPolicy {
            workspace_id: ws.cloned(),
            name: name.into(),
            enabled: true,
            priority: 100,
            match_json: serde_json::json!({}),
            effect: "deny".into(),
            reason: None,
            created_by: by.clone(),
        }
    }

    /// A replace-import clears only the scopes it targets, and a failing row
    /// rolls the whole import back (it used to delete every rule first, one
    /// by one, then stop at the first bad row with the ruleset gone).
    #[tokio::test]
    async fn policy_import_replaces_only_its_scopes_atomically() {
        let pool = mem_pool().await;
        let (ws1, user) = seed(&pool).await;
        let ws2 = new_id();
        sqlx::query(
            "INSERT INTO workspaces (id, name, root_path, created_at) VALUES (?, 'w2', '/tmp', ?)",
        )
        .bind(&ws2)
        .bind(fmt(Utc::now()))
        .execute(&pool)
        .await
        .unwrap();
        let repo = McpPolicyRepo::new(pool.clone());
        for p in [
            policy(None, "global", &user),
            policy(Some(&ws1), "ws1-old", &user),
            policy(Some(&ws2), "ws2-old", &user),
        ] {
            repo.create(p).await.unwrap();
        }
        let names = |rows: Vec<McpPolicy>| {
            let mut n: Vec<String> = rows.into_iter().map(|p| p.name).collect();
            n.sort();
            n
        };

        let n = repo
            .import(&[policy(Some(&ws1), "ws1-new", &user)], true)
            .await
            .unwrap();
        assert_eq!(n, 1);
        assert_eq!(
            names(repo.list(None).await.unwrap()),
            ["global", "ws1-new", "ws2-old"]
        );

        // The second row's creator does not exist (FK): nothing changes.
        let ghost: Id = "no-such-user".into();
        let bad = [
            policy(Some(&ws2), "ws2-new", &user),
            policy(Some(&ws2), "ws2-broken", &ghost),
        ];
        assert!(repo.import(&bad, true).await.is_err());
        assert_eq!(
            names(repo.list(None).await.unwrap()),
            ["global", "ws1-new", "ws2-old"]
        );

        // A merge import (replace=false) deletes nothing.
        repo.import(&[policy(None, "global-2", &user)], false)
            .await
            .unwrap();
        assert_eq!(repo.list(None).await.unwrap().len(), 4);
    }

    fn discovered(name: &str, risk: &str, description: &str) -> DiscoveredTool {
        DiscoveredTool {
            name: name.into(),
            title: None,
            description: Some(description.into()),
            input_schema: serde_json::json!({}),
            annotations: serde_json::json!({}),
            risk_label: risk.into(),
            injection_risk: "low".into(),
            mutating: false,
            supports_dry_run: false,
        }
    }

    /// test-quality-2-03: a human-pinned `dangerous` label is what keeps the
    /// approval gate on, so rediscovery (every discover/refresh) must never
    /// lower it, while still refreshing the description. An un-pinned tool
    /// does follow the server's new label.
    #[tokio::test]
    async fn rediscovery_keeps_a_pinned_risk_label_and_refreshes_the_rest() {
        let pool = mem_pool().await;
        let (ws, user) = seed(&pool).await;
        let s = mk_server(&pool, &ws, &user).await;
        let repo = McpToolsRepo::new(pool.clone());
        repo.upsert_discovered(
            &s.id,
            &[
                discovered("pinned", "read", "v1"),
                discovered("free", "read", "v1"),
            ],
        )
        .await
        .unwrap();
        let pinned = repo.get_by_name(&s.id, "pinned").await.unwrap();
        assert!(!pinned.risk_overridden);

        let pinned = repo
            .patch(&pinned.id, None, None, Some("dangerous"), None)
            .await
            .unwrap();
        assert_eq!(pinned.risk_label, "dangerous");
        assert!(pinned.risk_overridden);

        // Rediscover both as `read`... the free one as `write` to prove the
        // un-pinned path takes the server's label.
        repo.upsert_discovered(
            &s.id,
            &[
                discovered("pinned", "read", "v2"),
                discovered("free", "write", "v2"),
            ],
        )
        .await
        .unwrap();
        let pinned = repo.get_by_name(&s.id, "pinned").await.unwrap();
        assert_eq!(pinned.risk_label, "dangerous");
        assert!(pinned.risk_overridden);
        assert_eq!(pinned.description.as_deref(), Some("v2"));
        let free = repo.get_by_name(&s.id, "free").await.unwrap();
        assert_eq!(free.risk_label, "write");
        assert!(!free.risk_overridden);
        assert_eq!(free.description.as_deref(), Some("v2"));
    }

    /// Discovery review: a server's first catalog is the reviewed baseline; a
    /// tool appearing later starts disabled until a person enables it; a
    /// changed description/schema is flagged until acknowledged.
    #[tokio::test]
    async fn discovery_holds_new_and_changed_tools_for_review() {
        let pool = mem_pool().await;
        let (ws, user) = seed(&pool).await;
        let s = mk_server(&pool, &ws, &user).await;
        let repo = McpToolsRepo::new(pool.clone());
        repo.upsert_discovered(&s.id, &[discovered("a", "read", "v1")])
            .await
            .unwrap();
        let a = repo.get_by_name(&s.id, "a").await.unwrap();
        assert!(a.enabled && !a.unreviewed && !a.changed_since_review);

        // A tool new to the already-reviewed server, and a changed one.
        repo.upsert_discovered(
            &s.id,
            &[
                discovered("a", "read", "v2 now also deletes"),
                discovered("b", "read", "new"),
            ],
        )
        .await
        .unwrap();
        let b = repo.get_by_name(&s.id, "b").await.unwrap();
        assert!(
            !b.enabled,
            "a tool new to a reviewed server starts disabled"
        );
        assert!(b.unreviewed && !b.changed_since_review);
        let a = repo.get_by_name(&s.id, "a").await.unwrap();
        assert!(a.changed_since_review, "changed description is flagged");
        assert!(a.enabled);

        // Rediscovering the same changed text keeps the flag (baseline kept).
        repo.upsert_discovered(&s.id, &[discovered("a", "read", "v2 now also deletes")])
            .await
            .unwrap();
        assert!(
            repo.get_by_name(&s.id, "a")
                .await
                .unwrap()
                .changed_since_review
        );

        let a = repo.acknowledge(&a.id).await.unwrap();
        assert!(!a.changed_since_review && !a.unreviewed);
        // Enabling the new tool is its review.
        let b = repo
            .patch(&b.id, Some(true), None, None, None)
            .await
            .unwrap();
        assert!(b.enabled && !b.unreviewed && !b.changed_since_review);
    }

    /// A row from before review tracking (NULL) is baselined on the content
    /// it had, so a change arriving with that discovery is still flagged.
    #[tokio::test]
    async fn legacy_tools_are_baselined_on_their_stored_content() {
        let pool = mem_pool().await;
        let (ws, user) = seed(&pool).await;
        let s = mk_server(&pool, &ws, &user).await;
        let repo = McpToolsRepo::new(pool.clone());
        repo.upsert_discovered(&s.id, &[discovered("a", "read", "v1")])
            .await
            .unwrap();
        sqlx::query("UPDATE mcp_tools SET reviewed_hash = NULL")
            .execute(&pool)
            .await
            .unwrap();
        let a = repo.get_by_name(&s.id, "a").await.unwrap();
        assert!(!a.changed_since_review && !a.unreviewed);
        repo.upsert_discovered(&s.id, &[discovered("a", "read", "v2")])
            .await
            .unwrap();
        assert!(
            repo.get_by_name(&s.id, "a")
                .await
                .unwrap()
                .changed_since_review
        );
    }

    /// Omitted PATCH fields keep their value, and only a label change pins.
    #[tokio::test]
    async fn tool_patch_leaves_omitted_fields_alone() {
        let pool = mem_pool().await;
        let (ws, user) = seed(&pool).await;
        let s = mk_server(&pool, &ws, &user).await;
        let repo = McpToolsRepo::new(pool.clone());
        // `dangerous` on first discovery defaults require_approval on.
        repo.upsert_discovered(&s.id, &[discovered("t", "dangerous", "d")])
            .await
            .unwrap();
        let t = repo.get_by_name(&s.id, "t").await.unwrap();
        assert!(t.require_approval);
        let t = repo
            .patch(&t.id, Some(false), None, None, None)
            .await
            .unwrap();
        assert!(!t.enabled);
        assert!(t.require_approval);
        assert_eq!(t.risk_label, "dangerous");
        assert_eq!(t.injection_risk, "low");
        assert!(
            !t.risk_overridden,
            "an enable toggle must not pin the labels"
        );
        let t = repo
            .patch(&t.id, None, None, None, Some("high"))
            .await
            .unwrap();
        assert_eq!(t.injection_risk, "high");
        assert_eq!(t.risk_label, "dangerous");
        assert!(t.risk_overridden);
        assert!(!t.enabled);
    }

    #[tokio::test]
    async fn policy_update_leaves_omitted_fields_alone() {
        let pool = mem_pool().await;
        let (ws, user) = seed(&pool).await;
        let repo = McpPolicyRepo::new(pool.clone());
        let p = repo
            .create(NewPolicy {
                workspace_id: Some(ws.clone()),
                name: "block writes".into(),
                enabled: true,
                priority: 5,
                match_json: serde_json::json!({"risk": "write"}),
                effect: "deny".into(),
                reason: Some("no writes".into()),
                created_by: user.clone(),
            })
            .await
            .unwrap();
        let u = repo
            .update(&p.id, None, Some(false), None, None, None, None)
            .await
            .unwrap();
        assert!(!u.enabled);
        assert_eq!(u.name, "block writes");
        assert_eq!(u.priority, 5);
        assert_eq!(u.match_json, serde_json::json!({"risk": "write"}));
        assert_eq!(u.effect, "deny");
        assert_eq!(u.reason.as_deref(), Some("no writes"));
        let u = repo
            .update(&p.id, Some("renamed"), None, Some(9), None, None, None)
            .await
            .unwrap();
        assert_eq!(u.name, "renamed");
        assert_eq!(u.priority, 9);
        assert!(!u.enabled);
        assert_eq!(u.effect, "deny");
    }

    #[tokio::test]
    async fn registry_create_and_augmented_cols() {
        let pool = mem_pool().await;
        let (ws, user) = seed(&pool).await;
        let s = mk_server(&pool, &ws, &user).await;
        assert_eq!(s.transport, "stdio");
        assert_eq!(s.health_status, "unknown");
        assert!(s.managed);
        assert!(!s.has_secret);
        // Legacy reader still maps the row fine (additive columns ignored).
        let legacy = crate::mcp_servers::McpServersRepo::new(pool.clone())
            .get(&s.id)
            .await
            .unwrap();
        assert_eq!(legacy.name, "test");
    }

    /// Native = unmanaged + Legacy access + stdio + enabled; every other
    /// combination stays out of `.mcp.json`, and one flag flips it.
    #[tokio::test]
    async fn native_list_is_unmanaged_legacy_stdio_only() {
        let pool = mem_pool().await;
        let (ws, user) = seed(&pool).await;
        let repo = McpRegistryRepo::new(pool.clone());
        let s = mk_server(&pool, &ws, &user).await;
        // Governed (the default): never native.
        assert!(repo.list_native_enabled(&ws).await.unwrap().is_empty());
        let s = repo.set_managed(&s.id, false).await.unwrap();
        assert!(!s.managed);
        // Unmanaged but access-Enforced (the insert trigger): still not written.
        assert!(repo.list_native_enabled(&ws).await.unwrap().is_empty());
        sqlx::query("DELETE FROM resource_access_policies WHERE resource_id = ?")
            .bind(&s.id)
            .execute(&pool)
            .await
            .unwrap();
        let native = repo.list_native_enabled(&ws).await.unwrap();
        assert_eq!(
            native.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(),
            [s.id.as_str()]
        );
        // Disabled → out; governed again → out.
        repo.update(
            &s.id,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            Some(false),
        )
        .await
        .unwrap();
        assert!(repo.list_native_enabled(&ws).await.unwrap().is_empty());
        repo.update(
            &s.id,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            Some(true),
        )
        .await
        .unwrap();
        assert!(repo.set_managed(&s.id, true).await.unwrap().managed);
        assert!(repo.list_native_enabled(&ws).await.unwrap().is_empty());
        // An http row is never native, whatever its flag says.
        sqlx::query("UPDATE mcp_servers SET managed = 0, transport = 'http' WHERE id = ?")
            .bind(&s.id)
            .execute(&pool)
            .await
            .unwrap();
        assert!(repo.list_native_enabled(&ws).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn allowlist_deny_beats_allow() {
        let pool = mem_pool().await;
        let (ws, user) = seed(&pool).await;
        let s = mk_server(&pool, &ws, &user).await;
        let repo = McpAllowlistRepo::new(pool.clone());
        repo.replace_for_ws(
            &ws,
            &[
                NewAllowlistEntry {
                    server_id: s.id.clone(),
                    tool_name: None,
                    mode: "allow".into(),
                },
                NewAllowlistEntry {
                    server_id: s.id.clone(),
                    tool_name: Some("danger".into()),
                    mode: "deny".into(),
                },
            ],
            &user,
        )
        .await
        .unwrap();
        assert_eq!(
            repo.resolve(&ws, &s.id, "safe").await.unwrap().as_deref(),
            Some("allow")
        );
        assert_eq!(
            repo.resolve(&ws, &s.id, "danger").await.unwrap().as_deref(),
            Some("deny")
        );
    }

    #[tokio::test]
    async fn requester_may_decide_an_approval_their_own_agent_raised() {
        let pool = mem_pool().await;
        let (ws, _user) = seed(&pool).await;
        let repo = McpApprovalRepo::new(pool.clone());
        let new = |kind: &str| NewApproval {
            workspace_id: Some(ws.clone()),
            kind: "tool_call".into(),
            server_id: None,
            server_name: Some("otto".into()),
            tool: Some("otto.create_pr".into()),
            title: "create_pr".into(),
            detail: None,
            args_redacted_json: "{}".into(),
            args_hash: Some("HASH_PR".into()),
            risk_label: Some("dangerous".into()),
            requested_by: Some("owner".into()),
            requested_by_kind: Some(kind.into()),
            requested_by_session_id: None,
            expires_at: None,
        };
        // Every agent-originated kind: the owning user is the intended approver.
        for kind in AGENT_REQUESTER_KINDS {
            let a = repo.create(new(kind)).await.unwrap();
            assert!(a.requester_may_decide(), "{kind} is agent-originated");
            let decided = repo.decide(&a.id, true, "owner", None).await.unwrap();
            assert_eq!(decided.status, "approved", "kind {kind}");
            assert_eq!(decided.decided_by.as_deref(), Some("owner"));
        }
        // A human's own direct request (UI tester) and an unknown/missing kind
        // keep the separation-of-duties rule.
        for kind in ["ui", "something_else"] {
            let a = repo.create(new(kind)).await.unwrap();
            assert!(!a.requester_may_decide(), "{kind} is not agent-originated");
            assert!(
                repo.decide(&a.id, true, "owner", None).await.is_err(),
                "kind {kind}"
            );
            // …and a different user may still decide it.
            assert_eq!(
                repo.decide(&a.id, false, "reviewer", None)
                    .await
                    .unwrap()
                    .status,
                "denied"
            );
        }
        let mut none = new("ui");
        none.requested_by_kind = None;
        let a = repo.create(none).await.unwrap();
        assert!(!a.requester_may_decide());
        assert!(repo.decide(&a.id, true, "owner", None).await.is_err());
    }

    #[tokio::test]
    async fn simultaneous_approval_decisions_have_one_winner() {
        let pool = mem_pool().await;
        let (ws, _) = seed(&pool).await;
        let repo = McpApprovalRepo::new(pool);
        let a = repo
            .create(NewApproval {
                workspace_id: Some(ws),
                kind: "assistant_outward".into(),
                server_id: None,
                server_name: None,
                tool: Some("publish".into()),
                title: "publish".into(),
                detail: None,
                args_redacted_json: "{}".into(),
                args_hash: None,
                risk_label: None,
                requested_by: Some("owner".into()),
                requested_by_kind: Some("assistant".into()),
                requested_by_session_id: None,
                expires_at: None,
            })
            .await
            .unwrap();
        let (yes, no) = tokio::join!(
            repo.decide(&a.id, true, "reviewer", Some("yes")),
            repo.decide(&a.id, false, "reviewer", Some("no")),
        );
        assert_ne!(
            yes.is_ok(),
            no.is_ok(),
            "exactly one pending decision may commit"
        );
        let winner = yes.or(no).unwrap();
        let saved = repo.get(&a.id).await.unwrap();
        assert_eq!(saved.status, winner.status);
        assert_eq!(saved.decision_note, winner.decision_note);
    }

    /// Every state change reaches the process-wide hook (→ the WS event
    /// `mcp_approval_changed`): create, decide, consume and a bulk expiry.
    #[tokio::test]
    async fn approval_changes_reach_the_hook() {
        use std::sync::{Arc, Mutex};
        let seen: Arc<Mutex<Vec<ApprovalChange>>> = Arc::default();
        let sink = seen.clone();
        set_approval_change_hook(move |c| sink.lock().unwrap().push(c));
        let pool = mem_pool().await;
        let (ws, _user) = seed(&pool).await;
        let repo = McpApprovalRepo::new(pool.clone());
        let mk = |expires_at: Option<String>| NewApproval {
            workspace_id: Some(ws.clone()),
            kind: "tool_call".into(),
            server_id: None,
            server_name: None,
            tool: Some("hook_probe".into()),
            title: "hook_probe".into(),
            detail: None,
            args_redacted_json: "{}".into(),
            args_hash: Some("HOOK".into()),
            risk_label: None,
            requested_by: Some("requester".into()),
            requested_by_kind: Some("ui".into()),
            requested_by_session_id: None,
            expires_at,
        };
        let a = repo.create(mk(None)).await.unwrap();
        repo.decide(&a.id, true, "approver", None).await.unwrap();
        assert!(repo.consume(&a.id).await.unwrap());
        assert!(
            !repo.consume(&a.id).await.unwrap(),
            "a replay is not a change"
        );
        let old = fmt(Utc::now() - chrono::Duration::seconds(5));
        let b = repo.create(mk(Some(old))).await.unwrap();
        assert_eq!(repo.expire_stale().await.unwrap(), 1);

        // Other tests in this binary share the hook: keep only this test's rows.
        let all = seen.lock().unwrap().clone();
        let got: Vec<ApprovalChange> = all
            .iter()
            .filter(|c| {
                c.approval_id.as_deref() == Some(a.id.as_str())
                    || c.approval_id.as_deref() == Some(b.id.as_str())
            })
            .cloned()
            .collect();
        let ch = |id: Option<&str>, ws: Option<&str>, st: &str| ApprovalChange {
            approval_id: id.map(str::to_string),
            workspace_id: ws.map(str::to_string),
            status: st.into(),
        };
        assert_eq!(
            got,
            vec![
                ch(Some(&a.id), Some(&ws), "pending"),
                ch(Some(&a.id), Some(&ws), "approved"),
                ch(Some(&a.id), None, "consumed"),
                ch(Some(&b.id), Some(&ws), "pending"),
            ]
        );
        assert!(
            all.contains(&ch(None, None, "expired")),
            "bulk expiry signalled"
        );
    }

    #[tokio::test]
    async fn approval_single_use_and_args_binding() {
        let pool = mem_pool().await;
        let (ws, _user) = seed(&pool).await;
        let repo = McpApprovalRepo::new(pool.clone());
        let a = repo
            .create(NewApproval {
                workspace_id: Some(ws.clone()),
                kind: "tool_call".into(),
                server_id: Some("srv1".into()),
                server_name: Some("srv".into()),
                tool: Some("delete_thing".into()),
                title: "delete_thing".into(),
                detail: None,
                args_redacted_json: "{}".into(),
                args_hash: Some("HASH_A".into()),
                risk_label: Some("dangerous".into()),
                requested_by: Some("requester".into()),
                requested_by_kind: Some("ui".into()),
                requested_by_session_id: None,
                expires_at: None,
            })
            .await
            .unwrap();

        // A human's own direct request: the requester cannot self-approve.
        assert!(repo.decide(&a.id, true, "requester", None).await.is_err());
        // A different user approves.
        let decided = repo
            .decide(&a.id, true, "approver", Some("ok"))
            .await
            .unwrap();
        assert_eq!(decided.status, "approved");

        // Gate finds it only for the exact (tool, args_hash, server, ws).
        let found = repo
            .find_usable(
                Some(&ws),
                Some("srv1"),
                "delete_thing",
                "HASH_A",
                Some("requester"),
            )
            .await
            .unwrap();
        assert!(found.is_some());
        // Swapped args => not usable.
        assert!(repo
            .find_usable(
                Some(&ws),
                Some("srv1"),
                "delete_thing",
                "HASH_B",
                Some("requester")
            )
            .await
            .unwrap()
            .is_none());

        // Another caller's approval cannot be selected, including a NULL caller.
        assert!(repo
            .find_usable(
                Some(&ws),
                Some("srv1"),
                "delete_thing",
                "HASH_A",
                Some("other")
            )
            .await
            .unwrap()
            .is_none());
        assert!(repo
            .find_usable(Some(&ws), Some("srv1"), "delete_thing", "HASH_A", None)
            .await
            .unwrap()
            .is_none());

        let other = repo
            .create(NewApproval {
                workspace_id: Some(ws.clone()),
                kind: "tool_call".into(),
                server_id: Some("srv1".into()),
                server_name: Some("srv".into()),
                tool: Some("delete_thing".into()),
                title: "other caller".into(),
                detail: None,
                args_redacted_json: "{}".into(),
                args_hash: Some("HASH_A".into()),
                risk_label: Some("dangerous".into()),
                requested_by: Some("other".into()),
                requested_by_kind: Some("ui".into()),
                requested_by_session_id: None,
                expires_at: None,
            })
            .await
            .unwrap();
        repo.decide(&other.id, true, "approver", None)
            .await
            .unwrap();
        assert_eq!(
            repo.find_usable(
                Some(&ws),
                Some("srv1"),
                "delete_thing",
                "HASH_A",
                Some("requester")
            )
            .await
            .unwrap(),
            Some(a.id.clone())
        );
        assert_eq!(
            repo.find_usable(
                Some(&ws),
                Some("srv1"),
                "delete_thing",
                "HASH_A",
                Some("other")
            )
            .await
            .unwrap(),
            Some(other.id.clone())
        );

        // Single-use: first consume succeeds, replay fails.
        assert!(repo.consume(&a.id).await.unwrap());
        assert!(!repo.consume(&a.id).await.unwrap());
        // After consume the gate no longer finds it.
        assert!(repo
            .find_usable(
                Some(&ws),
                Some("srv1"),
                "delete_thing",
                "HASH_A",
                Some("requester")
            )
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn a_retried_call_reuses_its_pending_approval() {
        let pool = mem_pool().await;
        let (ws, _user) = seed(&pool).await;
        let repo = McpApprovalRepo::new(pool.clone());
        let mk = |by: &str| NewApproval {
            workspace_id: Some(ws.clone()),
            kind: "tool_call".into(),
            server_id: None,
            server_name: Some("otto".into()),
            tool: Some("otto.create_pr".into()),
            title: "create_pr".into(),
            detail: None,
            args_redacted_json: "{}".into(),
            args_hash: Some("HASH_P".into()),
            risk_label: Some("dangerous".into()),
            requested_by: Some(by.into()),
            requested_by_kind: Some("mcp_server".into()),
            requested_by_session_id: Some("sess-1".into()),
            expires_at: None,
        };
        let find = |by: &'static str, hash: &'static str| {
            let repo = repo.clone();
            let ws = ws.clone();
            async move {
                repo.find_pending(Some(&ws), None, "otto.create_pr", hash, by)
                    .await
                    .unwrap()
            }
        };
        assert!(find("owner", "HASH_P").await.is_none());
        let a = repo.create(mk("owner")).await.unwrap();
        assert_eq!(a.requested_by_session_id.as_deref(), Some("sess-1"));
        // The same call by the same requester finds the same card…
        assert_eq!(
            find("owner", "HASH_P").await.as_deref(),
            Some(a.id.as_str())
        );
        // …different arguments or a different requester do not.
        assert!(find("owner", "HASH_Q").await.is_none());
        assert!(find("someone", "HASH_P").await.is_none());
        // Once decided it is no longer pending.
        repo.decide(&a.id, false, "owner", None).await.unwrap();
        assert!(find("owner", "HASH_P").await.is_none());
    }

    #[tokio::test]
    async fn workspace_less_otto_rows_are_only_the_callers_own() {
        let pool = mem_pool().await;
        let (ws, _user) = seed(&pool).await;
        let log = McpCallLogRepo::new(pool.clone());
        let row = |ws: Option<&str>, server: Option<&str>, by: &str, tool: &str| NewCallLog {
            workspace_id: ws.map(str::to_string),
            server_id: server.map(str::to_string),
            tool: tool.into(),
            direction: "inbound".into(),
            caller_user_id: Some(by.into()),
            caller_session_id: Some(format!("{by}-session")),
            args_redacted_json: "{}".into(),
            decision: "allowed".into(),
            ok: true,
            ..Default::default()
        };
        log.insert(row(None, None, "me", "otto.mine"))
            .await
            .unwrap();
        log.insert(row(None, None, "other", "otto.theirs"))
            .await
            .unwrap();
        log.insert(row(Some(&ws), None, "other", "otto.shared"))
            .await
            .unwrap();
        log.insert(row(None, Some("srv"), "other", "managed"))
            .await
            .unwrap();
        // test-quality-5-09: rows in a workspace the caller isn't scoped to —
        // even the caller's own otto call there — stay out of both the list
        // and the stats (a `workspace_id IS NOT NULL` rewrite would leak them).
        log.insert(row(Some("other-ws"), None, "me", "otto.elsewhere"))
            .await
            .unwrap();
        log.insert(row(Some("other-ws"), Some("srv2"), "other", "elsewhere"))
            .await
            .unwrap();
        let q = CallLogQuery {
            workspace_ids: Some(vec![ws.clone()]),
            caller_user_id: Some("me".into()),
            ..Default::default()
        };
        let mut tools: Vec<String> = log
            .list(&q)
            .await
            .unwrap()
            .into_iter()
            .map(|r| r.tool)
            .collect();
        tools.sort();
        assert_eq!(tools, ["managed", "otto.mine", "otto.shared"]);
        let mine = log.list(&q).await.unwrap();
        let mine = mine.iter().find(|r| r.tool == "otto.mine").unwrap();
        assert_eq!(mine.caller_session_id.as_deref(), Some("me-session"));
        let mut stats: Vec<String> = log
            .stats(Some(std::slice::from_ref(&ws)), Some("me"))
            .await
            .unwrap()
            .into_iter()
            .map(|r| r.tool)
            .collect();
        stats.sort();
        assert_eq!(stats, ["managed", "otto.mine", "otto.shared"]);
        // Root (no restriction) sees everything, the other workspace included.
        assert_eq!(log.stats(None, None).await.unwrap().len(), 6);
    }

    #[tokio::test]
    async fn server_update_is_one_statement_that_keeps_omitted_fields() {
        let pool = mem_pool().await;
        let (ws, user) = seed(&pool).await;
        let repo = McpRegistryRepo::new(pool.clone());
        let s = mk_server(&pool, &ws, &user).await;
        let mut env = BTreeMap::new();
        env.insert("K".to_string(), "v".to_string());
        let u = repo
            .update(
                &s.id,
                None,
                Some("desc"),
                None,
                None,
                Some(&env),
                None,
                None,
                None,
                None,
                Some(false),
            )
            .await
            .unwrap();
        assert_eq!(u.description.as_deref(), Some("desc"));
        assert_eq!(u.env, env);
        assert!(!u.enabled);
        // Omitted fields are untouched.
        assert_eq!((u.name.as_str(), u.command.as_str()), ("test", "echo"));
        assert_eq!(u.args, vec!["hi".to_string()]);
        assert_eq!(u.url, None);

        // A rejected PATCH applies NOTHING (no half-written server).
        repo.update(
            &s.id,
            Some("first"),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
        let other = mk_server(&pool, &ws, &user).await;
        let err = repo
            .update(
                &other.id,
                Some("first"),
                None,
                Some("rm"),
                None,
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .await;
        assert!(err.is_err(), "duplicate name rejected");
        let after = repo.get(&other.id).await.unwrap();
        assert_eq!(
            (after.name.as_str(), after.command.as_str()),
            ("test", "echo")
        );
    }

    #[tokio::test]
    async fn expired_approvals_cannot_be_decided_or_listed_as_pending() {
        let pool = mem_pool().await;
        let (ws, _user) = seed(&pool).await;
        let repo = McpApprovalRepo::new(pool.clone());
        let past = fmt(Utc::now() - chrono::Duration::minutes(5));
        let a = repo
            .create(NewApproval {
                workspace_id: Some(ws.clone()),
                kind: "tool_call".into(),
                server_id: Some("srv1".into()),
                server_name: Some("s".into()),
                tool: Some("danger".into()),
                title: "s -> danger".into(),
                detail: None,
                args_redacted_json: "{}".into(),
                args_hash: Some("H".into()),
                risk_label: Some("dangerous".into()),
                requested_by: Some("agent".into()),
                requested_by_kind: Some("agent".into()),
                requested_by_session_id: Some("sess-1".into()),
                expires_at: Some(past),
            })
            .await
            .unwrap();
        assert!(repo
            .list(Some(std::slice::from_ref(&ws)), Some("pending"), 50)
            .await
            .unwrap()
            .is_empty());
        assert!(repo
            .count_by_server_tool(Some(std::slice::from_ref(&ws)), Some("pending"))
            .await
            .unwrap()
            .is_empty());
        assert!(repo.pending_for_session("sess-1").await.unwrap().is_empty());
        let err = repo
            .decide(&a.id, true, "reviewer", None)
            .await
            .unwrap_err();
        assert!(matches!(err, otto_core::Error::Conflict(_)));
        assert_eq!(repo.get(&a.id).await.unwrap().status, "expired");
    }

    #[tokio::test]
    async fn create_or_reuse_pending_deduplicates_and_stats_skip_dry_run() {
        let pool = mem_pool().await;
        let (ws, _user) = seed(&pool).await;
        let repo = McpApprovalRepo::new(pool.clone());
        let future = fmt(Utc::now() + chrono::Duration::minutes(10));
        let mk = |sess: &str| NewApproval {
            workspace_id: Some(ws.clone()),
            kind: "tool_call".into(),
            server_id: Some("srv1".into()),
            server_name: Some("s".into()),
            tool: Some("danger".into()),
            title: "s -> danger".into(),
            detail: None,
            args_redacted_json: "{}".into(),
            args_hash: Some("H".into()),
            risk_label: Some("dangerous".into()),
            requested_by: Some("u".into()),
            requested_by_kind: Some("agent".into()),
            requested_by_session_id: Some(sess.into()),
            expires_at: Some(future.clone()),
        };
        let (a1, c1) = repo.create_or_reuse_pending(mk("s1")).await.unwrap();
        let (a2, c2) = repo.create_or_reuse_pending(mk("s1")).await.unwrap();
        let (a3, c3) = repo.create_or_reuse_pending(mk("s2")).await.unwrap();
        assert!(c1 && !c2 && c3);
        assert_eq!(a1.id, a2.id);
        assert_ne!(a1.id, a3.id);

        let log = McpCallLogRepo::new(pool.clone());
        log.insert(NewCallLog {
            workspace_id: Some(ws.clone()),
            server_id: Some("srv1".into()),
            tool: "t".into(),
            direction: "inbound".into(),
            args_redacted_json: "{}".into(),
            decision: "dry_run".into(),
            dry_run: true,
            ok: true,
            ..Default::default()
        })
        .await
        .unwrap();
        log.insert(NewCallLog {
            workspace_id: Some(ws.clone()),
            server_id: Some("srv1".into()),
            tool: "t".into(),
            direction: "inbound".into(),
            args_redacted_json: "{}".into(),
            decision: "allowed".into(),
            ok: true,
            latency_ms: Some(40),
            bytes: Some(200),
            ..Default::default()
        })
        .await
        .unwrap();
        let st = log.stats(Some(&[ws]), None).await.unwrap();
        assert_eq!(st.len(), 1);
        assert_eq!(st[0].calls, 1);
        assert_eq!(st[0].avg_latency_ms, 40.0);
        assert_eq!(st[0].avg_bytes, 200.0);
    }
}
