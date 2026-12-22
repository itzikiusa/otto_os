//! The "act as me in Slack" gate and a personal agent's opt-in.
//!
//! [`caller_scope`] decides which of a person's connected Slack teams a
//! credential may act in as them: a person, or a session they run directly
//! (terminal, Threads, scheduled task, workflow, an external MCP client),
//! every team; a **personal agent** only the teams its owner ticked
//! (`AgentAutonomy.slack_as_me_teams`, default none); a share link none.
//! The calling session is read the way otto-server's
//! `personal_agent_policy::SessionBinding` reads it (`meta.personal_agent`).
//!
//! `GET / PUT /personal-agents/{id}/slack-as-me` read and set that opt-in.
//! Setting it is the agent **owner's** call only (it lends the owner's own
//! Slack identity) and only from a person's credential — never an agent's.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::routing::get;
use axum::{Extension, Json, Router};
use otto_core::auth::{AuthContext, AuthUser};
use otto_core::domain::WorkspaceRole;
use otto_core::{Error, Result};
use otto_state::DbPool;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::http::ChannelsCtx;
use crate::slack_user_tokens::{self as store, AsMe, SlackMeView};

/// The agent session a credential is bound to, if any.
fn bound_session(auth: &AuthContext) -> Option<&otto_core::Id> {
    auth.mcp_session_id
        .as_ref()
        .or(auth.managed_session_id.as_ref())
}

/// A person's own credential (not an agent's, an MCP token's or a share link).
pub(crate) fn is_human(auth: &AuthContext) -> bool {
    auth.is_human()
}

