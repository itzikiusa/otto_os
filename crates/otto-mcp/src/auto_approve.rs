//! Auto-approve resolution — the explicit, opt-in policy under which a
//! MUTATING governed call skips the per-call human approval.
//!
//! A rule (`mcp_auto_approve_rules`, see `otto_state::McpAutoApproveRule`)
//! covers ONE tool or every mutating tool of a catalog CATEGORY, in ONE scope
//! (global / a workspace / an agent session). This module is the pure decision:
//! given the applicable rules and the call, which rule (if any) auto-approves
//! it. The caller (the `otto.*` choke point) still runs every other gate first
//! (per-token scope, enable, RBAC) and audits the call with [`audit_reason`].
//!
//! Precedence is by specificity so the audit names the narrowest decision:
//! session > workspace > global, and within a scope a per-tool rule beats a
//! category rule. Any covering rule auto-approves; specificity only picks
//! which one is recorded.
//!
//! **Guardrail.** An *irreversible* tool (the daemon's classification — e.g.
//! merging a PR, kubectl ops, producing to a live topic) is never covered by a
//! category rule, and a per-tool rule covers it only when the rule carries the
//! second explicit toggle `allow_irreversible`.

use std::collections::BTreeMap;

use otto_core::Error;
use otto_state::McpAutoApproveRule;
use serde_json::Value;

use crate::outward::{mutating_categories, tool_category, tool_is_dangerous, tool_is_irreversible};

pub const SCOPE_GLOBAL: &str = "global";
pub const SCOPE_WORKSPACE: &str = "workspace";
pub const SCOPE_SESSION: &str = "session";
pub const TARGET_TOOL: &str = "tool";
pub const TARGET_CATEGORY: &str = "category";

/// The facts about one call that a rule is matched against.
#[derive(Debug, Clone, Copy)]
pub struct AutoApproveCall<'a> {
    /// Bare tool name (`create_pr`, no `otto.` prefix).
    pub tool: &'a str,
    /// The tool's catalog category (`Git`, `Issues`, …), when it has one.
    pub category: Option<&'a str>,
    /// The daemon classifies this tool as irreversible (guardrail tier).
    pub irreversible: bool,
    /// The workspace the call lands in (resolved arguments, else the calling
    /// session's workspace).
    pub workspace_id: Option<&'a str>,
    /// The calling agent session, when the credential is bound to one.
    pub session_id: Option<&'a str>,
    /// The call's resolved arguments, for a rule's `args_match`. `None`
    /// (no call to compare: a catalog badge, an outbound-server preview)
    /// is never covered by a narrowed rule.
    pub args: Option<&'a Value>,
}

/// An argument as the text `args_match` compares (strings as they are,
/// numbers and booleans spelled out).
fn arg_text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(_) | Value::Bool(_) => Some(v.to_string()),
        _ => None,
    }
}

/// Does `rule` cover `call`? Pure; ignores nothing but ordering.
pub fn covers(rule: &McpAutoApproveRule, call: &AutoApproveCall) -> bool {
    if !rule.enabled {
        return false;
    }
    let in_scope = match rule.scope.as_str() {
        SCOPE_GLOBAL => true,
        SCOPE_WORKSPACE => {
            rule.workspace_id.is_some() && rule.workspace_id.as_deref() == call.workspace_id
        }
        SCOPE_SESSION => rule.session_id.is_some() && rule.session_id.as_deref() == call.session_id,
        _ => false, // unknown scope: fail closed
    };
    if !in_scope {
        return false;
    }
    if let Some(want) = &rule.args_match {
        let Some(args) = call.args else {
            return false;
        };
        if !want
            .iter()
            .all(|(k, v)| args.get(k).and_then(arg_text).as_ref() == Some(v))
        {
            return false;
        }
    }
    match rule.target_kind.as_str() {
        TARGET_TOOL => rule.target == call.tool && (!call.irreversible || rule.allow_irreversible),
        // A category never reaches an irreversible tool, whatever the flag says.
        TARGET_CATEGORY => !call.irreversible && call.category == Some(rule.target.as_str()),
        _ => false,
    }
}

/// Specificity rank (higher wins): scope first, then tool over category.
fn rank(rule: &McpAutoApproveRule) -> u8 {
    let scope = match rule.scope.as_str() {
        SCOPE_SESSION => 3,
        SCOPE_WORKSPACE => 2,
        _ => 1,
    };
    scope * 2 + u8::from(rule.target_kind == TARGET_TOOL)
}

