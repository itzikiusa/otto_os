//! `/runtime-sessions/*` REST router (contract: `docs/contracts/api.md`).
//! Enforces workspace `viewer`+ / session owner-or-admin RBAC and requires a
//! human credential for writes (except `/peers`, where a session's own agent
//! token may open/message/read same-owner, same-workspace linked threads at no
//! wider access mode).

use std::sync::Arc;

use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use otto_core::agent_runtime::{
    validate_thread_meta, AskChildReq, AskChildResp, CouncilResp, CreateCouncilReq,
    CreateRuntimeSessionBody, FamilyStopReq, FamilyStopResp, OpenPeerReq, PeerInfo, PeerMessageReq,
    PeerReply, QueuedDeliverReq, RuntimePromptReq, RuntimePromptResp, RuntimeReplay,
    RuntimeRequestRespondReq, RuntimeSession, SubagentTarget, SynthesizeCouncilReq, TurnItem,
    UnqueuePromptResp, UpdateRuntimeSessionReq,
};
use otto_core::api::Problem;
use otto_core::auth::{AuthContext, AuthUser};
use otto_core::domain::{User, WorkspaceRole};
use otto_core::{Error, Id};
use serde::Deserialize;

use crate::RuntimeCtx;

mod browse;
pub(crate) mod drafts;
mod provider_governance;
mod tasks;

pub(crate) struct ApiErr(pub Error);

impl From<Error> for ApiErr {
    fn from(e: Error) -> Self {
        ApiErr(e)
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
        if status == StatusCode::INTERNAL_SERVER_ERROR {
            tracing::error!(error = %self.0, "runtime-sessions internal error");
        }
        let problem = Problem {
            code: self.0.code().to_string(),
            message: self.0.public_message(),
        };
        (status, Json(problem)).into_response()
    }
}

pub(super) type ApiResult<T> = std::result::Result<T, ApiErr>;

/// REST routes; the server nests this under `/api/v1` and supplies the state.
pub fn api_router(ctx: Arc<dyn RuntimeCtx>) -> Router {
    Router::new()
        // The caller's threads across every workspace (a thread started on
        // another device lands in whatever workspace that device had open).
        .route("/runtime-sessions", get(browse::index))
        .route("/workspaces/{id}/runtime-sessions", get(list).post(create))
        // One prompt to 2–10 agents; inline images ride in the body.
        .route(
            "/workspaces/{id}/runtime-sessions/council",
            post(create_council).layer(DefaultBodyLimit::max(32 * 1024 * 1024)),
        )
        .route(
            "/runtime-sessions/{id}/council/synthesize",
            post(synthesize_council),
        )
        .route(
            "/runtime-sessions/{id}",
            get(get_one).patch(rename).delete(delete_one),
        )
        .route(
            "/runtime-sessions/{id}/draft",
            get(drafts::get)
                .put(drafts::put)
                .layer(DefaultBodyLimit::max(24 * 1024 * 1024)),
        )
        // Inline base64 images ride in the body (axum's default cap is 2 MB).
        .route(
            "/runtime-sessions/{id}/prompt",
            post(prompt).layer(DefaultBodyLimit::max(32 * 1024 * 1024)),
        )
        .route("/runtime-sessions/{id}/interrupt", post(interrupt))
        .route("/runtime-sessions/{id}/mcp/reload", post(reload_mcp))
        .route("/runtime-sessions/{id}/requests/{request_id}", post(answer))
        .route("/runtime-sessions/{id}/close", post(close))
        .route("/runtime-sessions/{id}/reopen", post(reopen))
        .route("/runtime-sessions/{id}/resume-at", post(resume_at))
        .route(
            "/runtime-sessions/{id}/queue/{queued_id}",
            post(deliver_queued).delete(unqueue),
        )
        .route(
            "/runtime-sessions/{id}/queue/dependencies",
            get(queue_dependencies),
        )
        .route(
            "/runtime-sessions/{id}/queue/{queued_id}/dependencies",
            post(set_queue_dependencies),
        )
        .route(
            "/runtime-sessions/{id}/submissions/{submission_id}",
            get(submission_status),
        )
        .route("/runtime-sessions/{id}/events", get(events))
        .route("/runtime-sessions/{id}/items/{item_id}", get(get_item))
        .route(
            "/runtime-sessions/{id}/attachments/{attachment_id}",
            get(attachment),
        )
        .route(
            "/runtime-sessions/{id}/items/{item_id}/images/{n}",
            get(tool_image),
        )
        // Work the agent runs off its protocol stream (Agents & tasks).
        .route(
            "/runtime-sessions/{id}/tasks/{task_id}/output",
            get(task_output),
        )
        // A person stops background work (the turn's Stop does not).
        .route("/runtime-sessions/{id}/tasks/stop", post(tasks::stop_all))
        .route(
            "/runtime-sessions/{id}/tasks/{task_id}/stop",
            post(tasks::stop_one),
        )
        .route("/runtime-sessions/{id}/swarm", get(swarm))
        .route("/runtime-sessions/{id}/peers", get(peers).post(open_peer))
        .route("/runtime-sessions/{id}/stop-family", post(stop_family))
        .route(
            "/runtime-sessions/{id}/subagent-targets",
            get(subagent_targets),
        )
        .route(
            "/runtime-sessions/{id}/peers/{peer}/message",
            post(message_peer),
        )
        .route(
            "/runtime-sessions/{id}/peers/{peer}/answer",
            post(answer_peer),
        )
        .route("/runtime-sessions/{id}/peers/{peer}/reply", get(peer_reply))
        .route(
            "/runtime-sessions/{id}/peers/{peer}/close",
            post(close_peer),
        )
        // "Ask another agent" from a thread's composer; images ride in the body.
        .route(
            "/runtime-sessions/{id}/children",
            post(ask_children).layer(DefaultBodyLimit::max(32 * 1024 * 1024)),
        )
        .merge(provider_governance::routes())
        .with_state(ctx)
}

#[derive(Deserialize)]
struct AskChildHttpReq {
    #[serde(flatten)]
    req: AskChildReq,
    #[serde(default)]
    account_ids: Vec<Option<String>>,
    #[serde(default)]
    required_tools: Option<crate::runtime::SubagentToolRequirements>,
}

/// POST /runtime-sessions/{id}/children — a PERSON sends one message to 1–4
/// new threads linked to `{id}` (editor+, the thread's owner or an admin).
async fn ask_children(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Id>,
    Json(body): Json<AskChildHttpReq>,
) -> ApiResult<(StatusCode, Json<AskChildResp>)> {
    require_human(&ctx, &auth)?;
    let s = authorized(&ctx, &user, &id).await?;
    ctx.roles()
        .check(&user, &s.workspace_id, WorkspaceRole::Editor)
        .await?;
    ctx.agent_runtime().person_prompted(&id).await;
    let children = ctx
        .agent_runtime()
        .ask_children_with_options(
            &id,
            body.req,
            &body.account_ids,
            body.required_tools.as_ref(),
        )
        .await?;
    Ok((StatusCode::CREATED, Json(AskChildResp { children })))
}

