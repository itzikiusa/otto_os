//! Slack writes are authorized against exactly the recipient shown on the
//! card. Existing argument rules still see the submitted spelling.
use super::{aa, repo, require_human};
use crate::auth::CurrentAuthContext;
use crate::error::{ApiError, ApiResult};
use crate::mcp_outward;
use crate::personal_agent_policy::{self as policy, AgentGate};
use crate::state::ServerCtx;
use axum::{extract::State, Json};
use otto_channels::slack_tools::{bind_write, SlackWrite};
use otto_core::{auth::AuthContext, domain::WorkspaceRole, Error};
use serde::Deserialize;
use serde_json::{json, Value};

pub(crate) struct BoundWrite {
    pub write: SlackWrite,
    pub policy: Value,
}

fn validate(args: &Value) -> Result<(), Error> {
    if args.get("slack_audience").is_some()
        || args.get(aa::SLACK_BOT_CHANNEL).is_some()
        || args.get(aa::SLACK_MEMBER).is_some()
    {
        return Err(Error::Invalid(
            "Otto supplies the resolved Slack channel and member.".into(),
        ));
    }
    Ok(())
}

fn rule_args(args: &Value, channel: Option<&str>) -> Value {
    let mut input = args.clone();
    if let Some(id) = channel.filter(|id| aa::valid_bot_channel_id(id)) {
        input[aa::SLACK_BOT_CHANNEL] = json!(id);
    }
    input
}

/// Use only the server-resolved account, never a caller's requested alias.
fn sender_label(arguments: &Value) -> &'static str {
    if arguments["slack_member_id"].is_string() {
        "Posts as your connected Slack account. "
    } else {
        "Posts as the workspace bot. "
    }
}

/// Freeze the team and member before hashing and audit the same destination.
pub(crate) async fn bind_call(
    ctx: &ServerCtx,
    auth: &AuthContext,
    tool: &str,
    args: &Value,
    audit: &mut otto_state::NewCallLog,
) -> Result<Option<BoundWrite>, Error> {
    if !matches!(
        tool,
        "slack_post_message" | "slack_react" | "slack_mark_unread" | "slack_upload_file"
    ) {
        return Ok(None);
    }
    let mut bound = bind(ctx, auth, tool, args, false).await?;
    if matches!(tool, "slack_post_message" | "slack_upload_file") {
        bound
            .write
            .display
            .push_str(sender_label(&bound.write.arguments));
        otto_channels::slack_tools::bind_audience(ctx, auth, &mut bound.write).await?;
    }
    audit.args_redacted_json = otto_core::redact::redact_json(&bound.write.arguments)
        .value
        .to_string();
    Ok(Some(bound))
}

async fn bind(
    ctx: &ServerCtx,
    auth: &AuthContext,
    tool: &str,
    args: &Value,
    preview: bool,
) -> Result<BoundWrite, Error> {
    // Reject any caller-supplied derived field before touching Slack.
    validate(args)?;
    // Pin a send to the channel whose roster was read, even for names.
    let personal = matches!(args["as"].as_str().map(str::trim), Some("user" | "me"));
    let key = if personal {
        aa::SLACK_MEMBER
    } else {
        aa::SLACK_BOT_CHANNEL
    };
    let resolve_channel = preview
        || matches!(tool, "slack_upload_file" | "slack_post_message")
        || (tool != "slack_mark_unread"
            && repo(ctx).cached_list().await.is_ok_and(|rules| {
                rules.iter().any(|r| {
                    r.enabled
                        && r.target == tool
                        && (!personal || r.created_by == auth.effective_user.id)
                        && r.workspace_id.as_deref() == args["workspace_id"].as_str()
                        && r.args_match.as_ref().is_some_and(|m| m.contains_key(key))
                })
            }));
    let write = bind_write(ctx, auth, tool, args, resolve_channel).await?;
    let policy = rule_args(args, write.bot_channel_id.as_deref());
    Ok(BoundWrite { write, policy })
}

/// Personal grants are separate from all bot, category, and token grants.
/// Compare the server-bound identity and recipient, never caller spellings.
fn personal_target(args: &Value) -> Option<Value> {
    let member = args[aa::SLACK_MEMBER].as_str()?;
    let team = args["team"].as_str()?;
    let channel = args["channel"].as_str()?;
    (channel.starts_with('C') && aa::valid_bot_channel_id(channel))
        .then(|| json!({"team":team, "channel":channel, "slack_member_id":member}))
}

pub(crate) async fn personal_rule(
    ctx: &ServerCtx,
    auth: &AuthContext,
    tool: &str,
    args: &Value,
) -> Option<otto_state::McpAutoApproveRule> {
    if !matches!(tool, "slack_post_message" | "slack_react")
        || auth.real_user.id != auth.effective_user.id
    {
        return None;
    }
    let target = personal_target(args)?;
    let mut call = aa::call_for(tool);
    call.workspace_id = args["workspace_id"].as_str();
    call.args = Some(&target);
    repo(ctx)
        .cached_list()
        .await
        .ok()?
        .iter()
        .find(|r| {
            r.scope == aa::SCOPE_WORKSPACE
                && r.target_kind == aa::TARGET_TOOL
                && r.created_by == auth.effective_user.id
                && r.args_match.as_ref().is_some_and(|f| {
                    f.len() == 3
                        && f.contains_key(aa::SLACK_MEMBER)
                        && f.contains_key("channel")
                        && f.contains_key("team")
                })
                && aa::covers(r, &call)
        })
        .cloned()
}

#[derive(Deserialize)]
pub struct Preview {
    tool: String,
    arguments: Value,
    session_id: Option<String>,
}

