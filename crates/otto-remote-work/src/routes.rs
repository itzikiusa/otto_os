//! `/remote-work/*` for the person's own Otto (contract: docs/contracts/api.md,
//! *Remote work*).
//!
//! | who | may |
//! |---|---|
//! | root, any credential of theirs | read: computers, runs, output, this Mac's state |
//! | an agent session's credential | read, and cancel a run an agent started. It starts one only through the governed `otto.remote_run`, which replays an approved call as the person |
//! | a paired phone | read, cancel and stop, also a session on this Mac |
//! | a person signed in, not on a phone | everything but the next lines |
//! | a person at this Mac | let this Mac run work, answer a computer that asks, and control another Mac |
//! | that person, and a yes to macOS itself | let others control this Mac, or see more of it |
//!
//! The last line is refused while this Mac is controlled: whoever controls it is
//! "at this Mac" for every other check.

use std::path::Path as FsPath;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use axum::{Extension, Json, Router};
use otto_core::api::Problem;
use otto_core::auth::{request_is_agent, request_peer, root_authority, root_refusal, AuthContext};
use otto_core::domain::User;
use otto_core::peer::PeerKind;
use otto_core::restart::ImpactItem;
use otto_core::{Error, Id};
use otto_screen_link::desktop::Ask;
use otto_state::NewAuditEntry;
use serde::{Deserialize, Deserializer};
use serde_json::{json, Value};
use tokio::io::AsyncReadExt;

use crate::ident::clean_address;
use crate::screen::ControlChange;
use crate::seal::{changed, no_keychain, Trust};
use crate::store::{now, HostRow, Rights};
use crate::types::{
    Asking, Computer, FolderKind, HostApp, HostFolder, HostView, Nearby, OutputPiece, ResultFile,
    Run, ScreenSession, SendPreview, StartRun,
};
use crate::worker::clean_name;
use crate::RemoteWorkCtx;

pub struct ApiErr(pub Error);

impl<E: Into<Error>> From<E> for ApiErr {
    fn from(e: E) -> Self {
        ApiErr(e.into())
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
            Error::Internal(_) => {
                tracing::error!(error = %self.0, "remote work route internal error");
                StatusCode::INTERNAL_SERVER_ERROR
            }
        };
        let problem = Problem {
            code: self.0.code().to_string(),
            message: self.0.public_message(),
        };
        (status, Json(problem)).into_response()
    }
}

pub type ApiResult<T> = std::result::Result<T, ApiErr>;
type Ctx = State<Arc<dyn RemoteWorkCtx>>;
type Who = Extension<AuthContext>;

pub fn protected_router(ctx: Arc<dyn RemoteWorkCtx>) -> Router {
    Router::new()
        .route("/remote-work/host", get(host).put(set_host))
        .route("/remote-work/host/apps", get(host_apps))
        .route("/remote-work/host/disk", get(disk))
        .route("/remote-work/host/clean", post(clean))
        .route("/remote-work/host/pairings/{id}/approve", post(approve))
        .route("/remote-work/host/pairings/{id}/deny", post(deny))
        .route(
            "/remote-work/host/clients/{id}",
            patch(change_client).delete(remove_client),
        )
        .route("/remote-work/host/control/stop", post(stop_control))
        .route("/remote-work/host/control/allow", post(allow_control))
        .route("/remote-work/host/control/ask", post(ask_macos))
        .route("/remote-work/host/jobs/{id}/stop", post(stop_job))
        .route("/remote-work/computers", get(computers).post(ask))
        .route("/remote-work/computers/pairings/{id}", get(asking))
        .route(
            "/remote-work/computers/pairings/{id}/confirm",
            post(confirm),
        )
        .route(
            "/remote-work/computers/{id}",
            patch(change_computer).delete(remove_computer),
        )
        .route("/remote-work/computers/{id}/screen", post(open_screen))
        .route(
            "/remote-work/computers/{id}/screen/{session}",
            delete(close_screen),
        )
        .route("/remote-work/nearby", get(nearby))
        .route("/remote-work/preview", post(preview))
        .route("/remote-work/runs", get(runs).post(start))
        .route("/remote-work/runs/{id}", get(run).delete(remove_run))
        .route("/remote-work/runs/{id}/output", get(output))
        .route("/remote-work/runs/{id}/cancel", post(cancel))
        .route("/remote-work/runs/{id}/results/{n}", get(result))
        .with_state(ctx)
}

