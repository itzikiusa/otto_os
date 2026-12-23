//! What happens when an agent's gateway calls each tool of a registered server,
//! and which setting decides it: the answers [`McpService::invoke`] and its
//! stages (`REGISTERED_SERVERS`) would reach, read without calling anything.
//! Shown on the server's page (CP8 with `workspace_id`); never a gate.
use otto_core::access::{AccessMode, AccessPolicy};
use otto_core::{Error, Result};
use otto_state::{mcp_control::effective_mode, McpServerDetail, McpTool};
use serde::Serialize;

use super::{CallerAccess, McpService};
use crate::policy::{self, Effect, PolicyCtx};

/// One tool's outcome for a call from an agent session in the workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ToolEffect {
    /// `runs` | `asks` | `previews` (a dry run first) | `refused` |
    /// `direct` (the agent starts the server itself; nothing here is checked).
    pub effect: &'static str,
    /// The setting that decided: `default`, `server_direct`, `server_off`,
    /// `workspace`, `access`, `allowlist`, `server_default`, `tool_off`,
    /// `policy`, `changed`, `tool` or `dangerous`.
    pub source: &'static str,
    /// The deciding policy rule's name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub policy: Option<String>,
    /// `previews` only: the repeat of the call then asks a person as well.
    pub then_asks: bool,
}

impl ToolEffect {
    fn new(effect: &'static str, source: &'static str) -> Self {
        Self {
            effect,
            source,
            policy: None,
            then_asks: false,
        }
    }
}

/// A CP8 row: the tool, plus its effect when a workspace was named.
#[derive(Debug, Serialize)]
pub struct ToolRow {
    #[serde(flatten)]
    pub tool: McpTool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub when_called: Option<ToolEffect>,
}

impl McpService {
    /// Pair each of `tools` with what an agent of `user` in `ws` meets when it
    /// calls it. Settings are read once for the whole list.
    pub async fn tool_effects(
        &self,
        access: &mut CallerAccess,
        access_policy: &AccessPolicy,
        server: &McpServerDetail,
        user: &otto_core::domain::User,
        tools: Vec<McpTool>,
        ws: &otto_core::Id,
    ) -> Result<Vec<ToolRow>> {
        let blocked = self.server_block(access_policy, server, ws).await?;
        let modes = self.allowlist().modes_for(ws, &server.id).await?;
        let rules = self.policies().list_applicable(ws).await?;
        let ask_dangerous = self.require_approval_dangerous().await;
        let checks: Vec<(&str, Option<&str>)> = tools
            .iter()
            .map(|t| ("invoke", Some(t.name.as_str())))
            .collect();
        let may_invoke = self
            .resource_allowed_with(access, access_policy, server, user, &checks)
            .await?;
        if may_invoke.len() != tools.len() {
            return Err(Error::Internal("tool access check".into()));
        }
        Ok(tools
            .into_iter()
            .zip(may_invoke)
            .map(|(tool, may)| {
                let effect = if let Some(b) = &blocked {
                    b.clone()
                } else if !may {
                    ToolEffect::new("refused", "access")
                } else {
                    let pctx = PolicyCtx {
                        server_id: &server.id,
                        server_name: &server.name,
                        tool: &tool.name,
                        risk_label: &tool.risk_label,
                        injection_risk: &tool.injection_risk,
                        mutating: tool.mutating,
                        direction: "outbound",
                        caller_kind: "gateway",
                        workspace_id: Some(ws),
                    };
                    let rule = policy::matching_rule(&rules, &pctx)
                        .map(|r| (r.name.as_str(), policy::effect_for_rule(r)));
                    tool_effect(
                        &tool,
                        effective_mode(&modes, &tool.name),
                        &server.default_tool_access,
                        rule,
                        ask_dangerous,
                    )
                };
                ToolRow {
                    tool,
                    when_called: Some(effect),
                }
            })
            .collect())
    }

    /// What stops (or bypasses) every tool of the server alike.
    async fn server_block(
        &self,
        access_policy: &AccessPolicy,
        server: &McpServerDetail,
        ws: &otto_core::Id,
    ) -> Result<Option<ToolEffect>> {
        if !server.enabled {
            return Ok(Some(ToolEffect::new("refused", "server_off")));
        }
        if *ws != server.workspace_id && !self.registry().is_available(&server.id, ws).await? {
            return Ok(Some(ToolEffect::new("refused", "workspace")));
        }
        if !server.managed && access_policy.mode == AccessMode::Legacy {
            return Ok(Some(ToolEffect::new("direct", "server_direct")));
        }
        Ok(None)
    }
}

