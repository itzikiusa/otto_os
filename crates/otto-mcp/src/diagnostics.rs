//! MCP governance diagnostics, latency breakdown, dry-run boundary clarity,
//! policy-rule failure rollups, discovery-vs-invocation cost tracking, minimal
//! scrubbed support export, and tail latency percentiles.
//!
//! Covers:
//! - **OT-24.08**: Display call latency split between approval, queue and execution
//! - **OT-24.11**: Distinguish simulated policy decisions from downstream behavior a dry run cannot check
//! - **OT-24.15**: Summarize authorization failures by policy rule
//! - **OT-24.24**: Show tool discovery costs alongside direct invocation costs
//! - **OT-24.25**: Export a minimal scrubbed failing call for support
//! - **OT-24.29**: Show tail latency and request volume alongside average tool-call duration

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use chrono::Utc;
use otto_core::redact::{redact_json, redact_text};
use otto_state::{McpCallLogRow, McpPolicy};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

// ===========================================================================
// OT-24.08 — Call latency split: approval wait vs queue wait vs execution
// ===========================================================================

/// Per-call timing breakdown separating human approval latency, per-server
/// queue wait, and actual downstream execution duration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallLatencyBreakdown {
    pub call_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_name: Option<String>,
    pub tool: String,
    pub decision: String,
    pub executed: bool,
    pub approval_wait_ms: u64,
    pub queue_wait_ms: u64,
    pub execution_ms: u64,
    pub total_ms: u64,
    pub recorded_at: String,
}

/// Measurements from the approval, admission and invocation stages.
#[derive(Debug, Clone, Copy, Default)]
pub struct CallTimings {
    pub approval_wait_ms: u64,
    pub queue_wait_ms: u64,
    pub execution_ms: u64,
}

impl CallLatencyBreakdown {
    pub fn new(
        call_id: impl Into<String>,
        server_id: Option<String>,
        server_name: Option<String>,
        tool: impl Into<String>,
        decision: impl Into<String>,
        executed: bool,
        timings: CallTimings,
    ) -> Self {
        let CallTimings {
            approval_wait_ms,
            queue_wait_ms,
            execution_ms,
        } = timings;
        let exec = if executed { execution_ms } else { 0 };
        let total = approval_wait_ms
            .saturating_add(queue_wait_ms)
            .saturating_add(exec);
        Self {
            call_id: call_id.into(),
            server_id,
            server_name,
            tool: tool.into(),
            decision: decision.into(),
            executed,
            approval_wait_ms,
            queue_wait_ms,
            execution_ms: exec,
            total_ms: total,
            recorded_at: Utc::now().to_rfc3339(),
        }
    }
}

/// Bounded ring buffer of recent call latency splits in memory.
#[derive(Clone, Default)]
pub struct LatencyTracker {
    entries: Arc<Mutex<Vec<CallLatencyBreakdown>>>,
}

impl LatencyTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&self, entry: CallLatencyBreakdown) {
        if let Ok(mut g) = self.entries.lock() {
            g.push(entry);
            if g.len() > 500 {
                let drop_n = g.len() - 500;
                g.drain(0..drop_n);
            }
        }
    }

    pub fn list(&self, server_id: Option<&str>, tool: Option<&str>) -> Vec<CallLatencyBreakdown> {
        let Ok(g) = self.entries.lock() else {
            return Vec::new();
        };
        g.iter()
            .rev()
            .filter(|e| {
                server_id.is_none_or(|sid| e.server_id.as_deref() == Some(sid))
                    && tool.is_none_or(|t| e.tool == t)
            })
            .cloned()
            .collect()
    }
}

// ===========================================================================
// OT-24.11 — Distinguish simulated policy decisions from unchecked downstream behavior
// ===========================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SimulationCheck {
    pub name: String,
    pub status: String, // "passed" | "blocked" | "requires_approval" | "requires_dry_run"
    pub detail: String,
}

/// Explicit boundary report for a dry-run preview: what Otto's governance
/// pipeline deterministically verified versus what only a live downstream call
/// can reveal.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DryRunBoundaryReport {
    pub executed: bool,
    pub mode: String,
    pub server: String,
    pub tool: String,
    pub simulated_decision: String, // "would_allow" | "would_require_approval" | "would_deny"
    pub arguments_redacted: Value,
    pub verified_by_simulation: Vec<SimulationCheck>,
    pub unverified_downstream: Vec<String>,
    pub note: String,
}

