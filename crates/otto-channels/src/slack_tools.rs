//! The Slack routes behind the agent tools (`otto.slack_*`) and the
//! "Act as me in Slack" settings. Paths are relative to `/api/v1`.
//!
//! **Tool routes** — `/workspaces/{id}/integrations/slack/…` — act either as
//! the workspace's **bot** (`as=bot`, the default: the integration's saved
//! `xoxb-` token) or as **the caller** (`as=user`: the caller's own `xoxp-`
//! token for the chosen Slack `team`, see [`crate::slack_user_tokens`]).
//! As-user calls also pass the host's [`AsMe`] gate: a person (or a session
//! they run directly) may use every team they connected; a personal agent
//! only the teams its owner allowed. Search, activity, file uploads and
//! read markers use the personal account.
//!
//! **Settings routes** — `/integrations/slack/me[/{team_id}[/test]]` — the
//! caller's own connected teams: list, add (paste a token), replace, test,
//! remove. A token is never returned.
//!
//! Outward-facing writes (post, upload, react, mark) are reached by agents only
//! through approval-gated tools; the routes themselves are tagged Outward, and
//! refuse an agent credential's own as-me write outright (the tool's approved
//! call replays as the person).

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Extension, Json, Router};
use otto_core::api::Problem;
use otto_core::auth::{AuthContext, AuthUser};
use otto_core::domain::WorkspaceRole;
use otto_core::{Error, Id};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::http::ChannelsCtx;
use crate::slack_api::{self, HistoryReq, Hit, SlackApi};
use crate::slack_user_tokens::{self as store, AsMe, SlackMe, SlackMeView};

#[path = "slack_audience.rs"]
mod audience;
#[path = "slack_upload.rs"]
mod upload;

/// The write routes the Slack tools reach (the route-class `Outward` tag).
pub const OUTWARD_ROUTES: &[&str] = &[
    "/workspaces/{id}/integrations/slack/messages",
    "/workspaces/{id}/integrations/slack/files",
    "/workspaces/{id}/integrations/slack/reactions",
    "/workspaces/{id}/integrations/slack/mark",
];

pub(crate) struct ApiErr(Error);

impl From<Error> for ApiErr {
    fn from(e: Error) -> Self {
        Self(e)
    }
}

impl From<slack_api::SlackError> for ApiErr {
    fn from(e: slack_api::SlackError) -> Self {
        Self(e.into_otto())
    }
}

