//! MCP **auto-approve rules** — the explicit, opt-in policy under which a
//! MUTATING `otto.*` tool call (e.g. `otto.create_pr`) runs WITHOUT a per-call
//! human approval.
//!
//! - **What**: one tool (`create_pr`) or every mutating tool of a catalog
//!   category (`Git`, `Issues`, `Sessions`, …).
//! - **Where**: `global`, one `workspace` (the workspace the call lands in), or
//!   one agent `session` (the calling Otto session's credential).
//! - **Off by default**: no rule ⇒ the call is approval-gated as before.
//! - **Never silent**: an auto-approved call is audited in `mcp_call_log` with
//!   decision `auto_approved` and a reason naming the rule
//!   (`otto_mcp::auto_approve::audit_reason`); every rule change is written to
//!   the admin audit log (`mcp.auto_approve.*`).
//! - **Guardrail**: an irreversible tool (`mcp_outward::IRREVERSIBLE` — merge a
//!   PR, kubectl ops, produce to a live topic/queue, arbitrary HTTP, hard
//!   deletes) is never covered by a category rule; a per-tool rule covers it
//!   only with the second explicit toggle `allow_irreversible`.
//!
//! Routes (MCP View to read, MCP Admin to change — `policy.rs`):
//! `GET/POST /mcp/auto-approve`, `PATCH/DELETE /mcp/auto-approve/{id}`.
//! The decision itself runs in `mcp_outward::governed_invoke` through
//! [`resolve_for_call`].

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use otto_channels::slack_as_me;
use otto_core::auth::AuthContext;
use otto_core::domain::{Capability, Feature};
use otto_core::Error;
use otto_mcp::auto_approve::{
    self as aa,
    requests::{CreateAutoApproveReq, UpdateAutoApproveReq},
    TARGET_TOOL,
};
use otto_state::{GrantsRepo, McpAutoApproveRepo, McpAutoApproveRule};

use serde_json::{json, Value};

use crate::auth::{CurrentAuthContext, CurrentUser};
use crate::error::{ApiError, ApiResult};
use crate::mcp_outward::{tool_is_dangerous, tool_is_irreversible};
use crate::state::ServerCtx;

#[path = "mcp_slack.rs"]
pub(crate) mod slack;

fn repo(ctx: &ServerCtx) -> McpAutoApproveRepo {
    McpAutoApproveRepo::new(ctx.pool.clone())
}

/// Rule writes loosen the approval posture, so they need a PERSON's own Otto
/// credential: an agent session's managed token (which authorizes as its
/// owner, often root) or any MCP credential must never auto-approve its own
/// calls. Also applied to the `approval_exempt_tools` shim (`PATCH
/// /mcp/otto-server`).
pub(crate) fn require_human(auth: &AuthContext) -> Result<(), Error> {
    if crate::ui_bridge::is_human(auth) {
        return Ok(());
    }
    Err(Error::Forbidden(
        "auto-approve rules can only be changed by a person signed in to Otto — an agent \
         session's or MCP credential cannot approve its own calls"
            .into(),
    ))
}

/// The rule that auto-approves this governed call, if any. Scope facts: the
/// call's server-established workspace (else the calling session's
/// workspace; none at all for a global-row tool) and the credential's bound
/// agent session. A DB failure resolves
/// to `None` — the call stays approval-gated (fail closed).
pub(crate) async fn resolve_for_call(
    ctx: &ServerCtx,
    auth: &AuthContext,
    short: &str,
    call_ws: Option<&str>,
    args: &Value,
) -> (Option<McpAutoApproveRule>, Option<String>) {
    if !tool_is_dangerous(short) {
        return (None, None);
    }
    let session = auth
        .managed_session_id
        .as_deref()
        .or(auth.mcp_session_id.as_deref());
    // A global-row tool (K8s cluster, AWS account, issue account…), one
    // whose target's workspace Otto cannot verify (an improvement edit, a
    // work item, the Assistant's memory) and one on the global vault library
    // land in no workspace: workspace-scoped rules never apply to them —
    // neither via a caller-sent `workspace_id` nor via the calling session's
    // workspace (an agent in Sandbox must not borrow a Sandbox rule to act on
    // a Prod object). Only global and session rules do.
    let ws = if crate::mcp_outward::workspace_rules_never_apply(short) {
        None
    } else {
        match call_ws {
            Some(w) => Some(w.to_string()),
            None => crate::agent_refs::caller_session_ws(ctx, auth).await,
        }
    };
    let rules = match repo(ctx).cached_list().await {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(
                tool = short,
                "auto-approve rules unavailable, staying gated: {e}"
            );
            return (
                None,
                Some("Approval policy unavailable. This call needs review.".into()),
            );
        }
    };
    let mut call = aa::call_for(short);
    call.workspace_id = ws.as_deref();
    call.session_id = session;
    call.args = Some(args);
    aa::resolve_explained(&rules, &call)
}

