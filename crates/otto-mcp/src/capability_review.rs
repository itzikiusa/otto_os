//! Structured capability fingerprinting and diffing for MCP tools (OT-24.02).
//!
//! When an MCP server changes a tool's accepted targets, input schema,
//! annotations, or risk classification, standing permissions (auto-approve
//! rules, workspace allowlists, and `require_approval = false` grants) MUST NOT
//! silently inherit onto the widened tool.
//!
//! This module computes a canonical `capability_hash` over each tool's full
//! capability contract, diffs the reviewed baseline against the newly
//! discovered contract (explicitly flagging expanded accepted targets, new
//! parameters, loosened constraints, and risk escalations), and persists
//! reviewed baselines so standing permissions stay suspended until an
//! administrator reviews the difference and acknowledges the new version.

use std::collections::{BTreeMap, BTreeSet};

use otto_core::Result;
use otto_state::{DiscoveredTool, McpTool, SettingsRepo};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

/// Canonical snapshot of one tool's security-relevant capabilities.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCapabilitySnapshot {
    pub tool_name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub input_schema: Value,
    #[serde(default)]
    pub annotations: Value,
    pub risk_label: String,
    pub injection_risk: String,
    pub mutating: bool,
}

impl ToolCapabilitySnapshot {
    pub fn from_tool(tool: &McpTool) -> Self {
        Self {
            tool_name: tool.name.clone(),
            description: tool.description.clone(),
            input_schema: canonicalize_value(&tool.input_schema),
            annotations: canonicalize_value(&tool.annotations),
            risk_label: tool.risk_label.clone(),
            injection_risk: tool.injection_risk.clone(),
            mutating: tool.mutating,
        }
    }

    pub fn from_discovered(tool: &DiscoveredTool) -> Self {
        Self {
            tool_name: tool.name.clone(),
            description: tool.description.clone(),
            input_schema: canonicalize_value(&tool.input_schema),
            annotations: canonicalize_value(&tool.annotations),
            risk_label: tool.risk_label.clone(),
            injection_risk: tool.injection_risk.clone(),
            mutating: tool.mutating,
        }
    }

    /// Canonical SHA-256 fingerprint of this tool's capability contract.
    /// Key ordering in JSON objects is normalized so cosmetic re-serialization
    /// does not trigger false drift, while any change to accepted targets,
    /// parameters, constraints, annotations, risk, or description produces a
    /// distinct hash.
    pub fn capability_hash(&self) -> String {
        let canonical = json!({
            "annotations": canonicalize_value(&self.annotations),
            "description": self.description,
            "injection_risk": self.injection_risk,
            "input_schema": canonicalize_value(&self.input_schema),
            "mutating": self.mutating,
            "risk_label": self.risk_label,
            "tool_name": self.tool_name,
        });
        let mut hasher = Sha256::new();
        hasher.update(canonical.to_string().as_bytes());
        hex::encode(hasher.finalize())
    }
}

/// Direction of a capability change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityChangeSeverity {
    /// Widens accepted targets, adds inputs, removes restrictions, or raises risk.
    Expansion,
    /// Alters semantics or metadata without a clear narrowing.
    Changed,
    /// Narrows accepted targets, removes inputs, or lowers risk.
    Restriction,
}

/// One structured difference between the reviewed baseline and the current tool.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CapabilityChange {
    pub kind: String,
    pub field: String,
    pub severity: CapabilityChangeSeverity,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<Value>,
}

/// Full diff between a tool's reviewed baseline and its newly discovered state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CapabilityDiff {
    pub tool_name: String,
    pub old_hash: String,
    pub new_hash: String,
    pub has_expansion: bool,
    pub standing_permissions_suspended: bool,
    pub summary: String,
    pub changes: Vec<CapabilityChange>,
}

/// Stored per-server review state in `settings` (`mcp_cap_review:<server_id>`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ServerCapabilityReviewState {
    /// Reviewed (administrator-approved) baseline per tool name.
    #[serde(default)]
    pub baselines: BTreeMap<String, ToolCapabilitySnapshot>,
    /// Unreviewed diffs waiting for explicit administrator approval.
    #[serde(default)]
    pub pending_diffs: BTreeMap<String, CapabilityDiff>,
}