/// Build a structured dry-run preview that clearly separates deterministic
/// control-plane checks from downstream runtime behavior a dry run cannot check.
pub fn build_dry_run_preview(
    server_name: &str,
    tool_name: &str,
    args: &Value,
    risk_label: &str,
    policy_verdict: &str,
    requires_approval: bool,
    capability_suspended: bool,
) -> DryRunBoundaryReport {
    let denied = policy_verdict == "deny";
    let simulated_decision = if denied {
        "would_deny"
    } else if requires_approval || capability_suspended {
        "would_require_approval"
    } else {
        "would_allow"
    };

    let mut verified = vec![
        SimulationCheck {
            name: "workspace_and_allowlist".into(),
            status: "passed".into(),
            detail: format!(
                "Server '{server_name}' and tool '{tool_name}' are reachable in this workspace."
            ),
        },
        SimulationCheck {
            name: "policy_evaluation".into(),
            status: if denied {
                "blocked".into()
            } else if policy_verdict == "require_approval" {
                "requires_approval".into()
            } else if policy_verdict == "require_dry_run" {
                "requires_dry_run".into()
            } else {
                "passed".into()
            },
            detail: format!(
                "Control-plane policy evaluated to '{policy_verdict}' (risk: {risk_label})."
            ),
        },
        SimulationCheck {
            name: "capability_review".into(),
            status: if capability_suspended {
                "requires_approval".into()
            } else {
                "passed".into()
            },
            detail: if capability_suspended {
                "Tool schema changed since last review; standing permissions are held.".into()
            } else {
                "Tool capability fingerprint matches reviewed baseline.".into()
            },
        },
    ];
    if requires_approval && !denied {
        verified.push(SimulationCheck {
            name: "approval_gate".into(),
            status: "requires_approval".into(),
            detail: "A human approval card is required before live execution.".into(),
        });
    }

    let unverified_downstream = vec![
        "Downstream OAuth token freshness and remote server authentication".into(),
        "External service state preconditions (record existence, locks, quotas, rate limits)"
            .into(),
        "Remote server custom argument validation beyond advertised JSON Schema".into(),
        "Downstream execution latency, partial side effects, and network reachability".into(),
    ];

    DryRunBoundaryReport {
        executed: false,
        mode: "preview".into(),
        server: server_name.to_string(),
        tool: tool_name.to_string(),
        simulated_decision: simulated_decision.to_string(),
        arguments_redacted: redact_json(args).value,
        verified_by_simulation: verified,
        unverified_downstream,
        note: "Dry run simulated Otto control-plane checks only; the downstream tool was NOT executed.".into(),
    }
}

// ===========================================================================
// OT-24.15 — Summarize authorization failures by policy rule
// ===========================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyFailureBucket {
    pub rule_key: String,
    pub rule_name: String,
    pub category: String, // "policy_rule" | "allowlist" | "capability_review" | "tool_disabled" | "rbac" | "other"
    pub failure_count: usize,
    pub executed_count: usize,
    pub affected_tools: Vec<String>,
    pub sample_reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_seen_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthzFailureSummary {
    pub total_denied: usize,
    pub total_allowed: usize,
    pub total_executed_on_denial: usize,
    pub buckets: Vec<PolicyFailureBucket>,
}

/// Tag a policy denial reason with the exact matched rule ID so failure
/// aggregation never confuses two deny rules sharing the same explanation (OT-24.15).
pub fn format_policy_denial_reason(rule_id: &str, reason: &str) -> String {
    format!("[policy_id:{rule_id}] {reason}")
}

/// Extract an embedded `[policy_id:<id>]` marker from a denial reason, returning
/// `(Some(rule_id), clean_human_reason)`.
pub fn extract_policy_rule_id(raw: &str) -> (Option<String>, String) {
    const PREFIX: &str = "[policy_id:";
    if let Some(start) = raw.find(PREFIX) {
        let rest = &raw[start + PREFIX.len()..];
        if let Some(end_rel) = rest.find(']') {
            let id = rest[..end_rel].trim();
            if !id.is_empty() {
                let before = raw[..start].trim_end();
                let after = rest[end_rel + 1..].trim_start();
                let clean = match (before.is_empty(), after.is_empty()) {
                    (true, _) => after.to_string(),
                    (false, true) => before.to_string(),
                    (false, false) => format!("{before} {after}"),
                };
                return (Some(id.to_string()), clean);
            }
        }
    }
    (None, raw.to_string())
}