/// For a rule on a Jenkins action: can it auto-approve a production target?
/// Yes unless narrowed to a controller that is not tagged `prod` and whose
/// production pattern cannot match. `None` = not Jenkins.
fn jenkins_prod_for_controller(
    rule: &McpAutoApproveRule,
    c: Option<&otto_jenkins::controllers::JenkinsController>,
) -> Option<bool> {
    if !otto_mcp::outward::GOVERNED_AS_PERSON.contains(&rule.target.as_str()) {
        return None;
    }
    let arg = |k: &str| rule.args_match.as_ref()?.get(k).cloned();
    if arg("controller_id").is_none() {
        return Some(true);
    }
    let Some(c) = c else {
        return Some(true);
    };
    if c.environment == otto_core::domain::Environment::Prod {
        return Some(true);
    }
    let pattern = c.prod_pattern.trim();
    Some(
        !pattern.is_empty()
            && match (rule.target.as_str(), arg("job")) {
                ("jenkins_build", Some(job)) => {
                    otto_jenkins::inputs::matches_pattern(pattern, &job)
                }
                _ => true,
            },
    )
}

/// Rules can originate in a terminal or a structured thread. Both issue
/// agent credentials bound to the id shown on the approval card.
async fn session_labels(ctx: &ServerCtx, sid: &otto_core::Id) -> Result<(String, String), Error> {
    match ctx.manager.get(sid).await {
        Ok(s) => Ok((s.title, s.workspace_id)),
        Err(Error::NotFound(_)) => {
            let s = otto_state::AgentRuntimeRepo::new(ctx.pool.clone())
                .get(sid)
                .await?
                .session;
            Ok((s.title, s.workspace_id))
        }
        Err(e) => Err(e),
    }
}

/// Format a batch of rules with display labels (workspace name, session title,
/// production reachability), preloading every referenced table once.
async fn rule_views(ctx: &ServerCtx, rules: &[McpAutoApproveRule]) -> Vec<Value> {
    use std::collections::HashMap;
    let ws_ids: Vec<String> = rules
        .iter()
        .filter_map(|r| r.workspace_id.clone())
        .collect();
    let ws_names = if ws_ids.is_empty() {
        HashMap::new()
    } else {
        ctx.workspaces
            .names_by_ids(&ws_ids)
            .await
            .unwrap_or_default()
    };
    let sids: Vec<otto_core::Id> = rules.iter().filter_map(|r| r.session_id.clone()).collect();
    let mut sess_labels: HashMap<String, (String, String)> = if sids.is_empty() {
        HashMap::new()
    } else {
        otto_state::SessionsRepo::new(ctx.pool.clone())
            .get_many(&sids)
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|(id, s)| (id, (s.title, s.workspace_id)))
            .collect()
    };
    let runtime_repo = otto_state::AgentRuntimeRepo::new(ctx.pool.clone());
    for sid in &sids {
        if !sess_labels.contains_key(sid) {
            if let Ok(rt) = runtime_repo.get(sid).await {
                sess_labels.insert(sid.clone(), (rt.session.title, rt.session.workspace_id));
            }
        }
    }
    let need_jenkins = rules
        .iter()
        .any(|r| r.target_kind == TARGET_TOOL && r.target.starts_with("jenkins_"));
    let jenkins_ctrls: HashMap<String, otto_jenkins::controllers::JenkinsController> =
        if need_jenkins {
            otto_jenkins::controllers::list(&ctx.pool)
                .await
                .unwrap_or_default()
                .into_iter()
                .map(|c| (c.id.clone(), c))
                .collect()
        } else {
            HashMap::new()
        };
    let need_argocd = rules
        .iter()
        .any(|r| r.target_kind == TARGET_TOOL && r.target == "argocd_action");
    let argocd_conns = if need_argocd {
        otto_argocd::connections::list(&ctx.pool).await.ok()
    } else {
        None
    };

    rules
        .iter()
        .map(|r| {
            let mut v = serde_json::to_value(r).unwrap_or_else(|_| json!({}));
            if let Some(name) = r.workspace_id.as_ref().and_then(|id| ws_names.get(id)) {
                v["workspace_name"] = json!(name);
            }
            if let Some((title, ws)) = r.session_id.as_ref().and_then(|id| sess_labels.get(id)) {
                v["session_title"] = json!(title);
                v["workspace_id_of_session"] = json!(ws);
            }
            v["irreversible"] =
                json!(r.target_kind == TARGET_TOOL && tool_is_irreversible(&r.target));
            let prod = if r.target_kind == TARGET_TOOL && r.target.starts_with("jenkins_") {
                let cid = r.args_match.as_ref().and_then(|m| m.get("controller_id"));
                jenkins_prod_for_controller(r, cid.and_then(|id| jenkins_ctrls.get(id)))
            } else if r.target_kind == TARGET_TOOL && r.target == "argocd_action" {
                let named = r.args_match.as_ref().and_then(|m| m.get("connection_id"));
                argocd_conns.as_ref().map(|conns| {
                    conns.iter().any(|c| {
                        c.environment == otto_core::domain::Environment::Prod
                            && named.is_none_or(|id| *id == c.id)
                    })
                })
            } else {
                None
            };
            if let Some(prod) = prod {
                v["includes_production"] = json!(prod);
            }
            v
        })
        .collect()
}

