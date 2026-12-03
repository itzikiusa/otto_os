//! Policy-as-code evaluation (control-plane requirement 11).
//!
//! Rules (`mcp_policies`) are data: a `match` object + an `effect`. A call's
//! evaluation context is matched against every enabled, applicable rule (global +
//! the call's workspace). Evaluation is **most-restrictive-wins**, independent of
//! priority (design §14 F3): if any matching rule says `deny`, the call is denied;
//! else `require_approval`; else `require_dry_run`; else `allow`. Priority orders
//! display only. The full ordered ruleset is the policy-as-code artifact
//! (exportable/importable as one JSON document).

use otto_state::McpPolicy;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One stage in the read-only governance pipeline trace returned by
/// `POST /mcp/policies/evaluate` (`McpService::evaluate_preview`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyTraceStep {
    pub stage: String,
    pub outcome: String,
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub policy_id: Option<String>,
}

/// The context a call is evaluated against.
pub struct PolicyCtx<'a> {
    pub server_id: &'a str,
    pub server_name: &'a str,
    pub tool: &'a str,
    pub risk_label: &'a str,
    pub injection_risk: &'a str,
    pub mutating: bool,
    pub direction: &'a str,
    pub caller_kind: &'a str,
    pub workspace_id: Option<&'a str>,
}

/// The decided policy effect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    Allow,
    Deny(String),
    RequireApproval(String),
    RequireDryRun(String),
}

fn injection_rank(level: &str) -> u8 {
    match level {
        "low" => 0,
        "medium" => 1,
        "high" => 2,
        _ => 1,
    }
}

/// Simple `*`-glob match (only `*` wildcards, case-sensitive), zero allocations.
fn glob_match(pat: &str, s: &str) -> bool {
    let (p, t) = (pat.as_bytes(), s.as_bytes());
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;
    while ti < t.len() {
        if pi < p.len() && p[pi] == b'*' {
            star_pi = Some(pi);
            pi += 1;
            star_ti = ti;
        } else if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

/// Every key a rule's `match` object may use, with what its value must be.
/// An unknown key used to be ignored, so a typo (`"tool_name"`, `"risk"`)
/// silently made the rule match EVERY call.
const MATCH_KEYS: &[(&str, MatchValue)] = &[
    ("server_id", MatchValue::Text),
    ("server_name", MatchValue::Text),
    ("tool", MatchValue::Text),
    ("tool_glob", MatchValue::Text),
    (
        "risk_label",
        MatchValue::OneOf(&["read", "write", "dangerous"]),
    ),
    (
        "min_injection_risk",
        MatchValue::OneOf(&["low", "medium", "high"]),
    ),
    ("mutating", MatchValue::Bool),
    ("direction", MatchValue::Text),
    ("caller_kind", MatchValue::Text),
    ("workspace_id", MatchValue::Text),
];

#[derive(Clone, Copy)]
enum MatchValue {
    Text,
    Bool,
    OneOf(&'static [&'static str]),
}

/// Check a rule's `match` object before it is stored (create, update,
/// import): an object whose keys are all known and whose values have the
/// right type. `Err` is the 400 message.
pub fn validate_match(m: &Value) -> Result<(), String> {
    let Some(obj) = m.as_object() else {
        return Err("policy match must be a JSON object".into());
    };
    for (key, value) in obj {
        let Some((_, kind)) = MATCH_KEYS.iter().find(|(k, _)| k == key) else {
            let known: Vec<&str> = MATCH_KEYS.iter().map(|(k, _)| *k).collect();
            return Err(format!(
                "unknown policy match key {key:?}; use one of: {}",
                known.join(", ")
            ));
        };
        let ok = match kind {
            MatchValue::Text => value.as_str().is_some_and(|v| !v.trim().is_empty()),
            MatchValue::Bool => value.is_boolean(),
            MatchValue::OneOf(allowed) => value.as_str().is_some_and(|v| allowed.contains(&v)),
        };
        if !ok {
            let want = match kind {
                MatchValue::Text => "a non-empty string".to_string(),
                MatchValue::Bool => "true or false".to_string(),
                MatchValue::OneOf(allowed) => format!("one of {}", allowed.join(", ")),
            };
            return Err(format!("policy match key {key:?} must be {want}"));
        }
    }
    Ok(())
}

fn str_field<'a>(m: &'a Value, key: &str) -> Option<&'a str> {
    m.get(key).and_then(Value::as_str)
}

