//! MCP catalog operations, visibility explanations, schema provenance,
//! migration comparison, argument validation, alias conflict detection, and
//! safe turn-boundary catalog refresh queueing.
//!
//! Covers:
//! - **OT-24.04**: Explain why a tool is visible in one workspace only
//! - **OT-24.05**: Compare direct and governed tool catalogs during migration
//! - **OT-24.06**: Surface the server version that supplied a particular schema
//! - **OT-24.07**: Validate saved tool arguments against refreshed schemas
//! - **OT-24.13**: Detect conflicting aliases for the same registered server
//! - **OT-24.28**: Queue an MCP catalog refresh for the next safe turn boundary

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use chrono::Utc;
use otto_core::Result;
use otto_state::{McpAllowlistEntry, McpPolicy, McpServerDetail, McpTool, SettingsRepo};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::capability_review::{canonicalize_value, ToolCapabilitySnapshot};
use crate::policy::{self, Effect, PolicyCtx};

// ===========================================================================
// OT-24.04 — Workspace-scoped tool visibility explanation
// ===========================================================================

/// One concrete factor contributing to why a tool is visible or hidden in a workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisibilityFactor {
    pub stage: String,
    pub passed: bool,
    pub summary: String,
}

/// Deterministic explanation of why a tool is visible (or hidden/refused) in a
/// target workspace compared to its home workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceVisibilityExplanation {
    pub server_id: String,
    pub server_name: String,
    pub tool_name: String,
    pub home_workspace_id: String,
    pub target_workspace_id: String,
    pub visible: bool,
    pub can_invoke: bool,
    pub executed: bool,
    pub decision: String,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocking_stage: Option<String>,
    pub factors: Vec<VisibilityFactor>,
}

/// Explain why `tool` on `server` is visible or hidden in `target_workspace_id`.
///
/// Pure and deterministic — never invokes the tool (`executed` is always `false`
/// on refusal or inspection).
pub fn explain_workspace_visibility(
    server: &McpServerDetail,
    tool: Option<&McpTool>,
    tool_name: &str,
    target_workspace_id: &str,
    allowlist_entries: &[McpAllowlistEntry],
    policies: &[McpPolicy],
    caller_kind: &str,
) -> WorkspaceVisibilityExplanation {
    explain_workspace_visibility_with_access(
        server,
        tool,
        tool_name,
        target_workspace_id,
        allowlist_entries,
        policies,
        caller_kind,
        true,
        true,
    )
}

/// Like [`explain_workspace_visibility`], evaluating the caller's `discover`
/// and `invoke` permissions independently (OT-24.04) so a caller with
/// `discover` but not `invoke` sees `visible = true, can_invoke = false` and
/// the exact blocking stage (`rbac_invoke`).
#[allow(clippy::too_many_arguments)]
pub fn explain_workspace_visibility_with_access(
    server: &McpServerDetail,
    tool: Option<&McpTool>,
    tool_name: &str,
    target_workspace_id: &str,
    allowlist_entries: &[McpAllowlistEntry],
    policies: &[McpPolicy],
    caller_kind: &str,
    caller_can_discover: bool,
    caller_can_invoke: bool,
) -> WorkspaceVisibilityExplanation {
    let mut factors = Vec::new();
    let mut blocking_stage: Option<String> = None;

    // 0. Caller resource permissions: discover vs invoke evaluated separately.
    if caller_can_discover {
        factors.push(VisibilityFactor {
            stage: "rbac_discover".into(),
            passed: true,
            summary: format!(
                "Caller has 'discover' permission for '{tool_name}' in '{target_workspace_id}'."
            ),
        });
    } else {
        factors.push(VisibilityFactor {
            stage: "rbac_discover".into(),
            passed: false,
            summary: format!(
                "Caller lacks 'discover' permission for '{tool_name}' in '{target_workspace_id}'."
            ),
        });
        blocking_stage.get_or_insert_with(|| "rbac_discover".into());
    }

    // 1. Server workspace reachability.
    let in_home = server.workspace_id == target_workspace_id;
    let reachable = in_home
        || server.all_workspaces
        || server
            .shared_workspace_ids
            .iter()
            .any(|id| id == target_workspace_id);
    if reachable {
        let how = if in_home {
            format!(
                "Server '{}' lives in workspace '{target_workspace_id}'.",
                server.name
            )
        } else if server.all_workspaces {
            format!(
                "Server '{}' is shared with all workspaces (home '{}').",
                server.name, server.workspace_id
            )
        } else {
            format!(
                "Server '{}' is explicitly shared from '{}' into '{target_workspace_id}'.",
                server.name, server.workspace_id
            )
        };
        factors.push(VisibilityFactor {
            stage: "workspace_scope".into(),
            passed: true,
            summary: how,
        });
    } else {
        let reason = format!(
            "Server '{}' belongs to workspace '{}' and is not shared with '{target_workspace_id}'.",
            server.name, server.workspace_id
        );
        factors.push(VisibilityFactor {
            stage: "workspace_scope".into(),
            passed: false,
            summary: reason,
        });
        blocking_stage = Some("workspace_scope".into());
    }

    // 2. Server enabled gate.
    if server.enabled {
        factors.push(VisibilityFactor {
            stage: "server_enabled".into(),
            passed: true,
            summary: format!("Server '{}' is enabled.", server.name),
        });
    } else {
        factors.push(VisibilityFactor {
            stage: "server_enabled".into(),
            passed: false,
            summary: format!("Server '{}' is disabled.", server.name),
        });
        blocking_stage.get_or_insert_with(|| "server_enabled".into());
    }

    // 3. Tool discovery + per-tool enablement.
    let (risk_label, injection_risk, mutating) = match tool {
        Some(t) => {
            if t.enabled {
                factors.push(VisibilityFactor {
                    stage: "tool_enabled".into(),
                    passed: true,
                    summary: format!("Tool '{tool_name}' is enabled on '{}'.", server.name),
                });
            } else {
                let why = if t.unreviewed {
                    format!("Tool '{tool_name}' is newly discovered and disabled until reviewed.")
                } else {
                    format!("Tool '{tool_name}' is disabled in per-tool settings.")
                };
                factors.push(VisibilityFactor {
                    stage: "tool_enabled".into(),
                    passed: false,
                    summary: why,
                });
                blocking_stage.get_or_insert_with(|| "tool_enabled".into());
            }
            (t.risk_label.as_str(), t.injection_risk.as_str(), t.mutating)
        }
        None => {
            factors.push(VisibilityFactor {
                stage: "tool_discovered".into(),
                passed: false,
                summary: format!(
                    "Tool '{tool_name}' has not been discovered on '{}'.",
                    server.name
                ),
            });
            blocking_stage.get_or_insert_with(|| "tool_discovered".into());
            ("dangerous", "high", true)
        }
    };

    // 4. Workspace allowlist (deny-first).
    let matching_entries: Vec<&McpAllowlistEntry> = allowlist_entries
        .iter()
        .filter(|e| {
            e.workspace_id == target_workspace_id
                && e.server_id == server.id
                && (e.tool_name.is_none() || e.tool_name.as_deref() == Some(tool_name))
        })
        .collect();
    let has_deny = matching_entries.iter().any(|e| e.mode == "deny");
    let has_allow = matching_entries.iter().any(|e| e.mode == "allow");
    if has_deny {
        factors.push(VisibilityFactor {
            stage: "workspace_allowlist".into(),
            passed: false,
            summary: format!(
                "Workspace '{target_workspace_id}' allowlist explicitly denies '{tool_name}'."
            ),
        });
        blocking_stage.get_or_insert_with(|| "workspace_allowlist".into());
    } else if has_allow {
        factors.push(VisibilityFactor {
            stage: "workspace_allowlist".into(),
            passed: true,
            summary: format!(
                "Workspace '{target_workspace_id}' allowlist explicitly allows '{tool_name}'."
            ),
        });
    } else if server.default_tool_access == "deny" {
        factors.push(VisibilityFactor {
            stage: "workspace_allowlist".into(),
            passed: false,
            summary: format!(
                "Server '{}' defaults to deny and '{tool_name}' is not allowlisted in '{target_workspace_id}'.",
                server.name
            ),
        });
        blocking_stage.get_or_insert_with(|| "workspace_allowlist".into());
    } else {
        factors.push(VisibilityFactor {
            stage: "workspace_allowlist".into(),
            passed: true,
            summary: format!(
                "Allowed by server '{}' default access in '{target_workspace_id}'.",
                server.name
            ),
        });
    }

    // 5. Workspace + global policy-as-code.
    let applicable: Vec<McpPolicy> = policies
        .iter()
        .filter(|p| {
            p.enabled
                && (p.workspace_id.is_none()
                    || p.workspace_id.as_deref() == Some(target_workspace_id))
        })
        .cloned()
        .collect();
    let pctx = PolicyCtx {
        server_id: &server.id,
        server_name: &server.name,
        tool: tool_name,
        risk_label,
        injection_risk,
        mutating,
        direction: "outbound",
        caller_kind,
        workspace_id: Some(target_workspace_id),
    };
    let effect = policy::evaluate(&applicable, &pctx);
    match effect {
        Effect::Deny(reason) => {
            factors.push(VisibilityFactor {
                stage: "policy".into(),
                passed: false,
                summary: format!("Denied by policy in '{target_workspace_id}': {reason}"),
            });
            blocking_stage.get_or_insert_with(|| "policy".into());
        }
        Effect::RequireApproval(reason) => {
            factors.push(VisibilityFactor {
                stage: "policy".into(),
                passed: true,
                summary: format!("Visible in '{target_workspace_id}', requires approval: {reason}"),
            });
        }
        Effect::RequireDryRun(reason) => {
            factors.push(VisibilityFactor {
                stage: "policy".into(),
                passed: true,
                summary: format!(
                    "Visible in '{target_workspace_id}', requires dry-run first: {reason}"
                ),
            });
        }
        Effect::Allow => {
            factors.push(VisibilityFactor {
                stage: "policy".into(),
                passed: true,
                summary: format!("Policy allows '{tool_name}' in '{target_workspace_id}'."),
            });
        }
    }

    // 6. Caller invoke permission (evaluated separately from discover, OT-24.04).
    if caller_can_invoke {
        factors.push(VisibilityFactor {
            stage: "rbac_invoke".into(),
            passed: true,
            summary: format!(
                "Caller has 'invoke' permission for '{tool_name}' in '{target_workspace_id}'."
            ),
        });
    } else {
        factors.push(VisibilityFactor {
            stage: "rbac_invoke".into(),
            passed: false,
            summary: format!(
                "Caller lacks 'invoke' permission for '{tool_name}' in '{target_workspace_id}'."
            ),
        });
    }

    let visible = blocking_stage.is_none();
    let can_invoke = visible && caller_can_invoke;
    if visible && !can_invoke {
        blocking_stage = Some("rbac_invoke".into());
    }
    let decision = if can_invoke {
        "visible".to_string()
    } else if visible {
        "visible_no_invoke".to_string()
    } else {
        "refused".to_string()
    };
    let summary = if can_invoke {
        format!(
            "Tool '{tool_name}' on '{}' is visible and invokable in workspace '{target_workspace_id}'.",
            server.name
        )
    } else if visible {
        format!(
            "Tool '{tool_name}' on '{}' is visible in workspace '{target_workspace_id}', but caller lacks 'invoke' permission (blocked at rbac_invoke).",
            server.name
        )
    } else {
        let first_fail = factors
            .iter()
            .find(|f| !f.passed)
            .map(|f| f.summary.as_str())
            .unwrap_or("blocked");
        format!(
            "Tool '{tool_name}' is unavailable in workspace '{target_workspace_id}': {first_fail}"
        )
    };

    WorkspaceVisibilityExplanation {
        server_id: server.id.clone(),
        server_name: server.name.clone(),
        tool_name: tool_name.to_string(),
        home_workspace_id: server.workspace_id.clone(),
        target_workspace_id: target_workspace_id.to_string(),
        visible,
        can_invoke,
        executed: false,
        decision,
        summary,
        blocking_stage,
        factors,
    }
}