/// A rule plus display labels (workspace name / session title) for the UI.
async fn rule_view(ctx: &ServerCtx, rule: &McpAutoApproveRule) -> Value {
    rule_views(ctx, std::slice::from_ref(rule))
        .await
        .pop()
        .unwrap_or_else(|| json!({}))
}

/// `GET /mcp/auto-approve` — every rule (with display labels) + the catalog a
/// rule can name: the categories with mutating tools and which tools are in
/// the irreversible guardrail tier.
pub async fn list_rules(
    State(ctx): State<ServerCtx>,
    CurrentUser(_user): CurrentUser,
) -> ApiResult<Json<Value>> {
    let rules = repo(&ctx).list().await.map_err(ApiError)?;
    let views = rule_views(&ctx, &rules).await;
    let categories = aa::requests::catalog(crate::mcp_outward::workspace_rules_never_apply);
    Ok(Json(json!({ "rules": views, "categories": categories })))
}

/// `POST /mcp/auto-approve` (MCP Admin) — create one rule.
pub async fn create_rule(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    CurrentAuthContext(auth): CurrentAuthContext,
    Json(req): Json<CreateAutoApproveReq>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    require_human(&auth).map_err(ApiError)?;
    // "As me everywhere" names no account: Otto reads the person's own.
    let new = if let Some(want) = &req.slack_as_me {
        let me = slack_as_me::own_account(&ctx.secrets, &auth, want.team.as_deref()).await?;
        let account = aa::personal::Account {
            team_id: &me.team_id,
            team: &me.team,
            member_id: &me.user_id,
            user: &me.user,
        };
        aa::personal::everywhere_rule(req, &user.id, &account)?
    } else {
        req.validate(&user.id, crate::mcp_outward::workspace_rules_never_apply)?
    };
    if let Some(id) = &new.workspace_id {
        ctx.workspaces.get(id).await.map_err(ApiError)?;
    }
    if let Some(id) = &new.session_id {
        session_labels(&ctx, id).await.map_err(ApiError)?;
    }
    if let Some(filter) = new
        .args_match
        .as_ref()
        .filter(|f| f.contains_key(aa::SLACK_MEMBER))
    {
        let (team, member) = (&filter["team"], &filter[aa::SLACK_MEMBER]);
        slack_as_me::require_own(&ctx.secrets, &auth, team, member).await?;
    }
    let rule = repo(&ctx).create(new).await.map_err(ApiError)?;
    ctx.audit(aa::catalog::change(&user, "create", &rule)).await;
    Ok((StatusCode::CREATED, Json(rule_view(&ctx, &rule).await)))
}

/// Changing a rule takes MCP Admin; `takes_back` (turning off, deleting) never
/// does for the rule that lends the person's own Slack account.
async fn may_change(
    ctx: &ServerCtx,
    auth: &AuthContext,
    cur: &McpAutoApproveRule,
    takes_back: bool,
) -> ApiResult<()> {
    let (me, grants) = (&auth.effective_user, GrantsRepo::new(ctx.pool.clone()));
    let own = aa::personal::is_personal(cur) && cur.created_by == me.id;
    if (takes_back && own && auth.real_user.id == me.id)
        || grants.capability_of(me, Feature::Mcp).await? == Capability::Admin
    {
        return Ok(());
    }
    Err(Error::Forbidden("changing auto-approve rules needs MCP admin".into()).into())
}

