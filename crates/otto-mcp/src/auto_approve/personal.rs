//! Rules that let agent calls act AS THE PERSON in Slack without asking.
//!
//! A personal rule is recognised by its shape alone: a per-tool rule on a
//! post or a reaction whose `args_match` holds exactly the Slack `team`, the
//! member id and a `channel`. Two shapes exist:
//!
//! - **one channel** — a `C…` id, in ONE Otto workspace;
//! - **everywhere** — `channel: "*"` ([`EVERYWHERE`]) with the GLOBAL scope:
//!   every channel and direct message, from every Otto workspace.
//!
//! Either covers only the calls of the person who created it, and only when
//! the Slack account the DAEMON bound to the call is the one in the rule. The
//! ordinary resolver ([`super::resolve`]) skips personal rules, and this one
//! reads nothing else, so a bot, category or token rule never lends a
//! person's identity and a personal rule never clears a bot call.
//!
//! The caller (`otto-server`'s `mcp_slack`) runs every other gate first:
//! token scope, the enable list, the agent's own policy, RBAC.

use otto_core::Error;
use otto_state::{McpAutoApproveRule, NewAutoApproveRule};
use serde_json::{json, Value};

use super::{
    requests::CreateAutoApproveReq, valid_bot_channel_id, SCOPE_GLOBAL, SCOPE_WORKSPACE,
    SLACK_BOT_CHANNEL, SLACK_MEMBER, TARGET_TOOL,
};

/// The `channel` of a rule that covers every channel and direct message.
/// Written by Otto only: a request asks for it with `slack_as_me`.
pub const EVERYWHERE: &str = "*";

/// The connected Slack account a new rule is for, as the daemon read it from
/// the signed-in person's own connections.
pub struct Account<'a> {
    pub team_id: &'a str,
    pub team: &'a str,
    pub member_id: &'a str,
    pub user: &'a str,
}

/// The tools a personal rule can name. File uploads and read markers also act
/// as the person, and always ask.
fn can_be_allowed(tool: &str) -> bool {
    matches!(tool, "slack_post_message" | "slack_react")
}

/// Does this rule speak for a person's Slack account (whatever else it says)?
pub fn is_personal(rule: &McpAutoApproveRule) -> bool {
    rule.args_match
        .as_ref()
        .is_some_and(|m| m.contains_key(SLACK_MEMBER))
}

/// The rule's own `(team, member, channel)`, when it has a valid shape.
fn parts(rule: &McpAutoApproveRule) -> Option<(&str, &str, &str)> {
    let m = rule.args_match.as_ref().filter(|m| m.len() == 3)?;
    let ok = rule.target_kind == TARGET_TOOL && can_be_allowed(&rule.target);
    let get = |k: &str| m.get(k).map(String::as_str);
    ok.then_some((get("team")?, get(SLACK_MEMBER)?, get("channel")?))
}

/// The broad shape: every channel and direct message, in every workspace.
pub fn is_everywhere(rule: &McpAutoApproveRule) -> bool {
    rule.scope == SCOPE_GLOBAL && parts(rule).is_some_and(|(_, _, c)| c == EVERYWHERE)
}

/// A resolved Slack recipient: a conversation (`C`, `G`, `D`) or a member
/// (`U`, `W`) id. A name is not one, so it is never covered.
fn is_recipient_id(id: &str) -> bool {
    id.len() >= 9
        && id.starts_with(['C', 'G', 'D', 'U', 'W'])
        && id
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}

/// The one-channel `args_match` a call could be allowed with, from its BOUND
/// arguments. Public and private channels only.
pub fn channel_target(args: &Value) -> Option<Value> {
    let member = args[SLACK_MEMBER].as_str()?;
    let team = args["team"].as_str()?;
    let channel = args["channel"].as_str()?;
    (channel.starts_with('C') && valid_bot_channel_id(channel))
        .then(|| json!({"team":team, "channel":channel, "slack_member_id":member}))
}