fn classify_denial_bucket(row: &McpCallLogRow, policies: &[McpPolicy]) -> (String, String, String) {
    let reason = row.decision_reason.as_deref().unwrap_or("denied");

    // 1. Exact captured rule ID (OT-24.15): unambiguously attributes to that rule
    //    even when multiple rules share identical human explanations.
    let (captured_id, clean_reason) = extract_policy_rule_id(reason);
    if let Some(rule_id) = captured_id {
        let rule_name = policies
            .iter()
            .find(|p| p.id == rule_id)
            .map(|p| p.name.clone())
            .unwrap_or_else(|| format!("Policy {rule_id}"));
        return (format!("policy:{rule_id}"), rule_name, "policy_rule".into());
    }

    let lower = clean_reason.to_ascii_lowercase();

    // 2. Historical untagged rows: only attribute to a policy rule when the
    //    match is unique. If two or more deny rules match the same reason text,
    //    leave the historical entry explicitly unattributed rather than guessing.
    let matching_policies: Vec<&McpPolicy> = policies
        .iter()
        .filter(|p| {
            if p.effect != "deny" {
                return false;
            }
            let reason_matches = p
                .reason
                .as_deref()
                .is_some_and(|r| !r.is_empty() && clean_reason.contains(r));
            let name_matches = !p.name.is_empty() && clean_reason.contains(&p.name);
            reason_matches || name_matches
        })
        .collect();
    if matching_policies.len() == 1 {
        let p = matching_policies[0];
        return (
            format!("policy:{}", p.id),
            p.name.clone(),
            "policy_rule".into(),
        );
    } else if matching_policies.len() > 1 {
        return (
            "unattributed:ambiguous_policy".into(),
            "Unattributed historical policy denial".into(),
            "unattributed".into(),
        );
    }
    if lower.contains("allowlist") {
        return (
            "gate:workspace_allowlist".into(),
            "Workspace allowlist".into(),
            "allowlist".into(),
        );
    }
    if lower.contains("standing permissions") || lower.contains("capability") {
        return (
            "gate:capability_review".into(),
            "Capability review hold".into(),
            "capability_review".into(),
        );
    }
    if lower.contains("disabled") {
        return (
            "gate:tool_disabled".into(),
            "Tool or server disabled".into(),
            "tool_disabled".into(),
        );
    }
    if lower.contains("resource access") || lower.contains("forbidden") || lower.contains("rbac") {
        return (
            "gate:rbac".into(),
            "Resource access / RBAC".into(),
            "rbac".into(),
        );
    }
    (
        format!(
            "reason:{}",
            clean_reason.chars().take(48).collect::<String>()
        ),
        clean_reason,
        "other".into(),
    )
}

/// Group authorization denials from audit rows by the policy rule or gate that
/// caused them. Guarantees visibility into `executed_count` (must stay 0).
pub fn summarize_authz_failures(
    rows: &[McpCallLogRow],
    policies: &[McpPolicy],
) -> AuthzFailureSummary {
    let mut total_denied = 0usize;
    let mut total_allowed = 0usize;
    let mut total_executed_on_denial = 0usize;

    struct Acc {
        rule_name: String,
        category: String,
        count: usize,
        executed_count: usize,
        tools: BTreeSet<String>,
        sample_reason: String,
        last_seen: Option<String>,
    }
    let mut map: BTreeMap<String, Acc> = BTreeMap::new();

    for row in rows {
        if row.decision == "denied" {
            total_denied += 1;
            let exec_here = usize::from(row.ok);
            total_executed_on_denial += exec_here;
            let (key, name, category) = classify_denial_bucket(row, policies);
            let (_, reason) =
                extract_policy_rule_id(row.decision_reason.as_deref().unwrap_or("denied"));
            let entry = map.entry(key).or_insert_with(|| Acc {
                rule_name: name,
                category,
                count: 0,
                executed_count: 0,
                tools: BTreeSet::new(),
                sample_reason: reason,
                last_seen: None,
            });
            entry.count += 1;
            entry.executed_count += exec_here;
            entry.tools.insert(row.tool.clone());
            if entry
                .last_seen
                .as_deref()
                .is_none_or(|prev| row.created_at.as_str() > prev)
            {
                entry.last_seen = Some(row.created_at.clone());
            }
        } else if matches!(
            row.decision.as_str(),
            "allowed" | "approved" | "auto_approved"
        ) {
            total_allowed += 1;
        }
    }

    let mut buckets: Vec<PolicyFailureBucket> = map
        .into_iter()
        .map(|(rule_key, acc)| PolicyFailureBucket {
            rule_key,
            rule_name: acc.rule_name,
            category: acc.category,
            failure_count: acc.count,
            executed_count: acc.executed_count,
            affected_tools: acc.tools.into_iter().collect(),
            sample_reason: acc.sample_reason,
            last_seen_at: acc.last_seen,
        })
        .collect();
    buckets.sort_by(|a, b| {
        b.failure_count
            .cmp(&a.failure_count)
            .then_with(|| a.rule_name.cmp(&b.rule_name))
    });

    AuthzFailureSummary {
        total_denied,
        total_allowed,
        total_executed_on_denial,
        buckets,
    }
}