/// A linked-thread call AS thread `id`: its owner (a person) or that
/// thread's own agent — never another session's credential, an external MCP
/// or a share token.
async fn as_thread(
    ctx: &dyn RuntimeCtx,
    user: &User,
    auth: &AuthContext,
    id: &Id,
) -> ApiResult<RuntimeSession> {
    let own_agent = auth.managed_session_id.as_ref() == Some(id) && !auth.is_scoped();
    if !own_agent {
        require_human(ctx, auth)?;
    }
    let s = authorized(ctx, user, id).await?;
    ctx.roles()
        .check(user, &s.workspace_id, WorkspaceRole::Editor)
        .await?;
    Ok(s)
}

/// GET /runtime-sessions/{id}/peers — the linked group.
async fn peers(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Id>,
) -> ApiResult<Json<Vec<PeerInfo>>> {
    as_thread(&ctx, &user, &auth, &id).await?;
    Ok(Json(ctx.agent_runtime().peers(&id).await?))
}

/// POST /runtime-sessions/{id}/stop-family — one Stop for it and its subagents.
async fn stop_family(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Id>,
    body: Option<Json<FamilyStopReq>>,
) -> ApiResult<Json<FamilyStopResp>> {
    require_human(&ctx, &auth)?;
    authorized_edit(&ctx, &user, &id).await?;
    let background = body.is_some_and(|b| b.background);
    Ok(Json(
        ctx.agent_runtime().stop_family(&id, background).await?,
    ))
}

/// GET /runtime-sessions/{id}/subagent-targets — who it may delegate to.
async fn subagent_targets(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Id>,
) -> ApiResult<Json<Vec<SubagentTarget>>> {
    as_thread(&ctx, &user, &auth, &id).await?;
    Ok(Json(ctx.agent_runtime().subagent_targets(&id).await?))
}

/// POST /runtime-sessions/{id}/peers — open a linked thread.
async fn open_peer(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Id>,
    Json(req): Json<OpenPeerReq>,
) -> ApiResult<(StatusCode, Json<OpenPeerResp>)> {
    as_thread(&ctx, &user, &auth, &id).await?;
    let by_person = ctx.is_human(&auth);
    let session = ctx
        .agent_runtime()
        .open_peer_by(&id, req, by_person)
        .await?;
    if by_person {
        ctx.agent_runtime().person_prompted(&id).await;
    }
    Ok((
        StatusCode::CREATED,
        Json(OpenPeerResp {
            session,
            next: OPEN_PEER_NEXT,
        }),
    ))
}

/// What the opening agent does next (after T3 Code's `delegate_task` `next`).
const OPEN_PEER_NEXT: &str =
    "Completion wakes this thread: its reply arrives here when it finishes. Do not poll it \
     (otto_thread_read, sleep); do your own work, then end your turn.";

/// The opened thread, plus [`OPEN_PEER_NEXT`].
#[derive(serde::Serialize)]
struct OpenPeerResp {
    #[serde(flatten)]
    session: RuntimeSession,
    next: &'static str,
}

/// POST /runtime-sessions/{id}/peers/{peer}/message — the peer's next turn.
async fn message_peer(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path((id, peer)): Path<(Id, Id)>,
    Json(req): Json<PeerMessageReq>,
) -> ApiResult<(StatusCode, Json<RuntimePromptResp>)> {
    as_thread(&ctx, &user, &auth, &id).await?;
    let r = ctx
        .agent_runtime()
        .message_peer_by(&id, &peer, &req.text, ctx.is_human(&auth))
        .await?;
    Ok((StatusCode::ACCEPTED, Json(r)))
}

/// `POST …/peers/{peer}/answer`: the question its subagent asks.
#[derive(Deserialize)]
struct PeerAnswerReq {
    request_id: String,
    answers: Vec<otto_core::agent_runtime::QuestionAnswer>,
}