impl IntoResponse for ApiErr {
    fn into_response(self) -> Response {
        let status = match &self.0 {
            Error::NotFound(_) => StatusCode::NOT_FOUND,
            Error::Unauthorized => StatusCode::UNAUTHORIZED,
            Error::Forbidden(_) => StatusCode::FORBIDDEN,
            Error::Conflict(_) => StatusCode::CONFLICT,
            Error::Invalid(_) => StatusCode::BAD_REQUEST,
            Error::PayloadTooLarge(_) => StatusCode::PAYLOAD_TOO_LARGE,
            Error::UnsupportedMedia(_) => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Error::Upstream(_) => StatusCode::BAD_GATEWAY,
            Error::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        let body = Problem {
            code: self.0.code().to_string(),
            message: self.0.public_message(),
        };
        (status, Json(body)).into_response()
    }
}

type ApiResult<T> = Result<T, ApiErr>;

/// Mount the Slack routes onto the channels router.
pub(crate) fn routes(r: Router<Arc<dyn ChannelsCtx>>) -> Router<Arc<dyn ChannelsCtx>> {
    let r = r
        .route("/integrations/slack/me", get(me_list).post(me_add))
        .route(
            "/integrations/slack/me/{team_id}",
            put(me_replace).delete(me_remove),
        )
        .route("/integrations/slack/me/{team_id}/test", post(me_test))
        .route(
            "/integrations/slack/as-me-default",
            get(default_get_global).put(default_put_global),
        )
        .route(
            "/workspaces/{id}/integrations/slack/as-me-default",
            get(default_get_ws).put(default_put_ws),
        )
        .route("/workspaces/{id}/integrations/slack/teams", get(teams))
        .route(
            "/workspaces/{id}/integrations/slack/conversations",
            get(conversations),
        )
        .route(
            "/workspaces/{id}/integrations/slack/messages",
            get(read_messages).post(post_message),
        )
        .route(
            "/workspaces/{id}/integrations/slack/files",
            post(upload::send),
        )
        .route("/workspaces/{id}/integrations/slack/users", get(find_users))
        .route("/workspaces/{id}/integrations/slack/search", get(search))
        .route(
            "/workspaces/{id}/integrations/slack/activity",
            get(activity),
        )
        .route("/workspaces/{id}/integrations/slack/reactions", post(react))
        .route("/workspaces/{id}/integrations/slack/mark", post(mark));
    crate::slack_as_me::routes(r)
}

// ---------------------------------------------------------------------------
// Identity resolution
// ---------------------------------------------------------------------------

/// `as` = `bot` (default) | `user` (alias `me`).
fn as_user(v: Option<&str>) -> Result<bool, Error> {
    match v.map(str::trim).unwrap_or("") {
        "" | "bot" => Ok(false),
        "user" | "me" => Ok(true),
        other => Err(Error::Invalid(format!(
            "`as` must be bot or user (got '{other}')"
        ))),
    }
}

/// An AGENT credential's own token never writes in Slack AS THE PERSON: a
/// post, a reaction or a read-cursor move in their name goes through the
/// approval-gated `otto.slack_*` tool (`tool`), whose card names the team,
/// the channel and the full text and whose approved call replays as the
/// person. Writing as the bot is unchanged.
fn refuse_agent_as_me_write(auth: &AuthContext, as_user: bool, tool: &str) -> Result<(), Error> {
    if as_user && !crate::slack_as_me::is_human(auth) {
        return Err(Error::Forbidden(format!(
            "acting as you in Slack (post, upload, react, mark read) needs a person — an agent's own \
             token cannot; use otto.{tool}, which asks for approval"
        )));
    }
    Ok(())
}

/// The Slack identity a call acts as: the workspace bot, or the caller's own
/// token for the picked team (gated by the host's [`AsMe`] verdict).
async fn identity(
    s: &dyn ChannelsCtx,
    ws_id: &Id,
    user: &AuthUser,
    auth: &AuthContext,
    as_user: bool,
    team: Option<&str>,
) -> Result<(SlackApi, Option<SlackMe>), Error> {
    let base = s.slack_api_base();
    if !as_user {
        let token = otto_core::secrets::get_async(s.secrets(), &format!("chan-bot-{ws_id}-slack"))
            .await?
            .filter(|t| !t.trim().is_empty())
            .ok_or_else(|| {
                Error::Invalid(
                    "this workspace has no Slack bot token — set up the Slack integration \
                     (Settings → Channels), or pass as=user to act as yourself"
                        .into(),
                )
            })?;
        return Ok((SlackApi::with_base(token, base), None));
    }
    store::refuse_impersonation(auth)?;
    let scope = s.slack_as_me(auth).await?;
    let teams = store::list(s.secrets(), &user.0.id).await?;
    // No team named: the person's default for this workspace (its override,
    // else their global default) — when this credential may act there.
    let fallback = match team.map(str::trim).filter(|t| !t.is_empty()) {
        Some(_) => None,
        None => default_team(s, &user.0.id, Some(ws_id), &teams, &scope).await?,
    };
    let me = store::pick(&teams, fallback.as_deref().or(team), &scope)?.clone();
    let token = store::token(s.secrets(), &user.0.id, &me.team_id).await?;
    Ok((SlackApi::with_base(token, base), Some(me)))
}

/// A governed Slack write carries the resolved recipient through approval,
/// hashing and execution. Names are for display only. Resolving a member
/// must never open a DM before the person approves.
pub struct SlackWrite {
    pub arguments: Value,
    pub display: String,
    pub bot_channel_id: Option<String>,
}

/// Bind the reviewed content to a current audience. Called for governed
/// sends only. Policy previews continue to perform no audience reads.
pub async fn bind_audience(
    s: &dyn ChannelsCtx,
    auth: &AuthContext,
    write: &mut SlackWrite,
) -> Result<(), Error> {
    audience::capture(s, auth, write).await
}

pub async fn bind_write(
    s: &dyn ChannelsCtx,
    auth: &AuthContext,
    tool: &str,
    args: &Value,
    resolve_channel: bool,
) -> Result<SlackWrite, Error> {
    use slack_api::Target;
    let ws = args["workspace_id"]
        .as_str()
        .ok_or_else(|| Error::Invalid("Choose an Otto workspace.".into()))?
        .to_string();
    s.roles()
        .check(&auth.effective_user, &ws, WorkspaceRole::Editor)
        .await?;
    for key in ["team", "as"] {
        if !args[key].is_null() && !args[key].is_string() {
            return Err(Error::Invalid(format!("`{key}` must be a string")));
        }
    }
    let personal =
        matches!(tool, "slack_mark_unread" | "slack_upload_file") || as_user(args["as"].as_str())?;
    let channel = args["channel"].as_str().unwrap_or("").trim();
    if channel.is_empty() {
        return Err(Error::Invalid("Choose a Slack destination.".into()));
    }
    let target = slack_api::classify_target(channel);
    let mut bound = SlackWrite {
        arguments: args.clone(),
        display: String::new(),
        bot_channel_id: None,
    };
    let need_name = matches!(target, Target::Handle(_))
        || (resolve_channel && matches!(target, Target::Name(_)));
    let api = if personal || need_name {
        let (api, me) = identity(
            s,
            &ws,
            &AuthUser(auth.effective_user.clone()),
            auth,
            personal,
            args["team"].as_str(),
        )
        .await?;
        if let Some(me) = me {
            bound.arguments["team"] = json!(me.team_id);
            if tool != "slack_mark_unread" {
                bound.arguments["slack_member_id"] = json!(me.user_id);
            }
            bound.display = format!("Slack workspace {} ({}). ", me.team, me.team_id);
        }
        Some(api)
    } else {
        None
    };
    match (target, api) {
        (Target::Handle(h), Some(api)) => {
            let user = api
                .unique_member(h)
                .await
                .map_err(slack_api::SlackError::into_otto)?;
            if !matches!(slack_api::classify_target(&user.id), Target::Member(_)) {
                return Err(Error::Invalid(
                    "Slack returned an invalid member ID.".into(),
                ));
            }
            use std::fmt::Write as _;
            let _ = write!(
                bound.display,
                "Direct message to {} (@{}, {}). ",
                user.name, user.handle, user.id
            );
            bound.arguments["channel"] = json!(user.id);
        }
        (Target::Member(id), _) => {
            use std::fmt::Write as _;
            let _ = write!(bound.display, "Direct message to Slack member {id}. ");
            bound.arguments["channel"] = json!(id);
        }
        (Target::Name(_), Some(api)) if resolve_channel => {
            let id = api
                .resolve_channel(personal, channel)
                .await
                .map_err(slack_api::SlackError::into_otto)?;
            if !matches!(slack_api::classify_target(&id), Target::Conversation(_)) {
                return Err(Error::Invalid(
                    "Slack returned an invalid channel ID.".into(),
                ));
            }
            use std::fmt::Write as _;
            let _ = write!(bound.display, "Slack channel {channel} ({id}). ");
            bound.arguments["channel"] = json!(id);
            bound.bot_channel_id = (!personal).then_some(id);
        }
        (Target::Conversation(id), _) => {
            // The executor trims IDs. Bind the same ID for personal rules,
            // while ordinary bot argument filters retain the caller spelling.
            bound.arguments["channel"] = json!(id);
            bound.bot_channel_id = (!personal).then(|| id.to_string());
        }
        (Target::Name(_), None) if !need_name => {}
        (Target::Name(_) | Target::Handle(_), None) => {
            return Err(Error::Invalid(
                "Could not verify this Slack destination.".into(),
            ));
        }
        (Target::Name(_), Some(_)) => {}
    }
    if tool == "slack_upload_file" {
        upload::bind(s, &ws, &mut bound.arguments).await?;
    }
    Ok(bound)
}

/// The default team (workspace override, else global) if it is still
/// connected and `scope` allows it; `None` keeps `pick`'s own rules.
async fn default_team(
    s: &dyn ChannelsCtx,
    user: &Id,
    ws: Option<&Id>,
    teams: &[SlackMe],
    scope: &store::AsMe,
) -> Result<Option<String>, Error> {
    let d = otto_state::SlackAsMeDefaultsRepo::new(s.integrations().pool())
        .get(user, ws.map(|w| w.as_str()))
        .await?;
    Ok(d.effective()
        .filter(|t| scope.allows(t) && teams.iter().any(|m| m.team_id == *t))
        .map(str::to_string))
}

fn q<'a>(p: &'a HashMap<String, String>, k: &str) -> Option<&'a str> {
    p.get(k)
        .map(String::as_str)
        .filter(|v| !v.trim().is_empty())
}