// ===========================================================================
// OT-24.24 — Tool discovery costs alongside direct invocation costs
// ===========================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CostOperationSample {
    pub kind: String, // "discovery" | "invocation" | "refused"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_id: Option<String>,
    pub server_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    pub payload_bytes: u64,
    pub latency_ms: u64,
    pub executed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerCostRow {
    pub server_name: String,
    pub discovery_calls: usize,
    pub discovery_bytes: u64,
    pub discovery_est_tokens: u64,
    pub invocation_calls: usize,
    pub invocation_bytes: u64,
    pub invocation_est_tokens: u64,
    pub refused_calls: usize,
    pub discovery_share_pct: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiscoveryVsInvocationCostSummary {
    pub total_discovery_calls: usize,
    pub total_discovery_bytes: u64,
    pub total_discovery_est_tokens: u64,
    pub total_invocation_calls: usize,
    pub total_invocation_bytes: u64,
    pub total_invocation_est_tokens: u64,
    pub total_refused_calls: usize,
    pub discovery_share_pct: f64,
    pub by_server: Vec<ServerCostRow>,
}

fn estimate_tokens(bytes: u64) -> u64 {
    bytes.div_ceil(4)
}

/// Summarize tool discovery (`tools/list` / `otto_search`) costs alongside
/// direct tool invocation (`tools/call`) costs. Refused invocations execute no
/// tool action and contribute 0 invocation payload bytes.
pub fn summarize_discovery_vs_invocation_costs(
    samples: &[CostOperationSample],
) -> DiscoveryVsInvocationCostSummary {
    let mut by_server_map: BTreeMap<String, ServerCostRow> = BTreeMap::new();
    let mut tot_disc_calls = 0usize;
    let mut tot_disc_bytes = 0u64;
    let mut tot_inv_calls = 0usize;
    let mut tot_inv_bytes = 0u64;
    let mut tot_refused = 0usize;

    for s in samples {
        let row = by_server_map
            .entry(s.server_name.clone())
            .or_insert_with(|| ServerCostRow {
                server_name: s.server_name.clone(),
                discovery_calls: 0,
                discovery_bytes: 0,
                discovery_est_tokens: 0,
                invocation_calls: 0,
                invocation_bytes: 0,
                invocation_est_tokens: 0,
                refused_calls: 0,
                discovery_share_pct: 0.0,
            });
        match s.kind.as_str() {
            "discovery" => {
                row.discovery_calls += 1;
                row.discovery_bytes = row.discovery_bytes.saturating_add(s.payload_bytes);
                tot_disc_calls += 1;
                tot_disc_bytes = tot_disc_bytes.saturating_add(s.payload_bytes);
            }
            "refused" => {
                row.refused_calls += 1;
                tot_refused += 1;
            }
            _ => {
                if s.executed {
                    row.invocation_calls += 1;
                    row.invocation_bytes = row.invocation_bytes.saturating_add(s.payload_bytes);
                    tot_inv_calls += 1;
                    tot_inv_bytes = tot_inv_bytes.saturating_add(s.payload_bytes);
                } else {
                    row.refused_calls += 1;
                    tot_refused += 1;
                }
            }
        }
    }

    let by_server: Vec<ServerCostRow> = by_server_map
        .into_values()
        .map(|mut r| {
            r.discovery_est_tokens = estimate_tokens(r.discovery_bytes);
            r.invocation_est_tokens = estimate_tokens(r.invocation_bytes);
            let total = r.discovery_bytes.saturating_add(r.invocation_bytes);
            r.discovery_share_pct = if total == 0 {
                0.0
            } else {
                ((r.discovery_bytes as f64 / total as f64) * 1000.0).round() / 10.0
            };
            r
        })
        .collect();

    let grand_total = tot_disc_bytes.saturating_add(tot_inv_bytes);
    let discovery_share_pct = if grand_total == 0 {
        0.0
    } else {
        ((tot_disc_bytes as f64 / grand_total as f64) * 1000.0).round() / 10.0
    };

    DiscoveryVsInvocationCostSummary {
        total_discovery_calls: tot_disc_calls,
        total_discovery_bytes: tot_disc_bytes,
        total_discovery_est_tokens: estimate_tokens(tot_disc_bytes),
        total_invocation_calls: tot_inv_calls,
        total_invocation_bytes: tot_inv_bytes,
        total_invocation_est_tokens: estimate_tokens(tot_inv_bytes),
        total_refused_calls: tot_refused,
        discovery_share_pct,
        by_server,
    }
}

#[derive(Clone, Default)]
pub struct CostTracker {
    samples: Arc<Mutex<Vec<CostOperationSample>>>,
}

impl CostTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&self, sample: CostOperationSample) {
        if let Ok(mut g) = self.samples.lock() {
            g.push(sample);
            if g.len() > 1000 {
                let drop_n = g.len() - 1000;
                g.drain(0..drop_n);
            }
        }
    }

    pub fn summary(&self) -> DiscoveryVsInvocationCostSummary {
        let Ok(g) = self.samples.lock() else {
            return summarize_discovery_vs_invocation_costs(&[]);
        };
        summarize_discovery_vs_invocation_costs(&g)
    }
}