/// Does this rule's `match` object match the context? All present fields must
/// match (AND). An empty match object matches everything.
fn rule_matches(m: &Value, ctx: &PolicyCtx) -> bool {
    if let Some(v) = str_field(m, "server_id") {
        if v != ctx.server_id {
            return false;
        }
    }
    if let Some(v) = str_field(m, "server_name") {
        if v != ctx.server_name {
            return false;
        }
    }
    if let Some(v) = str_field(m, "tool") {
        if v != ctx.tool {
            return false;
        }
    }
    if let Some(v) = str_field(m, "tool_glob") {
        if !glob_match(v, ctx.tool) {
            return false;
        }
    }
    if let Some(v) = str_field(m, "risk_label") {
        if v != ctx.risk_label {
            return false;
        }
    }
    if let Some(v) = str_field(m, "min_injection_risk") {
        if injection_rank(ctx.injection_risk) < injection_rank(v) {
            return false;
        }
    }
    if let Some(v) = m.get("mutating").and_then(Value::as_bool) {
        if v != ctx.mutating {
            return false;
        }
    }
    if let Some(v) = str_field(m, "direction") {
        if v != ctx.direction {
            return false;
        }
    }
    if let Some(v) = str_field(m, "caller_kind") {
        if v != ctx.caller_kind {
            return false;
        }
    }
    if let Some(v) = str_field(m, "workspace_id") {
        if Some(v) != ctx.workspace_id {
            return false;
        }
    }
    true
}

/// Severity rank: higher = more restrictive. Used for most-restrictive-wins.
fn effect_rank(effect: &str) -> u8 {
    match effect {
        "deny" => 3,
        "require_approval" => 2,
        "require_dry_run" => 1,
        _ => 0, // allow / unknown
    }
}

/// Find the winning (most-restrictive) enabled rule that matches `ctx`, if any.
pub fn matching_rule<'a>(rules: &'a [McpPolicy], ctx: &PolicyCtx) -> Option<&'a McpPolicy> {
    let mut best: Option<(&McpPolicy, u8)> = None;
    for r in rules {
        if !r.enabled {
            continue;
        }
        let rank = effect_rank(&r.effect);
        // No rule with rank <= current best can beat it under most-restrictive-wins.
        if best.is_some_and(|(_, br)| br >= rank) {
            continue;
        }
        if !rule_matches(&r.match_json, ctx) {
            continue;
        }
        // `deny` (rank 3) is the maximum severity; stop immediately.
        if rank == 3 {
            return Some(r);
        }
        best = Some((r, rank));
    }
    best.map(|(r, _)| r)
}

/// Convert a matched policy row into its decided [`Effect`].
pub fn effect_for_rule(r: &McpPolicy) -> Effect {
    let reason = r
        .reason
        .clone()
        .unwrap_or_else(|| format!("policy '{}'", r.name));
    match r.effect.as_str() {
        "deny" => Effect::Deny(reason),
        "require_approval" => Effect::RequireApproval(reason),
        "require_dry_run" => Effect::RequireDryRun(reason),
        _ => Effect::Allow,
    }
}

/// Evaluate the applicable rules for a call, returning both the decided
/// [`Effect`] and the winning policy's id (when a rule matched).
pub fn evaluate_with_match(rules: &[McpPolicy], ctx: &PolicyCtx) -> (Effect, Option<String>) {
    match matching_rule(rules, ctx) {
        None => (Effect::Allow, None),
        Some(r) => (effect_for_rule(r), Some(r.id.clone())),
    }
}