/// POST /runtime-sessions/{id}/peers/{peer}/answer — `{id}` (its person or
/// its own agent) answers a question its subagent `{peer}` asks.
async fn answer_peer(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path((id, peer)): Path<(Id, Id)>,
    Json(req): Json<PeerAnswerReq>,
) -> ApiResult<StatusCode> {
    as_thread(&ctx, &user, &auth, &id).await?;
    ctx.agent_runtime()
        .answer_child(&id, &peer, &req.request_id, req.answers)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `POST …/peers/{peer}/close` body: `remove` also deletes a subagent
/// this thread's agent opened, once it has answered.
#[derive(Deserialize)]
struct ClosePeerReq {
    #[serde(default)]
    remove: bool,
}

/// POST /runtime-sessions/{id}/peers/{peer}/close — close a linked thread.
async fn close_peer(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path((id, peer)): Path<(Id, Id)>,
    body: Option<Json<ClosePeerReq>>,
) -> ApiResult<Json<RuntimeSession>> {
    as_thread(&ctx, &user, &auth, &id).await?;
    let remove = body.is_some_and(|Json(b)| b.remove);
    Ok(Json(
        ctx.agent_runtime().close_peer(&id, &peer, remove).await?,
    ))
}

#[derive(Deserialize)]
struct ReplyQuery {
    /// Seconds to wait for a running turn to settle, 0..=25 (default 20).
    #[serde(default)]
    wait_secs: Option<u64>,
}

/// GET /runtime-sessions/{id}/peers/{peer}/reply?wait_secs= — its last reply.
async fn peer_reply(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path((id, peer)): Path<(Id, Id)>,
    Query(q): Query<ReplyQuery>,
) -> ApiResult<Json<PeerReply>> {
    as_thread(&ctx, &user, &auth, &id).await?;
    let wait = std::time::Duration::from_secs(q.wait_secs.unwrap_or(20).min(25));
    Ok(Json(
        ctx.agent_runtime().peer_reply(&id, &peer, wait).await?,
    ))
}

pub(super) fn require_human(ctx: &dyn RuntimeCtx, auth: &AuthContext) -> ApiResult<()> {
    if ctx.is_human(auth) {
        Ok(())
    } else {
        Err(ApiErr(Error::Forbidden(
            "a person signed in to Otto must do this — an agent session's, MCP or share \
             credential cannot"
                .into(),
        )))
    }
}

async fn is_ws_admin(ctx: &dyn RuntimeCtx, user: &User, ws: &Id) -> bool {
    user.is_root
        || ctx
            .roles()
            .check(user, ws, WorkspaceRole::Admin)
            .await
            .is_ok()
}

/// The session, if `user` may see it: workspace viewer+, then owner / admin / root.
pub(super) async fn authorized(
    ctx: &dyn RuntimeCtx,
    user: &User,
    id: &Id,
) -> ApiResult<RuntimeSession> {
    let s = ctx.agent_runtime().get(id).await?;
    ctx.roles()
        .check(user, &s.workspace_id, WorkspaceRole::Viewer)
        .await?;
    if s.created_by == user.id || is_ws_admin(ctx, user, &s.workspace_id).await {
        Ok(s)
    } else {
        Err(ApiErr(Error::Forbidden(
            "not the session owner or a workspace admin".into(),
        )))
    }
}

/// The session, if `user` may mutate it: workspace editor+, then owner / admin / root.
/// Prevents a creator demoted to `Viewer` in a workspace from reopening,
/// prompting, approving tool calls, renaming, closing, or deleting threads.
pub(super) async fn authorized_edit(
    ctx: &dyn RuntimeCtx,
    user: &User,
    id: &Id,
) -> ApiResult<RuntimeSession> {
    let s = ctx.agent_runtime().get(id).await?;
    ctx.roles()
        .check(user, &s.workspace_id, WorkspaceRole::Editor)
        .await?;
    if s.created_by == user.id || is_ws_admin(ctx, user, &s.workspace_id).await {
        Ok(s)
    } else {
        Err(ApiErr(Error::Forbidden(
            "not the session owner or a workspace admin".into(),
        )))
    }
}

#[derive(Deserialize)]
struct ListQuery {
    /// Only threads whose `meta.source` is this (an embedded page's lookup).
    #[serde(default)]
    source: Option<String>,
    /// Only threads whose `meta.origin.id` is this.
    #[serde(default)]
    origin_id: Option<String>,
}

/// GET /workspaces/{id}/runtime-sessions[?source=&origin_id=] — the caller's
/// own (all, for an admin); the filters narrow that same set, closed
/// threads included.
async fn list(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(ws): Path<Id>,
    Query(q): Query<ListQuery>,
) -> ApiResult<Json<Vec<RuntimeSession>>> {
    ctx.roles().check(&user, &ws, WorkspaceRole::Viewer).await?;
    let owner = (!is_ws_admin(&ctx, &user, &ws).await).then_some(&user.id);
    let source = q.source.as_deref().filter(|s| !s.is_empty());
    let origin_id = q.origin_id.as_deref().filter(|s| !s.is_empty());
    Ok(Json(
        ctx.agent_runtime()
            .list_filtered(&ws, owner, source, origin_id)
            .await?,
    ))
}

/// GET /runtime-sessions — the caller's own sessions in every workspace they
/// can view (root: everyone's), newest activity first, max 500.
async fn list_all(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
) -> ApiResult<Json<Vec<RuntimeSession>>> {
    let owner = (!user.is_root).then_some(&user.id);
    if user.is_root {
        return Ok(Json(ctx.agent_runtime().list_all(owner).await?));
    }
    if let Some(allowed) = ctx.agent_runtime().viewable_workspace_ids(&user.id).await {
        if allowed.is_empty() {
            return Ok(Json(Vec::new()));
        }
        let ids: Vec<Id> = allowed.into_iter().collect();
        return Ok(Json(
            ctx.agent_runtime()
                .list_all_in_workspaces(owner, &ids)
                .await?,
        ));
    }
    let rows = ctx.agent_runtime().list_all(owner).await?;
    let mut viewable = std::collections::HashMap::<Id, bool>::new();
    let mut out = Vec::with_capacity(rows.len());
    for s in rows {
        let ok = match viewable.get(&s.workspace_id) {
            Some(&ok) => ok,
            None => {
                let ok = ctx
                    .roles()
                    .check(&user, &s.workspace_id, WorkspaceRole::Viewer)
                    .await
                    .is_ok();
                viewable.insert(s.workspace_id.clone(), ok);
                ok
            }
        };
        if ok {
            out.push(s);
        }
    }
    Ok(Json(out))
}

/// POST /workspaces/{id}/runtime-sessions — create + spawn (editor+).
async fn create(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path(ws): Path<Id>,
    Json(body): Json<CreateRuntimeSessionBody>,
) -> ApiResult<(StatusCode, Json<RuntimeSession>)> {
    require_human(&ctx, &auth)?;
    ctx.roles().check(&user, &ws, WorkspaceRole::Editor).await?;
    let rt = ctx.agent_runtime();
    let effort = body.effort.clone();
    let effort = effort.as_deref().map(str::trim).filter(|e| !e.is_empty());
    let req = body.into_req_with_resolver(|slug| rt.resolve_runtime_provider(slug))?;
    // Checked before the thread exists: a bad effort creates nothing.
    if let (Some(e), Some(p)) = (effort, req.provider) {
        let caps = otto_core::agent_runtime::RuntimeCapabilities::for_provider(p);
        crate::runtime::check_effort(&caps, p.as_str(), e)?;
        if p == otto_core::agent_runtime::RuntimeProvider::Codex {
            rt.check_codex_selection(&user.id, req.meta.as_ref(), req.model.as_deref(), e, false)
                .await?;
        }
    }
    let mut s = rt.create(&user.id, &ws, req).await?;
    if effort.is_some() {
        s = rt.set_effort(&s.id, effort).await?;
    }
    Ok((StatusCode::CREATED, Json(s)))
}

/// POST /workspaces/{id}/runtime-sessions/council — 2–10 seats, created all
/// or none, each sent the prompt (editor+, a person).
async fn create_council(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path(ws): Path<Id>,
    Json(req): Json<CreateCouncilReq>,
) -> ApiResult<(StatusCode, Json<CouncilResp>)> {
    require_human(&ctx, &auth)?;
    ctx.roles().check(&user, &ws, WorkspaceRole::Editor).await?;
    let seats = ctx
        .agent_runtime()
        .create_council(&user.id, &ws, req)
        .await?;
    Ok((StatusCode::CREATED, Json(CouncilResp { seats })))
}

/// POST /runtime-sessions/{id}/council/synthesize — open the council's judge
/// (`{id}` = any of its threads); 409 while a seat still works.
async fn synthesize_council(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Id>,
    Json(req): Json<SynthesizeCouncilReq>,
) -> ApiResult<(StatusCode, Json<RuntimeSession>)> {
    require_human(&ctx, &auth)?;
    let s = authorized(&ctx, &user, &id).await?;
    ctx.roles()
        .check(&user, &s.workspace_id, WorkspaceRole::Editor)
        .await?;
    let judge = ctx.agent_runtime().synthesize_council(&id, req).await?;
    Ok((StatusCode::CREATED, Json(judge)))
}

async fn get_one(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<RuntimeSession>> {
    Ok(Json(authorized(&ctx, &user, &id).await?))
}

#[derive(Deserialize)]
struct PromptHttpReq {
    #[serde(flatten)]
    req: RuntimePromptReq,
    #[serde(default)]
    depends_on: Vec<Id>,
    #[serde(default)]
    submission_id: Option<String>,
    #[serde(default)]
    excluded_turn_numbers: Vec<u32>,
    #[serde(default)]
    excluded_turn_ids: Vec<String>,
    #[serde(default)]
    reattach_image_ids: Vec<String>,
    #[serde(default)]
    confirmed_effort: Option<String>,
}

async fn prompt(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Id>,
    Json(body): Json<PromptHttpReq>,
) -> ApiResult<(StatusCode, Json<RuntimePromptResp>)> {
    require_human(&ctx, &auth)?;
    authorized_edit(&ctx, &user, &id).await?;
    ctx.agent_runtime().person_prompted(&id).await;
    let transfer = crate::runtime::SwitchTransferOptions {
        excluded_turn_numbers: body.excluded_turn_numbers,
        excluded_turn_ids: body.excluded_turn_ids,
        reattach_image_ids: body.reattach_image_ids,
        confirmed_effort: body.confirmed_effort,
    };
    // Runs to its end even if the client goes away mid-handshake.
    let r = ctx
        .agent_runtime()
        .prompt_owned_to_end_with_switch_options(
            &id,
            body.req,
            body.depends_on,
            body.submission_id,
            transfer,
        )
        .await?;
    Ok((StatusCode::ACCEPTED, Json(r)))
}

#[derive(serde::Serialize)]
struct InterruptResp {
    interrupted: bool,
    /// Background work still running: the turn's Stop leaves it alone
    /// (`POST …/tasks/stop` stops it).
    background_tasks: usize,
}

async fn interrupt(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Id>,
) -> ApiResult<Json<InterruptResp>> {
    require_human(&ctx, &auth)?;
    authorized_edit(&ctx, &user, &id).await?;
    let interrupted = ctx.agent_runtime().interrupt(&id).await?;
    let background_tasks = ctx.agent_runtime().background_count(&id).await?;
    Ok(Json(InterruptResp {
        interrupted,
        background_tasks,
    }))
}

#[derive(serde::Serialize)]
struct McpReloadResp {
    tool_count: usize,
}

async fn reload_mcp(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Id>,
) -> ApiResult<Json<McpReloadResp>> {
    require_human(&ctx, &auth)?;
    let s = authorized(&ctx, &user, &id).await?;
    if s.created_by != user.id {
        return Err(ApiErr(Error::Forbidden(
            "Only the thread owner can reconnect Otto.".into(),
        )));
    }
    ctx.roles()
        .check(&user, &s.workspace_id, WorkspaceRole::Editor)
        .await?;
    let tool_count = ctx.agent_runtime().reload_mcp(&id).await?;
    Ok(Json(McpReloadResp { tool_count }))
}

async fn answer(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path((id, request_id)): Path<(Id, String)>,
    Json(req): Json<RuntimeRequestRespondReq>,
) -> ApiResult<StatusCode> {
    require_human(&ctx, &auth)?;
    authorized_edit(&ctx, &user, &id).await?;
    ctx.agent_runtime()
        .note_resolver(&id, &request_id, &user.id)
        .await;
    match req {
        RuntimeRequestRespondReq::Approval { decision } => {
            ctx.agent_runtime()
                .respond(&id, &request_id, decision)
                .await?
        }
        RuntimeRequestRespondReq::DismissQuestion { question_action } => {
            ctx.agent_runtime()
                .dismiss_question(&id, &request_id, question_action)
                .await?
        }
        RuntimeRequestRespondReq::Question { answers } => {
            ctx.agent_runtime()
                .respond_question(&id, &request_id, answers)
                .await?
        }
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn rename(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Id>,
    Json(req): Json<UpdateRuntimeSessionReq>,
) -> ApiResult<Json<RuntimeSession>> {
    require_human(&ctx, &auth)?;
    authorized_edit(&ctx, &user, &id).await?;
    if let Some(meta) = &req.meta {
        // Client-owned thread keys only (pinned / History / seen at); writing
        // them is an editor's act, like any other change to the session.
        validate_thread_meta(meta).map_err(|e| ApiErr(Error::Invalid(e)))?;
    }
    let renamed = match &req.title {
        Some(title) => Some(ctx.agent_runtime().rename(&id, title).await?),
        None => None,
    };
    match req.meta {
        Some(meta) => Ok(Json(
            ctx.agent_runtime().update_thread_meta(&id, meta).await?,
        )),
        None => renamed
            .map(Json)
            .ok_or_else(|| ApiErr(Error::Invalid("give a title and/or meta".into()))),
    }
}

async fn close(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Id>,
) -> ApiResult<Json<RuntimeSession>> {
    require_human(&ctx, &auth)?;
    authorized_edit(&ctx, &user, &id).await?;
    Ok(Json(ctx.agent_runtime().close(&id).await?))
}

/// POST /runtime-sessions/{id}/reopen — a closed thread takes prompts again
/// (its agent respawns immediately; MCP/resume readiness completes asynchronously).
async fn reopen(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Id>,
) -> ApiResult<Json<RuntimeSession>> {
    require_human(&ctx, &auth)?;
    authorized_edit(&ctx, &user, &id).await?;
    Ok(Json(ctx.agent_runtime().reopen_fast(&id).await?))
}

/// Body of `POST /runtime-sessions/{id}/resume-at`.
#[derive(Deserialize)]
struct ResumeAtReq {
    /// When the usage limit resets; `null` cancels the armed resume.
    at: Option<chrono::DateTime<chrono::Utc>>,
}

/// POST /runtime-sessions/{id}/resume-at — arm the thread's ONE resume when
/// its provider's usage limit resets (kept in its meta, so a restart keeps
/// it), or cancel it. At most a week ahead.
async fn resume_at(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Id>,
    Json(req): Json<ResumeAtReq>,
) -> ApiResult<Json<RuntimeSession>> {
    require_human(&ctx, &auth)?;
    authorized_edit(&ctx, &user, &id).await?;
    if req
        .at
        .is_some_and(|t| t > chrono::Utc::now() + chrono::Duration::days(7))
    {
        return Err(Error::Invalid("a resume can be at most a week ahead".into()).into());
    }
    Ok(Json(ctx.agent_runtime().set_resume_at(&id, req.at).await?))
}

/// DELETE /runtime-sessions/{id} — stop its agent and remove it with its history.
async fn delete_one(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Id>,
) -> ApiResult<StatusCode> {
    require_human(&ctx, &auth)?;
    authorized_edit(&ctx, &user, &id).await?;
    ctx.agent_runtime().delete(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// POST /runtime-sessions/{id}/queue/{queued_id} — deliver a queued message
/// now (`steer` into the running turn, or `interrupt` it and send next).
async fn deliver_queued(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path((id, queued_id)): Path<(Id, String)>,
    Json(req): Json<QueuedDeliverReq>,
) -> ApiResult<(StatusCode, Json<RuntimePromptResp>)> {
    require_human(&ctx, &auth)?;
    authorized_edit(&ctx, &user, &id).await?;
    ctx.agent_runtime().person_prompted(&id).await;
    let r = ctx
        .agent_runtime()
        .deliver_queued(&id, &queued_id, req.delivery)
        .await?;
    Ok((StatusCode::ACCEPTED, Json(r)))
}

#[derive(Deserialize)]
struct SetQueueDependenciesReq {
    #[serde(default)]
    depends_on: Vec<Id>,
}

#[derive(serde::Serialize)]
struct SetQueueDependenciesResp {
    ok: bool,
    sequence: u64,
}

/// GET /runtime-sessions/{id}/queue/dependencies — persisted prerequisite IDs per queued item.
async fn queue_dependencies(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<std::collections::HashMap<Id, Vec<Id>>>> {
    authorized(&ctx, &user, &id).await?;
    Ok(Json(ctx.agent_runtime().queue_dependencies(&id).await?))
}

/// POST /runtime-sessions/{id}/queue/{queued_id}/dependencies — rebind or clear prerequisite IDs.
async fn set_queue_dependencies(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path((id, queued_id)): Path<(Id, String)>,
    Json(req): Json<SetQueueDependenciesReq>,
) -> ApiResult<Json<SetQueueDependenciesResp>> {
    require_human(&ctx, &auth)?;
    authorized_edit(&ctx, &user, &id).await?;
    let sequence = ctx
        .agent_runtime()
        .set_queue_dependencies(&id, &queued_id, req.depends_on)
        .await?;
    Ok(Json(SetQueueDependenciesResp { ok: true, sequence }))
}

/// GET /runtime-sessions/{id}/submissions/{submission_id} — authoritative delivery status check.
async fn submission_status(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, submission_id)): Path<(Id, String)>,
) -> ApiResult<Json<crate::runtime::PromptSubmissionStatus>> {
    authorized(&ctx, &user, &id).await?;
    Ok(Json(
        ctx.agent_runtime()
            .submission_status(&id, &submission_id)
            .await?,
    ))
}

/// DELETE /runtime-sessions/{id}/queue/{queued_id} — drop a queued message
/// and return its draft and turn overrides. Provider switches and fresh
/// context cannot queue, and the account belongs to the session.
async fn unqueue(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path((id, queued_id)): Path<(Id, String)>,
) -> ApiResult<Json<UnqueuePromptResp>> {
    require_human(&ctx, &auth)?;
    authorized_edit(&ctx, &user, &id).await?;
    if let Some(req) = ctx.agent_runtime().unqueue_prompt(&id, &queued_id).await? {
        Ok(Json(req.into()))
    } else {
        Err(ApiErr(Error::NotFound(
            "that message is no longer queued".into(),
        )))
    }
}

/// GET /runtime-sessions/{id}/attachments/{attachment_id} — the raw bytes.
async fn attachment(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, attachment_id)): Path<(Id, String)>,
) -> ApiResult<Response> {
    authorized(&ctx, &user, &id).await?;
    let (mime, bytes) = ctx.agent_runtime().attachment(&id, &attachment_id).await?;
    use axum::http::header;
    // The mime is the uploader's (`image/svg+xml` can carry script): never
    // run it on the daemon's origin.
    let headers = [
        (header::CONTENT_TYPE, mime),
        (header::CONTENT_SECURITY_POLICY, "sandbox".into()),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff".into()),
    ];
    Ok((headers, bytes).into_response())
}

/// GET /runtime-sessions/{id}/items/{item_id}/images/{n} — an image a tool
/// left on disk (Codex `imageView` / `imageGeneration`), read-only.
async fn tool_image(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, item_id, n)): Path<(Id, String, usize)>,
) -> ApiResult<Response> {
    authorized(&ctx, &user, &id).await?;
    let (mime, bytes) = ctx.agent_runtime().tool_image(&id, &item_id, n).await?;
    use axum::http::header;
    let headers = [
        (header::CONTENT_TYPE, mime),
        (header::CONTENT_SECURITY_POLICY, "sandbox".into()),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff".into()),
    ];
    Ok((headers, bytes).into_response())
}

/// GET /runtime-sessions/{id}/tasks/{task_id}/output — a Claude background
/// command's output so far (`{text, truncated}`); 404 for other agents, an
/// unknown task, or output Claude no longer keeps.
async fn task_output(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, task_id)): Path<(Id, String)>,
) -> ApiResult<Json<crate::native_work::TaskOutput>> {
    let session = authorized(&ctx, &user, &id).await?;
    let gone = || ApiErr(Error::NotFound("no output for that task".into()));
    let native = session
        .native_thread_id
        .filter(|_| session.provider == otto_core::agent_runtime::RuntimeProvider::Claude)
        .ok_or_else(gone)?;
    let tmp = std::env::var_os("CLAUDE_CODE_TMPDIR")
        .map_or_else(|| "/tmp".into(), std::path::PathBuf::from);
    // SAFETY: getuid has no preconditions and cannot fail.
    let uid = unsafe { libc::getuid() };
    tokio::task::spawn_blocking(move || {
        crate::native_work::claude_task_output(&tmp, uid, &native, &task_id)
    })
    .await
    .ok()
    .flatten()
    .map(Json)
    .ok_or_else(gone)
}