/// The per-tool gates in the pipeline's order: allowlist, the tool's switch,
/// policy rules, then the approval gate.
fn tool_effect(
    tool: &McpTool,
    mode: Option<&str>,
    default_access: &str,
    rule: Option<(&str, Effect)>,
    ask_dangerous: bool,
) -> ToolEffect {
    match mode {
        Some("deny") => return ToolEffect::new("refused", "allowlist"),
        None if default_access == "deny" => return ToolEffect::new("refused", "server_default"),
        _ => {}
    }
    if !tool.enabled {
        return ToolEffect::new("refused", "tool_off");
    }
    let by_rule = |effect: &'static str, name: &str| ToolEffect {
        policy: Some(name.to_string()),
        ..ToolEffect::new(effect, "policy")
    };
    let gate = if tool.changed_since_review {
        Some("changed")
    } else if tool.require_approval {
        Some("tool")
    } else if tool.risk_label == "dangerous" && ask_dangerous {
        Some("dangerous")
    } else {
        None
    };
    match (rule, gate) {
        (Some((name, Effect::Deny(_))), _) => by_rule("refused", name),
        (Some((name, Effect::RequireDryRun(_))), gate) => ToolEffect {
            then_asks: gate.is_some(),
            ..by_rule("previews", name)
        },
        (Some((name, Effect::RequireApproval(_))), _) => by_rule("asks", name),
        (_, Some(source)) => ToolEffect::new("asks", source),
        (Some((name, Effect::Allow)), None) => by_rule("runs", name),
        (None, None) => ToolEffect::new("runs", "default"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(risk: &str) -> McpTool {
        McpTool {
            id: "t".into(),
            server_id: "s".into(),
            name: "delete_thing".into(),
            title: None,
            description: None,
            input_schema: serde_json::json!({}),
            annotations: serde_json::json!({}),
            risk_label: risk.into(),
            injection_risk: "low".into(),
            mutating: risk != "read",
            supports_dry_run: false,
            enabled: true,
            require_approval: false,
            risk_overridden: false,
            unreviewed: false,
            changed_since_review: false,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    fn at(e: &ToolEffect) -> (&str, &str) {
        (e.effect, e.source)
    }

    #[test]
    fn the_gates_answer_in_the_pipelines_order() {
        let read = tool("read");
        let danger = tool("dangerous");
        assert_eq!(
            at(&tool_effect(&read, None, "allow", None, true)),
            ("runs", "default")
        );
        assert_eq!(
            at(&tool_effect(&danger, None, "allow", None, true)),
            ("asks", "dangerous")
        );
        assert_eq!(
            at(&tool_effect(&danger, None, "allow", None, false)),
            ("runs", "default")
        );
        let off = McpTool {
            enabled: false,
            ..tool("read")
        };
        assert_eq!(
            at(&tool_effect(&off, Some("deny"), "allow", None, true)),
            ("refused", "allowlist")
        );
        assert_eq!(
            at(&tool_effect(&off, None, "deny", None, true)),
            ("refused", "server_default")
        );
        assert_eq!(
            at(&tool_effect(&off, Some("allow"), "deny", None, true)),
            ("refused", "tool_off")
        );
        let changed = McpTool {
            changed_since_review: true,
            require_approval: true,
            ..tool("read")
        };
        assert_eq!(
            at(&tool_effect(&changed, None, "allow", None, true)),
            ("asks", "changed")
        );
    }

    #[test]
    fn a_policy_rule_is_named_and_never_hides_the_approval_gate() {
        let danger = tool("dangerous");
        let deny = tool_effect(
            &danger,
            None,
            "allow",
            Some(("No deletes", Effect::Deny("x".into()))),
            true,
        );
        assert_eq!(at(&deny), ("refused", "policy"));
        assert_eq!(deny.policy.as_deref(), Some("No deletes"));
        let preview = tool_effect(
            &danger,
            None,
            "allow",
            Some(("Preview", Effect::RequireDryRun("x".into()))),
            true,
        );
        assert_eq!(
            (at(&preview), preview.then_asks),
            (("previews", "policy"), true)
        );
        // An allow rule does not clear the approval of a dangerous tool.
        let allow = tool_effect(&danger, None, "allow", Some(("Ok", Effect::Allow)), true);
        assert_eq!(at(&allow), ("asks", "dangerous"));
        let read = tool_effect(
            &tool("read"),
            None,
            "allow",
            Some(("Ok", Effect::Allow)),
            true,
        );
        assert_eq!(at(&read), ("runs", "policy"));
    }
}