/// For the restart dialog: commands go on without Otto and are found again.
pub async fn restart_impact(rw: &crate::RemoteWork) -> Vec<ImpactItem> {
    let (jobs, runs) = rw.busy().await;
    vec![
        ImpactItem::named(
            true,
            "remote_jobs",
            ("command of another Mac", "commands of other Macs"),
            jobs,
        ),
        ImpactItem::named(
            true,
            "remote_runs",
            ("run on another Mac", "runs on other Macs"),
            runs,
        ),
    ]
}

// ---- who ----------------------------------------------------------------------

/// Root, as themselves.
fn owner(auth: &AuthContext) -> Result<&User, Error> {
    if auth.scope.is_some() || auth.mcp_only {
        return Err(Error::Forbidden(
            "this credential cannot use remote work".into(),
        ));
    }
    if auth.real_user.id != auth.effective_user.id {
        return Err(Error::Forbidden(
            "remote work is not available while impersonating".into(),
        ));
    }
    if !auth.effective_user.is_root {
        return Err(Error::Forbidden("remote work requires root".into()));
    }
    Ok(&auth.effective_user)
}

/// The owner, not an agent session acting with their name.
fn person(auth: &AuthContext) -> Result<&User, Error> {
    let user = owner(auth)?;
    if request_is_agent() {
        return Err(Error::Forbidden(AGENT_REFUSED.into()));
    }
    if !root_authority(user) {
        return Err(root_refusal());
    }
    Ok(user)
}

/// The refusal an agent session's credential gets.
pub const AGENT_REFUSED: &str = "an agent session's credential cannot do this — a person signed \
     in to Otto must, or approve the agent's otto.remote_run call";

fn not_on_a_phone(auth: &AuthContext) -> Result<&User, Error> {
    let user = person(auth)?;
    if auth.device_id.is_some() {
        return Err(Error::Forbidden(
            "a paired phone can follow and cancel runs; start them in Otto on your Mac".into(),
        ));
    }
    Ok(user)
}

/// Someone sits at this Mac: the step a stolen password must not be enough for.
fn at_this_mac(auth: &AuthContext) -> Result<&User, Error> {
    let user = not_on_a_phone(auth)?;
    if !on_mac() {
        return Err(Error::Forbidden(
            "letting this Mac run work for others is decided in Otto on this Mac".into(),
        ));
    }
    Ok(user)
}

/// The same for screens: what others may do with this one, and a room with
/// another Mac, which this Mac's own app shows.
fn at_this_screen(auth: &AuthContext) -> Result<&User, Error> {
    let user = not_on_a_phone(auth)?;
    if !on_mac() {
        return Err(Error::Forbidden(
            "controlling a Mac is allowed, and done, in Otto on this Mac".into(),
        ));
    }
    Ok(user)
}

fn on_mac() -> bool {
    request_peer().is_none_or(|p| p.kind == PeerKind::Local)
}

pub(crate) fn entry(
    user: Option<&Id>,
    action: &str,
    target: Option<&str>,
    detail: Value,
) -> NewAuditEntry {
    NewAuditEntry {
        user_id: user.cloned(),
        action: action.into(),
        target: target.map(str::to_string),
        detail: Some(detail),
        ip: request_peer().map(|p| p.ip.to_string()),
    }
}

// ---- this Mac as a worker -------------------------------------------------------