fn num(p: &HashMap<String, String>, k: &str, default: u64, max: u64) -> u64 {
    q(p, k)
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(default)
        .clamp(1, max)
}

fn when(v: Option<&str>) -> Result<Option<String>, Error> {
    v.map(|v| slack_api::parse_when(v, chrono::Utc::now()).map_err(Error::Invalid))
        .transpose()
}

fn team_json(me: &Option<SlackMe>) -> Value {
    match me {
        Some(m) => {
            json!({"as": "user", "team_id": m.team_id, "team": m.team, "user_id": m.user_id})
        }
        None => json!({"as": "bot"}),
    }
}

/// Merge `{as, team…}` into a serialized answer.
fn with_actor(mut body: Value, me: &Option<SlackMe>) -> Value {
    if let (Some(o), Value::Object(a)) = (body.as_object_mut(), team_json(me)) {
        o.extend(a);
    }
    body
}

fn to_value<T: Serialize>(v: &T) -> Value {
    serde_json::to_value(v).unwrap_or(Value::Null)
}

// ---------------------------------------------------------------------------
// Settings: the caller's own connected teams
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct TokenReq {
    pub token: String,
}

/// `GET /integrations/slack/me` — the caller's connected Slack workspaces.
async fn me_list(
    State(s): State<Arc<dyn ChannelsCtx>>,
    Extension(user): Extension<AuthUser>,
) -> ApiResult<Json<Vec<SlackMeView>>> {
    let teams = store::list(s.secrets(), &user.0.id).await?;
    Ok(Json(teams.into_iter().map(Into::into).collect()))
}