/// `PATCH /mcp/auto-approve/{id}` ([`may_change`]) — rename, enable/disable, or flip
/// the irreversible acknowledgement (only meaningful on a per-tool rule of an
/// irreversible tool; a category rule can never carry it).
pub async fn update_rule(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    CurrentAuthContext(auth): CurrentAuthContext,
    Path(id): Path<String>,
    Json(req): Json<UpdateAutoApproveReq>,
) -> ApiResult<Json<Value>> {
    require_human(&auth).map_err(ApiError)?;
    let cur = repo(&ctx).get(&id).await.map_err(ApiError)?;
    may_change(&ctx, &auth, &cur, req.only_turns_off()).await?;
    if req.enabled == Some(true)
        && cur
            .args_match
            .as_ref()
            .is_some_and(|f| f.contains_key(aa::SLACK_MEMBER))
        && (cur.created_by != user.id || auth.real_user.id != user.id)
    {
        return Err(ApiError(Error::Forbidden(
            "Only the Slack account owner can enable this rule.".into(),
        )));
    }
    let patch = req.validate(&cur).map_err(ApiError)?;
    let rule = repo(&ctx).update(&id, &patch).await.map_err(ApiError)?;
    if rule != cur {
        ctx.audit(aa::catalog::change(&user, "update", &rule)).await;
    }
    Ok(Json(rule_view(&ctx, &rule).await))
}

/// `DELETE /mcp/auto-approve/{id}` ([`may_change`]) — the tool(s) ask again.
pub async fn delete_rule(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    CurrentAuthContext(auth): CurrentAuthContext,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    require_human(&auth).map_err(ApiError)?;
    let cur = repo(&ctx).get(&id).await.map_err(ApiError)?;
    may_change(&ctx, &auth, &cur, true).await?;
    repo(&ctx).delete(&id).await.map_err(ApiError)?;
    ctx.audit(aa::catalog::change(&user, "delete", &cur)).await;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aa::validate_target;

    #[test]
    fn create_pr_is_auto_approvable_merge_needs_the_second_toggle() {
        assert_eq!(
            validate_target("tool", "otto.create_pr", false).unwrap(),
            ("create_pr".into(), false)
        );
        // Reversible tool: the flag is normalized off.
        assert_eq!(
            validate_target("tool", "create_pr", true).unwrap(),
            ("create_pr".into(), false)
        );
        let e = validate_target("tool", "merge_pr", false)
            .unwrap_err()
            .to_string();
        assert!(e.contains("irreversible"), "{e}");
        assert_eq!(
            validate_target("tool", "merge_pr", true).unwrap(),
            ("merge_pr".into(), true)
        );
    }

    #[test]
    fn reads_and_unknown_tools_are_rejected() {
        let e = validate_target("tool", "list_repos", false)
            .unwrap_err()
            .to_string();
        assert!(e.contains("not a mutating tool"), "{e}");
        let e = validate_target("tool", "nope", false)
            .unwrap_err()
            .to_string();
        assert!(e.contains("unknown otto tool"), "{e}");
        let e = validate_target("glob", "x", false).unwrap_err().to_string();
        assert!(e.contains("target_kind"), "{e}");
    }

    #[test]
    fn categories_are_validated_and_never_carry_the_irreversible_flag() {
        assert_eq!(
            validate_target("category", "Git", false).unwrap(),
            ("Git".into(), false)
        );
        assert!(validate_target("category", "Git", true).is_err());
        // A category with only reads (Approvals) or none at all is refused.
        assert!(validate_target("category", "Approvals", false).is_err());
        assert!(validate_target("category", "Nope", false).is_err());
    }

    #[test]
    fn the_guardrail_tier_is_a_subset_of_the_mutating_set() {
        // Every irreversible tool is a real, approval-gated catalog tool, and
        // the PR-opening path the user asked for is NOT in the tier.
        for t in [
            "merge_pr",
            "k8s_action",
            "k8s_pod_http",
            "produce_broker_message",
            "aws_sqs_send",
            "api_execute",
            "api_run_automation",
            "delete_scheduled_task",
            "query_db",
        ] {
            assert!(tool_is_irreversible(t), "{t}");
            assert!(tool_is_dangerous(t), "{t} must be approval-gated");
            assert!(
                crate::mcp_outward::tool_category(t).is_some(),
                "{t} must be in the catalog"
            );
        }
        for t in [
            "create_pr",
            "comment_pr",
            "comment_issue",
            "transition_issue",
            "send_message",
            "broadcast_message",
            "vault_delete",
        ] {
            assert!(!tool_is_irreversible(t), "{t}");
        }
        assert_eq!(crate::mcp_outward::tool_category("create_pr"), Some("Git"));
    }
}