async fn host(State(ctx): Ctx, Extension(auth): Who) -> ApiResult<Json<HostView>> {
    owner(&auth)?;
    let can_manage = at_this_mac(&auth).is_ok();
    Ok(Json(ctx.remote_work().host_view(can_manage).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HostReq {
    enabled: Option<bool>,
    max_jobs: Option<u32>,
    cpu_limit: Option<u32>,
    control_enabled: Option<bool>,
    /// null = every screen and app; not there = as it is.
    #[serde(default, deserialize_with = "given")]
    control_apps: Option<Option<Vec<String>>>,
    control_relock: Option<bool>,
}

/// A field that is there, also when it is null.
fn given<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(d).map(Some)
}

async fn set_host(
    State(ctx): Ctx,
    Extension(auth): Who,
    Json(req): Json<HostReq>,
) -> ApiResult<Json<HostView>> {
    let rw = ctx.remote_work();
    let work = req.enabled.is_some() || req.max_jobs.is_some() || req.cpu_limit.is_some();
    let next = |was: HostRow| HostRow {
        enabled: req.enabled.unwrap_or(was.enabled),
        max_jobs: req.max_jobs.unwrap_or(was.max_jobs).clamp(1, 8),
        cpu_limit: req.cpu_limit.unwrap_or(was.cpu_limit).min(256),
    };
    let was = rw.store.host().await;
    let starts = next(was).enabled && !was.enabled;
    let change = ControlChange {
        enabled: req.control_enabled,
        apps: req.control_apps,
        relock: req.control_relock,
    }
    .cleaned()?;
    // Off is always allowed for the owner; on needs someone at this Mac.
    let user = if starts {
        at_this_mac(&auth)?
    } else if change.question(&rw.seal.look().await.row).is_some() {
        at_this_screen(&auth)?
    } else {
        not_on_a_phone(&auth)?
    };
    if starts {
        rw.screens.not_controlled()?;
    }
    if !change.is_empty() {
        let now = rw.set_control(change, &user.id).await?;
        ctx.audit(entry(
            Some(&user.id),
            "remote_work.control",
            None,
            json!({"enabled": now.enabled, "apps": now.apps, "relock": now.relock}),
        ))
        .await;
    }
    if work {
        // Read again: macOS may have asked the person for a while.
        let next = next(rw.store.host().await);
        if starts {
            rw.screens.not_controlled()?;
        }
        rw.set_host(next).await?;
        ctx.audit(entry(
            Some(&user.id),
            "remote_work.host",
            None,
            json!({
                "enabled": next.enabled, "max_jobs": next.max_jobs, "cpu_limit": next.cpu_limit,
            }),
        ))
        .await;
    }
    Ok(Json(rw.host_view(on_mac()).await?))
}

async fn host_apps(State(ctx): Ctx, Extension(auth): Who) -> ApiResult<Json<Vec<HostApp>>> {
    owner(&auth)?;
    let home = ctx.remote_work().host.home();
    Ok(Json(crate::apps::installed(home).await?))
}

async fn disk(State(ctx): Ctx, Extension(auth): Who) -> ApiResult<Json<Vec<HostFolder>>> {
    owner(&auth)?;
    Ok(Json(ctx.remote_work().disk().await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CleanReq {
    /// None = everything that is not in use.
    kind: Option<FolderKind>,
    client_id: Option<Id>,
    repo_key: Option<String>,
}

async fn clean(
    State(ctx): Ctx,
    Extension(auth): Who,
    Json(req): Json<CleanReq>,
) -> ApiResult<Json<Vec<HostFolder>>> {
    let user = not_on_a_phone(&auth)?;
    let one = match (req.kind, req.client_id, req.repo_key) {
        (None, None, None) => None,
        (kind, Some(c), Some(r)) => Some((kind.unwrap_or_default(), c, r)),
        (Some(FolderKind::Runs), Some(c), None) => Some((FolderKind::Runs, c, String::new())),
        (Some(FolderKind::Snapshot), None, Some(r)) => {
            Some((FolderKind::Snapshot, String::new(), r))
        }
        _ => return Err(Error::Invalid("name the computer and the folder".into()).into()),
    };
    let target = one
        .as_ref()
        .map(|(_, c, r)| if r.is_empty() { c } else { r }.clone());
    let detail = json!({"kind": one.as_ref().map(|(k, ..)| k)});
    let rw = ctx.remote_work();
    rw.clean(one).await?;
    let e = entry(
        Some(&user.id),
        "remote_work.clean",
        target.as_deref(),
        detail,
    );
    ctx.audit(e).await;
    Ok(Json(rw.disk().await?))
}

fn request_ended() -> Error {
    Error::NotFound("this request has ended: ask again from the other Mac".into())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApproveReq {
    #[serde(default)]
    control: bool,
    #[serde(default)]
    commands: bool,
}

async fn approve(
    State(ctx): Ctx,
    Extension(auth): Who,
    Path(id): Path<Id>,
    body: Bytes,
) -> ApiResult<Json<HostView>> {
    let user = at_this_mac(&auth)?;
    let rw = ctx.remote_work();
    // Without a body it is what it was before there was a choice.
    let rights = if body.is_empty() {
        if !rw.store.host().await.enabled {
            return Err(Error::Conflict("turn on \"Let this Mac run work\" first".into()).into());
        }
        Rights {
            work: true,
            control: false,
        }
    } else {
        let req: ApproveReq = serde_json::from_slice(&body).map_err(Error::from)?;
        Rights {
            work: req.commands,
            control: req.control,
        }
    };
    if !rights.work && !rights.control {
        return Err(Error::Invalid("allow at least one of the two, or refuse".into()).into());
    }
    let waits = rw.store.pairing(&id).await?;
    let waits = waits
        .filter(|p| p.status == "waiting" && p.expires_at > now())
        .ok_or_else(request_ended)?;
    if rights.control {
        rw.asked.genuine(&waits)?;
        let trust = rw.seal.look().await.trust;
        if trust == Trust::Changed {
            return Err(changed().into());
        }
        if trust == Trust::NoKeychain {
            return Err(no_keychain().into());
        }
        rw.screens
            .yes_here(&format!("let {} control this Mac", waits.client_name))
            .await?;
    } else {
        rw.screens.not_controlled()?;
    }
    if !rw.asked.approve(&waits, rights).await? {
        return Err(request_ended().into());
    }
    ctx.audit(entry(
        Some(&user.id),
        "remote_work.pair.approve",
        Some(&id),
        json!({"name": waits.client_name, "rights": rights.as_str()}),
    ))
    .await;
    rw.host.changed();
    Ok(Json(rw.host_view(true).await?))
}

async fn deny(
    State(ctx): Ctx,
    Extension(auth): Who,
    Path(id): Path<Id>,
) -> ApiResult<Json<HostView>> {
    let user = at_this_mac(&auth)?;
    let rw = ctx.remote_work();
    if !rw.store.decide_pairing(&id, false).await? {
        return Err(request_ended().into());
    }
    let action = "remote_work.pair.deny";
    ctx.audit(entry(Some(&user.id), action, Some(&id), json!({})))
        .await;
    rw.host.changed();
    Ok(Json(rw.host_view(true).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClientReq {
    can_work: Option<bool>,
    can_control: Option<bool>,
}

async fn change_client(
    State(ctx): Ctx,
    Extension(auth): Who,
    Path(id): Path<Id>,
    Json(req): Json<ClientReq>,
) -> ApiResult<Json<HostView>> {
    // Taking a right is for the owner anywhere, giving one for someone here.
    let user = if req.can_work == Some(true) || req.can_control == Some(true) {
        at_this_mac(&auth)?
    } else {
        not_on_a_phone(&auth)?
    };
    let rw = ctx.remote_work();
    let (client, now) = rw
        .set_client_rights(&id, req.can_work, req.can_control)
        .await?;
    ctx.audit(entry(
        Some(&user.id),
        "remote_work.client.rights",
        Some(&id),
        json!({"name": client.name, "rights": now.as_str()}),
    ))
    .await;
    Ok(Json(rw.host_view(on_mac()).await?))
}

// ---- this Mac, controlled by others ------------------------------------------------

/// Ends the session, and lets nobody in until someone here allows it. The one
/// thing that must always work, so every person may, from anywhere.
async fn stop_control(State(ctx): Ctx, Extension(auth): Who) -> ApiResult<Json<HostView>> {
    let user = person(&auth)?;
    let rw = ctx.remote_work();
    let done = rw.screens.stop().await;
    let e = entry(
        Some(&user.id),
        "remote_work.control.stop",
        None,
        json!({"in": "otto"}),
    );
    ctx.audit(e).await;
    rw.host.changed();
    done?;
    let here = not_on_a_phone(&auth).is_ok() && on_mac();
    Ok(Json(rw.host_view(here).await?))
}

async fn allow_control(State(ctx): Ctx, Extension(auth): Who) -> ApiResult<Json<HostView>> {
    let user = at_this_screen(&auth)?;
    let rw = ctx.remote_work();
    rw.screens.allow().await?;
    ctx.audit(entry(
        Some(&user.id),
        "remote_work.control.allow",
        None,
        json!({}),
    ))
    .await;
    rw.host.changed();
    Ok(Json(rw.host_view(true).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MacosReq {
    what: Ask,
}

/// Opens System Settings at the right place on this Mac. macOS decides.
async fn ask_macos(
    State(ctx): Ctx,
    Extension(auth): Who,
    Json(req): Json<MacosReq>,
) -> ApiResult<Json<Value>> {
    at_this_screen(&auth)?;
    ctx.remote_work().screens.ask(req.what).await?;
    Ok(Json(json!({"ok": true})))
}

async fn remove_client(
    State(ctx): Ctx,
    Extension(auth): Who,
    Path(id): Path<Id>,
) -> ApiResult<Json<HostView>> {
    let user = not_on_a_phone(&auth)?;
    let rw = ctx.remote_work();
    let name = rw.remove_client(&id).await?;
    let detail = json!({"name": name});
    ctx.audit(entry(
        Some(&user.id),
        "remote_work.client.remove",
        Some(&id),
        detail,
    ))
    .await;
    Ok(Json(rw.host_view(on_mac()).await?))
}

async fn stop_job(
    State(ctx): Ctx,
    Extension(auth): Who,
    Path(id): Path<Id>,
) -> ApiResult<Json<Value>> {
    let user = person(&auth)?;
    ctx.remote_work().worker.stop(&id).await?;
    ctx.audit(entry(
        Some(&user.id),
        "remote_work.job.stop",
        Some(&id),
        json!({}),
    ))
    .await;
    Ok(Json(json!({"ok": true})))
}

// ---- computers --------------------------------------------------------------------

async fn computers(State(ctx): Ctx, Extension(auth): Who) -> ApiResult<Json<Vec<Computer>>> {
    owner(&auth)?;
    Ok(Json(ctx.remote_work().control.computers().await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AskReq {
    address: String,
    fingerprint: Option<String>,
    name: Option<String>,
}

async fn ask(
    State(ctx): Ctx,
    Extension(auth): Who,
    Json(req): Json<AskReq>,
) -> ApiResult<Json<Asking>> {
    let user = not_on_a_phone(&auth)?;
    let asking = ctx
        .remote_work()
        .ask(
            &req.address,
            req.fingerprint.as_deref(),
            req.name.as_deref(),
            &user.id,
        )
        .await?;
    let detail = json!({"name": asking.name, "address": asking.address});
    ctx.audit(entry(
        Some(&user.id),
        "remote_work.computer.ask",
        None,
        detail,
    ))
    .await;
    Ok(Json(asking))
}

async fn asking(
    State(ctx): Ctx,
    Extension(auth): Who,
    Path(id): Path<Id>,
) -> ApiResult<Json<Asking>> {
    owner(&auth)?;
    Ok(Json(ctx.remote_work().asking(&id)?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfirmReq {
    /// Whether both screens show the same code.
    matches: bool,
}

/// The second yes: nothing is ever sent to a computer without it.
async fn confirm(
    State(ctx): Ctx,
    Extension(auth): Who,
    Path(id): Path<Id>,
    Json(req): Json<ConfirmReq>,
) -> ApiResult<Json<Asking>> {
    let user = not_on_a_phone(&auth)?;
    let asking = ctx.remote_work().asker.answer(&id, req.matches)?;
    let detail = json!({
        "name": asking.name, "address": asking.address, "matches": req.matches,
    });
    ctx.audit(entry(
        Some(&user.id),
        "remote_work.computer.confirm",
        Some(&id),
        detail,
    ))
    .await;
    Ok(Json(asking))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChangeReq {
    name: Option<String>,
    address: Option<String>,
}

async fn change_computer(
    State(ctx): Ctx,
    Extension(auth): Who,
    Path(id): Path<Id>,
    Json(req): Json<ChangeReq>,
) -> ApiResult<Json<Value>> {
    let user = not_on_a_phone(&auth)?;
    let rw = ctx.remote_work();
    let was = rw
        .store
        .computer(&id)
        .await?
        .ok_or_else(|| Error::NotFound("this computer is not in the list".into()))?;
    let name = req.name.map_or(was.name, |n| clean_name(&n));
    // Another address is safe to accept: the pinned key must answer there.
    let address = match req.address {
        Some(a) => clean_address(&a)?,
        None => was.address,
    };
    rw.store.set_computer(&id, &name, &address).await?;
    let detail = json!({"name": name, "address": address});
    ctx.audit(entry(
        Some(&user.id),
        "remote_work.computer.change",
        Some(&id),
        detail,
    ))
    .await;
    rw.host.changed();
    Ok(Json(json!({"ok": true})))
}

async fn remove_computer(
    State(ctx): Ctx,
    Extension(auth): Who,
    Path(id): Path<Id>,
) -> ApiResult<Json<Value>> {
    let user = not_on_a_phone(&auth)?;
    let name = ctx.remote_work().remove_computer(&id).await?;
    let detail = json!({"name": name});
    ctx.audit(entry(
        Some(&user.id),
        "remote_work.computer.remove",
        Some(&id),
        detail,
    ))
    .await;
    Ok(Json(json!({"ok": true})))
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ScreenReq {
    /// End the session of the computer that controls it now.
    #[serde(default)]
    take_over: bool,
}

/// The answer names the session only. Its key goes to this Mac's app.
async fn open_screen(
    State(ctx): Ctx,
    Extension(auth): Who,
    Path(id): Path<Id>,
    Json(req): Json<ScreenReq>,
) -> ApiResult<Json<ScreenSession>> {
    let user = at_this_screen(&auth)?;
    Ok(Json(
        ctx.remote_work()
            .screens
            .open_there(&id, req.take_over, &user.id)
            .await?,
    ))
}

async fn close_screen(
    State(ctx): Ctx,
    Extension(auth): Who,
    Path((id, session)): Path<(Id, Id)>,
) -> ApiResult<Json<Value>> {
    at_this_screen(&auth)?;
    ctx.remote_work().screens.close_there(&id, &session);
    Ok(Json(json!({"ok": true})))
}

async fn nearby(State(ctx): Ctx, Extension(auth): Who) -> ApiResult<Json<Vec<Nearby>>> {
    owner(&auth)?;
    Ok(Json(ctx.remote_work().nearby().await?))
}

// ---- runs ---------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PreviewReq {
    folder: String,
}

async fn preview(
    State(ctx): Ctx,
    Extension(auth): Who,
    Json(req): Json<PreviewReq>,
) -> ApiResult<Json<SendPreview>> {
    // It reads any folder's file names, so it is not for agents.
    not_on_a_phone(&auth)?;
    Ok(Json(ctx.remote_work().control.preview(&req.folder).await?))
}

#[derive(Deserialize)]
struct RunsQuery {
    limit: Option<u32>,
}

async fn runs(
    State(ctx): Ctx,
    Extension(auth): Who,
    Query(q): Query<RunsQuery>,
) -> ApiResult<Json<Vec<Run>>> {
    owner(&auth)?;
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    let mut runs = ctx.remote_work().control.runs(limit).await?;
    if request_is_agent() {
        runs.retain(|r| r.by_agent);
    }
    Ok(Json(runs))
}

/// A run the caller may read. What a person ran, and what it printed, is not
/// for agents.
async fn readable(ctx: &Arc<dyn RemoteWorkCtx>, id: &str) -> Result<Run, Error> {
    let run = ctx.remote_work().control.run(id).await?;
    if request_is_agent() && !run.by_agent {
        return Err(Error::Forbidden(
            "an agent can read only a run that an agent started".into(),
        ));
    }
    Ok(run)
}

async fn start(
    State(ctx): Ctx,
    Extension(auth): Who,
    Json(req): Json<StartRun>,
) -> ApiResult<(StatusCode, Json<Run>)> {
    let user = not_on_a_phone(&auth)?;
    let run = ctx.remote_work().control.start(&user.id, req).await?;
    let detail = json!({
        "folder": run.folder,
        "command": run.command,
        "computer": run.computer_name,
        "by_agent": run.by_agent,
    });
    ctx.audit(entry(
        Some(&user.id),
        "remote_work.run",
        Some(&run.id),
        detail,
    ))
    .await;
    Ok((StatusCode::CREATED, Json(run)))
}

async fn run(State(ctx): Ctx, Extension(auth): Who, Path(id): Path<Id>) -> ApiResult<Json<Run>> {
    owner(&auth)?;
    Ok(Json(readable(&ctx, &id).await?))
}

async fn remove_run(
    State(ctx): Ctx,
    Extension(auth): Who,
    Path(id): Path<Id>,
) -> ApiResult<Json<Value>> {
    not_on_a_phone(&auth)?;
    ctx.remote_work().control.remove(&id).await?;
    Ok(Json(json!({"ok": true})))
}

#[derive(Deserialize)]
struct OutputQuery {
    #[serde(default)]
    offset: u64,
    #[serde(default)]
    wait: u64,
    known: Option<String>,
}

async fn output(
    State(ctx): Ctx,
    Extension(auth): Who,
    Path(id): Path<Id>,
    Query(q): Query<OutputQuery>,
) -> ApiResult<Json<OutputPiece>> {
    owner(&auth)?;
    readable(&ctx, &id).await?;
    let wait = Duration::from_secs(q.wait);
    Ok(Json(
        ctx.remote_work()
            .control
            .output(&id, q.offset, q.known.as_deref(), wait)
            .await?,
    ))
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct CancelReq {
    /// Stop waiting for a computer that does not answer; the command may still
    /// run there.
    #[serde(default)]
    give_up: bool,
}

async fn cancel(
    State(ctx): Ctx,
    Extension(auth): Who,
    Path(id): Path<Id>,
    Json(req): Json<CancelReq>,
) -> ApiResult<Json<Run>> {
    let user = owner(&auth)?;
    let control = &ctx.remote_work().control;
    // An agent may end what an agent started, and nothing a person did.
    if request_is_agent() && (req.give_up || !control.run(&id).await?.by_agent) {
        return Err(Error::Forbidden(
            "an agent can cancel only a run that an agent started".into(),
        )
        .into());
    }
    let run = control.cancel(&id, req.give_up).await?;
    let detail = json!({"give_up": req.give_up, "agent": request_is_agent()});
    ctx.audit(entry(
        Some(&user.id),
        "remote_work.run.cancel",
        Some(&id),
        detail,
    ))
    .await;
    Ok(Json(run))
}

async fn result(
    State(ctx): Ctx,
    Extension(auth): Who,
    Path((id, n)): Path<(Id, usize)>,
) -> ApiResult<Response> {
    owner(&auth)?;
    readable(&ctx, &id).await?;
    let (path, file) = ctx.remote_work().control.result(&id, n).await?;
    file_body(&path, &file).await
}

/// A result file as a download: never shown in place, whatever is in it.
pub(crate) async fn file_body(path: &FsPath, file: &ResultFile) -> ApiResult<Response> {
    let open = tokio::fs::File::open(path)
        .await
        .map_err(|_| Error::NotFound("this result file was removed".into()))?;
    let bytes = open
        .metadata()
        .await
        .map_err(|e| Error::Internal(format!("result file: {e}")))?
        .len();
    let chunks = futures_util::stream::unfold(open, |mut f| async move {
        let mut buf = vec![0u8; 64 * 1024];
        match f.read(&mut buf).await {
            Ok(0) => None,
            Ok(n) => {
                buf.truncate(n);
                Some((Ok::<_, std::io::Error>(buf), f))
            }
            Err(e) => Some((Err(e), f)),
        }
    });
    let mut resp = Body::from_stream(chunks).into_response();
    let h = resp.headers_mut();
    h.insert(header::CONTENT_LENGTH, bytes.into());
    let fixed = [
        (header::CONTENT_TYPE, "application/octet-stream"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::CACHE_CONTROL, "no-store"),
    ];
    for (k, v) in fixed {
        h.insert(k, HeaderValue::from_static(v));
    }
    let name = file.path.rsplit('/').next().unwrap_or("result");
    if let Ok(v) = HeaderValue::from_str(&attachment(name)) {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
    Ok(resp)
}

/// `Content-Disposition` with an ASCII name and, when it differs, the real one.
fn attachment(name: &str) -> String {
    let plain: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "-_. ".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    if plain == name {
        return format!("attachment; filename=\"{plain}\"");
    }
    let coded: String = name
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_.".contains(&b) {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect();
    format!("attachment; filename=\"{plain}\"; filename*=UTF-8''{coded}")
}

#[cfg(test)]
mod unit {
    use super::attachment;

    #[test]
    fn a_file_name_cannot_break_the_header() {
        assert_eq!(attachment("a b.zip"), "attachment; filename=\"a b.zip\"");
        assert_eq!(
            attachment("a\"\r\nx: é"),
            "attachment; filename=\"a___x_ _\"; filename*=UTF-8''a%22%0D%0Ax%3A%20%C3%A9"
        );
    }
}