/// `POST /integrations/slack/me` — connect a team from a pasted token
/// (409 when that team is already connected: replace it instead).
async fn me_add(
    State(s): State<Arc<dyn ChannelsCtx>>,
    Extension(user): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<TokenReq>,
) -> ApiResult<(StatusCode, Json<SlackMeView>)> {
    store::refuse_impersonation(&auth)?;
    let base = s.slack_api_base();
    let me = store::connect(s.secrets(), &base, &user.0.id, &req.token, false, None).await?;
    Ok((StatusCode::CREATED, Json(me.into())))
}

/// `PUT /integrations/slack/me/{team_id}` — swap a connected team's token.
async fn me_replace(
    State(s): State<Arc<dyn ChannelsCtx>>,
    Extension(user): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path(team_id): Path<String>,
    Json(req): Json<TokenReq>,
) -> ApiResult<Json<SlackMeView>> {
    store::refuse_impersonation(&auth)?;
    let base = s.slack_api_base();
    let me = store::connect(
        s.secrets(),
        &base,
        &user.0.id,
        &req.token,
        true,
        Some(&team_id),
    )
    .await?;
    Ok(Json(me.into()))
}

/// `DELETE /integrations/slack/me/{team_id}`.
async fn me_remove(
    State(s): State<Arc<dyn ChannelsCtx>>,
    Extension(user): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path(team_id): Path<String>,
) -> ApiResult<StatusCode> {
    store::refuse_impersonation(&auth)?;
    store::remove(s.secrets(), &user.0.id, &team_id).await?;
    // A default that pointed at the removed team would silently fail later.
    otto_state::SlackAsMeDefaultsRepo::new(s.integrations().pool())
        .forget_team(&user.0.id, &team_id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /integrations/slack/me/{team_id}/test` — a live `auth.test` with the
/// stored token: refreshes the team / user / scopes it shows.
async fn me_test(
    State(s): State<Arc<dyn ChannelsCtx>>,
    Extension(user): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path(team_id): Path<String>,
) -> ApiResult<Json<Value>> {
    store::refuse_impersonation(&auth)?;
    let base = s.slack_api_base();
    Ok(Json(
        match store::retest(s.secrets(), &base, &user.0.id, &team_id).await {
            Ok(me) => json!({"ok": true, "team": SlackMeView::from(me)}),
            Err(Error::NotFound(m)) => return Err(Error::NotFound(m).into()),
            Err(e) => {
                if matches!(e, Error::Internal(_)) {
                    tracing::error!(team_id = %team_id, error = %e, "slack me_test internal error");
                }
                json!({"ok": false, "error": e.public_message()})
            }
        },
    ))
}

// ---------------------------------------------------------------------------
// Default team for "act as me": global, and a per-workspace override
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct DefaultTeamReq {
    /// A connected team id; `null` clears this level.
    pub team_id: Option<String>,
}

/// `{global, workspace, effective}` — team ids (`workspace` only on the
/// workspace route). A stored default whose team is no longer connected
/// reads as absent.
async fn default_view(s: &dyn ChannelsCtx, user: &Id, ws: Option<&Id>) -> Result<Value, Error> {
    let teams = store::list(s.secrets(), user).await?;
    let live = |t: Option<String>| t.filter(|t| teams.iter().any(|m| m.team_id == *t));
    let d = otto_state::SlackAsMeDefaultsRepo::new(s.integrations().pool())
        .get(user, ws.map(|w| w.as_str()))
        .await?;
    let (global, workspace) = (live(d.global), live(d.workspace));
    let effective =
        workspace
            .clone()
            .or_else(|| global.clone())
            .or_else(|| match teams.as_slice() {
                [one] => Some(one.team_id.clone()),
                _ => None,
            });
    let mut out = json!({"global": global, "effective": effective});
    if ws.is_some() {
        out["workspace"] = json!(workspace);
    }
    Ok(out)
}

async fn set_default(
    s: &dyn ChannelsCtx,
    user: &Id,
    auth: &AuthContext,
    ws: Option<&Id>,
    req: DefaultTeamReq,
) -> Result<(), Error> {
    store::refuse_impersonation(auth)?;
    let team = req
        .team_id
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty());
    if let Some(t) = team {
        let teams = store::list(s.secrets(), user).await?;
        if !teams.iter().any(|m| m.team_id == t) {
            return Err(Error::Invalid(format!(
                "Slack workspace {t} is not connected — add its user token first (Settings → Channels → Act as me in Slack)"
            )));
        }
    }
    otto_state::SlackAsMeDefaultsRepo::new(s.integrations().pool())
        .set(user, ws.map(|w| w.as_str()), team)
        .await
}

/// `GET /integrations/slack/as-me-default` — the caller's global default.
async fn default_get_global(
    State(s): State<Arc<dyn ChannelsCtx>>,
    Extension(user): Extension<AuthUser>,
) -> ApiResult<Json<Value>> {
    Ok(Json(default_view(&s, &user.0.id, None).await?))
}

/// `PUT /integrations/slack/as-me-default` `{team_id|null}`.
async fn default_put_global(
    State(s): State<Arc<dyn ChannelsCtx>>,
    Extension(user): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<DefaultTeamReq>,
) -> ApiResult<Json<Value>> {
    set_default(&s, &user.0.id, &auth, None, req).await?;
    Ok(Json(default_view(&s, &user.0.id, None).await?))
}

/// `GET /workspaces/{id}/integrations/slack/as-me-default`.
async fn default_get_ws(
    State(s): State<Arc<dyn ChannelsCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
) -> ApiResult<Json<Value>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Viewer)
        .await?;
    Ok(Json(default_view(&s, &user.0.id, Some(&ws_id)).await?))
}

/// `PUT /workspaces/{id}/integrations/slack/as-me-default` `{team_id|null}` —
/// your own override for this workspace (other members are unaffected).
async fn default_put_ws(
    State(s): State<Arc<dyn ChannelsCtx>>,
    Extension(user): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path(ws_id): Path<Id>,
    Json(req): Json<DefaultTeamReq>,
) -> ApiResult<Json<Value>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Viewer)
        .await?;
    set_default(&s, &user.0.id, &auth, Some(&ws_id), req).await?;
    Ok(Json(default_view(&s, &user.0.id, Some(&ws_id)).await?))
}

// ---------------------------------------------------------------------------
// Tool routes
// ---------------------------------------------------------------------------

/// `GET /workspaces/{id}/integrations/slack/teams` — the Slack workspaces
/// the caller may act in as themselves (`otto.slack_my_workspaces`), plus
/// whether this workspace has a bot.
async fn teams(
    State(s): State<Arc<dyn ChannelsCtx>>,
    Extension(user): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path(ws_id): Path<Id>,
) -> ApiResult<Json<Value>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Viewer)
        .await?;
    let scope = s.slack_as_me(&auth).await?;
    let all = store::list(s.secrets(), &user.0.id).await?;
    // The team an as-me call without `team` uses here (when this credential may).
    let default_team = default_team(&s, &user.0.id, Some(&ws_id), &all, &scope).await?;
    let teams: Vec<SlackMeView> = all
        .into_iter()
        .filter(|m| scope.allows(&m.team_id))
        .map(Into::into)
        .collect();
    let bot = otto_core::secrets::get_async(s.secrets(), &format!("chan-bot-{ws_id}-slack"))
        .await
        .ok()
        .flatten()
        .is_some_and(|t| !t.trim().is_empty());
    Ok(Json(json!({
        "teams": teams,
        "bot": bot,
        "as_me_restricted": matches!(scope, AsMe::Teams(_)),
        "default_team": default_team,
    })))
}

/// `GET …/slack/conversations?as=&team=&types=&q=&limit=`.
async fn conversations(
    State(s): State<Arc<dyn ChannelsCtx>>,
    Extension(user): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path(ws_id): Path<Id>,
    Query(p): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Viewer)
        .await?;
    let as_user = as_user(q(&p, "as"))?;
    let (api, me) = identity(&s, &ws_id, &user, &auth, as_user, q(&p, "team")).await?;
    let limit = num(&p, "limit", 200, 1000) as usize;
    let list = api
        .conversations(as_user, q(&p, "types"), q(&p, "q"), limit)
        .await?;
    Ok(Json(with_actor(to_value(&list), &me)))
}

/// `GET …/slack/messages?as=&team=&channel=&thread_ts=&oldest=&latest=&limit=&cursor=`.
async fn read_messages(
    State(s): State<Arc<dyn ChannelsCtx>>,
    Extension(user): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path(ws_id): Path<Id>,
    Query(p): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Viewer)
        .await?;
    let as_user = as_user(q(&p, "as"))?;
    let channel = q(&p, "channel").ok_or_else(|| Error::Invalid("`channel` is required".into()))?;
    let thread_ts = q(&p, "thread_ts").map(str::to_string);
    if thread_ts
        .as_deref()
        .is_some_and(|t| !slack_api::valid_ts(t))
    {
        return Err(Error::Invalid("`thread_ts` is not a Slack timestamp".into()).into());
    }
    let (api, me) = identity(&s, &ws_id, &user, &auth, as_user, q(&p, "team")).await?;
    let req = HistoryReq {
        channel: api.resolve_channel(as_user, channel).await?,
        thread_ts,
        oldest: when(q(&p, "oldest"))?,
        latest: when(q(&p, "latest"))?,
        cursor: q(&p, "cursor").map(str::to_string),
        limit: num(&p, "limit", 50, 200),
    };
    let page = api.messages(&req).await?;
    Ok(Json(with_actor(to_value(&page), &me)))
}

/// `GET …/slack/users?as=&team=&q=` — find members by name / handle / id.
async fn find_users(
    State(s): State<Arc<dyn ChannelsCtx>>,
    Extension(user): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path(ws_id): Path<Id>,
    Query(p): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Viewer)
        .await?;
    let (api, me) = identity(
        &s,
        &ws_id,
        &user,
        &auth,
        as_user(q(&p, "as"))?,
        q(&p, "team"),
    )
    .await?;
    let needle = q(&p, "q")
        .map(|v| v.trim().trim_start_matches('@').to_lowercase())
        .unwrap_or_default();
    let ascii_needle = needle.is_ascii();
    let users = api.users().await;
    let hits: Vec<_> = users
        .iter()
        .filter(|u| {
            needle.is_empty()
                || if ascii_needle {
                    u.id.eq_ignore_ascii_case(&needle)
                        || crate::slack_api::contains_ascii_ci(&u.name, &needle)
                        || crate::slack_api::contains_ascii_ci(&u.handle, &needle)
                } else {
                    u.id.to_lowercase() == needle
                        || u.name.to_lowercase().contains(&needle)
                        || u.handle.to_lowercase().contains(&needle)
                }
        })
        .take(50)
        .cloned()
        .collect();
    Ok(Json(with_actor(json!({ "users": hits }), &me)))
}

/// `GET …/slack/search?team=&query=&count=&page=&sort=` — as the caller.
async fn search(
    State(s): State<Arc<dyn ChannelsCtx>>,
    Extension(user): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path(ws_id): Path<Id>,
    Query(p): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Viewer)
        .await?;
    let query = q(&p, "query").ok_or_else(|| Error::Invalid("`query` is required".into()))?;
    let sort = match q(&p, "sort").unwrap_or("timestamp") {
        s @ ("timestamp" | "score") => s,
        other => {
            return Err(
                Error::Invalid(format!("`sort` is timestamp or score (got '{other}')")).into(),
            )
        }
    };
    let (api, me) = identity(&s, &ws_id, &user, &auth, true, q(&p, "team")).await?;
    let res = api
        .search(
            query,
            num(&p, "count", 20, 100),
            num(&p, "page", 1, 100),
            sort,
        )
        .await?;
    Ok(Json(with_actor(to_value(&res), &me)))
}

/// `GET …/slack/activity?team=&since=&limit=` — the caller's day digest:
/// messages that mention them, and their DM / group-DM traffic, since
/// `since` (default 24h).
async fn activity(
    State(s): State<Arc<dyn ChannelsCtx>>,
    Extension(user): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path(ws_id): Path<Id>,
    Query(p): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Viewer)
        .await?;
    let since = when(Some(q(&p, "since").unwrap_or("24h")))?.unwrap_or_default();
    let limit = num(&p, "limit", 100, 300) as usize;
    let (api, me) = identity(&s, &ws_id, &user, &auth, true, q(&p, "team")).await?;
    let me_id = me.as_ref().map(|m| m.user_id.clone()).unwrap_or_default();
    let after = slack_api::search_after(&since);
    // Both searches are paged and independent — run them concurrently.
    let query = format!("<@{me_id}> {after}");
    let mentions_fut = async {
        let mut mentions = Vec::new();
        let mut all_mentions = false;
        for page in 1..=3 {
            let res = api.search(&query, 100, page, "timestamp").await?;
            mentions.extend(res.matches);
            if page >= res.pages {
                all_mentions = true;
                break;
            }
            if mentions.len() >= limit {
                break;
            }
        }
        Ok::<_, slack_api::SlackError>((mentions, all_mentions))
    };
    // Every message the caller can see since `since`, kept to DMs / group
    // DMs: Slack search has no "DMs only" modifier, so filter by kind (up to
    // three pages, newest first).
    let direct_fut = async {
        let mut direct = Vec::new();
        let mut scanned_all = false;
        for page in 1..=3 {
            let res = api.search(&after, 100, page, "timestamp").await?;
            direct.extend(
                res.matches
                    .into_iter()
                    .filter(|h| matches!(h.kind, "im" | "mpim")),
            );
            if page >= res.pages {
                scanned_all = true;
                break;
            }
        }
        Ok::<_, slack_api::SlackError>((direct, scanned_all))
    };
    let ((mentions, all_mentions), (direct, scanned_all)) =
        tokio::try_join!(mentions_fut, direct_fut)?;
    let digest = build_digest(&since, &me_id, mentions, direct, limit);
    Ok(Json(with_actor(
        json!({
            "since": since,
            "since_time": slack_api::ts_time(&since),
            "mentions": digest.0,
            "direct": digest.1,
            "complete": scanned_all && all_mentions,
            "note": "Search-backed: Slack's index can lag a few minutes, and only \
                     conversations you are in are searched. Read a conversation in full \
                     with slack_read_messages.",
        }),
        &me,
    )))
}

/// Keep hits at/after `since`, flag the caller's own, newest first, capped.
fn build_digest(
    since: &str,
    me_id: &str,
    mentions: Vec<Hit>,
    direct: Vec<Hit>,
    limit: usize,
) -> (Vec<Hit>, Vec<Hit>) {
    let floor = slack_api::split_ts(since).unwrap_or_default();
    let keep = |hits: Vec<Hit>| -> Vec<Hit> {
        let mut out: Vec<Hit> = hits
            .into_iter()
            .filter(|h| slack_api::split_ts(&h.ts).is_some_and(|ts| ts >= floor))
            .map(|mut h| {
                h.from_me = h.user.as_deref() == Some(me_id);
                h
            })
            .collect();
        // Group channel/timestamp pairs before deduplication, including
        // ties across channels and timestamps with different digit counts.
        out.sort_by(|a, b| {
            slack_api::split_ts(&b.ts)
                .cmp(&slack_api::split_ts(&a.ts))
                .then_with(|| a.ts.cmp(&b.ts))
                .then_with(|| a.channel_id.cmp(&b.channel_id))
        });
        out.dedup_by(|a, b| a.ts == b.ts && a.channel_id == b.channel_id);
        out.truncate(limit);
        out
    };
    (keep(mentions), keep(direct))
}

// Recheck the credential we will actually use. Replacing a user token
// for the same team must never transfer an approval to another member.
async fn check_sender(
    api: &SlackApi,
    me: Option<&SlackMe>,
    expected: Option<&str>,
) -> Result<(), Error> {
    if let Some(id) = expected {
        let actual = api
            .auth_test()
            .await
            .map_err(slack_api::SlackError::into_otto)?;
        if actual.bot_id.is_some()
            || actual.user_id != id
            || !me.is_some_and(|m| m.user_id == id && m.team_id == actual.team_id)
        {
            return Err(Error::Forbidden(
                "Slack account changed. Check the connected account and retry.".into(),
            ));
        }
    }
    Ok(())
}

#[derive(Deserialize)]
pub struct PostReq {
    slack_audience: Option<audience::Audience>,
    pub slack_member_id: Option<String>,
    #[serde(rename = "as", default)]
    pub as_: Option<String>,
    #[serde(default)]
    pub team: Option<String>,
    pub channel: String,
    pub text: String,
    #[serde(default)]
    pub thread_ts: Option<String>,
}

/// `POST …/slack/messages` — post (or reply in a thread) as the bot or as
/// the caller.
async fn post_message(
    State(s): State<Arc<dyn ChannelsCtx>>,
    Extension(user): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path(ws_id): Path<Id>,
    Json(req): Json<PostReq>,
) -> ApiResult<Json<Value>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Editor)
        .await?;
    if req.text.trim().is_empty() {
        return Err(Error::Invalid("`text` is empty".into()).into());
    }
    if req.text.chars().count() > slack_api::MAX_POST_CHARS {
        return Err(Error::Invalid(format!(
            "`text` is over {} characters",
            slack_api::MAX_POST_CHARS
        ))
        .into());
    }
    let thread = req.thread_ts.as_deref().filter(|t| !t.trim().is_empty());
    if thread.is_some_and(|t| !slack_api::valid_ts(t)) {
        return Err(Error::Invalid("`thread_ts` is not a Slack timestamp".into()).into());
    }
    let as_user = as_user(req.as_.as_deref())?;
    refuse_agent_as_me_write(&auth, as_user, "slack_post_message")?;
    let (api, me) = identity(&s, &ws_id, &user, &auth, as_user, req.team.as_deref()).await?;
    check_sender(&api, me.as_ref(), req.slack_member_id.as_deref()).await?;
    let channel = api.resolve_channel(as_user, &req.channel).await?;
    if let Some(expected) = req.slack_audience {
        expected.recheck(&api, &channel).await?;
    }
    let posted = api.post_message(&channel, &req.text, thread).await?;
    Ok(Json(with_actor(to_value(&posted), &me)))
}

#[derive(Deserialize)]
pub struct ReactReq {
    pub slack_member_id: Option<String>,
    #[serde(rename = "as", default)]
    pub as_: Option<String>,
    #[serde(default)]
    pub team: Option<String>,
    pub channel: String,
    pub ts: String,
    pub name: String,
}

/// `POST …/slack/reactions` — add an emoji reaction.
async fn react(
    State(s): State<Arc<dyn ChannelsCtx>>,
    Extension(user): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path(ws_id): Path<Id>,
    Json(req): Json<ReactReq>,
) -> ApiResult<Json<Value>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Editor)
        .await?;
    if !slack_api::valid_ts(&req.ts) {
        return Err(Error::Invalid("`ts` is not a Slack timestamp".into()).into());
    }
    if req.name.trim().trim_matches(':').is_empty() {
        return Err(Error::Invalid("`name` (the emoji) is empty".into()).into());
    }
    let as_user = as_user(req.as_.as_deref())?;
    refuse_agent_as_me_write(&auth, as_user, "slack_react")?;
    let (api, me) = identity(&s, &ws_id, &user, &auth, as_user, req.team.as_deref()).await?;
    check_sender(&api, me.as_ref(), req.slack_member_id.as_deref()).await?;
    let channel = api.resolve_channel(as_user, &req.channel).await?;
    api.react(&channel, &req.ts, &req.name).await?;
    Ok(Json(with_actor(
        json!({"ok": true, "channel": channel, "ts": req.ts}),
        &me,
    )))
}

#[derive(Deserialize)]
pub struct MarkReq {
    #[serde(default)]
    pub team: Option<String>,
    pub channel: String,
    pub ts: String,
    /// `true` (default): leave `ts` and everything after it unread; `false`:
    /// mark read up to and including `ts`.
    #[serde(default)]
    pub unread: Option<bool>,
}

/// `POST …/slack/mark` — move the caller's read cursor (as-user only).
async fn mark(
    State(s): State<Arc<dyn ChannelsCtx>>,
    Extension(user): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path(ws_id): Path<Id>,
    Json(req): Json<MarkReq>,
) -> ApiResult<Json<Value>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Editor)
        .await?;
    let unread = req.unread.unwrap_or(true);
    let cursor = if unread {
        slack_api::ts_just_before(&req.ts)
    } else {
        slack_api::valid_ts(&req.ts).then(|| req.ts.trim().to_string())
    }
    .ok_or_else(|| Error::Invalid("`ts` is not a Slack timestamp".into()))?;
    refuse_agent_as_me_write(&auth, true, "slack_mark_unread")?;
    let (api, me) = identity(&s, &ws_id, &user, &auth, true, req.team.as_deref()).await?;
    let channel = api.resolve_channel(true, &req.channel).await?;
    api.mark(&channel, &cursor).await?;
    Ok(Json(with_actor(
        json!({"ok": true, "channel": channel, "ts": req.ts, "cursor": cursor, "unread": unread}),
        &me,
    )))
}

#[cfg(test)]
#[path = "slack_tools_tests.rs"]
mod tests;