/// The rule that auto-approves `call`, if any — the most specific covering
/// one (ties: the earliest in `rules`, i.e. the oldest).
pub fn resolve<'a>(
    rules: &'a [McpAutoApproveRule],
    call: &AutoApproveCall,
) -> Option<&'a McpAutoApproveRule> {
    let mut best: Option<&McpAutoApproveRule> = None;
    for r in rules.iter().filter(|r| covers(r, call)) {
        if best.is_none_or(|b| rank(r) > rank(b)) {
            best = Some(r);
        }
    }
    best
}

/// Human-readable scope of a rule (`global`, `workspace <id>`, `session <id>`).
pub fn scope_label(rule: &McpAutoApproveRule) -> String {
    match rule.scope.as_str() {
        SCOPE_WORKSPACE => format!("workspace {}", rule.workspace_id.as_deref().unwrap_or("?")),
        SCOPE_SESSION => format!("session {}", rule.session_id.as_deref().unwrap_or("?")),
        other => other.to_string(),
    }
}

/// The `decision_reason` recorded on an auto-approved audit row — names the
/// rule, its scope and what it covers, so nothing about the skip is silent.
pub fn audit_reason(rule: &McpAutoApproveRule) -> String {
    let target = match rule.target_kind.as_str() {
        TARGET_CATEGORY => format!("category '{}'", rule.target),
        _ => format!("tool otto.{}", rule.target),
    };
    format!(
        "auto-approved by policy '{}' ({}, {}{}{}) [rule {}]",
        rule.name,
        scope_label(rule),
        target,
        narrowed_text(rule.args_match.as_ref())
            .map(|n| format!(", {n}"))
            .unwrap_or_default(),
        if rule.allow_irreversible {
            ", irreversible allowed"
        } else {
            ""
        },
        rule.id
    )
}

// ---- rule validation (pure; the HTTP handlers live in otto-server) --------

/// Validate a rule's target + guardrail. Returns the normalized
/// `(target, allow_irreversible)`. Pure (catalog lookups only; moved from
/// `otto_server::mcp_auto_approve`).
pub fn validate_target(
    kind: &str,
    target: &str,
    allow_irreversible: bool,
) -> Result<(String, bool), Error> {
    let target = target.trim();
    match kind {
        TARGET_TOOL => {
            let bare = target.strip_prefix("otto.").unwrap_or(target).to_string();
            if !tool_is_dangerous(&bare) {
                return Err(Error::Invalid(if tool_category(&bare).is_some() {
                    format!(
                        "'{target}' is not a mutating tool — only mutating tools ask for approval"
                    )
                } else {
                    format!("unknown otto tool '{target}'")
                }));
            }
            if tool_is_irreversible(&bare) {
                if !allow_irreversible {
                    return Err(Error::Invalid(format!(
                        "otto.{bare} is irreversible — auto-approving it needs the second explicit \
                         toggle (allow_irreversible: true)"
                    )));
                }
                Ok((bare, true))
            } else {
                // The flag means nothing for a reversible tool: store it off.
                Ok((bare, false))
            }
        }
        TARGET_CATEGORY => {
            if allow_irreversible {
                return Err(Error::Invalid(
                    "a category rule never covers irreversible tools — add a per-tool rule for one \
                     (allow_irreversible is only valid with target_kind 'tool')"
                        .into(),
                ));
            }
            if !mutating_categories().iter().any(|(c, _)| c == target) {
                return Err(Error::Invalid(format!(
                    "unknown category '{target}' (or it has no mutating tools)"
                )));
            }
            Ok((target.to_string(), false))
        }
        other => Err(Error::Invalid(format!(
            "target_kind must be 'tool' or 'category', not '{other}'"
        ))),
    }
}

/// A narrowing names arguments the tool takes, each with a value; a
/// category rule takes none. Pure (catalog lookup only).
pub fn validate_args_match(
    kind: &str,
    target: &str,
    want: Option<BTreeMap<String, String>>,
) -> Result<Option<BTreeMap<String, String>>, Error> {
    let Some(want) = want.filter(|m| !m.is_empty()) else {
        return Ok(None);
    };
    if kind != TARGET_TOOL {
        return Err(Error::Invalid(
            "args_match narrows a per-tool rule only".into(),
        ));
    }
    let specs = crate::outward::otto_tool_specs();
    let props = specs
        .iter()
        .find(|s| s["name"] == format!("otto.{target}"))
        .and_then(|s| s.pointer("/inputSchema/properties"))
        .and_then(Value::as_object);
    for (k, v) in &want {
        if v.trim().is_empty() || !props.is_some_and(|p| p.contains_key(k)) {
            return Err(Error::Invalid(format!(
                "args_match: '{k}' is not an argument of otto.{target}, or it has no value"
            )));
        }
    }
    Ok(Some(want))
}