/// This is deliberately separate from a dry-run. A dry-run can create
/// approval rows, consume decisions and log calls. A policy check cannot.
pub async fn preview(
    State(ctx): State<ServerCtx>,
    CurrentAuthContext(mut auth): CurrentAuthContext,
    Json(req): Json<Preview>,
) -> ApiResult<Json<Value>> {
    require_human(&auth).map_err(ApiError)?;
    let tool = req.tool.trim_start_matches("otto.");
    let args = &req.arguments;
    validate(args).map_err(ApiError)?;
    if !matches!(tool, "slack_post_message" | "slack_react")
        || args["channel"].as_str().is_none_or(|s| s.trim().is_empty())
    {
        return Err(ApiError(Error::Invalid(
            "Choose a Slack writer and a channel.".into(),
        )));
    }
    let ws = args["workspace_id"].as_str().unwrap_or("").to_string();
    ctx.roles
        .check(&auth.effective_user, &ws, WorkspaceRole::Editor)
        .await
        .map_err(ApiError)?;
    let outcome =
        |decision: &str, reason: &str| Ok(Json(json!({"decision":decision,"reason":reason})));
    if !mcp_outward::settings::enabled_tools(&ctx.pool)
        .await
        .iter()
        .any(|t| t == tool)
    {
        return outcome(
            "unavailable",
            "This tool is disabled or the catalog is unavailable.",
        );
    }
    let session = req.session_id.filter(|s| !s.is_empty());
    let mut read_only = false;
    let mut agent_rules = Vec::new();
    if let Some(sid) = &session {
        let Some(binding) = policy::session_binding(&ctx.pool, sid)
            .await
            .filter(|s| s.workspace_id == ws)
        else {
            return outcome("unavailable", "Choose a current session in this workspace.");
        };
        read_only = binding.read_only;
        if let Some(agent) = &binding.agent_id {
            agent_rules = otto_state::PersonalAgentsRepo::new(ctx.pool.clone())
                .autonomy(agent)
                .await
                .map_err(ApiError)?
                .rules;
        }
        auth.managed_session_id = Some(sid.clone());
    }
    if let Some(reason) = otto_channels::slack_as_me::team_refusal(&ctx, &auth, tool, args).await {
        return outcome("denied", &reason);
    }
    match policy::decide(read_only, &agent_rules, tool, args) {
        AgentGate::Deny(reason) => return outcome("denied", &reason),
        AgentGate::ForceApproval { reason, .. } => return outcome("mandatory", &reason),
        AgentGate::Pass => {}
    }
    if otto_mcp::outward::call_is_person_only(tool, args) {
        let reason = otto_mcp::outward::person_only_reason(tool);
        let bound = match bind(&ctx, &auth, tool, args, true).await {
            Ok(v) => v,
            Err(Error::Invalid(e)) if args["team"].is_null() => return outcome("mandatory", &e),
            Err(e) => return outcome("unavailable", &e.to_string()),
        };
        let resolved = &bound.write.arguments;
        if let Some(rule) = personal_rule(&ctx, &auth, tool, resolved).await {
            return Ok(Json(
                json!({"decision":"matched","reason":aa::audit_reason(&rule),"rule_id":rule.id}),
            ));
        }
        return Ok(Json(
            json!({"decision":"mandatory","reason":reason,"personal_target":personal_target(resolved)}),
        ));
    }
    if !mcp_outward::settings::require_approval_dangerous(&ctx.pool).await {
        return outcome(
            "allowed",
            "The default approval gate is off for ordinary bot calls.",
        );
    }
    let bound = match bind(&ctx, &auth, tool, args, true).await {
        Ok(v) => v,
        Err(e) => return outcome("unavailable", &e.to_string()),
    };
    let rules = repo(&ctx).cached_list().await.map_err(ApiError)?;
    let mut call = aa::call_for(tool);
    call.workspace_id = Some(&ws);
    call.session_id = session.as_deref();
    call.args = Some(&bound.policy);
    let (matched, miss) = aa::resolve_explained(&rules, &call);
    if let Some(rule) = matched {
        return Ok(Json(
            json!({"decision":"matched", "reason":aa::audit_reason(&rule), "rule_id":rule.id}),
        ));
    }
    Ok(Json(json!({
        "decision":"ask",
        "reason":miss.as_deref().unwrap_or("No enabled bot rule covers this call."),
        "bot_channel_id":bound.write.bot_channel_id.filter(|id| aa::valid_bot_channel_id(id))
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mcp_slack_only_the_daemon_binds_the_audience_and_sender() {
        assert!(
            validate(&json!({"slack_audience":{"count":1,"channel":"C1","digest":"fake"}}))
                .is_err()
        );
        assert!(validate(&json!({"slack_audience":null})).is_err());
        assert!(validate(&json!({"slack_member_id":"U1"})).is_err());
        assert_eq!(
            sender_label(&json!({"slack_member_id":"U1"})).trim(),
            "Posts as your connected Slack account."
        );
        assert_eq!(
            sender_label(&json!({"channel":"C1","as":"bot"})).trim(),
            "Posts as the workspace bot."
        );
    }

    #[test]
    fn only_the_resolver_can_supply_a_bot_channel() {
        assert!(validate(&json!({"slack_bot_channel_id":"C00000001"})).is_err());
        let input = json!({"channel":"#daily"});
        let resolved = rule_args(&input, Some("C00000001"));
        assert_eq!(resolved["slack_bot_channel_id"], "C00000001");
        assert_eq!(resolved["channel"], "#daily");
        assert_eq!(rule_args(&input, None), input);
    }
}