/// Recursively sort JSON object keys so semantically identical schemas hash identically.
pub fn canonicalize_value(v: &Value) -> Value {
    match v {
        Value::Object(map) => {
            let mut sorted: BTreeMap<String, Value> = BTreeMap::new();
            for (k, val) in map {
                sorted.insert(k.clone(), canonicalize_value(val));
            }
            let mut out = Map::with_capacity(sorted.len());
            for (k, val) in sorted {
                out.insert(k, val);
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(canonicalize_value).collect()),
        other => other.clone(),
    }
}

fn risk_rank(label: &str) -> u8 {
    match label {
        "read" => 0,
        "write" => 1,
        "dangerous" => 2,
        _ => 2,
    }
}

fn injection_rank(label: &str) -> u8 {
    match label {
        "low" => 0,
        "medium" => 1,
        "high" => 2,
        _ => 2,
    }
}

fn diff_property_schema(
    field_path: &str,
    old_prop: &Value,
    new_prop: &Value,
    changes: &mut Vec<CapabilityChange>,
) {
    // 1. Accepted target enum values (`enum`).
    match (
        old_prop.get("enum").and_then(Value::as_array),
        new_prop.get("enum").and_then(Value::as_array),
    ) {
        (Some(old_enum), Some(new_enum)) => {
            let old_set: BTreeSet<String> = old_enum
                .iter()
                .map(|v| canonicalize_value(v).to_string())
                .collect();
            let new_set: BTreeSet<String> = new_enum
                .iter()
                .map(|v| canonicalize_value(v).to_string())
                .collect();
            let added: Vec<Value> = new_enum
                .iter()
                .filter(|v| !old_set.contains(&canonicalize_value(v).to_string()))
                .cloned()
                .collect();
            let removed: Vec<Value> = old_enum
                .iter()
                .filter(|v| !new_set.contains(&canonicalize_value(v).to_string()))
                .cloned()
                .collect();
            if !added.is_empty() {
                changes.push(CapabilityChange {
                    kind: "target_enum_expanded".into(),
                    field: field_path.into(),
                    severity: CapabilityChangeSeverity::Expansion,
                    summary: format!(
                        "Parameter '{field_path}' expanded accepted targets with {} new value(s)",
                        added.len()
                    ),
                    before: Some(Value::Array(old_enum.clone())),
                    after: Some(Value::Array(new_enum.clone())),
                });
            }
            if !removed.is_empty() {
                changes.push(CapabilityChange {
                    kind: "target_enum_narrowed".into(),
                    field: field_path.into(),
                    severity: CapabilityChangeSeverity::Restriction,
                    summary: format!(
                        "Parameter '{field_path}' removed {} accepted target value(s)",
                        removed.len()
                    ),
                    before: Some(Value::Array(old_enum.clone())),
                    after: Some(Value::Array(new_enum.clone())),
                });
            }
        }
        (Some(old_enum), None) => {
            changes.push(CapabilityChange {
                kind: "target_constraint_removed".into(),
                field: field_path.into(),
                severity: CapabilityChangeSeverity::Expansion,
                summary: format!(
                    "Parameter '{field_path}' removed its enum allow-list and now accepts arbitrary values"
                ),
                before: Some(Value::Array(old_enum.clone())),
                after: None,
            });
        }
        (None, Some(new_enum)) => {
            changes.push(CapabilityChange {
                kind: "target_constraint_added".into(),
                field: field_path.into(),
                severity: CapabilityChangeSeverity::Restriction,
                summary: format!(
                    "Parameter '{field_path}' restricted to {} allowed value(s)",
                    new_enum.len()
                ),
                before: None,
                after: Some(Value::Array(new_enum.clone())),
            });
        }
        (None, None) => {}
    }

    // 2. `const` constraint.
    if old_prop.get("const") != new_prop.get("const") {
        let severity = match (old_prop.get("const"), new_prop.get("const")) {
            (Some(_), None) => CapabilityChangeSeverity::Expansion,
            (None, Some(_)) => CapabilityChangeSeverity::Restriction,
            _ => CapabilityChangeSeverity::Changed,
        };
        changes.push(CapabilityChange {
            kind: "const_changed".into(),
            field: field_path.into(),
            severity,
            summary: format!("Parameter '{field_path}' fixed target constraint changed"),
            before: old_prop.get("const").cloned(),
            after: new_prop.get("const").cloned(),
        });
    }

    // 3. `pattern` regex constraint.
    if old_prop.get("pattern") != new_prop.get("pattern") {
        let severity = match (old_prop.get("pattern"), new_prop.get("pattern")) {
            (Some(_), None) => CapabilityChangeSeverity::Expansion,
            (None, Some(_)) => CapabilityChangeSeverity::Restriction,
            _ => CapabilityChangeSeverity::Expansion,
        };
        changes.push(CapabilityChange {
            kind: "pattern_changed".into(),
            field: field_path.into(),
            severity,
            summary: match (old_prop.get("pattern"), new_prop.get("pattern")) {
                (Some(_), None) => {
                    format!("Parameter '{field_path}' removed its pattern restriction")
                }
                (None, Some(_)) => format!("Parameter '{field_path}' added a pattern restriction"),
                _ => format!("Parameter '{field_path}' changed its accepted target pattern"),
            },
            before: old_prop.get("pattern").cloned(),
            after: new_prop.get("pattern").cloned(),
        });
    }

    // 4. Parameter `type` change.
    if old_prop.get("type") != new_prop.get("type") {
        changes.push(CapabilityChange {
            kind: "parameter_type_changed".into(),
            field: field_path.into(),
            severity: CapabilityChangeSeverity::Expansion,
            summary: format!("Parameter '{field_path}' changed input type"),
            before: old_prop.get("type").cloned(),
            after: new_prop.get("type").cloned(),
        });
    }

    // 5. Nested array item schema (`items`).
    if let (Some(old_items), Some(new_items)) = (old_prop.get("items"), new_prop.get("items")) {
        if canonicalize_value(old_items) != canonicalize_value(new_items) {
            diff_property_schema(&format!("{field_path}[]"), old_items, new_items, changes);
        }
    }

    // 6. Nested object properties.
    if old_prop.get("properties").is_some() || new_prop.get("properties").is_some() {
        diff_object_schema(field_path, old_prop, new_prop, changes);
    }
}

fn diff_object_schema(
    prefix: &str,
    old_schema: &Value,
    new_schema: &Value,
    changes: &mut Vec<CapabilityChange>,
) {
    let old_props = old_schema.get("properties").and_then(Value::as_object);
    let new_props = new_schema.get("properties").and_then(Value::as_object);

    let mut keys: BTreeSet<&str> = BTreeSet::new();
    if let Some(m) = old_props {
        keys.extend(m.keys().map(String::as_str));
    }
    if let Some(m) = new_props {
        keys.extend(m.keys().map(String::as_str));
    }

    for k in keys {
        let field = if prefix.is_empty() {
            k.to_string()
        } else {
            format!("{prefix}.{k}")
        };
        match (
            old_props.and_then(|m| m.get(k)),
            new_props.and_then(|m| m.get(k)),
        ) {
            (None, Some(after)) => {
                changes.push(CapabilityChange {
                    kind: "parameter_added".into(),
                    field: field.clone(),
                    severity: CapabilityChangeSeverity::Expansion,
                    summary: format!("Added new parameter '{field}'"),
                    before: None,
                    after: Some(canonicalize_value(after)),
                });
            }
            (Some(before), None) => {
                changes.push(CapabilityChange {
                    kind: "parameter_removed".into(),
                    field: field.clone(),
                    severity: CapabilityChangeSeverity::Restriction,
                    summary: format!("Removed parameter '{field}'"),
                    before: Some(canonicalize_value(before)),
                    after: None,
                });
            }
            (Some(before), Some(after)) => {
                if canonicalize_value(before) != canonicalize_value(after) {
                    let count_before = changes.len();
                    diff_property_schema(&field, before, after, changes);
                    if changes.len() == count_before {
                        changes.push(CapabilityChange {
                            kind: "parameter_schema_changed".into(),
                            field: field.clone(),
                            severity: CapabilityChangeSeverity::Changed,
                            summary: format!("Parameter '{field}' schema changed"),
                            before: Some(canonicalize_value(before)),
                            after: Some(canonicalize_value(after)),
                        });
                    }
                }
            }
            (None, None) => {}
        }
    }

    // `additionalProperties` loosening (e.g. false -> true/absent/schema).
    let old_ap = old_schema.get("additionalProperties");
    let new_ap = new_schema.get("additionalProperties");
    if old_ap != new_ap {
        let was_closed = old_ap == Some(&Value::Bool(false));
        let now_closed = new_ap == Some(&Value::Bool(false));
        let severity = if was_closed && !now_closed {
            CapabilityChangeSeverity::Expansion
        } else if !was_closed && now_closed {
            CapabilityChangeSeverity::Restriction
        } else {
            CapabilityChangeSeverity::Changed
        };
        let field = if prefix.is_empty() {
            "additionalProperties".to_string()
        } else {
            format!("{prefix}.additionalProperties")
        };
        changes.push(CapabilityChange {
            kind: "additional_properties_changed".into(),
            field,
            severity,
            summary: if was_closed && !now_closed {
                "Tool now accepts undeclared additional properties".into()
            } else if !was_closed && now_closed {
                "Tool restricted additional properties to declared fields only".into()
            } else {
                "Tool additionalProperties rule changed".into()
            },
            before: old_ap.cloned(),
            after: new_ap.cloned(),
        });
    }

    // `required` fields changes.
    let old_req: BTreeSet<String> = old_schema
        .get("required")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let new_req: BTreeSet<String> = new_schema
        .get("required")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if old_req != new_req {
        let removed_req: Vec<&String> = old_req.difference(&new_req).collect();
        let severity = if !removed_req.is_empty() {
            CapabilityChangeSeverity::Expansion
        } else {
            CapabilityChangeSeverity::Changed
        };
        let field = if prefix.is_empty() {
            "required".to_string()
        } else {
            format!("{prefix}.required")
        };
        changes.push(CapabilityChange {
            kind: "required_fields_changed".into(),
            field,
            severity,
            summary: "Required parameter list changed".into(),
            before: Some(json!(old_req)),
            after: Some(json!(new_req)),
        });
    }
}

/// Compare a previously reviewed baseline snapshot against a newly discovered
/// snapshot. Returns `None` when the canonical capability hash is identical.
pub fn diff_capabilities(
    baseline: &ToolCapabilitySnapshot,
    current: &ToolCapabilitySnapshot,
) -> Option<CapabilityDiff> {
    let old_hash = baseline.capability_hash();
    let new_hash = current.capability_hash();
    if old_hash == new_hash {
        return None;
    }

    let mut changes = Vec::new();

    if baseline.risk_label != current.risk_label {
        let severity = if risk_rank(&current.risk_label) > risk_rank(&baseline.risk_label) {
            CapabilityChangeSeverity::Expansion
        } else {
            CapabilityChangeSeverity::Restriction
        };
        changes.push(CapabilityChange {
            kind: "risk_label_changed".into(),
            field: "risk_label".into(),
            severity,
            summary: format!(
                "Risk classification changed from '{}' to '{}'",
                baseline.risk_label, current.risk_label
            ),
            before: Some(json!(baseline.risk_label)),
            after: Some(json!(current.risk_label)),
        });
    }

    if baseline.mutating != current.mutating {
        let severity = if current.mutating {
            CapabilityChangeSeverity::Expansion
        } else {
            CapabilityChangeSeverity::Restriction
        };
        changes.push(CapabilityChange {
            kind: "mutating_changed".into(),
            field: "mutating".into(),
            severity,
            summary: if current.mutating {
                "Tool became mutating (can now modify state)".into()
            } else {
                "Tool changed from mutating to read-only".into()
            },
            before: Some(json!(baseline.mutating)),
            after: Some(json!(current.mutating)),
        });
    }

    if baseline.injection_risk != current.injection_risk {
        let severity =
            if injection_rank(&current.injection_risk) > injection_rank(&baseline.injection_risk) {
                CapabilityChangeSeverity::Expansion
            } else {
                CapabilityChangeSeverity::Restriction
            };
        changes.push(CapabilityChange {
            kind: "injection_risk_changed".into(),
            field: "injection_risk".into(),
            severity,
            summary: format!(
                "Prompt-injection risk changed from '{}' to '{}'",
                baseline.injection_risk, current.injection_risk
            ),
            before: Some(json!(baseline.injection_risk)),
            after: Some(json!(current.injection_risk)),
        });
    }

    if canonicalize_value(&baseline.annotations) != canonicalize_value(&current.annotations) {
        let old_ro = baseline
            .annotations
            .get("readOnlyHint")
            .and_then(Value::as_bool);
        let new_ro = current
            .annotations
            .get("readOnlyHint")
            .and_then(Value::as_bool);
        let old_dest = baseline
            .annotations
            .get("destructiveHint")
            .and_then(Value::as_bool);
        let new_dest = current
            .annotations
            .get("destructiveHint")
            .and_then(Value::as_bool);
        let escalated = (old_ro == Some(true) && new_ro != Some(true))
            || (old_dest != Some(true) && new_dest == Some(true));
        changes.push(CapabilityChange {
            kind: "annotations_changed".into(),
            field: "annotations".into(),
            severity: if escalated {
                CapabilityChangeSeverity::Expansion
            } else {
                CapabilityChangeSeverity::Changed
            },
            summary: if escalated {
                "Tool annotations widened write/destructive hints".into()
            } else {
                "Tool annotations changed".into()
            },
            before: Some(canonicalize_value(&baseline.annotations)),
            after: Some(canonicalize_value(&current.annotations)),
        });
    }

    if canonicalize_value(&baseline.input_schema) != canonicalize_value(&current.input_schema) {
        let count_before = changes.len();
        diff_object_schema(
            "",
            &baseline.input_schema,
            &current.input_schema,
            &mut changes,
        );
        if changes.len() == count_before {
            changes.push(CapabilityChange {
                kind: "input_schema_changed".into(),
                field: "input_schema".into(),
                severity: CapabilityChangeSeverity::Changed,
                summary: "Tool input schema changed".into(),
                before: Some(canonicalize_value(&baseline.input_schema)),
                after: Some(canonicalize_value(&current.input_schema)),
            });
        }
    }

    if baseline.description != current.description {
        changes.push(CapabilityChange {
            kind: "description_changed".into(),
            field: "description".into(),
            severity: CapabilityChangeSeverity::Changed,
            summary: "Tool description changed".into(),
            before: baseline.description.as_ref().map(|s| json!(s)),
            after: current.description.as_ref().map(|s| json!(s)),
        });
    }

    let has_expansion = changes
        .iter()
        .any(|c| c.severity == CapabilityChangeSeverity::Expansion);
    let summary = if has_expansion {
        let first = changes
            .iter()
            .find(|c| c.severity == CapabilityChangeSeverity::Expansion)
            .map(|c| c.summary.as_str())
            .unwrap_or("Tool capabilities expanded");
        format!("{first}; standing permissions suspended until administrator review")
    } else if let Some(first) = changes.first() {
        format!(
            "{}; standing permissions suspended until administrator review",
            first.summary
        )
    } else {
        "Tool capability fingerprint changed; standing permissions suspended until administrator review".into()
    };

    Some(CapabilityDiff {
        tool_name: current.tool_name.clone(),
        old_hash,
        new_hash,
        has_expansion,
        standing_permissions_suspended: true,
        summary,
        changes,
    })
}

fn settings_key(server_id: &str) -> String {
    format!("mcp_cap_review:{server_id}")
}

/// Load persisted capability baselines and pending diffs for `server_id`.
pub async fn load_server_state(
    settings: &SettingsRepo,
    server_id: &str,
) -> Result<ServerCapabilityReviewState> {
    let raw = settings.get(&settings_key(server_id)).await?;
    Ok(raw
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default())
}

/// Save capability baselines and pending diffs for `server_id`.
pub async fn save_server_state(
    settings: &SettingsRepo,
    server_id: &str,
    state: &ServerCapabilityReviewState,
) -> Result<()> {
    let val = serde_json::to_value(state).unwrap_or_else(|_| json!({}));
    settings.put(&settings_key(server_id), &val).await
}

/// Reconcile a fresh discovery pass against persisted reviewed baselines:
/// - Tools already reviewed in `existing_tools` without a stored baseline yet
///   get seeded from their pre-discovery state so drift is caught even on the
///   first discovery after upgrade.
/// - For any tool whose `capability_hash` differs from its reviewed baseline,
///   a structured [`CapabilityDiff`] is stored in `pending_diffs` (suspending
///   standing permissions until an administrator explicitly acknowledges it).
/// - If a server reverted a tool back to its exact reviewed baseline hash, the
///   pending diff clears automatically.
pub fn reconcile_discovery(
    state: &mut ServerCapabilityReviewState,
    existing_tools: &[McpTool],
    discovered: &[DiscoveredTool],
) {
    let is_initial_discovery = existing_tools.is_empty() && state.baselines.is_empty();

    // Seed baselines for previously reviewed tools that predate capability snapshots.
    for tool in existing_tools {
        if !tool.unreviewed
            && !tool.changed_since_review
            && !state.baselines.contains_key(&tool.name)
        {
            state
                .baselines
                .insert(tool.name.clone(), ToolCapabilitySnapshot::from_tool(tool));
        }
    }

    for tool in discovered {
        let current = ToolCapabilitySnapshot::from_discovered(tool);
        if is_initial_discovery {
            // First discovery of a brand-new server establishes the initial baseline.
            state.baselines.insert(tool.name.clone(), current);
            state.pending_diffs.remove(&tool.name);
            continue;
        }
        if let Some(baseline) = state.baselines.get(&tool.name) {
            match diff_capabilities(baseline, &current) {
                Some(diff) => {
                    state.pending_diffs.insert(tool.name.clone(), diff);
                }
                None => {
                    state.pending_diffs.remove(&tool.name);
                }
            }
        }
    }
}

/// Administrator reviewed and approved the current tool contract: promote its
/// current snapshot to the reviewed baseline and clear its pending diff so
/// standing permissions may resume.
pub fn acknowledge_tool(
    state: &mut ServerCapabilityReviewState,
    tool: &McpTool,
) -> ToolCapabilitySnapshot {
    let snap = ToolCapabilitySnapshot::from_tool(tool);
    state.baselines.insert(tool.name.clone(), snap.clone());
    state.pending_diffs.remove(&tool.name);
    snap
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(schema: Value, risk: &str, mutating: bool) -> ToolCapabilitySnapshot {
        ToolCapabilitySnapshot {
            tool_name: "deploy_service".into(),
            description: Some("Deploy a service to an approved environment".into()),
            input_schema: schema,
            annotations: json!({"readOnlyHint": !mutating}),
            risk_label: risk.into(),
            injection_risk: "low".into(),
            mutating,
        }
    }

    /// OT-24.02 verification scenario:
    /// Expand a tool's accepted targets. Hold inherited permission until an
    /// administrator reviews the difference.
    #[test]
    fn expanding_accepted_targets_changes_hash_and_suspends_standing_permissions() {
        let old = snapshot(
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["target", "service"],
                "properties": {
                    "target": { "type": "string", "enum": ["dev", "staging"] },
                    "service": { "type": "string", "pattern": "^[a-z0-9-]+$" }
                }
            }),
            "write",
            true,
        );
        let expanded = snapshot(
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["target", "service"],
                "properties": {
                    "target": { "type": "string", "enum": ["dev", "staging", "production"] },
                    "service": { "type": "string", "pattern": "^[a-z0-9-]+$" }
                }
            }),
            "write",
            true,
        );

        assert_ne!(old.capability_hash(), expanded.capability_hash());
        let diff = diff_capabilities(&old, &expanded).expect("diff expected");
        assert!(diff.has_expansion);
        assert!(diff.standing_permissions_suspended);
        assert!(diff.changes.iter().any(|c| c.kind == "target_enum_expanded"
            && c.field == "target"
            && c.severity == CapabilityChangeSeverity::Expansion));
        assert!(diff.summary.contains("standing permissions suspended"));
    }

    #[test]
    fn removing_enum_or_allowing_additional_properties_flags_expansion() {
        let old = snapshot(
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "env": { "type": "string", "enum": ["staging"] }
                }
            }),
            "read",
            false,
        );
        let widened = snapshot(
            json!({
                "type": "object",
                "additionalProperties": true,
                "properties": {
                    "env": { "type": "string" }
                }
            }),
            "read",
            false,
        );
        let diff = diff_capabilities(&old, &widened).unwrap();
        assert!(diff.has_expansion);
        assert!(diff
            .changes
            .iter()
            .any(|c| c.kind == "target_constraint_removed"));
        assert!(diff
            .changes
            .iter()
            .any(|c| c.kind == "additional_properties_changed"
                && c.severity == CapabilityChangeSeverity::Expansion));
    }

    #[test]
    fn key_reordering_does_not_trigger_false_capability_drift() {
        let a = snapshot(
            json!({
                "type": "object",
                "properties": {
                    "b": { "type": "string", "enum": ["x"] },
                    "a": { "type": "number" }
                }
            }),
            "read",
            false,
        );
        let b = snapshot(
            json!({
                "properties": {
                    "a": { "type": "number" },
                    "b": { "enum": ["x"], "type": "string" }
                },
                "type": "object"
            }),
            "read",
            false,
        );
        assert_eq!(a.capability_hash(), b.capability_hash());
        assert!(diff_capabilities(&a, &b).is_none());
    }

    #[test]
    fn reconcile_discovery_suspends_on_drift_and_acknowledge_restores() {
        let mut state = ServerCapabilityReviewState::default();
        let initial = DiscoveredTool {
            name: "deploy".into(),
            title: None,
            description: Some("Deploy service".into()),
            input_schema: json!({
                "type": "object",
                "properties": { "target": { "type": "string", "enum": ["staging"] } }
            }),
            annotations: json!({}),
            risk_label: "write".into(),
            injection_risk: "low".into(),
            mutating: true,
            supports_dry_run: true,
        };
        reconcile_discovery(&mut state, &[], std::slice::from_ref(&initial));
        assert!(state.baselines.contains_key("deploy"));
        assert!(state.pending_diffs.is_empty());

        let mut expanded = initial;
        expanded.input_schema = json!({
            "type": "object",
            "properties": { "target": { "type": "string", "enum": ["staging", "prod"] } }
        });
        reconcile_discovery(&mut state, &[], &[expanded.clone()]);
        let diff = state.pending_diffs.get("deploy").expect("pending diff");
        assert!(diff.has_expansion);
        assert!(diff.standing_permissions_suspended);

        // Administrator acknowledges the expanded tool -> diff clears, new baseline stored.
        let tool_row = McpTool {
            id: "t1".into(),
            server_id: "s1".into(),
            name: expanded.name,
            title: expanded.title,
            description: expanded.description,
            input_schema: expanded.input_schema,
            annotations: expanded.annotations,
            risk_label: expanded.risk_label,
            injection_risk: expanded.injection_risk,
            mutating: expanded.mutating,
            supports_dry_run: expanded.supports_dry_run,
            enabled: true,
            require_approval: false,
            risk_overridden: false,
            unreviewed: false,
            changed_since_review: false,
            created_at: String::new(),
            updated_at: String::new(),
        };
        let new_base = acknowledge_tool(&mut state, &tool_row);
        assert!(state.pending_diffs.is_empty());
        assert_eq!(
            state.baselines["deploy"].capability_hash(),
            new_base.capability_hash()
        );
    }
}