/// `"only when job = team/app and …"` for a rule narrowed by `args_match`.
pub fn narrowed_text(args_match: Option<&BTreeMap<String, String>>) -> Option<String> {
    let m = args_match.filter(|m| !m.is_empty())?;
    let each: Vec<String> = m.iter().map(|(k, v)| format!("{k} = {v}")).collect();
    Some(format!("only when {}", each.join(" and ")))
}

/// The name a rule gets when none is given: `"<target> — <scope>"`; a
/// narrowed rule says what it is narrowed to instead of "everywhere".
pub fn default_name(
    kind: &str,
    target: &str,
    scope: &str,
    args_match: Option<&BTreeMap<String, String>>,
) -> String {
    let what = if kind == TARGET_CATEGORY {
        format!("{target} writes")
    } else {
        format!("otto.{target}")
    };
    let wher = match scope {
        SCOPE_WORKSPACE => Some("this workspace"),
        SCOPE_SESSION => Some("one session"),
        _ => None,
    };
    match (wher, narrowed_text(args_match)) {
        (Some(w), Some(n)) => format!("{what} — {w}, {n}"),
        (None, Some(n)) => format!("{what} — {n}"),
        (w, None) => format!("{what} — {}", w.unwrap_or("everywhere")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(id: &str, scope: &str, kind: &str, target: &str) -> McpAutoApproveRule {
        McpAutoApproveRule {
            id: id.into(),
            name: id.into(),
            enabled: true,
            scope: scope.into(),
            workspace_id: (scope == SCOPE_WORKSPACE).then(|| "ws1".to_string()),
            session_id: (scope == SCOPE_SESSION).then(|| "s1".to_string()),
            target_kind: kind.into(),
            target: target.into(),
            allow_irreversible: false,
            note: None,
            args_match: None,
            created_by: "u".into(),
            created_at: "now".into(),
            updated_at: "now".into(),
        }
    }

    fn call<'a>(tool: &'a str, category: &'a str) -> AutoApproveCall<'a> {
        AutoApproveCall {
            tool,
            category: Some(category),
            irreversible: false,
            workspace_id: Some("ws1"),
            session_id: Some("s1"),
            args: None,
        }
    }

    /// `args_match` narrows a per-tool rule to the calls whose resolved
    /// arguments carry each value (numbers spelled out); a call with no
    /// arguments to compare, a missing or different value is not covered.
    #[test]
    fn a_narrowed_rule_covers_only_matching_arguments() {
        let mut r = rule("n", SCOPE_GLOBAL, TARGET_TOOL, "argocd_action");
        r.args_match = Some(
            [("connection_id", "c1"), ("app", "shop"), ("id", "3")]
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .into(),
        );
        let rules = vec![r];
        let mut c = call("argocd_action", "Argo CD");
        assert!(resolve(&rules, &c).is_none(), "no arguments to compare");
        let hit =
            serde_json::json!({"connection_id": "c1", "app": "shop", "id": 3, "action": "sync"});
        c.args = Some(&hit);
        assert_eq!(resolve(&rules, &c).unwrap().id, "n");
        let misses = [
            serde_json::json!({"connection_id": "c2", "app": "shop", "id": 3}),
            serde_json::json!({"connection_id": "c1", "app": "shop"}),
            serde_json::json!({"connection_id": "c1", "app": "shop", "id": "4"}),
            serde_json::json!({"connection_id": ["c1"], "app": "shop", "id": 3}),
        ];
        for miss in &misses {
            c.args = Some(miss);
            assert!(resolve(&rules, &c).is_none(), "{miss}");
        }
    }

    #[test]
    fn no_rules_no_auto_approval() {
        assert!(resolve(&[], &call("create_pr", "Git")).is_none());
    }

    #[test]
    fn tool_and_category_rules_cover() {
        let rules = vec![rule("t", SCOPE_GLOBAL, TARGET_TOOL, "create_pr")];
        assert_eq!(resolve(&rules, &call("create_pr", "Git")).unwrap().id, "t");
        assert!(resolve(&rules, &call("comment_pr", "Git")).is_none());
        let rules = vec![rule("c", SCOPE_GLOBAL, TARGET_CATEGORY, "Git")];
        assert_eq!(resolve(&rules, &call("comment_pr", "Git")).unwrap().id, "c");
        assert!(resolve(&rules, &call("comment_issue", "Issues")).is_none());
    }

    #[test]
    fn scope_must_match_the_call() {
        let ws = rule("w", SCOPE_WORKSPACE, TARGET_TOOL, "create_pr");
        let sess = rule("s", SCOPE_SESSION, TARGET_TOOL, "create_pr");
        let mut c = call("create_pr", "Git");
        c.workspace_id = Some("ws2");
        c.session_id = Some("s2");
        assert!(resolve(&[ws.clone(), sess.clone()], &c).is_none());
        c.workspace_id = None;
        c.session_id = None;
        assert!(
            resolve(&[ws, sess], &c).is_none(),
            "a scoped rule never matches an unscoped call"
        );
    }

    #[test]
    fn disabled_and_unknown_rules_never_cover() {
        let mut off = rule("off", SCOPE_GLOBAL, TARGET_TOOL, "create_pr");
        off.enabled = false;
        let odd = rule("odd", "planet", TARGET_TOOL, "create_pr");
        let odd_kind = rule("k", SCOPE_GLOBAL, "glob", "create_pr");
        assert!(resolve(&[off, odd, odd_kind], &call("create_pr", "Git")).is_none());
    }

    #[test]
    fn irreversible_needs_a_per_tool_rule_with_the_second_toggle() {
        let mut c = call("merge_pr", "Git");
        c.irreversible = true;
        let cat = rule("cat", SCOPE_GLOBAL, TARGET_CATEGORY, "Git");
        let mut cat_flagged = cat.clone();
        cat_flagged.id = "cat2".into();
        cat_flagged.allow_irreversible = true; // never honoured on a category
        let tool = rule("tool", SCOPE_GLOBAL, TARGET_TOOL, "merge_pr");
        assert!(resolve(&[cat.clone(), cat_flagged, tool.clone()], &c).is_none());
        let mut ack = tool;
        ack.allow_irreversible = true;
        assert_eq!(resolve(&[cat, ack], &c).unwrap().id, "tool");
    }

    #[test]
    fn most_specific_rule_is_the_one_recorded() {
        let rules = vec![
            rule("g-cat", SCOPE_GLOBAL, TARGET_CATEGORY, "Git"),
            rule("g-tool", SCOPE_GLOBAL, TARGET_TOOL, "create_pr"),
            rule("w-cat", SCOPE_WORKSPACE, TARGET_CATEGORY, "Git"),
            rule("s-cat", SCOPE_SESSION, TARGET_CATEGORY, "Git"),
        ];
        assert_eq!(
            resolve(&rules, &call("create_pr", "Git")).unwrap().id,
            "s-cat"
        );
        assert_eq!(
            resolve(&rules[..3], &call("create_pr", "Git")).unwrap().id,
            "w-cat"
        );
        assert_eq!(
            resolve(&rules[..2], &call("create_pr", "Git")).unwrap().id,
            "g-tool"
        );
    }

    /// A rule narrowed by `args_match` never reads "everywhere": its name and
    /// its audit reason say what it is narrowed to.
    #[test]
    fn a_narrowed_rule_names_what_it_is_narrowed_to() {
        let only: BTreeMap<String, String> = [
            ("job".to_string(), "team/app".to_string()),
            ("controller_id".to_string(), "ci".to_string()),
        ]
        .into();
        let name = default_name(TARGET_TOOL, "jenkins_build", SCOPE_GLOBAL, Some(&only));
        assert_eq!(
            name,
            "otto.jenkins_build — only when controller_id = ci and job = team/app"
        );
        assert_eq!(
            default_name(TARGET_TOOL, "jenkins_build", SCOPE_WORKSPACE, Some(&only)),
            "otto.jenkins_build — this workspace, only when controller_id = ci and job = team/app"
        );
        assert_eq!(
            default_name(TARGET_TOOL, "jenkins_build", SCOPE_GLOBAL, None),
            "otto.jenkins_build — everywhere"
        );
        let mut r = rule("narrow", SCOPE_GLOBAL, TARGET_TOOL, "jenkins_build");
        r.args_match = Some(only);
        let reason = audit_reason(&r);
        assert!(
            reason.contains("only when controller_id = ci and job = team/app"),
            "{reason}"
        );
    }

    #[test]
    fn audit_reason_names_the_policy() {
        let r = rule("01ABC", SCOPE_WORKSPACE, TARGET_CATEGORY, "Git");
        let reason = audit_reason(&r);
        assert!(reason.starts_with("auto-approved by policy '01ABC'"));
        assert!(reason.contains("workspace ws1") && reason.contains("category 'Git'"));
    }
}