// ===========================================================================
// OT-24.25 — Export a minimal scrubbed failing call for support
// ===========================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScrubbedSupportExport {
    pub format_version: u32,
    pub exported_at: String,
    pub call_id: String,
    pub tool: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_name: Option<String>,
    pub decision: String,
    pub executed: bool,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<i64>,
    pub args_keys: Vec<String>,
    pub args_scrubbed: Value,
    pub redaction_count: usize,
    pub stripped_fields: Vec<String>,
}

fn scrub_local_paths(s: &str) -> (String, usize) {
    let mut out = s.to_string();
    let mut hits = 0usize;
    for prefix in ["/Users/", "/home/", "C:\\Users\\"] {
        while let Some(pos) = out.find(prefix) {
            let tail = &out[pos + prefix.len()..];
            let end_rel = tail
                .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ')' | ']'))
                .unwrap_or(tail.len());
            let end = pos + prefix.len() + end_rel;
            out.replace_range(pos..end, "<redacted-path>");
            hits += 1;
        }
    }
    (out, hits)
}

fn scrub_json_local_paths(v: &Value, hits: &mut usize) -> Value {
    match v {
        Value::String(s) => {
            let (clean, n) = scrub_local_paths(s);
            *hits += n;
            Value::String(clean)
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| scrub_json_local_paths(item, hits))
                .collect(),
        ),
        Value::Object(map) => {
            let mut out = serde_json::Map::with_capacity(map.len());
            for (k, val) in map {
                let (clean_key, kn) = scrub_local_paths(k);
                *hits += kn;
                out.insert(clean_key, scrub_json_local_paths(val, hits));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// Produce a minimal, scrubbed support bundle for one failing or refused MCP
/// call. Strips credentials, bearer tokens, secret values, local home paths
/// (recursively across arguments, keys, reasons, and errors), and user/session
/// identifiers while preserving exact tool identity and error diagnosis.
pub fn build_scrubbed_support_export(row: &McpCallLogRow) -> ScrubbedSupportExport {
    let mut redaction_count = 0usize;
    let parsed_args: Value =
        serde_json::from_str(&row.args_redacted_json).unwrap_or_else(|_| json!({}));
    let red_args = redact_json(&parsed_args);
    redaction_count += red_args.hits.iter().map(|h| h.count).sum::<usize>();
    let args_scrubbed = scrub_json_local_paths(&red_args.value, &mut redaction_count);
    let args_keys: Vec<String> = args_scrubbed
        .as_object()
        .map(|o| o.keys().cloned().collect())
        .unwrap_or_default();

    let scrub_opt = |opt: Option<&String>, count: &mut usize| -> Option<String> {
        opt.map(|raw| {
            let r = redact_text(raw);
            *count += r.hits.iter().map(|h| h.count).sum::<usize>();
            let (no_paths, path_hits) = scrub_local_paths(&r.value);
            *count += path_hits;
            no_paths
        })
    };

    let decision_reason = scrub_opt(row.decision_reason.as_ref(), &mut redaction_count);
    let error = scrub_opt(row.error.as_ref(), &mut redaction_count);

    // Refused/denied/rejected calls did not execute downstream.
    let executed = !matches!(
        row.decision.as_str(),
        "denied" | "rejected" | "pending_approval" | "dry_run"
    );

    ScrubbedSupportExport {
        format_version: 1,
        exported_at: Utc::now().to_rfc3339(),
        call_id: row.id.clone(),
        tool: row.tool.clone(),
        server_name: row.server_name.clone(),
        decision: row.decision.clone(),
        executed,
        ok: row.ok,
        decision_reason,
        error,
        latency_ms: row.latency_ms,
        args_keys,
        args_scrubbed,
        redaction_count,
        stripped_fields: vec![
            "caller_user_id".into(),
            "caller_session_id".into(),
            "workspace_id".into(),
            "secret_headers".into(),
            "secret_env".into(),
            "local_paths".into(),
        ],
    }
}

// ===========================================================================
// OT-24.29 — Tail latency (p50/p95/p99/max) and request volume alongside avg
// ===========================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolTailLatencyRow {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_name: Option<String>,
    pub tool: String,
    pub request_volume: usize,
    pub executed_count: usize,
    pub refused_count: usize,
    pub error_count: usize,
    pub avg_latency_ms: f64,
    pub p50_latency_ms: u64,
    pub p95_latency_ms: u64,
    pub p99_latency_ms: u64,
    pub max_latency_ms: u64,
}

fn nearest_rank_percentile(sorted: &[u64], pct: f64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let rank = ((pct / 100.0) * sorted.len() as f64).ceil() as usize;
    let idx = rank.saturating_sub(1).min(sorted.len() - 1);
    sorted[idx]
}

/// Compute request volume, average duration, and tail latencies (p50, p95, p99,
/// max) per `(server_id, tool)`. Refused calls are counted in `request_volume`
/// and `refused_count` but excluded from execution latency percentiles so fast
/// policy refusals never mask slow downstream execution tails.
pub fn compute_tail_latency_stats(rows: &[McpCallLogRow]) -> Vec<ToolTailLatencyRow> {
    struct Acc {
        server_id: Option<String>,
        server_name: Option<String>,
        tool: String,
        volume: usize,
        executed: usize,
        refused: usize,
        errors: usize,
        latencies: Vec<u64>,
    }

    let mut groups: BTreeMap<(Option<String>, String), Acc> = BTreeMap::new();
    for r in rows {
        let key = (r.server_id.clone(), r.tool.clone());
        let acc = groups.entry(key).or_insert_with(|| Acc {
            server_id: r.server_id.clone(),
            server_name: r.server_name.clone(),
            tool: r.tool.clone(),
            volume: 0,
            executed: 0,
            refused: 0,
            errors: 0,
            latencies: Vec::new(),
        });
        acc.volume += 1;
        if matches!(r.decision.as_str(), "denied" | "rejected") {
            acc.refused += 1;
            continue;
        }
        if matches!(
            r.decision.as_str(),
            "allowed" | "approved" | "auto_approved"
        ) {
            acc.executed += 1;
            if !r.ok {
                acc.errors += 1;
            }
            if let Some(ms) = r.latency_ms.filter(|&v| v >= 0) {
                acc.latencies.push(ms as u64);
            }
        }
    }

    let mut out: Vec<ToolTailLatencyRow> = groups
        .into_values()
        .map(|mut acc| {
            acc.latencies.sort_unstable();
            let avg = if acc.latencies.is_empty() {
                0.0
            } else {
                let sum: u64 = acc.latencies.iter().sum();
                ((sum as f64 / acc.latencies.len() as f64) * 10.0).round() / 10.0
            };
            ToolTailLatencyRow {
                server_id: acc.server_id,
                server_name: acc.server_name,
                tool: acc.tool,
                request_volume: acc.volume,
                executed_count: acc.executed,
                refused_count: acc.refused,
                error_count: acc.errors,
                avg_latency_ms: avg,
                p50_latency_ms: nearest_rank_percentile(&acc.latencies, 50.0),
                p95_latency_ms: nearest_rank_percentile(&acc.latencies, 95.0),
                p99_latency_ms: nearest_rank_percentile(&acc.latencies, 99.0),
                max_latency_ms: acc.latencies.last().copied().unwrap_or(0),
            }
        })
        .collect();
    out.sort_by(|a, b| {
        b.request_volume
            .cmp(&a.request_volume)
            .then_with(|| a.tool.cmp(&b.tool))
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(
        id: &str,
        tool: &str,
        decision: &str,
        ok: bool,
        latency_ms: Option<i64>,
        (reason, error): (Option<&str>, Option<&str>),
        args: &str,
    ) -> McpCallLogRow {
        McpCallLogRow {
            id: id.into(),
            workspace_id: Some("ws-1".into()),
            server_id: Some("srv-1".into()),
            server_name: Some("github".into()),
            tool: tool.into(),
            direction: "outbound".into(),
            caller_user_id: Some("user-alice".into()),
            caller_kind: Some("agent".into()),
            args_redacted_json: args.into(),
            decision: decision.into(),
            decision_reason: reason.map(String::from),
            risk_label: Some("write".into()),
            injection_risk: Some("low".into()),
            dry_run: false,
            ok,
            error: error.map(String::from),
            latency_ms,
            bytes: Some(512),
            rows: Some(1),
            approval_id: None,
            caller_session_id: Some("sess-123".into()),
            created_at: "2026-12-20T18:00:00Z".into(),
        }
    }

    #[test]
    fn ot_24_08_splits_approval_queue_and_execution_latency() {
        let tracker = LatencyTracker::new();
        tracker.record(CallLatencyBreakdown::new(
            "c-1",
            Some("srv-1".into()),
            Some("github".into()),
            "merge_pr",
            "approved",
            true,
            CallTimings {
                approval_wait_ms: 1200,
                queue_wait_ms: 45,
                execution_ms: 180,
            },
        ));
        tracker.record(CallLatencyBreakdown::new(
            "c-2",
            Some("srv-1".into()),
            Some("github".into()),
            "merge_pr",
            "denied",
            false,
            CallTimings {
                approval_wait_ms: 0,
                queue_wait_ms: 5,
                execution_ms: 999, // ignored because executed == false
            },
        ));
        let rows = tracker.list(Some("srv-1"), Some("merge_pr"));
        assert_eq!(rows.len(), 2);
        // Latest first: refused call has 0 execution_ms
        assert!(!rows[0].executed);
        assert_eq!(rows[0].execution_ms, 0);
        assert_eq!(rows[0].total_ms, 5);
        // Allowed call preserves full split
        assert!(rows[1].executed);
        assert_eq!(rows[1].approval_wait_ms, 1200);
        assert_eq!(rows[1].queue_wait_ms, 45);
        assert_eq!(rows[1].execution_ms, 180);
        assert_eq!(rows[1].total_ms, 1425);
    }

    #[test]
    fn ot_24_11_distinguishes_simulated_policy_from_unchecked_downstream() {
        let allowed_preview = build_dry_run_preview(
            "github",
            "get_pr",
            &json!({"pr": 42}),
            "read",
            "allow",
            false,
            false,
        );
        assert!(!allowed_preview.executed);
        assert_eq!(allowed_preview.simulated_decision, "would_allow");
        assert!(!allowed_preview.verified_by_simulation.is_empty());
        assert!(allowed_preview.unverified_downstream.len() >= 3);

        let refused_preview = build_dry_run_preview(
            "github",
            "delete_repo",
            &json!({"repo": "core"}),
            "dangerous",
            "deny",
            false,
            false,
        );
        assert!(!refused_preview.executed);
        assert_eq!(refused_preview.simulated_decision, "would_deny");
        assert_eq!(refused_preview.tool, "delete_repo");
    }

    #[test]
    fn ot_24_15_summarizes_authorization_failures_by_policy_rule() {
        let policies = vec![McpPolicy {
            id: "pol-prod".into(),
            workspace_id: Some("ws-1".into()),
            name: "Block prod deletes".into(),
            enabled: true,
            priority: 10,
            match_json: json!({"tool": "delete_repo"}),
            effect: "deny".into(),
            reason: Some("production deletes forbidden".into()),
            created_by: "u-1".into(),
            created_at: "2026-12-20T00:00:00Z".into(),
            updated_at: "2026-12-20T00:00:00Z".into(),
        }];
        let rows = vec![
            row(
                "1",
                "get_repo",
                "allowed",
                true,
                Some(20),
                (None, None),
                "{}",
            ),
            row(
                "2",
                "delete_repo",
                "denied",
                false,
                Some(2),
                (Some("production deletes forbidden"), None),
                "{}",
            ),
            row(
                "3",
                "delete_repo",
                "denied",
                false,
                Some(2),
                (Some("production deletes forbidden"), None),
                "{}",
            ),
        ];
        let summary = summarize_authz_failures(&rows, &policies);
        assert_eq!(summary.total_allowed, 1);
        assert_eq!(summary.total_denied, 2);
        assert_eq!(summary.total_executed_on_denial, 0);
        assert_eq!(summary.buckets.len(), 1);
        assert_eq!(summary.buckets[0].rule_name, "Block prod deletes");
        assert_eq!(summary.buckets[0].failure_count, 2);
        assert_eq!(summary.buckets[0].affected_tools, vec!["delete_repo"]);
    }

    #[test]
    fn ot_24_24_tracks_discovery_costs_alongside_invocation_costs() {
        let samples = vec![
            CostOperationSample {
                kind: "discovery".into(),
                server_id: Some("srv-1".into()),
                server_name: "github".into(),
                tool: None,
                payload_bytes: 12_000,
                latency_ms: 85,
                executed: true,
            },
            CostOperationSample {
                kind: "invocation".into(),
                server_id: Some("srv-1".into()),
                server_name: "github".into(),
                tool: Some("get_pr".into()),
                payload_bytes: 4_000,
                latency_ms: 40,
                executed: true,
            },
            CostOperationSample {
                kind: "refused".into(),
                server_id: Some("srv-1".into()),
                server_name: "github".into(),
                tool: Some("delete_repo".into()),
                payload_bytes: 9_999, // ignored on refusal
                latency_ms: 2,
                executed: false,
            },
        ];
        let summary = summarize_discovery_vs_invocation_costs(&samples);
        assert_eq!(summary.total_discovery_calls, 1);
        assert_eq!(summary.total_discovery_bytes, 12_000);
        assert_eq!(summary.total_invocation_calls, 1);
        assert_eq!(summary.total_invocation_bytes, 4_000);
        assert_eq!(summary.total_refused_calls, 1);
        assert_eq!(summary.discovery_share_pct, 75.0);
    }

    #[test]
    fn ot_24_25_exports_minimal_scrubbed_failing_call() {
        let failed = row(
            "call-99",
            "deploy_service",
            "denied",
            false,
            Some(4),
            (
                Some("policy blocked token ghp_abcdefghijklmnopqrstuvwxyz123456"),
                Some("failed reading /Users/alice/.secret/config.json"),
            ),
            r#"{"service":"api","api_key":"sk-supersecret1234567890"}"#,
        );
        let export = build_scrubbed_support_export(&failed);
        assert_eq!(export.tool, "deploy_service");
        assert!(!export.executed);
        assert!(export.redaction_count > 0);
        let serialized = serde_json::to_string(&export).unwrap();
        assert!(!serialized.contains("sk-supersecret1234567890"));
        assert!(!serialized.contains("/Users/alice"));
        assert!(!serialized.contains("user-alice"));
        assert!(!serialized.contains("sess-123"));
    }

    #[test]
    fn ot_24_29_computes_tail_latency_and_volume_excluding_refusals_from_exec_tail() {
        let mut rows = Vec::new();
        for (i, ms) in [10, 12, 15, 18, 20, 22, 25, 30, 40, 250].iter().enumerate() {
            rows.push(row(
                &format!("ok-{i}"),
                "query_db",
                "allowed",
                true,
                Some(*ms),
                (None, None),
                "{}",
            ));
        }
        // Refused calls should count in volume + refused_count without skewing execution p95/p99
        for i in 0..5 {
            rows.push(row(
                &format!("deny-{i}"),
                "query_db",
                "denied",
                false,
                Some(1),
                (Some("denied by policy"), None),
                "{}",
            ));
        }
        let stats = compute_tail_latency_stats(&rows);
        assert_eq!(stats.len(), 1);
        let s = &stats[0];
        assert_eq!(s.tool, "query_db");
        assert_eq!(s.request_volume, 15);
        assert_eq!(s.executed_count, 10);
        assert_eq!(s.refused_count, 5);
        assert_eq!(s.p50_latency_ms, 20);
        assert_eq!(s.p95_latency_ms, 250);
        assert_eq!(s.p99_latency_ms, 250);
        assert_eq!(s.max_latency_ms, 250);
        assert!((s.avg_latency_ms - 44.2).abs() < 0.2);
    }

    #[test]
    fn ot_24_15_distinguishes_two_deny_rules_with_identical_reasons() {
        let mk = |id: &str, name: &str, tool: &str| McpPolicy {
            id: id.into(),
            workspace_id: Some("ws-1".into()),
            name: name.into(),
            enabled: true,
            priority: 10,
            match_json: json!({"tool": tool}),
            effect: "deny".into(),
            reason: Some("Blocked in production".into()),
            created_by: "u-1".into(),
            created_at: "2026-12-20T00:00:00Z".into(),
            updated_at: "2026-12-20T00:00:00Z".into(),
        };
        let policies = vec![
            mk("pol-a", "Deny prod deletes", "delete_repo"),
            mk("pol-b", "Deny prod deploys", "deploy_prod"),
        ];
        let r1 = format!(
            "policy denied: {}",
            format_policy_denial_reason("pol-a", "Blocked in production")
        );
        let r2 = format!(
            "policy denied: {}",
            format_policy_denial_reason("pol-b", "Blocked in production")
        );
        let rows = vec![
            row(
                "1",
                "delete_repo",
                "denied",
                false,
                Some(1),
                (Some(&r1), None),
                "{}",
            ),
            row(
                "2",
                "deploy_prod",
                "denied",
                false,
                Some(1),
                (Some(&r2), None),
                "{}",
            ),
            // Legacy untagged row with shared ambiguous explanation must stay unattributed.
            row(
                "3",
                "legacy_op",
                "denied",
                false,
                Some(1),
                (Some("policy denied: Blocked in production"), None),
                "{}",
            ),
        ];
        let summary = summarize_authz_failures(&rows, &policies);
        assert_eq!(summary.total_denied, 3);
        assert_eq!(summary.buckets.len(), 3);
        let a = summary
            .buckets
            .iter()
            .find(|b| b.rule_key == "policy:pol-a")
            .unwrap();
        let b = summary
            .buckets
            .iter()
            .find(|b| b.rule_key == "policy:pol-b")
            .unwrap();
        let u = summary
            .buckets
            .iter()
            .find(|b| b.category == "unattributed")
            .unwrap();
        assert_eq!(a.rule_name, "Deny prod deletes");
        assert_eq!(a.affected_tools, vec!["delete_repo"]);
        assert_eq!(b.rule_name, "Deny prod deploys");
        assert_eq!(b.affected_tools, vec!["deploy_prod"]);
        assert_eq!(u.affected_tools, vec!["legacy_op"]);
    }

    #[test]
    fn ot_24_25_recursively_scrubs_local_paths_in_arguments_and_keys() {
        let failed = row(
            "call-100",
            "upload_report",
            "allowed",
            false,
            Some(12),
            (None, Some("ENOENT reading /Users/alice/private/report.csv")),
            r#"{"nested":{"file":"/Users/alice/private/report.csv","paths":["/home/bob/.ssh/id_rsa"]},"C:\\Users\\alice\\key":"val"}"#,
        );
        let export = build_scrubbed_support_export(&failed);
        let serialized = serde_json::to_string(&export).unwrap();
        assert!(
            !serialized.contains("/Users/alice"),
            "nested /Users path leaked: {serialized}"
        );
        assert!(
            !serialized.contains("/home/bob"),
            "nested /home path leaked: {serialized}"
        );
        assert!(
            !serialized.contains("C:\\\\Users\\\\alice"),
            "key path leaked: {serialized}"
        );
        assert!(export.redaction_count >= 4);
    }
}
