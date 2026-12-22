//! Pure validation and catalog projection for the server's rule editor.
//! The host classifies workspace eligibility and checks referenced rows.
use super::{
    default_name, mutating_categories, tool_is_irreversible, validate_args_match, validate_target,
    SCOPE_GLOBAL, SCOPE_SESSION, SCOPE_WORKSPACE, SLACK_BOT_CHANNEL, TARGET_CATEGORY, TARGET_TOOL,
};
use otto_core::Error;
use otto_state::{AutoApproveRulePatch, McpAutoApproveRule, NewAutoApproveRule};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;

#[derive(Debug, Deserialize)]
pub struct CreateAutoApproveReq {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default = "yes")]
    pub enabled: bool,
    pub scope: String,
    #[serde(default)]
    pub workspace_id: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    pub target_kind: String,
    pub target: String,
    #[serde(default)]
    pub allow_irreversible: bool,
    #[serde(default)]
    pub note: Option<String>,
    /// Narrowing: the rule covers only calls whose resolved arguments carry
    /// these values (per-tool rules only).
    #[serde(default)]
    pub args_match: Option<BTreeMap<String, String>>,
    /// Let this Slack tool act as the signed-in person everywhere
    /// ([`super::personal::everywhere_rule`]): the host reads the account from
    /// their own connections and never takes it from the request.
    #[serde(default)]
    pub slack_as_me: Option<SlackAsMeReq>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlackAsMeReq {
    /// Which of the person's connected Slack teams (id, name or subdomain).
    /// Needed only when several are connected.
    #[serde(default)]
    pub team: Option<String>,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Default, Deserialize)]
pub struct UpdateAutoApproveReq {
    pub name: Option<String>,
    pub enabled: Option<bool>,
    pub allow_irreversible: Option<bool>,
    pub note: Option<String>,
}

/// A workspace rule must be able to match something: refuse one whose tool
/// (or every tool of whose category) addresses no single workspace — global
/// rows, unverifiable targets, the vault library — instead of storing a rule
/// that silently never applies (or, before S5-306, applied to every vault).
/// Pure (catalog lookups only) — unit-tested.
fn workspace_rule_can_apply(
    kind: &str,
    target: &str,
    workspace_rules_never_apply: fn(&str) -> bool,
) -> Result<(), Error> {
    let never = match kind {
        TARGET_TOOL => workspace_rules_never_apply(target),
        _ => mutating_categories()
            .iter()
            .find(|(c, _)| c == target)
            .is_some_and(|(_, tools)| tools.iter().all(|t| workspace_rules_never_apply(t))),
    };
    if never {
        return Err(Error::Invalid(format!(
            "'{target}' does not act inside one workspace (a global library, a global row, or \
             a target Otto cannot place in a workspace) — a workspace rule would never apply; \
             use a global or session rule"
        )));
    }
    Ok(())
}

pub fn catalog(workspace_rules_never_apply: fn(&str) -> bool) -> Vec<Value> {
    mutating_categories()
        .into_iter()
        .map(|(category, tools)| {
            let tools: Vec<Value> = tools
                .iter()
                .map(|t| {
                    json!({
                        "name": format!("otto.{t}"),
                        "irreversible": tool_is_irreversible(t),
                        "workspace_eligible": !workspace_rules_never_apply(t),
                        "person_only": crate::outward::call_is_person_only(t, &Value::Null),
                    })
                })
                .collect();
            json!({"category": category, "tools": tools})
        })
        .collect()
}

impl CreateAutoApproveReq {
    pub fn validate(
        self,
        user_id: &str,
        workspace_rules_never_apply: fn(&str) -> bool,
    ) -> Result<NewAutoApproveRule, Error> {
        let (target, allow_irreversible) = validate_target(
            self.target_kind.as_str(),
            &self.target,
            self.allow_irreversible,
        )?;
        let nonempty = |v: &Option<String>| {
            v.as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        let args_match = validate_args_match(self.target_kind.as_str(), &target, self.args_match)?;
        if args_match.as_ref().is_some_and(|m| {
            m.contains_key(SLACK_BOT_CHANNEL) || m.contains_key(super::SLACK_MEMBER)
        }) && self.scope != SCOPE_WORKSPACE
        {
            return Err(Error::Invalid(
                "A resolved Slack channel requires a workspace rule.".into(),
            ));
        }
        let workspace_id = nonempty(&self.workspace_id);
        let session_id = nonempty(&self.session_id);
        match self.scope.as_str() {
            SCOPE_GLOBAL => {
                if workspace_id.is_some() || session_id.is_some() {
                    return Err(Error::Invalid(
                        "a global rule takes neither workspace_id nor session_id".into(),
                    ));
                }
            }
            SCOPE_WORKSPACE => {
                if workspace_id.is_none() {
                    return Err(Error::Invalid(
                        "scope 'workspace' needs workspace_id".into(),
                    ));
                }
                if session_id.is_some() {
                    return Err(Error::Invalid(
                        "a workspace rule takes no session_id".into(),
                    ));
                }
                workspace_rule_can_apply(
                    self.target_kind.as_str(),
                    &target,
                    workspace_rules_never_apply,
                )?;
            }
            SCOPE_SESSION => {
                if session_id.is_none() {
                    return Err(Error::Invalid("scope 'session' needs session_id".into()));
                }
                if workspace_id.is_some() {
                    return Err(Error::Invalid(
                        "a session rule takes no workspace_id".into(),
                    ));
                }
            }
            other => {
                return Err(Error::Invalid(format!(
                    "scope must be 'global', 'workspace' or 'session', not '{other}'"
                )))
            }
        }
        let name = nonempty(&self.name).unwrap_or_else(|| {
            default_name(&self.target_kind, &target, &self.scope, args_match.as_ref())
        });
        Ok(NewAutoApproveRule {
            name,
            enabled: self.enabled,
            scope: self.scope,
            workspace_id,
            session_id,
            target_kind: self.target_kind,
            target,
            allow_irreversible,
            note: nonempty(&self.note),
            args_match,
            created_by: user_id.to_owned(),
        })
    }
}

impl UpdateAutoApproveReq {
    /// Asks for nothing but the rule's end.
    pub fn only_turns_off(&self) -> bool {
        self.enabled == Some(false)
            && self.name.is_none()
            && self.note.is_none()
            && self.allow_irreversible.is_none()
    }

    pub fn validate(self, cur: &McpAutoApproveRule) -> Result<AutoApproveRulePatch, Error> {
        let allow_irreversible = match self.allow_irreversible {
            Some(true) if cur.target_kind == TARGET_CATEGORY => {
                return Err(Error::Invalid(
                    "a category rule never covers irreversible tools".into(),
                ))
            }
            // Meaningless for a reversible tool: keep it off.
            Some(true) if !tool_is_irreversible(&cur.target) => Some(false),
            other => other,
        };
        if let Some(n) = &self.name {
            if n.trim().is_empty() {
                return Err(Error::Invalid("name must not be empty".into()));
            }
        }
        Ok(AutoApproveRulePatch {
            name: self.name.as_deref().map(|n| n.trim().to_string()),
            enabled: self.enabled,
            allow_irreversible,
            note: self.note,
        })
    }
}