/// The personal rule of `user_id` that covers this BOUND call (the daemon
/// put the team, the member and the recipient there), narrowest first.
pub fn rule_for<'a>(
    rules: &'a [McpAutoApproveRule],
    user_id: &str,
    tool: &str,
    workspace_id: Option<&str>,
    args: &Value,
) -> Option<&'a McpAutoApproveRule> {
    let team = args["team"].as_str()?;
    let member = args[SLACK_MEMBER].as_str()?;
    let channel = args["channel"].as_str().filter(|c| is_recipient_id(c))?;
    let same_account = |r: &&McpAutoApproveRule, to: &str| {
        r.enabled
            && r.created_by == user_id
            && r.target == tool
            && parts(r) == Some((team, member, to))
    };
    let one_channel = rules.iter().find(|r| {
        r.scope == SCOPE_WORKSPACE
            && r.workspace_id.is_some()
            && r.workspace_id.as_deref() == workspace_id
            && channel.starts_with('C')
            && same_account(r, channel)
    });
    one_channel.or_else(|| {
        rules
            .iter()
            .find(|r| is_everywhere(r) && same_account(r, EVERYWHERE))
    })
}

/// Must this call's `#name` be turned into a channel id before the decision?
/// Only when a rule that compares ids could cover it: looking a name up is a
/// Slack directory request, so an ordinary bot post never makes one.
pub fn needs_channel_id(
    rules: &[McpAutoApproveRule],
    user_id: &str,
    tool: &str,
    workspace_id: Option<&str>,
    as_person: bool,
) -> bool {
    let key = if as_person {
        SLACK_MEMBER
    } else {
        SLACK_BOT_CHANNEL
    };
    rules.iter().any(|r| {
        r.enabled
            && r.target == tool
            && (!as_person || r.created_by == user_id)
            && (r.workspace_id.as_deref() == workspace_id || (as_person && is_everywhere(r)))
            && r.args_match.as_ref().is_some_and(|m| m.contains_key(key))
    })
}

/// The broad rule a `slack_as_me` request creates. The account comes from
/// the daemon, so nothing in the request may name one.
pub fn everywhere_rule(
    req: CreateAutoApproveReq,
    user_id: &str,
    account: &Account<'_>,
) -> Result<NewAutoApproveRule, Error> {
    let tool = req.target.trim();
    let tool = tool.strip_prefix("otto.").unwrap_or(tool);
    if req.target_kind != TARGET_TOOL || !can_be_allowed(tool) {
        return Err(Error::Invalid(
            "Only otto.slack_post_message and otto.slack_react can run as you without asking. \
             File uploads and read markers always ask."
                .into(),
        ));
    }
    if req.scope != SCOPE_GLOBAL || req.workspace_id.is_some() || req.session_id.is_some() {
        return Err(Error::Invalid(
            "slack_as_me covers every workspace: use scope 'global' with no workspace or session."
                .into(),
        ));
    }
    if req.args_match.is_some() || req.allow_irreversible {
        return Err(Error::Invalid(
            "slack_as_me takes no args_match or allow_irreversible. Otto fills in your Slack \
             account."
                .into(),
        ));
    }
    let what = if tool == "slack_react" {
        "reactions"
    } else {
        "posts"
    };
    let given = |v: Option<String>| v.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
    Ok(NewAutoApproveRule {
        name: given(req.name).unwrap_or_else(|| {
            format!(
                "Slack {what} as {} in {}, every channel and direct message",
                account.user, account.team
            )
        }),
        enabled: req.enabled,
        scope: SCOPE_GLOBAL.into(),
        workspace_id: None,
        session_id: None,
        target_kind: TARGET_TOOL.into(),
        target: tool.to_owned(),
        allow_irreversible: false,
        note: given(req.note),
        args_match: Some(
            [
                ("team", account.team_id),
                (SLACK_MEMBER, account.member_id),
                ("channel", EVERYWHERE),
            ]
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .into(),
        ),
        created_by: user_id.to_owned(),
    })
}

/// [`super::envelope_ref`] for the catalog `viewer` reads. A personal rule
/// says which account it speaks for and whether it is the viewer's own, so
/// another person's rule never reads as if it covered them.
pub fn catalog_ref(rule: &McpAutoApproveRule, viewer: &str) -> Value {
    let mut v = super::envelope_ref(rule);
    if let Some((team, member, _)) = parts(rule) {
        v["slack_as_me"] = json!({
            "team": team,
            "slack_member_id": member,
            "everywhere": is_everywhere(rule),
            "mine": rule.created_by == viewer,
        });
    }
    v
}

#[cfg(test)]
#[path = "personal_tests.rs"]
mod tests;