#[derive(Deserialize)]
struct SwarmQuery {
    member: Option<String>,
}

/// GET /runtime-sessions/{id}/swarm?member= — an Antigravity thread's swarm
/// (members, their board posts, `member`'s own steps); 404 without one.
async fn swarm(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<SwarmQuery>,
) -> ApiResult<Json<crate::native_work::Swarm>> {
    let session = authorized(&ctx, &user, &id).await?;
    let gone = || ApiErr(Error::NotFound("this thread has no swarm".into()));
    let native = session
        .native_thread_id
        .filter(|_| session.provider == otto_core::agent_runtime::RuntimeProvider::Agy)
        .ok_or_else(gone)?;
    let brain =
        std::path::PathBuf::from(crate::acp_sideband::default_agy_brain_dir().ok_or_else(gone)?);
    tokio::task::spawn_blocking(move || {
        crate::native_work::agy_swarm(&brain, &native, q.member.as_deref())
    })
    .await
    .ok()
    .flatten()
    .map(Json)
    .ok_or_else(gone)
}

#[derive(Default, Deserialize)]
struct EventsQuery {
    #[serde(default)]
    after_sequence: u64,
    #[serde(default)]
    tail_turns: Option<usize>,
    #[serde(default)]
    before_turn_ordinal: Option<u32>,
    #[serde(default)]
    limit_turns: Option<usize>,
    #[serde(default)]
    max_lines: Option<usize>,
    #[serde(default)]
    compact: Option<String>,
}