/// The personal agent a session's server-owned meta runs as — read the way
/// otto-server's `SessionBinding` reads it (any string, so an odd value
/// narrows to that "agent's" empty grant rather than widening to `All`).
fn meta_agent(meta: &Value) -> Option<String> {
    meta.get("personal_agent")
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// Which connected Slack teams `auth` may act in as its user.
pub async fn caller_scope(pool: &DbPool, auth: &AuthContext) -> Result<AsMe> {
    if auth.is_scoped() {
        return Ok(AsMe::Teams(vec![]));
    }
    let Some(sid) = bound_session(auth) else {
        return Ok(AsMe::All);
    };
    let agent = match otto_state::SessionsRepo::new(pool.clone()).get(sid).await {
        Ok(s) => meta_agent(&s.meta),
        // A Threads thread has no `sessions` row. A personal agent's chat,
        // run or delegated work IS one, carrying the same server-owned
        // `meta.personal_agent` (`otto_assistant::personal_agent_threads`);
        // a plain thread has none. A session that resolves nowhere gets
        // nothing.
        Err(_) => match otto_state::AgentRuntimeRepo::new(pool.clone())
            .get(sid)
            .await
        {
            Ok(t) => t.session.meta.as_ref().and_then(meta_agent),
            Err(_) => return Ok(AsMe::Teams(vec![])),
        },
    };
    match agent {
        None => Ok(AsMe::All),
        Some(a) => Ok(AsMe::Teams(
            otto_state::PersonalAgentsRepo::new(pool.clone())
                .autonomy(&a)
                .await?
                .slack_as_me_teams,
        )),
    }
}

/// A governed Slack write AS THE PERSON (the twin of `otto-mcp`'s
/// `outward::slack_write_as_me`): a post or reaction with `as` user|me, and
/// every file upload and read-cursor move.
fn governed_as_me_write(bare: &str, args: &Value) -> bool {
    let as_me = matches!(
        args.get("as").and_then(Value::as_str).map(str::trim),
        Some("user" | "me")
    );
    match bare {
        "slack_post_message" | "slack_react" => as_me,
        "slack_mark_unread" | "slack_upload_file" => true,
        _ => false,
    }
}

/// An AGENT's governed Slack write as the person is person-only: the call a
/// person approves replays AS THEM, and a person may act in every team they
/// connected. So the REQUESTING credential's own grant is checked here,
/// before the approval is asked: `Some(reason)` refuses the call outright.
/// A session the person runs directly may use any team ([`AsMe::All`]). A
/// personal agent must NAME one of the teams its owner allowed. The
/// name must identify that team unambiguously before the approval is
/// created. The governed write then carries its ID through replay.
pub async fn team_refusal(
    s: &dyn ChannelsCtx,
    auth: &AuthContext,
    bare: &str,
    args: &Value,
) -> Option<String> {
    if !governed_as_me_write(bare, args) || is_human(auth) {
        return None;
    }
    let scope = match s.slack_as_me(auth).await {
        Ok(AsMe::All) => return None,
        Ok(scope) => scope,
        Err(e) => {
            if matches!(e, Error::Internal(_)) {
                tracing::error!(error = %e, "slack_as_me scope internal error");
            }
            return Some(e.public_message());
        }
    };
    let Some(want) = args
        .get("team")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
    else {
        return Some(
            "name the Slack `team` to act in as the person — this personal agent may act only \
             in the Slack workspaces its owner allowed (otto.slack_my_workspaces lists them)"
                .into(),
        );
    };
    let teams = match store::list(s.secrets(), &auth.effective_user.id).await {
        Ok(t) => t,
        Err(e) => {
            if matches!(e, Error::Internal(_)) {
                tracing::error!(error = %e, "slack_as_me team list internal error");
            }
            return Some(e.public_message());
        }
    };
    let allowed = match store::pick(&teams, Some(want), &scope) {
        Ok(m) => m.team_id.clone(),
        Err(e) => {
            if matches!(e, Error::Internal(_)) {
                tracing::error!(error = %e, "slack_as_me team pick internal error");
            }
            return Some(e.public_message());
        }
    };
    match store::pick(&teams, Some(want), &AsMe::All) {
        Ok(m) if m.team_id == allowed => None,
        _ => Some(format!(
            "'{want}' names more than one of your Slack workspaces — pass the team id ({allowed})"
        )),
    }
}

/// The signed-in person's OWN connected Slack account in `team` (id, name or
/// subdomain; unnamed needs exactly one). For a rule that lets agents act as
/// them, so only their own credential may ask, never while impersonated.
pub async fn own_account(
    secrets: &Arc<dyn otto_core::secrets::SecretStore>,
    auth: &AuthContext,
    team: Option<&str>,
) -> Result<store::SlackMe> {
    store::refuse_impersonation(auth)?;
    if !is_human(auth) {
        return Err(Error::Forbidden(
            "only a person can let agents act as them in Slack".into(),
        ));
    }
    let teams = store::list(secrets, &auth.effective_user.id).await?;
    store::pick(&teams, team, &AsMe::All).cloned()
}

/// Refuse a rule naming a Slack account that is not the person's own.
pub async fn require_own(
    secrets: &Arc<dyn otto_core::secrets::SecretStore>,
    auth: &AuthContext,
    team_id: &str,
    member_id: &str,
) -> Result<()> {
    store::refuse_impersonation(auth)?;
    let teams = store::list(secrets, &auth.effective_user.id).await?;
    if teams
        .iter()
        .any(|t| t.team_id == team_id && t.user_id == member_id)
    {
        return Ok(());
    }
    Err(Error::Forbidden(
        "Choose your own connected Slack account.".into(),
    ))
}

pub(crate) fn routes(r: Router<Arc<dyn ChannelsCtx>>) -> Router<Arc<dyn ChannelsCtx>> {
    r.route(
        "/personal-agents/{id}/slack-as-me",
        get(read_grant).put(save_grant),
    )
}

/// `GET /personal-agents/{id}/slack-as-me`.
#[derive(Debug, Serialize)]
pub struct GrantView {
    /// Team ids the agent may act in as its owner.
    pub teams: Vec<String>,
    /// The caller is the agent's owner (only they may change it).
    pub is_owner: bool,
    /// The caller's connected teams to choose from (only for the owner).
    pub available: Vec<SlackMeView>,
}

#[derive(Debug, Deserialize)]
pub struct GrantReq {
    pub teams: Vec<String>,
}

async fn agent_for(
    s: &dyn ChannelsCtx,
    user: &AuthUser,
    id: &str,
    role: WorkspaceRole,
) -> std::result::Result<otto_state::PersonalAgent, Error> {
    let agent = otto_state::PersonalAgentsRepo::new(s.integrations().pool())
        .get(id)
        .await?;
    s.roles().check(&user.0, &agent.workspace_id, role).await?;
    Ok(agent)
}

async fn view(
    s: &dyn ChannelsCtx,
    user: &AuthUser,
    agent: &otto_state::PersonalAgent,
) -> Result<GrantView> {
    let cfg = otto_state::PersonalAgentsRepo::new(s.integrations().pool())
        .autonomy(&agent.id)
        .await?;
    let is_owner = agent.created_by.as_deref() == Some(user.0.id.as_str());
    let available = if is_owner {
        store::list(s.secrets(), &user.0.id)
            .await?
            .into_iter()
            .map(Into::into)
            .collect()
    } else {
        Vec::new()
    };
    Ok(GrantView {
        teams: cfg.slack_as_me_teams,
        is_owner,
        available,
    })
}

async fn read_grant(
    State(s): State<Arc<dyn ChannelsCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
) -> std::result::Result<Json<GrantView>, crate::slack_tools::ApiErr> {
    let agent = agent_for(&s, &user, &id, WorkspaceRole::Viewer).await?;
    Ok(Json(view(&s, &user, &agent).await?))
}

/// `PUT /personal-agents/{id}/slack-as-me` — `{teams}`: the owner's own
/// connected team ids (others are refused); `[]` turns it off.
async fn save_grant(
    State(s): State<Arc<dyn ChannelsCtx>>,
    Extension(user): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<String>,
    Json(req): Json<GrantReq>,
) -> std::result::Result<Json<GrantView>, crate::slack_tools::ApiErr> {
    store::refuse_impersonation(&auth)?;
    if !is_human(&auth) {
        return Err(
            Error::Forbidden("only a person can let an agent act as them in Slack".into()).into(),
        );
    }
    let agent = agent_for(&s, &user, &id, WorkspaceRole::Editor).await?;
    if agent.created_by.as_deref() != Some(user.0.id.as_str()) {
        return Err(Error::Forbidden(
            "only this agent's owner can let it act as them in Slack".into(),
        )
        .into());
    }
    let mine = store::list(s.secrets(), &user.0.id).await?;
    let mut teams: Vec<String> = Vec::new();
    for t in req.teams.iter().map(|t| t.trim()).filter(|t| !t.is_empty()) {
        if !mine.iter().any(|m| m.team_id == t) {
            return Err(Error::Invalid(format!(
                "'{t}' is not one of your connected Slack workspaces"
            ))
            .into());
        }
        if !teams.iter().any(|x| x == t) {
            teams.push(t.to_string());
        }
    }
    let repo = otto_state::PersonalAgentsRepo::new(s.integrations().pool());
    let current = repo.autonomy(&agent.id).await?;
    let mut cfg = current.clone();
    cfg.slack_as_me_teams = teams;
    repo.save_autonomy_if_unchanged(&agent.id, Some(&current), &cfg)
        .await?;
    Ok(Json(view(&s, &user, &agent).await?))
}

#[cfg(test)]
#[path = "slack_as_me_tests.rs"]
mod tests;