// ===========================================================================
// OT-24.05 — Compare direct vs governed tool catalogs during migration
// ===========================================================================

/// Lightweight representation of a tool discovered from a direct (native)
/// `.mcp.json` server or a governed Otto catalog.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CatalogToolEntry {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub input_schema: Value,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub require_approval: bool,
    #[serde(default)]
    pub denied_by_policy: bool,
}

fn default_true() -> bool {
    true
}

impl CatalogToolEntry {
    pub fn from_mcp_tool(t: &McpTool, denied_by_policy: bool) -> Self {
        Self {
            name: t.name.clone(),
            description: t.description.clone(),
            input_schema: t.input_schema.clone(),
            enabled: t.enabled,
            require_approval: t.require_approval || t.changed_since_review,
            denied_by_policy,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MigrationToolStatus {
    Matched,
    GovernanceRestricted,
    SchemaDiverged,
    OnlyInDirect,
    OnlyInGoverned,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigrationToolComparison {
    pub tool_name: String,
    pub status: MigrationToolStatus,
    pub direct_present: bool,
    pub governed_present: bool,
    pub governed_invokable: bool,
    pub schema_matches: bool,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogMigrationComparison {
    pub server_name: String,
    pub readiness: String, // "ready" | "needs_review" | "blocked"
    pub direct_count: usize,
    pub governed_count: usize,
    pub matched_count: usize,
    pub restricted_count: usize,
    pub diverged_count: usize,
    pub missing_in_governed: usize,
    pub added_in_governed: usize,
    pub entries: Vec<MigrationToolComparison>,
}

/// Compare a direct (unmanaged) tool catalog with Otto's governed tool catalog
/// so teams migrating from native `.mcp.json` to governed mode know exact tool
/// parity, schema drift, and governance restrictions before cutting over.
pub fn compare_direct_and_governed_catalogs(
    server_name: &str,
    direct_tools: &[CatalogToolEntry],
    governed_tools: &[CatalogToolEntry],
) -> CatalogMigrationComparison {
    let direct_map: BTreeMap<&str, &CatalogToolEntry> =
        direct_tools.iter().map(|t| (t.name.as_str(), t)).collect();
    let governed_map: BTreeMap<&str, &CatalogToolEntry> = governed_tools
        .iter()
        .map(|t| (t.name.as_str(), t))
        .collect();

    let mut all_names: BTreeSet<&str> = BTreeSet::new();
    all_names.extend(direct_map.keys().copied());
    all_names.extend(governed_map.keys().copied());

    let mut entries = Vec::with_capacity(all_names.len());
    let mut matched_count = 0usize;
    let mut restricted_count = 0usize;
    let mut diverged_count = 0usize;
    let mut missing_in_governed = 0usize;
    let mut added_in_governed = 0usize;

    for name in all_names {
        match (direct_map.get(name), governed_map.get(name)) {
            (Some(d), Some(g)) => {
                let schema_matches =
                    canonicalize_value(&d.input_schema) == canonicalize_value(&g.input_schema);
                let governed_invokable = g.enabled && !g.denied_by_policy;
                let (status, summary) = if !schema_matches {
                    diverged_count += 1;
                    (
                        MigrationToolStatus::SchemaDiverged,
                        format!(
                            "Tool '{name}' schema differs between direct and governed catalogs."
                        ),
                    )
                } else if !governed_invokable {
                    restricted_count += 1;
                    let why = if g.denied_by_policy {
                        "denied by policy in governed mode (calls refused without execution)"
                    } else {
                        "disabled in governed mode (calls refused without execution)"
                    };
                    (
                        MigrationToolStatus::GovernanceRestricted,
                        format!("Tool '{name}' is {why}."),
                    )
                } else if g.require_approval {
                    restricted_count += 1;
                    (
                        MigrationToolStatus::GovernanceRestricted,
                        format!(
                            "Tool '{name}' matches schema and requires approval in governed mode."
                        ),
                    )
                } else {
                    matched_count += 1;
                    (
                        MigrationToolStatus::Matched,
                        format!(
                            "Tool '{name}' has identical schema and is allowed in governed mode."
                        ),
                    )
                };
                entries.push(MigrationToolComparison {
                    tool_name: name.to_string(),
                    status,
                    direct_present: true,
                    governed_present: true,
                    governed_invokable,
                    schema_matches,
                    summary,
                });
            }
            (Some(_), None) => {
                missing_in_governed += 1;
                entries.push(MigrationToolComparison {
                    tool_name: name.to_string(),
                    status: MigrationToolStatus::OnlyInDirect,
                    direct_present: true,
                    governed_present: false,
                    governed_invokable: false,
                    schema_matches: false,
                    summary: format!(
                        "Tool '{name}' exists in direct catalog only; run Discover before migration."
                    ),
                });
            }
            (None, Some(g)) => {
                added_in_governed += 1;
                entries.push(MigrationToolComparison {
                    tool_name: name.to_string(),
                    status: MigrationToolStatus::OnlyInGoverned,
                    direct_present: false,
                    governed_present: true,
                    governed_invokable: g.enabled && !g.denied_by_policy,
                    schema_matches: false,
                    summary: format!(
                        "Tool '{name}' exists in governed catalog only (not in direct snapshot)."
                    ),
                });
            }
            (None, None) => {}
        }
    }

    let readiness = if missing_in_governed > 0 || diverged_count > 0 {
        "blocked"
    } else if restricted_count > 0 || added_in_governed > 0 {
        "needs_review"
    } else {
        "ready"
    };

    CatalogMigrationComparison {
        server_name: server_name.to_string(),
        readiness: readiness.to_string(),
        direct_count: direct_tools.len(),
        governed_count: governed_tools.len(),
        matched_count,
        restricted_count,
        diverged_count,
        missing_in_governed,
        added_in_governed,
        entries,
    }
}

// ===========================================================================
// OT-24.06 — Surface the server version that supplied a particular schema
// ===========================================================================

/// Identity captured from the MCP `initialize` handshake (`serverInfo` +
/// negotiated `protocolVersion`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerHandshakeProvenance {
    pub server_info_name: String,
    pub server_info_version: String,
    pub protocol_version: String,
    pub transport: String,
    pub captured_at: String,
}

/// Per-tool schema provenance binding a tool's schema fingerprint to the exact
/// server version that supplied it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolSchemaProvenance {
    pub server_id: String,
    pub server_name: String,
    pub tool_name: String,
    pub server_info_name: String,
    pub server_version: String,
    pub protocol_version: String,
    pub transport: String,
    pub schema_hash: String,
    pub captured_at: String,
    /// True when this tool was omitted from a newer discovery response and its
    /// row was retained historically under its original supplying version (OT-24.06).
    #[serde(default)]
    pub retained_historical: bool,
}

/// Persisted schema provenance state for one registered MCP server.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ServerSchemaProvenanceState {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latest_handshake: Option<ServerHandshakeProvenance>,
    #[serde(default)]
    pub tools: BTreeMap<String, ToolSchemaProvenance>,
}

fn provenance_settings_key(server_id: &str) -> String {
    format!("mcp_schema_provenance:{server_id}")
}

pub async fn load_schema_provenance(
    settings: &SettingsRepo,
    server_id: &str,
) -> Result<ServerSchemaProvenanceState> {
    let key = provenance_settings_key(server_id);
    let raw = settings.get(&key).await?;
    Ok(raw
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default())
}

pub async fn save_schema_provenance(
    settings: &SettingsRepo,
    server_id: &str,
    state: &ServerSchemaProvenanceState,
) -> Result<()> {
    let key = provenance_settings_key(server_id);
    let val = serde_json::to_value(state).unwrap_or_else(|_| json!({}));
    settings.put(&key, &val).await
}

/// Record the server version that supplied each tool present in the current
/// discovery response (OT-24.06). Tools retained from an earlier discovery that
/// were NOT present in `current_tools` keep their original supplying version
/// and are explicitly marked `retained_historical = true`.
pub fn record_discovered_provenance(
    state: &mut ServerSchemaProvenanceState,
    server: &McpServerDetail,
    handshake: &ServerHandshakeProvenance,
    current_tools: &[McpTool],
) {
    state.latest_handshake = Some(handshake.clone());
    let current_names: BTreeSet<&str> = current_tools.iter().map(|t| t.name.as_str()).collect();
    for (name, existing) in state.tools.iter_mut() {
        if !current_names.contains(name.as_str()) {
            existing.retained_historical = true;
        }
    }
    for tool in current_tools {
        let snap = ToolCapabilitySnapshot::from_tool(tool);
        state.tools.insert(
            tool.name.clone(),
            ToolSchemaProvenance {
                server_id: server.id.clone(),
                server_name: server.name.clone(),
                tool_name: tool.name.clone(),
                server_info_name: handshake.server_info_name.clone(),
                server_version: handshake.server_info_version.clone(),
                protocol_version: handshake.protocol_version.clone(),
                transport: handshake.transport.clone(),
                schema_hash: snap.capability_hash(),
                captured_at: handshake.captured_at.clone(),
                retained_historical: false,
            },
        );
    }
}

// ===========================================================================
// OT-24.07 — Validate saved tool arguments against refreshed schemas
// ===========================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedArgIssue {
    pub path: String,
    pub code: String,
    pub expected: String,
    pub actual: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedArgsValidationReport {
    pub tool_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_version: Option<String>,
    pub valid: bool,
    pub executed: bool,
    pub decision: String, // "allowed" | "refused"
    pub summary: String,
    pub issues: Vec<SavedArgIssue>,
}

fn json_type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(n) if n.is_i64() || n.is_u64() => "integer",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn type_matches(expected: &str, v: &Value) -> bool {
    match expected {
        "null" => v.is_null(),
        "boolean" => v.is_boolean(),
        "integer" => v.as_i64().is_some() || v.as_u64().is_some(),
        "number" => v.is_number(),
        "string" => v.is_string(),
        "array" => v.is_array(),
        "object" => v.is_object(),
        _ => true,
    }
}

fn validate_value_against_schema(
    path: &str,
    schema: &Value,
    value: &Value,
    issues: &mut Vec<SavedArgIssue>,
) {
    let Some(schema_obj) = schema.as_object() else {
        return;
    };

    // 1. Type check (supports single string or union array).
    if let Some(ty) = schema_obj.get("type") {
        let allowed_types: Vec<&str> = match ty {
            Value::String(s) => vec![s.as_str()],
            Value::Array(arr) => arr.iter().filter_map(Value::as_str).collect(),
            _ => Vec::new(),
        };
        if !allowed_types.is_empty() && !allowed_types.iter().any(|t| type_matches(t, value)) {
            let expected = allowed_types.join(" | ");
            let actual = json_type_name(value).to_string();
            issues.push(SavedArgIssue {
                path: path.to_string(),
                code: "type_mismatch".into(),
                expected: expected.clone(),
                actual: actual.clone(),
                message: format!("Field '{path}' expected {expected}, got {actual}."),
            });
            return;
        }
    }

    // 2. Enum membership.
    if let Some(allowed) = schema_obj.get("enum").and_then(Value::as_array) {
        let canonical = canonicalize_value(value);
        if !allowed.iter().any(|a| canonicalize_value(a) == canonical) {
            let expected = allowed
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            issues.push(SavedArgIssue {
                path: path.to_string(),
                code: "enum_mismatch".into(),
                expected: format!("[{expected}]"),
                actual: value.to_string(),
                message: format!(
                    "Field '{path}' value {value} is not in allowed enum [{expected}]."
                ),
            });
        }
    }

    // 3. String constraints.
    if let Some(s) = value.as_str() {
        let len = s.chars().count();
        if let Some(min_len) = schema_obj.get("minLength").and_then(Value::as_u64) {
            if (len as u64) < min_len {
                issues.push(SavedArgIssue {
                    path: path.to_string(),
                    code: "min_length".into(),
                    expected: format!(">= {min_len} chars"),
                    actual: format!("{len} chars"),
                    message: format!("Field '{path}' must be at least {min_len} characters."),
                });
            }
        }
        if let Some(max_len) = schema_obj.get("maxLength").and_then(Value::as_u64) {
            if (len as u64) > max_len {
                issues.push(SavedArgIssue {
                    path: path.to_string(),
                    code: "max_length".into(),
                    expected: format!("<= {max_len} chars"),
                    actual: format!("{len} chars"),
                    message: format!("Field '{path}' must be at most {max_len} characters."),
                });
            }
        }
    }

    // 4. Numeric bounds.
    if let Some(n) = value.as_f64() {
        if let Some(min) = schema_obj.get("minimum").and_then(Value::as_f64) {
            if n < min {
                issues.push(SavedArgIssue {
                    path: path.to_string(),
                    code: "minimum".into(),
                    expected: format!(">= {min}"),
                    actual: n.to_string(),
                    message: format!("Field '{path}' must be >= {min}."),
                });
            }
        }
        if let Some(max) = schema_obj.get("maximum").and_then(Value::as_f64) {
            if n > max {
                issues.push(SavedArgIssue {
                    path: path.to_string(),
                    code: "maximum".into(),
                    expected: format!("<= {max}"),
                    actual: n.to_string(),
                    message: format!("Field '{path}' must be <= {max}."),
                });
            }
        }
    }

    // 5. Object properties, required keys, additionalProperties: false.
    if let Some(obj) = value.as_object() {
        let props = schema_obj.get("properties").and_then(Value::as_object);
        if let Some(required) = schema_obj.get("required").and_then(Value::as_array) {
            for req in required.iter().filter_map(Value::as_str) {
                if !obj.contains_key(req) {
                    let child_path = if path == "$" {
                        req.to_string()
                    } else {
                        format!("{path}.{req}")
                    };
                    issues.push(SavedArgIssue {
                        path: child_path.clone(),
                        code: "missing_required".into(),
                        expected: "present".into(),
                        actual: "missing".into(),
                        message: format!("Missing required argument '{child_path}'."),
                    });
                }
            }
        }

        let disallow_extra = schema_obj
            .get("additionalProperties")
            .and_then(Value::as_bool)
            == Some(false);
        for (k, v) in obj {
            let child_path = if path == "$" {
                k.clone()
            } else {
                format!("{path}.{k}")
            };
            if let Some(prop_schema) = props.and_then(|p| p.get(k)) {
                validate_value_against_schema(&child_path, prop_schema, v, issues);
            } else if disallow_extra {
                issues.push(SavedArgIssue {
                    path: child_path.clone(),
                    code: "additional_property".into(),
                    expected: "no unknown keys".into(),
                    actual: k.clone(),
                    message: format!(
                        "Argument '{child_path}' is no longer accepted by the refreshed schema."
                    ),
                });
            }
        }
    }

    // 6. Array items.
    if let Some(arr) = value.as_array() {
        if let Some(item_schema) = schema_obj.get("items") {
            for (idx, item) in arr.iter().enumerate() {
                let child_path = format!("{path}[{idx}]");
                validate_value_against_schema(&child_path, item_schema, item, issues);
            }
        }
    }
}

/// Validate saved tool arguments against a refreshed tool schema BEFORE any
/// execution occurs. Invalid arguments produce a refusal with `executed = false`
/// identifying the exact tool and every incompatible field.
pub fn validate_saved_arguments(
    tool_name: &str,
    refreshed_schema: &Value,
    saved_args: &Value,
    server_version: Option<&str>,
) -> SavedArgsValidationReport {
    let mut issues = Vec::new();
    if !saved_args.is_object() {
        issues.push(SavedArgIssue {
            path: "$".into(),
            code: "root_not_object".into(),
            expected: "object".into(),
            actual: json_type_name(saved_args).into(),
            message: format!("Saved arguments for '{tool_name}' must be a JSON object."),
        });
    } else {
        validate_value_against_schema("$", refreshed_schema, saved_args, &mut issues);
    }

    let valid = issues.is_empty();
    let summary = if valid {
        format!("Saved arguments for '{tool_name}' match the refreshed schema.")
    } else {
        format!(
            "Refused '{tool_name}' before execution: {} argument issue(s) against refreshed schema.",
            issues.len()
        )
    };
    SavedArgsValidationReport {
        tool_name: tool_name.to_string(),
        server_version: server_version.map(str::to_string),
        valid,
        executed: false,
        decision: if valid { "allowed" } else { "refused" }.into(),
        summary,
        issues,
    }
}

// ===========================================================================
// OT-24.13 — Detect conflicting aliases for the same registered server
// ===========================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AliasConflictKind {
    /// Two registered entries point to the same canonical target endpoint under
    /// different alias names (e.g. `github` and `gh-prod`).
    DuplicateTargetDifferentAlias,
    /// Two registered entries claim the same normalized alias name for
    /// different targets or conflicting run modes.
    DuplicateAliasDifferentTarget,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerAliasConflict {
    pub kind: AliasConflictKind,
    pub canonical_key: String,
    pub server_ids: Vec<String>,
    pub aliases: Vec<String>,
    pub summary: String,
    pub remediation: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AliasConflictReport {
    pub has_conflicts: bool,
    pub checked_servers: usize,
    pub conflicts: Vec<ServerAliasConflict>,
}

/// Normalize an MCP server alias/name for conflict detection.
pub fn normalize_alias(name: &str) -> String {
    name.trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|seg| !seg.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

/// Normalize a URL preserving case-sensitive path & query while lowercasing
/// only scheme + host and stripping only the scheme's actual default port
/// (`:443` for `https`, `:80` for `http`) and trailing slash on the path (OT-24.13).
fn normalize_url_preserve_path(raw: &str) -> String {
    let trimmed = raw.trim();
    let Some((scheme_raw, rest)) = trimmed.split_once("://") else {
        return trimmed.trim_end_matches('/').to_string();
    };
    let scheme = scheme_raw.to_ascii_lowercase();
    let split_idx = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority_raw, tail) = rest.split_at(split_idx);
    let authority_lower = authority_raw.to_ascii_lowercase();
    let authority = if scheme == "https" {
        authority_lower
            .strip_suffix(":443")
            .unwrap_or(&authority_lower)
    } else if scheme == "http" {
        authority_lower
            .strip_suffix(":80")
            .unwrap_or(&authority_lower)
    } else {
        authority_lower.as_str()
    };
    // Preserve exact case of path and query; trim only trailing slash(es) on the path.
    let (path_part, query_part) = match tail.find(['?', '#']) {
        Some(idx) => tail.split_at(idx),
        None => (tail, ""),
    };
    let path_norm = path_part.trim_end_matches('/');
    format!("{scheme}://{authority}{path_norm}{query_part}")
}

/// Canonicalize a server's underlying endpoint so equivalent URLs or stdio
/// commands compare equal even when formatted slightly differently, without
/// collapsing distinct case-sensitive paths or queries.
pub fn canonical_server_target(server: &McpServerDetail) -> String {
    match server.transport.as_str() {
        "http" | "sse" => {
            let raw = server.url.as_deref().unwrap_or("");
            let normalized = normalize_url_preserve_path(raw);
            format!("{}://{normalized}", server.transport)
        }
        _ => {
            let cmd = server.command.trim();
            let args = server
                .args
                .iter()
                .map(|a| a.trim())
                .collect::<Vec<_>>()
                .join("\u{1f}");
            format!("stdio://{cmd}\u{1f}{args}")
        }
    }
}

/// Detect conflicting aliases across a set of registered MCP servers.
pub fn detect_server_alias_conflicts(servers: &[McpServerDetail]) -> AliasConflictReport {
    let mut by_target: BTreeMap<String, Vec<&McpServerDetail>> = BTreeMap::new();
    let mut by_alias: BTreeMap<String, Vec<&McpServerDetail>> = BTreeMap::new();

    for s in servers {
        by_target
            .entry(canonical_server_target(s))
            .or_default()
            .push(s);
        by_alias
            .entry(normalize_alias(&s.name))
            .or_default()
            .push(s);
    }

    let mut conflicts = Vec::new();

    for (target, group) in &by_target {
        if group.len() < 2 {
            continue;
        }
        let distinct_aliases: BTreeSet<String> =
            group.iter().map(|s| normalize_alias(&s.name)).collect();
        if distinct_aliases.len() > 1 {
            let aliases: Vec<String> = group.iter().map(|s| s.name.clone()).collect();
            let ids: Vec<String> = group.iter().map(|s| s.id.clone()).collect();
            conflicts.push(ServerAliasConflict {
                kind: AliasConflictKind::DuplicateTargetDifferentAlias,
                canonical_key: target.clone(),
                server_ids: ids,
                aliases: aliases.clone(),
                summary: format!(
                    "Aliases {} all point to the same registered server target ({target}).",
                    aliases.join(", ")
                ),
                remediation: "Consolidate duplicate entries into one canonical server alias and share it across workspaces instead of re-registering."
                    .into(),
            });
        }
    }

    for (alias, group) in &by_alias {
        if group.len() < 2 {
            continue;
        }
        let distinct_targets: BTreeSet<String> =
            group.iter().map(|s| canonical_server_target(s)).collect();
        let distinct_modes: BTreeSet<bool> = group.iter().map(|s| s.managed).collect();
        if distinct_targets.len() > 1 || distinct_modes.len() > 1 {
            let aliases: Vec<String> = group.iter().map(|s| s.name.clone()).collect();
            let ids: Vec<String> = group.iter().map(|s| s.id.clone()).collect();
            conflicts.push(ServerAliasConflict {
                kind: AliasConflictKind::DuplicateAliasDifferentTarget,
                canonical_key: alias.clone(),
                server_ids: ids,
                aliases: aliases.clone(),
                summary: format!(
                    "Conflicting servers share normalized alias '{alias}' ({}).",
                    aliases.join(" vs ")
                ),
                remediation: "Rename one server so every tool prefix and policy match resolves unambiguously."
                    .into(),
            });
        }
    }

    AliasConflictReport {
        has_conflicts: !conflicts.is_empty(),
        checked_servers: servers.len(),
        conflicts,
    }
}

/// Gate a tool dispatch against detected server alias conflicts. When the
/// target server participates in an alias conflict, dispatch is refused before
/// executing any tool action and identifies the exact tool and conflicting aliases.
pub fn check_alias_dispatch(
    servers: &[McpServerDetail],
    server_id: &str,
    tool_name: &str,
) -> std::result::Result<(), Value> {
    let report = detect_server_alias_conflicts(servers);
    if let Some(conflict) = report
        .conflicts
        .iter()
        .find(|c| c.server_ids.iter().any(|id| id == server_id))
    {
        return Err(json!({
            "decision": "refused",
            "executed": false,
            "tool": tool_name,
            "server_id": server_id,
            "reason": conflict.summary,
            "remediation": conflict.remediation,
            "conflicting_aliases": conflict.aliases,
        }));
    }
    Ok(())
}

// ===========================================================================
// OT-24.28 — Queue an MCP catalog refresh for the next safe turn boundary
// ===========================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CatalogRefreshStatus {
    /// Waiting because one or more agent turns are currently mid-flight.
    QueuedForTurnBoundary,
    /// Released at a safe boundary and ready for discovery to execute.
    ReadyToApply,
    /// Applied cleanly AFTER discovery persisted the updated catalog.
    Applied,
    /// Discovery failed when attempting to apply this refresh.
    Failed,
    /// Refused mid-turn attempt without mutating active tool schemas.
    RefusedMidTurn,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueuedCatalogRefresh {
    pub id: String,
    pub server_id: String,
    pub server_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    pub reason: String,
    pub requested_by: String,
    pub requested_at: String,
    pub status: CatalogRefreshStatus,
    pub blocking_sessions: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub applied_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogRefreshQueueSnapshot {
    pub active_turns: Vec<String>,
    pub pending_count: usize,
    pub applied_count: usize,
    pub items: Vec<QueuedCatalogRefresh>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TurnBoundaryDecision {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<String>,
    pub server_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    pub decision: String, // "ready_to_apply" | "applied" | "failed" | "queued_for_turn_boundary" | "refused_mid_turn"
    pub executed: bool,
    pub blocking_sessions: Vec<String>,
    pub summary: String,
}

#[derive(Debug, Default)]
struct RefreshQueueState {
    /// Manually registered active turns (`begin_turn` / `end_turn`).
    active_turns: BTreeSet<String>,
    /// Live active turns observed directly from SQLite (`sessions` in `working`
    /// state + open `agent_runtime_sessions` with `pending`/`running` turn
    /// entities) so real agent turns automatically defer refreshes without
    /// relying on manual boundary calls (OT-24.28).
    observed_active_turns: BTreeSet<String>,
    items: Vec<QueuedCatalogRefresh>,
    seq: u64,
}

impl RefreshQueueState {
    fn all_active_turns(&self) -> Vec<String> {
        self.active_turns
            .union(&self.observed_active_turns)
            .cloned()
            .collect()
    }

    fn has_active_turns(&self) -> bool {
        !self.active_turns.is_empty() || !self.observed_active_turns.is_empty()
    }
}

/// Thread-safe queue that defers MCP catalog refreshes until active agent turns
/// reach a safe turn boundary so schemas never shift mid-turn.
///
/// Items transition `QueuedForTurnBoundary -> ReadyToApply` on turn completion
/// (or start `ReadyToApply` when idle), and only become `Applied` after
/// [`Self::mark_applied`] is called following a successful persisted `discover()`
/// (or `Failed` via [`Self::mark_failed`]) (OT-24.28).
#[derive(Clone, Default)]
pub struct CatalogRefreshQueue {
    inner: Arc<Mutex<RefreshQueueState>>,
}

impl CatalogRefreshQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn begin_turn(&self, session_id: impl Into<String>) {
        if let Ok(mut g) = self.inner.lock() {
            g.active_turns.insert(session_id.into());
        }
    }

    /// End an active turn. When no turns remain active, queued refreshes move
    /// to `ReadyToApply` and are returned so the caller actually runs
    /// `McpService::discover` before marking them `Applied` or `Failed`.
    pub fn end_turn(&self, session_id: &str) -> Vec<QueuedCatalogRefresh> {
        let Ok(mut g) = self.inner.lock() else {
            return Vec::new();
        };
        g.active_turns.remove(session_id);
        g.observed_active_turns.remove(session_id);
        let no_active_turns = !g.has_active_turns();
        let mut released = Vec::new();
        for item in &mut g.items {
            item.blocking_sessions.retain(|s| s != session_id);
            if item.status == CatalogRefreshStatus::QueuedForTurnBoundary && no_active_turns {
                item.status = CatalogRefreshStatus::ReadyToApply;
                released.push(item.clone());
            }
        }
        released
    }

    /// Synchronize live active turns observed from the daemon's database
    /// (working PTY agent sessions + open structured runtime turns).
    /// When the combined active set becomes empty, atomically transitions every
    /// `QueuedForTurnBoundary` item to `ReadyToApply` and returns them so
    /// discovery runs exactly once (OT-24.28).
    pub fn sync_observed_active_turns(
        &self,
        observed: BTreeSet<String>,
    ) -> Vec<QueuedCatalogRefresh> {
        let Ok(mut g) = self.inner.lock() else {
            return Vec::new();
        };
        g.observed_active_turns = observed;
        let combined: BTreeSet<String> = g
            .active_turns
            .union(&g.observed_active_turns)
            .cloned()
            .collect();
        let no_active_turns = combined.is_empty();
        let mut released = Vec::new();
        for item in &mut g.items {
            if item.status == CatalogRefreshStatus::QueuedForTurnBoundary {
                item.blocking_sessions.retain(|s| combined.contains(s));
                if no_active_turns {
                    item.status = CatalogRefreshStatus::ReadyToApply;
                    released.push(item.clone());
                }
            }
        }
        released
    }

    pub fn has_pending_refreshes(&self) -> bool {
        self.inner.lock().is_ok_and(|g| {
            g.items
                .iter()
                .any(|i| i.status == CatalogRefreshStatus::QueuedForTurnBoundary)
        })
    }

    /// Mark a released/idle refresh `Applied` ONLY after `discover()` succeeds
    /// and updates the persisted catalog.
    pub fn mark_applied(&self, item_id: &str) -> Option<QueuedCatalogRefresh> {
        let Ok(mut g) = self.inner.lock() else {
            return None;
        };
        let item = g.items.iter_mut().find(|i| i.id == item_id)?;
        item.status = CatalogRefreshStatus::Applied;
        item.applied_at = Some(Utc::now().to_rfc3339());
        item.error = None;
        Some(item.clone())
    }

    /// Mark a released/idle refresh `Failed` when `discover()` returns an error.
    pub fn mark_failed(
        &self,
        item_id: &str,
        error: impl Into<String>,
    ) -> Option<QueuedCatalogRefresh> {
        let Ok(mut g) = self.inner.lock() else {
            return None;
        };
        let item = g.items.iter_mut().find(|i| i.id == item_id)?;
        item.status = CatalogRefreshStatus::Failed;
        item.error = Some(error.into());
        Some(item.clone())
    }

    /// Request a catalog refresh. If `force_immediate` is `true` while a turn
    /// is active, the unsafe mid-turn swap is refused (`executed: false`) so no
    /// tool schema changes underneath an in-flight turn; otherwise it queues
    /// safely for the next turn boundary (or returns `ready_to_apply` when idle
    /// so the service executes `discover()` before marking `Applied`).
    pub fn request_refresh(
        &self,
        server_id: impl Into<String>,
        server_name: impl Into<String>,
        tool_name: Option<String>,
        reason: impl Into<String>,
        requested_by: impl Into<String>,
        force_immediate: bool,
    ) -> TurnBoundaryDecision {
        let server_id = server_id.into();
        let server_name = server_name.into();
        let reason = reason.into();
        let requested_by = requested_by.into();
        let Ok(mut g) = self.inner.lock() else {
            return TurnBoundaryDecision {
                item_id: None,
                server_id,
                tool_name,
                decision: "refused_mid_turn".into(),
                executed: false,
                blocking_sessions: Vec::new(),
                summary: "Refresh queue lock unavailable; refresh not executed.".into(),
            };
        };

        let blockers = g.all_active_turns();
        if !blockers.is_empty() && force_immediate {
            return TurnBoundaryDecision {
                item_id: None,
                server_id,
                tool_name: tool_name.clone(),
                decision: "refused_mid_turn".into(),
                executed: false,
                blocking_sessions: blockers.clone(),
                summary: format!(
                    "Refused mid-turn catalog refresh for '{}'{} while {} turn(s) are active ({}). Queue for next turn boundary instead.",
                    server_name,
                    tool_name
                        .as_deref()
                        .map(|t| format!(" (tool '{t}')"))
                        .unwrap_or_default(),
                    blockers.len(),
                    blockers.join(", ")
                ),
            };
        }

        g.seq += 1;
        let now = Utc::now().to_rfc3339();
        let is_idle = blockers.is_empty();
        let item_id = format!("refresh-{}", g.seq);
        let status = if is_idle {
            CatalogRefreshStatus::ReadyToApply
        } else {
            CatalogRefreshStatus::QueuedForTurnBoundary
        };
        let item = QueuedCatalogRefresh {
            id: item_id.clone(),
            server_id: server_id.clone(),
            server_name: server_name.clone(),
            tool_name: tool_name.clone(),
            reason,
            requested_by,
            requested_at: now,
            status,
            blocking_sessions: blockers.clone(),
            applied_at: None,
            error: None,
        };
        g.items.push(item);
        if g.items.len() > 200 {
            let drain = g.items.len() - 200;
            g.items.drain(0..drain);
        }

        if is_idle {
            TurnBoundaryDecision {
                item_id: Some(item_id),
                server_id,
                tool_name,
                decision: "ready_to_apply".into(),
                executed: false,
                blocking_sessions: Vec::new(),
                summary: format!(
                    "Safe idle boundary available for '{server_name}'; awaiting discovery."
                ),
            }
        } else {
            TurnBoundaryDecision {
                item_id: Some(item_id),
                server_id,
                tool_name,
                decision: "queued_for_turn_boundary".into(),
                executed: false,
                blocking_sessions: blockers.clone(),
                summary: format!(
                    "Queued catalog refresh for '{server_name}' until active turn(s) complete: {}.",
                    blockers.join(", ")
                ),
            }
        }
    }

    pub fn snapshot(&self) -> CatalogRefreshQueueSnapshot {
        let Ok(g) = self.inner.lock() else {
            return CatalogRefreshQueueSnapshot {
                active_turns: Vec::new(),
                pending_count: 0,
                applied_count: 0,
                items: Vec::new(),
            };
        };
        let pending_count = g
            .items
            .iter()
            .filter(|i| i.status == CatalogRefreshStatus::QueuedForTurnBoundary)
            .count();
        let applied_count = g
            .items
            .iter()
            .filter(|i| i.status == CatalogRefreshStatus::Applied)
            .count();
        CatalogRefreshQueueSnapshot {
            active_turns: g.all_active_turns(),
            pending_count,
            applied_count,
            items: g.items.clone(),
        }
    }
}

/// Helper to build a map from server_id to schema provenance version for UI lookup.
pub fn server_version_index(
    states: &HashMap<String, ServerSchemaProvenanceState>,
) -> HashMap<String, String> {
    states
        .iter()
        .filter_map(|(sid, st)| {
            st.latest_handshake
                .as_ref()
                .map(|h| (sid.clone(), h.server_info_version.clone()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_server(id: &str, name: &str, ws: &str, shared: Vec<&str>) -> McpServerDetail {
        McpServerDetail {
            id: id.into(),
            workspace_id: ws.into(),
            name: name.into(),
            transport: "http".into(),
            command: String::new(),
            args: Vec::new(),
            env: BTreeMap::new(),
            url: Some("https://mcp.example.com/v1".into()),
            description: None,
            headers: BTreeMap::new(),
            secret_env_keys: Vec::new(),
            secret_header_keys: Vec::new(),
            has_secret: false,
            injection_risk: "low".into(),
            managed: true,
            default_tool_access: "allow".into(),
            enabled: true,
            health_status: "healthy".into(),
            health_checked_at: None,
            health_latency_ms: Some(12),
            health_error: None,
            tools_count: 1,
            tools_discovered_at: None,
            created_by: "u-1".into(),
            created_at: "2026-12-20T00:00:00Z".into(),
            updated_at: "2026-12-20T00:00:00Z".into(),
            all_workspaces: false,
            shared_workspace_ids: shared.into_iter().map(String::from).collect(),
        }
    }

    fn sample_tool(server_id: &str, name: &str, schema: Value) -> McpTool {
        McpTool {
            id: format!("tool-{name}"),
            server_id: server_id.into(),
            name: name.into(),
            title: None,
            description: Some("Deterministic test tool".into()),
            input_schema: schema,
            annotations: json!({}),
            risk_label: "read".into(),
            injection_risk: "low".into(),
            mutating: false,
            supports_dry_run: true,
            enabled: true,
            require_approval: false,
            risk_overridden: false,
            unreviewed: false,
            changed_since_review: false,
            created_at: "2026-12-20T00:00:00Z".into(),
            updated_at: "2026-12-20T00:00:00Z".into(),
        }
    }

    #[test]
    fn ot_24_04_explains_workspace_only_visibility_and_refusal() {
        let server = sample_server("srv-1", "linear", "ws-alpha", vec![]);
        let tool = sample_tool("srv-1", "list_issues", json!({"type": "object"}));

        let allowed = explain_workspace_visibility(
            &server,
            Some(&tool),
            "list_issues",
            "ws-alpha",
            &[],
            &[],
            "agent",
        );
        assert!(allowed.visible);
        assert_eq!(allowed.decision, "visible");
        assert_eq!(allowed.tool_name, "list_issues");

        let refused = explain_workspace_visibility(
            &server,
            Some(&tool),
            "list_issues",
            "ws-beta",
            &[],
            &[],
            "agent",
        );
        assert!(!refused.visible);
        assert!(!refused.executed);
        assert_eq!(refused.decision, "refused");
        assert_eq!(refused.tool_name, "list_issues");
        assert_eq!(refused.blocking_stage.as_deref(), Some("workspace_scope"));
        assert!(refused.summary.contains("ws-beta"));
    }

    #[test]
    fn ot_24_05_compares_direct_and_governed_catalogs_with_refusal_parity() {
        let direct = vec![
            CatalogToolEntry {
                name: "read_issue".into(),
                description: Some("Read".into()),
                input_schema: json!({"type":"object","properties":{"id":{"type":"string"}}}),
                enabled: true,
                require_approval: false,
                denied_by_policy: false,
            },
            CatalogToolEntry {
                name: "delete_issue".into(),
                description: Some("Delete".into()),
                input_schema: json!({"type":"object","properties":{"id":{"type":"string"}}}),
                enabled: true,
                require_approval: false,
                denied_by_policy: false,
            },
        ];
        let governed = vec![
            direct[0].clone(),
            CatalogToolEntry {
                denied_by_policy: true,
                ..direct[1].clone()
            },
        ];
        let diff = compare_direct_and_governed_catalogs("linear", &direct, &governed);
        assert_eq!(diff.readiness, "needs_review");
        assert_eq!(diff.matched_count, 1);
        assert_eq!(diff.restricted_count, 1);
        let del = diff
            .entries
            .iter()
            .find(|e| e.tool_name == "delete_issue")
            .unwrap();
        assert_eq!(del.status, MigrationToolStatus::GovernanceRestricted);
        assert!(!del.governed_invokable);
    }

    #[test]
    fn ot_24_06_records_server_version_that_supplied_schema() {
        let server = sample_server("srv-1", "github", "ws-alpha", vec![]);
        let tool = sample_tool(
            "srv-1",
            "get_pr",
            json!({"type":"object","properties":{"pr":{"type":"integer"}}}),
        );
        let handshake = ServerHandshakeProvenance {
            server_info_name: "github-mcp-server".into(),
            server_info_version: "2.4.1".into(),
            protocol_version: "2025-03-26".into(),
            transport: "http".into(),
            captured_at: "2026-12-20T18:00:00Z".into(),
        };
        let mut state = ServerSchemaProvenanceState::default();
        record_discovered_provenance(&mut state, &server, &handshake, &[tool]);
        let prov = state.tools.get("get_pr").expect("provenance recorded");
        assert_eq!(prov.server_version, "2.4.1");
        assert_eq!(prov.protocol_version, "2025-03-26");
        assert_eq!(prov.tool_name, "get_pr");
    }

    #[test]
    fn ot_24_07_validates_saved_arguments_against_refreshed_schema() {
        let refreshed = json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["env", "limit"],
            "properties": {
                "env": { "type": "string", "enum": ["staging", "prod"] },
                "limit": { "type": "integer", "minimum": 1, "maximum": 100 }
            }
        });
        let ok = validate_saved_arguments(
            "deploy_release",
            &refreshed,
            &json!({"env": "staging", "limit": 10}),
            Some("2.4.1"),
        );
        assert!(ok.valid);
        assert_eq!(ok.decision, "allowed");

        let bad = validate_saved_arguments(
            "deploy_release",
            &refreshed,
            &json!({"env": "dev", "legacy_flag": true}),
            Some("2.4.1"),
        );
        assert!(!bad.valid);
        assert!(!bad.executed);
        assert_eq!(bad.decision, "refused");
        assert_eq!(bad.tool_name, "deploy_release");
        assert!(bad
            .issues
            .iter()
            .any(|i| i.code == "missing_required" && i.path == "limit"));
        assert!(bad
            .issues
            .iter()
            .any(|i| i.code == "enum_mismatch" && i.path == "env"));
        assert!(bad
            .issues
            .iter()
            .any(|i| i.code == "additional_property" && i.path == "legacy_flag"));
    }

    #[test]
    fn ot_24_13_detects_conflicting_aliases_for_same_server() {
        let s1 = sample_server("srv-1", "github", "ws-1", vec![]);
        let mut s2 = sample_server("srv-2", "gh-prod", "ws-1", vec![]);
        s2.url = Some("https://mcp.example.com/v1/".into()); // trailing slash same target
        let mut s3 = sample_server("srv-3", "linear", "ws-1", vec![]);
        s3.url = Some("https://linear.example.com/mcp".into());

        let report = detect_server_alias_conflicts(&[s1.clone(), s2.clone(), s3.clone()]);
        assert!(report.has_conflicts);
        assert_eq!(report.conflicts.len(), 1);
        assert_eq!(
            report.conflicts[0].kind,
            AliasConflictKind::DuplicateTargetDifferentAlias
        );

        // Allowed dispatch for non-conflicting server s3
        assert!(check_alias_dispatch(
            &[s1.clone(), s2.clone(), s3.clone()],
            "srv-3",
            "list_issues"
        )
        .is_ok());

        // Refused dispatch for conflicting alias s1
        let refused = check_alias_dispatch(&[s1, s2, s3], "srv-1", "create_pr").unwrap_err();
        assert_eq!(refused["decision"], "refused");
        assert_eq!(refused["executed"], false);
        assert_eq!(refused["tool"], "create_pr");
    }

    #[test]
    fn ot_24_28_queues_catalog_refresh_until_safe_turn_boundary() {
        let q = CatalogRefreshQueue::new();
        q.begin_turn("sess-active-1");

        // Unsafe forced mid-turn swap is refused without execution
        let refused = q.request_refresh(
            "srv-1",
            "github",
            Some("get_pr".into()),
            "schema drift",
            "admin",
            true,
        );
        assert_eq!(refused.decision, "refused_mid_turn");
        assert!(!refused.executed);
        assert_eq!(refused.tool_name.as_deref(), Some("get_pr"));

        // Safe request queues for next turn boundary
        let queued = q.request_refresh(
            "srv-1",
            "github",
            Some("get_pr".into()),
            "schema drift",
            "admin",
            false,
        );
        assert_eq!(queued.decision, "queued_for_turn_boundary");
        assert!(!queued.executed);
        assert_eq!(q.snapshot().pending_count, 1);

        // Ending the active turn releases the queued refresh as ReadyToApply
        // (never prematurely Applied before discovery persists the catalog).
        let released = q.end_turn("sess-active-1");
        assert_eq!(released.len(), 1);
        assert_eq!(released[0].status, CatalogRefreshStatus::ReadyToApply);
        assert_eq!(q.snapshot().applied_count, 0);

        let applied = q.mark_applied(&released[0].id).unwrap();
        assert_eq!(applied.status, CatalogRefreshStatus::Applied);
        assert_eq!(q.snapshot().pending_count, 0);
        assert_eq!(q.snapshot().applied_count, 1);
    }

    #[test]
    fn ot_24_13_preserves_case_sensitive_paths_and_queries() {
        let mut s_upper = sample_server("srv-a", "team-a", "ws-1", vec![]);
        s_upper.url = Some("https://Example.Test:443/TeamA?Env=Prod".into());
        let mut s_lower = sample_server("srv-b", "team-a-lower", "ws-1", vec![]);
        s_lower.url = Some("https://example.test/teama?Env=Prod".into());
        let mut s_equiv = sample_server("srv-c", "team-a-dup", "ws-1", vec![]);
        s_equiv.url = Some("https://example.test/TeamA/?Env=Prod".into());

        // Distinct case-sensitive paths must NOT conflict.
        let distinct = detect_server_alias_conflicts(&[s_upper.clone(), s_lower.clone()]);
        assert!(
            !distinct.has_conflicts,
            "case-sensitive paths /TeamA and /teama must remain distinct: {distinct:?}"
        );

        // Equivalent scheme/host/default-port/trailing-slash MUST conflict.
        let equiv = detect_server_alias_conflicts(&[s_upper, s_equiv]);
        assert!(equiv.has_conflicts);
        assert_eq!(equiv.conflicts.len(), 1);
    }

    #[test]
    fn ot_24_04_separates_discover_and_invoke_permissions() {
        let srv = sample_server("srv-1", "linear", "ws-1", vec![]);
        let tool = sample_tool("srv-1", "list_issues", json!({}));
        let vis_only = explain_workspace_visibility_with_access(
            &srv,
            Some(&tool),
            "list_issues",
            "ws-1",
            &[],
            &[],
            "agent",
            true,
            false,
        );
        assert!(vis_only.visible);
        assert!(!vis_only.can_invoke);
        assert_eq!(vis_only.decision, "visible_no_invoke");
        assert_eq!(vis_only.blocking_stage.as_deref(), Some("rbac_invoke"));
        assert!(vis_only.summary.contains("lacks 'invoke'"));
    }

    #[test]
    fn ot_24_06_preserves_historical_provenance_for_dropped_tools() {
        let srv = sample_server("srv-1", "github", "ws-1", vec![]);
        let t_pr = sample_tool("srv-1", "get_pr", json!({}));
        let t_list = sample_tool("srv-1", "list_prs", json!({}));
        let h1 = ServerHandshakeProvenance {
            server_info_name: "github-mcp".into(),
            server_info_version: "1.0.0".into(),
            protocol_version: "2025-03-26".into(),
            transport: "http".into(),
            captured_at: "2026-01-01T00:00:00Z".into(),
        };
        let mut state = ServerSchemaProvenanceState::default();
        record_discovered_provenance(&mut state, &srv, &h1, &[t_pr.clone(), t_list.clone()]);
        assert_eq!(state.tools["get_pr"].server_version, "1.0.0");
        assert!(!state.tools["get_pr"].retained_historical);

        // v2 drops `get_pr` and only returns `list_prs`.
        let h2 = ServerHandshakeProvenance {
            server_info_version: "2.0.0".into(),
            ..h1
        };
        record_discovered_provenance(&mut state, &srv, &h2, &[t_list]);
        assert_eq!(state.tools["list_prs"].server_version, "2.0.0");
        assert!(!state.tools["list_prs"].retained_historical);
        // Retained `get_pr` MUST keep v1.0.0 and be marked historical!
        assert_eq!(state.tools["get_pr"].server_version, "1.0.0");
        assert!(state.tools["get_pr"].retained_historical);
    }
}