/// GET /runtime-sessions/{id}/events?after_sequence= — events, tail snapshot, or older turn page.
async fn events(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<EventsQuery>,
) -> ApiResult<Response> {
    authorized(&ctx, &user, &id).await?;
    let compact = q
        .compact
        .as_deref()
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let replay = ctx
        .agent_runtime()
        .replay_paged_opts(
            &id,
            q.after_sequence,
            q.tail_turns,
            q.before_turn_ordinal,
            q.limit_turns,
            compact,
            q.max_lines,
        )
        .await?;
    let offload = matches!(&replay, RuntimeReplay::Snapshot { .. })
        || matches!(&replay, RuntimeReplay::Events { events, .. } if events.len() > 16);
    if !offload {
        return Ok(Json(replay).into_response());
    }
    let body = tokio::task::spawn_blocking(move || serde_json::to_vec(&replay))
        .await
        .map_err(|e| Error::Internal(format!("serialize runtime replay join: {e}")))?
        .map_err(|e| Error::Internal(format!("serialize runtime replay: {e}")))?;
    Ok((
        StatusCode::OK,
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        body,
    )
        .into_response())
}

/// GET /runtime-sessions/{id}/items/{item_id} — one full (uncompacted) TurnItem on demand.
async fn get_item(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, item_id)): Path<(Id, Id)>,
) -> ApiResult<Json<TurnItem>> {
    authorized(&ctx, &user, &id).await?;
    Ok(Json(ctx.agent_runtime().get_item(&id, &item_id).await?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        AgentRuntime, DriverFactory, LaunchSpec, McpDelivery, McpServerDef, RuntimeConfig,
        RuntimeHost,
    };
    use chrono::Utc;
    use otto_core::agent_runtime::{RuntimeAccessMode, RuntimeEvent, RuntimeProvider};
    use otto_core::auth::{BoxFuture, RoleChecker};
    use otto_core::domain::Workspace;
    use otto_state::{AgentRuntimeRepo, DbPool, NewRuntimeSession, UsersRepo, WorkspacesRepo};

    struct MemberNotAdminRoles;
    impl RoleChecker for MemberNotAdminRoles {
        fn check<'a>(
            &'a self,
            _user: &'a User,
            _ws: &'a Id,
            min_role: WorkspaceRole,
        ) -> BoxFuture<'a, otto_core::Result<()>> {
            Box::pin(async move {
                if min_role == WorkspaceRole::Admin {
                    Err(Error::Forbidden("not a workspace admin".into()))
                } else {
                    Ok(())
                }
            })
        }
    }

    struct DummyHost(String);
    #[async_trait::async_trait]
    impl RuntimeHost for DummyHost {
        async fn workspace(&self, id: &Id) -> otto_core::Result<Workspace> {
            Ok(Workspace {
                id: id.clone(),
                name: "W".into(),
                root_path: self.0.clone(),
                settings: serde_json::json!({}),
                archived: false,
                created_at: Utc::now(),
            })
        }
        async fn sandboxed(&self, _s: &RuntimeSession) -> bool {
            false
        }
        async fn prepare_spawn(
            &self,
            _ws: &Workspace,
            _s: &RuntimeSession,
            _spec: &mut LaunchSpec,
            _mcp: McpDelivery,
        ) -> otto_core::Result<Vec<McpServerDef>> {
            Ok(Vec::new())
        }
        fn publish(&self, _s: &RuntimeSession, _event: Arc<RuntimeEvent>) {}
    }

    #[derive(Clone)]
    struct TestRuntimeCtx {
        rt: AgentRuntime,
        roles: Arc<dyn RoleChecker>,
    }

    impl RuntimeCtx for TestRuntimeCtx {
        fn agent_runtime(&self) -> &AgentRuntime {
            &self.rt
        }
        fn roles(&self) -> &Arc<dyn RoleChecker> {
            &self.roles
        }
        fn is_human(&self, auth: &AuthContext) -> bool {
            !auth.is_scoped()
        }
    }

    /// Editor (or only Viewer) everywhere, never Admin.
    struct Roles {
        editor: bool,
    }
    impl RoleChecker for Roles {
        fn check<'a>(
            &'a self,
            _user: &'a User,
            _ws: &'a Id,
            min_role: WorkspaceRole,
        ) -> BoxFuture<'a, otto_core::Result<()>> {
            let ok = match min_role {
                WorkspaceRole::Admin => false,
                WorkspaceRole::Editor => self.editor,
                _ => true,
            };
            Box::pin(async move {
                if ok {
                    Ok(())
                } else {
                    Err(Error::Forbidden("role".into()))
                }
            })
        }
    }

    /// A host that keeps what the runtime published (the WS fan-out).
    struct RecHost(String, std::sync::Mutex<Vec<Arc<RuntimeEvent>>>);
    #[async_trait::async_trait]
    impl RuntimeHost for RecHost {
        async fn workspace(&self, id: &Id) -> otto_core::Result<Workspace> {
            DummyHost(self.0.clone()).workspace(id).await
        }
        async fn sandboxed(&self, _s: &RuntimeSession) -> bool {
            false
        }
        async fn prepare_spawn(
            &self,
            _ws: &Workspace,
            _s: &RuntimeSession,
            _spec: &mut LaunchSpec,
            _mcp: McpDelivery,
        ) -> otto_core::Result<Vec<McpServerDef>> {
            Ok(Vec::new())
        }
        fn publish(&self, _s: &RuntimeSession, event: Arc<RuntimeEvent>) {
            self.1.lock().unwrap().push(event);
        }
    }

    fn auth(user: &User, scoped: bool) -> AuthContext {
        let mut a = AuthContext::automation(user, "test");
        if scoped {
            a.scope = Some(otto_core::auth::SessionScope {
                session_id: "s".into(),
                role: WorkspaceRole::Editor,
                otp_pending: false,
            });
        }
        a
    }

    async fn patch(
        ctx: &TestRuntimeCtx,
        user: &User,
        scoped: bool,
        id: &Id,
        body: serde_json::Value,
    ) -> Result<RuntimeSession, StatusCode> {
        rename(
            State(Arc::new(ctx.clone()) as Arc<dyn RuntimeCtx>),
            Extension(AuthUser(user.clone())),
            Extension(auth(user, scoped)),
            Path(id.clone()),
            Json(serde_json::from_value(body).unwrap()),
        )
        .await
        .map(|Json(s)| s)
        .map_err(|e| e.into_response().status())
    }

    async fn owner_fixture() -> (
        tempfile::TempDir,
        DbPool,
        Arc<RecHost>,
        TestRuntimeCtx,
        RuntimeSession,
        User,
        User,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().to_str().unwrap().to_string();
        let opts = sqlx::sqlite::SqliteConnectOptions::new()
            .in_memory(true)
            .foreign_keys(true);
        let raw_pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .unwrap();
        otto_state::migrator().run(&raw_pool).await.unwrap();
        let pool: DbPool = raw_pool.into();
        let users = UsersRepo::new(pool.clone());
        let owner = users.create("owner", "Owner", "h", false).await.unwrap();
        let other = users.create("other", "Other", "h", false).await.unwrap();
        let ws = WorkspacesRepo::new(pool.clone())
            .create("ws", &cwd, &owner.id)
            .await
            .unwrap();
        let host = Arc::new(RecHost(cwd.clone(), Default::default()));
        let drivers: Arc<dyn DriverFactory> = Arc::new(|_| None);
        let rt = AgentRuntime::new(
            AgentRuntimeRepo::new(pool.clone()),
            host.clone(),
            drivers,
            RuntimeConfig {
                attachments_dir: dir.path().join("att"),
                ..RuntimeConfig::default()
            },
        );
        let s = rt
            .repo()
            .create(NewRuntimeSession {
                id: otto_core::new_id(),
                workspace_id: ws.id,
                provider: RuntimeProvider::Claude,
                title: "t".into(),
                cwd,
                model: None,
                access_mode: RuntimeAccessMode::FullAccess,
                created_by: owner.id.clone(),
                parent_id: None,
                meta: Some(serde_json::json!({"source": "pr-agent"})),
            })
            .await
            .unwrap()
            .session;
        let ctx = TestRuntimeCtx {
            rt,
            roles: Arc::new(Roles { editor: true }),
        };

        (dir, pool, host, ctx, s, owner, other)
    }

    // Share the isolated runtime and real session fixture with the export handlers.
    pub(super) async fn lease_fixture(
        roles: Arc<dyn RoleChecker>,
    ) -> (
        tempfile::TempDir,
        Arc<dyn RuntimeCtx>,
        RuntimeSession,
        User,
        User,
    ) {
        let (dir, _pool, _host, mut ctx, thread, owner, other) = owner_fixture().await;
        ctx.roles = roles;
        (dir, Arc::new(ctx), thread, owner, other)
    }

    #[tokio::test]
    async fn reload_mcp_requires_the_human_owner_and_workspace_edit() {
        let (_dir, _pool, host, ctx, s, owner, mut other) = owner_fixture().await;
        other.is_root = true;
        let viewer = TestRuntimeCtx {
            rt: ctx.rt.clone(),
            roles: Arc::new(Roles { editor: false }),
        };
        for (ctx, user, scoped, expected) in [
            (&ctx, &other, false, StatusCode::FORBIDDEN),
            (&ctx, &owner, true, StatusCode::FORBIDDEN),
            (&viewer, &owner, false, StatusCode::FORBIDDEN),
            // The owner reaches the runtime. This fixture has no live Codex process.
            (&ctx, &owner, false, StatusCode::CONFLICT),
        ] {
            let result = reload_mcp(
                State(Arc::new(ctx.clone()) as Arc<dyn RuntimeCtx>),
                Extension(AuthUser(user.clone())),
                Extension(auth(user, scoped)),
                Path(s.id.clone()),
            )
            .await;
            assert_eq!(result.into_response().status(), expected);
        }
        assert!(host.1.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn thread_meta_patch_allow_list_rbac_and_live_event() {
        let (_dir, pool, host, ctx, s, owner, other) = owner_fixture().await;
        // Only the client-owned keys, with their types: 400 before anything is written.
        for bad in [
            serde_json::json!({"meta": {"source": "connection-diagnose"}}),
            serde_json::json!({"meta": {"thread_pinned": "yes"}}),
            serde_json::json!({"meta": {"thread_seen_at": "yesterday"}}),
            serde_json::json!({"meta": {}}),
            serde_json::json!({}),
        ] {
            assert_eq!(
                patch(&ctx, &owner, false, &s.id, bad).await.unwrap_err(),
                StatusCode::BAD_REQUEST
            );
        }
        // Not the owner, a share / guest credential, a viewer: no.
        let pin = serde_json::json!({"meta": {"thread_pinned": true}});
        assert_eq!(
            patch(&ctx, &other, false, &s.id, pin.clone())
                .await
                .unwrap_err(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            patch(&ctx, &owner, true, &s.id, pin.clone())
                .await
                .unwrap_err(),
            StatusCode::FORBIDDEN
        );
        let viewer = TestRuntimeCtx {
            rt: ctx.rt.clone(),
            roles: Arc::new(Roles { editor: false }),
        };
        assert_eq!(
            patch(&viewer, &owner, false, &s.id, pin.clone())
                .await
                .unwrap_err(),
            StatusCode::FORBIDDEN
        );
        assert!(host.1.lock().unwrap().is_empty());

        // The owner: merged beside the server-owned meta, published live, persisted.
        let at = "2026-11-23T10:00:00Z";
        let got = patch(
            &ctx,
            &owner,
            false,
            &s.id,
            serde_json::json!({"meta": {"thread_pinned": true, "thread_seen_at": at}}),
        )
        .await
        .unwrap();
        assert_eq!(
            got.meta,
            Some(
                serde_json::json!({"source": "pr-agent", "thread_pinned": true, "thread_seen_at": at})
            )
        );
        let thread_of = |e: &RuntimeEvent| match &e.body {
            otto_core::agent_runtime::RuntimeEventBody::ProviderSessionUpdated {
                provider_session,
            } => provider_session.thread.clone(),
            _ => None,
        };
        let last = host.1.lock().unwrap().last().cloned().expect("an event");
        assert_eq!(
            thread_of(&last),
            Some(serde_json::json!({"thread_pinned": true, "thread_seen_at": at}))
        );
        // null clears a key; a title and meta together both land.
        let got = patch(&ctx, &owner, false, &s.id, serde_json::json!({"title": "Renamed", "meta": {"thread_pinned": null, "thread_history": true}})).await.unwrap();
        assert_eq!(got.title, "Renamed");
        assert_eq!(
            got.meta,
            Some(
                serde_json::json!({"source": "pr-agent", "thread_history": true, "thread_seen_at": at})
            )
        );
        let row = AgentRuntimeRepo::new(pool)
            .get(&s.id)
            .await
            .unwrap()
            .session;
        assert_eq!(row.meta, got.meta);
    }

    #[tokio::test]
    async fn resume_at_arms_cancels_and_a_restart_re_arms_it() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().to_str().unwrap().to_string();
        let opts = sqlx::sqlite::SqliteConnectOptions::new()
            .in_memory(true)
            .foreign_keys(true);
        let raw_pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .unwrap();
        otto_state::migrator().run(&raw_pool).await.unwrap();
        let pool: DbPool = raw_pool.into();
        let users = UsersRepo::new(pool.clone());
        let owner = users.create("owner", "Owner", "h", false).await.unwrap();
        let other = users.create("other", "Other", "h", false).await.unwrap();
        let ws = WorkspacesRepo::new(pool.clone())
            .create("ws", &cwd, &owner.id)
            .await
            .unwrap();
        let host = Arc::new(RecHost(cwd.clone(), Default::default()));
        let drivers: Arc<dyn DriverFactory> = Arc::new(|_| None);
        let rt = AgentRuntime::new(
            AgentRuntimeRepo::new(pool.clone()),
            host.clone(),
            drivers,
            RuntimeConfig {
                attachments_dir: dir.path().join("att"),
                ..RuntimeConfig::default()
            },
        );
        let s = rt
            .repo()
            .create(NewRuntimeSession {
                id: otto_core::new_id(),
                workspace_id: ws.id,
                provider: RuntimeProvider::Codex,
                title: "t".into(),
                cwd,
                model: None,
                access_mode: RuntimeAccessMode::FullAccess,
                created_by: owner.id.clone(),
                parent_id: None,
                meta: None,
            })
            .await
            .unwrap()
            .session;
        let ctx = TestRuntimeCtx {
            rt: rt.clone(),
            roles: Arc::new(Roles { editor: true }),
        };
        let call = |user: &User, at: Option<chrono::DateTime<chrono::Utc>>| {
            resume_at(
                State(Arc::new(ctx.clone()) as Arc<dyn RuntimeCtx>),
                Extension(AuthUser(user.clone())),
                Extension(auth(user, false)),
                Path(s.id.clone()),
                Json(ResumeAtReq { at }),
            )
        };
        let soon = chrono::Utc::now() + chrono::Duration::hours(2);
        let err = |r: ApiResult<Json<RuntimeSession>>| r.err().map(|e| e.into_response().status());
        assert_eq!(
            err(call(&other, Some(soon)).await),
            Some(StatusCode::FORBIDDEN)
        );
        let far = chrono::Utc::now() + chrono::Duration::days(8);
        assert_eq!(
            err(call(&owner, Some(far)).await),
            Some(StatusCode::BAD_REQUEST)
        );

        // Armed: on the meta, and sent to clients with the thread keys.
        let Json(got) = call(&owner, Some(soon)).await.ok().unwrap();
        let stored = got
            .meta
            .as_ref()
            .and_then(|m| m.get(otto_core::agent_runtime::RESUME_AT))
            .and_then(|v| v.as_str())
            .map(|v| chrono::DateTime::parse_from_rfc3339(v).unwrap().timestamp());
        assert_eq!(stored, Some(soon.timestamp()));
        let last = host.1.lock().unwrap().last().cloned().expect("an event");
        let thread = match &last.body {
            otto_core::agent_runtime::RuntimeEventBody::ProviderSessionUpdated {
                provider_session,
            } => provider_session.thread.clone(),
            _ => None,
        };
        assert!(thread.and_then(|t| t.get("resume_at").cloned()).is_some());
        // Cancelled: gone.
        let Json(got) = call(&owner, None).await.ok().unwrap();
        assert_eq!(got.meta, None);

        // Stop (a family Stop too) and any new message — a provider switch, a
        // fresh start — cancel an armed resume; they never fight it.
        let armed = |rt: &AgentRuntime| {
            let rt = rt.clone();
            let id = s.id.clone();
            async move {
                let m = rt.get(&id).await.unwrap().meta;
                m.as_ref().and_then(|m| m.get("resume_at")).is_some()
            }
        };
        let _ = call(&owner, Some(soon)).await.ok().unwrap();
        assert!(armed(&rt).await);
        let _ = rt.interrupt(&s.id).await;
        assert!(!armed(&rt).await, "Stop cancels it");
        let _ = call(&owner, Some(soon)).await.ok().unwrap();
        let _ = rt.stop_family(&s.id, false).await;
        assert!(!armed(&rt).await, "a family Stop cancels it");
        let _ = call(&owner, Some(soon)).await.ok().unwrap();
        let mut switch = otto_core::agent_runtime::RuntimePromptReq::of("go on with codex");
        switch.provider = Some("claude".into());
        let _ = rt.prompt_with(&s.id, &switch).await;
        assert!(!armed(&rt).await, "a switch (any new message) cancels it");

        // A resume already due when the daemon starts fires at boot: this
        // thread's last turn did not end on the limit, so it is just cleared.
        let past = (chrono::Utc::now() - chrono::Duration::minutes(1)).to_rfc3339();
        rt.repo()
            .patch_meta(&s.id, &serde_json::json!({ "resume_at": past }))
            .await
            .unwrap();
        rt.recover_and_adopt().await.unwrap();
        rt.arm_resumes();
        for _ in 0..100 {
            let meta = rt.repo().get(&s.id).await.unwrap().session.meta;
            if meta.as_ref().and_then(|m| m.get("resume_at")).is_none() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        panic!("the due resume was not re-armed after recover");
    }

    #[tokio::test]
    async fn get_item_and_events_enforce_session_owner_or_admin() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().to_str().unwrap().to_string();
        let opts = sqlx::sqlite::SqliteConnectOptions::new()
            .in_memory(true)
            .foreign_keys(true);
        let raw_pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .unwrap();
        otto_state::migrator().run(&raw_pool).await.unwrap();
        let pool: DbPool = raw_pool.into();
        let users = UsersRepo::new(pool.clone());
        let owner = users.create("owner", "Owner", "h", false).await.unwrap();
        let other = users.create("other", "Other", "h", false).await.unwrap();
        let ws = WorkspacesRepo::new(pool.clone())
            .create("ws", &cwd, &owner.id)
            .await
            .unwrap();
        let drivers: Arc<dyn DriverFactory> = Arc::new(|_| None);
        let rt = AgentRuntime::new(
            AgentRuntimeRepo::new(pool),
            Arc::new(DummyHost(cwd.clone())),
            drivers,
            RuntimeConfig {
                attachments_dir: dir.path().join("att"),
                ..RuntimeConfig::default()
            },
        );
        let s = rt
            .repo()
            .create(NewRuntimeSession {
                id: otto_core::new_id(),
                workspace_id: ws.id,
                provider: RuntimeProvider::Claude,
                title: "t".into(),
                cwd,
                model: None,
                access_mode: RuntimeAccessMode::FullAccess,
                created_by: owner.id.clone(),
                parent_id: None,
                meta: None,
            })
            .await
            .unwrap()
            .session;
        let ctx = TestRuntimeCtx {
            rt,
            roles: Arc::new(MemberNotAdminRoles),
        };

        // Non-owner workspace member is rejected with 403 Forbidden before item lookup.
        let err = match get_item(
            State(Arc::new(ctx.clone()) as Arc<dyn RuntimeCtx>),
            Extension(AuthUser(other.clone())),
            Path((s.id.clone(), "any-item".into())),
        )
        .await
        {
            Ok(_) => panic!("expected Forbidden for non-owner"),
            Err(e) => e,
        };
        assert_eq!(err.into_response().status(), StatusCode::FORBIDDEN);

        let ev_err = match events(
            State(Arc::new(ctx.clone()) as Arc<dyn RuntimeCtx>),
            Extension(AuthUser(other)),
            Path(s.id.clone()),
            Query(EventsQuery {
                compact: Some("1".into()),
                max_lines: Some(10_000),
                ..EventsQuery::default()
            }),
        )
        .await
        {
            Ok(_) => panic!("expected Forbidden for non-owner events"),
            Err(e) => e,
        };
        assert_eq!(ev_err.into_response().status(), StatusCode::FORBIDDEN);

        // Owner passes authz and receives 404 NotFound for an unknown item ID.
        let miss = match get_item(
            State(Arc::new(ctx) as Arc<dyn RuntimeCtx>),
            Extension(AuthUser(owner)),
            Path((s.id, "missing-item".into())),
        )
        .await
        {
            Ok(_) => panic!("expected NotFound for missing item"),
            Err(e) => e,
        };
        assert_eq!(miss.into_response().status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn viewer_creator_can_read_but_gets_forbidden_on_mutations() {
        let dir = tempfile::tempdir().unwrap();
        let pool: DbPool = otto_state::open(&dir.path().join("db.sqlite"))
            .await
            .unwrap();
        let owner = UsersRepo::new(pool.clone())
            .create("owner-v", "Owner", "pw", false)
            .await
            .unwrap();
        let cwd = dir.path().to_string_lossy().into_owned();
        let ws = WorkspacesRepo::new(pool.clone())
            .create("W", &cwd, &owner.id)
            .await
            .unwrap();
        let drivers: Arc<dyn DriverFactory> = Arc::new(|_| None);
        let rt = AgentRuntime::new(
            AgentRuntimeRepo::new(pool.clone()),
            Arc::new(DummyHost(cwd.clone())),
            drivers,
            RuntimeConfig::default(),
        );
        let s = rt
            .repo()
            .create(NewRuntimeSession {
                id: otto_core::new_id(),
                workspace_id: ws.id,
                provider: RuntimeProvider::Claude,
                title: "t".into(),
                cwd,
                model: None,
                access_mode: RuntimeAccessMode::FullAccess,
                created_by: owner.id.clone(),
                parent_id: None,
                meta: None,
            })
            .await
            .unwrap()
            .session;
        let ctx: Arc<dyn RuntimeCtx> = Arc::new(TestRuntimeCtx {
            rt,
            roles: Arc::new(Roles { editor: false }),
        });
        let auth = auth(&owner, false);

        // Read-only GET succeeds for a Viewer creator.
        assert!(get_one(
            State(ctx.clone()),
            Extension(AuthUser(owner.clone())),
            Path(s.id.clone()),
        )
        .await
        .is_ok());

        // Mutating handlers return 403 Forbidden for a Viewer creator.
        let r_rename = rename(
            State(ctx.clone()),
            Extension(AuthUser(owner.clone())),
            Extension(auth.clone()),
            Path(s.id.clone()),
            Json(UpdateRuntimeSessionReq {
                title: Some("new".into()),
                meta: None,
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(r_rename.into_response().status(), StatusCode::FORBIDDEN);

        let r_close = close(
            State(ctx.clone()),
            Extension(AuthUser(owner.clone())),
            Extension(auth.clone()),
            Path(s.id.clone()),
        )
        .await
        .unwrap_err();
        assert_eq!(r_close.into_response().status(), StatusCode::FORBIDDEN);

        let r_reopen = reopen(
            State(ctx.clone()),
            Extension(AuthUser(owner.clone())),
            Extension(auth.clone()),
            Path(s.id.clone()),
        )
        .await
        .unwrap_err();
        assert_eq!(r_reopen.into_response().status(), StatusCode::FORBIDDEN);

        let r_del = delete_one(
            State(ctx.clone()),
            Extension(AuthUser(owner.clone())),
            Extension(auth.clone()),
            Path(s.id.clone()),
        )
        .await
        .unwrap_err();
        assert_eq!(r_del.into_response().status(), StatusCode::FORBIDDEN);

        let r_task = tasks::stop_one(
            State(ctx.clone()),
            Extension(AuthUser(owner.clone())),
            Extension(auth.clone()),
            Path((s.id.clone(), "t1".into())),
        )
        .await
        .unwrap_err();
        assert_eq!(r_task.into_response().status(), StatusCode::FORBIDDEN);
    }
}