/// Evaluate the applicable rules for a call. `rules` should already be filtered
/// to enabled + (global or this workspace).
pub fn evaluate(rules: &[McpPolicy], ctx: &PolicyCtx) -> Effect {
    evaluate_with_match(rules, ctx).0
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rule(name: &str, priority: i64, effect: &str, m: Value) -> McpPolicy {
        McpPolicy {
            id: name.into(),
            workspace_id: None,
            name: name.into(),
            enabled: true,
            priority,
            match_json: m,
            effect: effect.into(),
            reason: None,
            created_by: "u".into(),
            created_at: "now".into(),
            updated_at: "now".into(),
        }
    }

    fn ctx<'a>() -> PolicyCtx<'a> {
        PolicyCtx {
            server_id: "srv1",
            server_name: "github",
            tool: "delete_repo",
            risk_label: "dangerous",
            injection_risk: "high",
            mutating: true,
            direction: "outbound",
            caller_kind: "agent",
            workspace_id: Some("ws1"),
        }
    }

    #[test]
    fn no_rules_allows() {
        assert_eq!(evaluate(&[], &ctx()), Effect::Allow);
    }

    #[test]
    fn deny_wins_over_low_priority_allow() {
        // A low-priority (0) allow must NOT override a deny — most-restrictive-wins.
        let rules = vec![
            rule("allow_all", 0, "allow", json!({})),
            rule(
                "deny_danger",
                100,
                "deny",
                json!({"risk_label": "dangerous"}),
            ),
        ];
        assert!(matches!(evaluate(&rules, &ctx()), Effect::Deny(_)));
    }

    #[test]
    fn require_approval_for_glob() {
        let rules = vec![rule(
            "approve_deletes",
            50,
            "require_approval",
            json!({"tool_glob": "delete_*"}),
        )];
        assert!(matches!(
            evaluate(&rules, &ctx()),
            Effect::RequireApproval(_)
        ));
    }

    #[test]
    fn min_injection_matches_at_or_above() {
        let rules = vec![rule(
            "dry_high_injection",
            10,
            "require_dry_run",
            json!({"min_injection_risk": "high"}),
        )];
        assert!(matches!(evaluate(&rules, &ctx()), Effect::RequireDryRun(_)));
        // A medium-injection context shouldn't match a high threshold.
        let mut c = ctx();
        c.injection_risk = "medium";
        c.risk_label = "read";
        assert_eq!(evaluate(&rules, &c), Effect::Allow);
    }

    #[test]
    fn most_restrictive_wins_among_matches() {
        let rules = vec![
            rule("a", 1, "require_dry_run", json!({})),
            rule("b", 2, "require_approval", json!({})),
            rule("c", 3, "allow", json!({})),
        ];
        assert!(matches!(
            evaluate(&rules, &ctx()),
            Effect::RequireApproval(_)
        ));
    }

    #[test]
    fn match_validation_rejects_unknown_keys_and_bad_values() {
        assert!(validate_match(&json!({})).is_ok());
        assert!(validate_match(&json!({
            "server_name": "github", "tool_glob": "delete_*", "risk_label": "dangerous",
            "min_injection_risk": "high", "mutating": true, "direction": "outbound",
        }))
        .is_ok());
        // A typo used to be ignored → the rule matched every call.
        let err = validate_match(&json!({"tool_name": "delete_repo"})).unwrap_err();
        assert!(err.contains("\"tool_name\""), "{err}");
        assert!(validate_match(&json!({"risk_label": "risky"})).is_err());
        assert!(validate_match(&json!({"min_injection_risk": 2})).is_err());
        assert!(validate_match(&json!({"mutating": "yes"})).is_err());
        assert!(validate_match(&json!({"tool": ""})).is_err());
        assert!(validate_match(&json!(["tool"])).is_err());
        assert!(validate_match(&Value::Null).is_err());
    }

    #[test]
    fn glob_helper() {
        assert!(glob_match("delete_*", "delete_repo"));
        assert!(glob_match("*_url", "fetch_url"));
        assert!(glob_match("a*b*c", "axxbyyc"));
        assert!(!glob_match("delete_*", "create_repo"));
    }

    #[test]
    fn evaluate_with_match_returns_winning_policy_id() {
        let mut allow = rule("allow_all", 0, "allow", json!({}));
        allow.id = "pol-allow".into();
        let mut deny = rule(
            "deny_danger",
            100,
            "deny",
            json!({"risk_label": "dangerous"}),
        );
        deny.id = "pol-deny".into();
        deny.reason = Some("dangerous calls blocked".into());

        let (effect, matched_id) = evaluate_with_match(&[allow, deny], &ctx());
        assert_eq!(effect, Effect::Deny("dangerous calls blocked".into()));
        assert_eq!(matched_id.as_deref(), Some("pol-deny"));

        let (none_effect, none_id) = evaluate_with_match(&[], &ctx());
        assert_eq!(none_effect, Effect::Allow);
        assert_eq!(none_id, None);
    }
}
