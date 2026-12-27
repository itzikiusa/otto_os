//! `/remote-work/worker/*`: what another Mac may ask of this one.
//!
//! These routes sit outside Otto's own sign-in. Four check first, on
//! every one of them:
//!
//! 1. the request came straight to the TLS listener ([`direct_only`]): not
//!    through Tailscale's or Cloudflare's proxy, which end the TLS connection
//!    themselves and would leave the pin without a meaning;
//! 2. pairing answers only while this Mac runs work or may be controlled, and
//!    yields a token only after a person here said yes;
//! 3. everything else needs a worker token, looked up in its own table: a
//!    sign-in, API or phone token does not open these routes, and this token
//!    opens no other;
//! 4. every row, folder and file is found through the token's computer.
//!
//! A computer has two rights, each given by itself: running commands
//! ([`commands_only`]) and controlling this Mac (`screen`).

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{ConnectInfo, DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{header, HeaderMap};
use axum::middleware::{from_fn, from_fn_with_state, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Extension, Json, Router};
use otto_core::Error;
use serde::Deserialize;
use serde_json::json;

use crate::ident::{sha256_hex, TOKEN_PREFIX};
use crate::routes::{entry, file_body, ApiErr, ApiResult};
use crate::store::ClientRow;
use crate::types::{
    JobOutput, JobView, PairPoll, PairPolled, PairReveal, PairRevealed, PairStart, PairStarted,
    RepoHead, ScreenAsk, ScreenOpened, StatusAnswer, SubmitJob, WorkerStatus,
};
use crate::RemoteWorkCtx;

type Ctx = State<Arc<dyn RemoteWorkCtx>>;

/// The address a request came from.
#[derive(Clone, Copy)]
struct Peer(IpAddr);

pub fn public_router(ctx: Arc<dyn RemoteWorkCtx>) -> Router {
    let pairing = Router::new()
        .route("/remote-work/worker/pair/start", post(pair_start))
        .route("/remote-work/worker/pair/reveal", post(pair_reveal))
        .route("/remote-work/worker/pair/poll", post(pair_poll))
        .layer(DefaultBodyLimit::max(4 * 1024));
    let commands = Router::new()
        .route("/remote-work/worker/repos/{repo}", get(head))
        .route("/remote-work/worker/repos/{repo}/pack", post(pack))
        .route("/remote-work/worker/jobs", post(submit))
        .route("/remote-work/worker/jobs/{id}", get(output))
        .route("/remote-work/worker/jobs/{id}/cancel", post(cancel))
        .route("/remote-work/worker/jobs/{id}/results/{n}", get(result))
        .route_layer(from_fn_with_state(ctx.clone(), commands_only));
    let work = Router::new()
        .route("/remote-work/worker/status", get(status))
        .route("/remote-work/worker/screen", post(open_screen))
        .route("/remote-work/worker/screen/{session}", delete(close_screen))
        .route("/remote-work/worker/me", delete(leave))
        .merge(commands)
        // The pack is a stream with its own limit; nothing else here is large.
        .layer(DefaultBodyLimit::max(256 * 1024))
        .route_layer(from_fn_with_state(ctx.clone(), signed_in));
    pairing
        .merge(work)
        .route_layer(from_fn(direct_only))
        .with_state(ctx)
}

/// Headers a proxy in front of the loopback listener adds.
const PROXIED: &[&str] = &[
    "x-forwarded-for",
    "x-forwarded-host",
    "forwarded",
    "cf-connecting-ip",
    "cf-ray",
    "tailscale-user-login",
    "tailscale-funnel-request",
];

/// Whether a request reached this daemon without a proxy in between.
fn is_direct(peer: Option<SocketAddr>, headers: &HeaderMap, uri: &axum::http::Uri) -> bool {
    let Some(peer) = peer else {
        return false; // unknown is not direct
    };
    if PROXIED.iter().any(|h| headers.contains_key(*h)) {
        return false;
    }
    if !peer.ip().to_canonical().is_loopback() {
        return true;
    }
    // A proxy on this Mac speaks for someone else under that one's host name.
    let host = headers
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .map(str::to_string)
        .or_else(|| uri.authority().map(|a| a.to_string()))
        .unwrap_or_default();
    let host = host.rsplit_once(':').map_or(host.as_str(), |(h, _)| h);
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host == "localhost" || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

async fn direct_only(mut req: Request, next: Next) -> Response {
    let peer = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|c| c.0);
    match peer {
        Some(p) if is_direct(peer, req.headers(), req.uri()) => {
            req.extensions_mut().insert(Peer(p.ip().to_canonical()));
            next.run(req).await
        }
        _ => ApiErr(Error::Forbidden(
            "remote work needs a direct connection to Otto's network listener, not a proxy or \
             tunnel"
                .into(),
        ))
        .into_response(),
    }
}

/// The computer behind the worker token, or 401.
async fn signed_in(State(ctx): Ctx, mut req: Request, next: Next) -> Response {
    let rw = ctx.remote_work();
    let Some(Peer(ip)) = req.extensions().get::<Peer>().copied() else {
        return ApiErr(Error::Unauthorized).into_response();
    };
    if let Err(e) = rw.asked.check_wrong(ip) {
        return ApiErr(e).into_response();
    }
    let token = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .filter(|t| t.starts_with(TOKEN_PREFIX));
    let client = match token {
        None => None,
        Some(t) => match rw
            .store
            .client_by_token(&sha256_hex(t.as_bytes()), &ip.to_string())
            .await
        {
            Ok(c) => c,
            Err(e) => return ApiErr(e).into_response(),
        },
    };
    let Some(client) = client else {
        rw.asked.count_wrong(ip);
        return ApiErr(Error::Unauthorized).into_response();
    };
    req.extensions_mut().insert(client);
    next.run(req).await
}

/// A computer that may only control this Mac runs nothing here.
async fn commands_only(
    State(ctx): Ctx,
    Extension(client): Extension<ClientRow>,
    req: Request,
    next: Next,
) -> Response {
    if !client.can_work {
        return ApiErr(Error::Forbidden(format!(
            "{} lets this Mac control it, not run commands there",
            ctx.remote_work().host.computer_name()
        )))
        .into_response();
    }
    next.run(req).await
}

// ---- pairing ------------------------------------------------------------------

async fn pair_start(
    State(ctx): Ctx,
    Extension(Peer(ip)): Extension<Peer>,
    Json(req): Json<PairStart>,
) -> ApiResult<Json<PairStarted>> {
    Ok(Json(ctx.remote_work().asked.start(req, ip).await?))
}

async fn pair_reveal(
    State(ctx): Ctx,
    Extension(Peer(ip)): Extension<Peer>,
    Json(req): Json<PairReveal>,
) -> ApiResult<Json<PairRevealed>> {
    let id = req.pairing_id.clone();
    let out = ctx.remote_work().asked.reveal(req, ip).await?;
    let mut e = entry(None, "remote_work.pair.asked", Some(&id), json!({}));
    e.ip = Some(ip.to_string());
    ctx.audit(e).await;
    Ok(Json(out))
}

async fn pair_poll(
    State(ctx): Ctx,
    Extension(Peer(ip)): Extension<Peer>,
    Json(req): Json<PairPoll>,
) -> ApiResult<Json<PairPolled>> {
    let id = req.pairing_id.clone();
    let out = ctx.remote_work().asked.poll(req, ip).await?;
    if out.token.is_some() {
        let mut e = entry(None, "remote_work.pair.done", Some(&id), json!({}));
        e.ip = Some(ip.to_string());
        ctx.audit(e).await;
    }
    Ok(Json(out))
}

// ---- work ---------------------------------------------------------------------

async fn status(
    State(ctx): Ctx,
    Extension(client): Extension<ClientRow>,
) -> ApiResult<Json<StatusAnswer>> {
    let rw = ctx.remote_work();
    let work = if client.can_work && rw.store.host().await.enabled {
        rw.worker.status().await?
    } else {
        // No commands for this one: `max_jobs` 0 says so. Also when everything is
        // turned off here: a "no" would read as if this Mac was removed.
        WorkerStatus {
            name: rw.host.computer_name(),
            os: std::env::consts::OS.into(),
            arch: std::env::consts::ARCH.into(),
            load: rw.host.load().await,
            ..WorkerStatus::default()
        }
    };
    Ok(Json(StatusAnswer {
        work,
        control: Some(rw.screens.control_for(&client).await),
        addresses: Some(rw.host.own_addresses().await),
    }))
}

/// The key in the answer goes to the app of the Mac that asks. It is in no log
/// and in no audit row.
async fn open_screen(
    State(ctx): Ctx,
    Extension(Peer(ip)): Extension<Peer>,
    Extension(client): Extension<ClientRow>,
    Json(req): Json<ScreenAsk>,
) -> ApiResult<Json<ScreenOpened>> {
    Ok(Json(
        ctx.remote_work()
            .screens
            .open_here(&client, ip, &req)
            .await?,
    ))
}

async fn close_screen(
    State(ctx): Ctx,
    Extension(client): Extension<ClientRow>,
    Path(session): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    ctx.remote_work().screens.close_here(&client.id, &session);
    Ok(Json(json!({"ok": true})))
}

async fn head(
    State(ctx): Ctx,
    Extension(client): Extension<ClientRow>,
    Path(repo): Path<String>,
) -> ApiResult<Json<RepoHead>> {
    let head = ctx.remote_work().worker.head(&client.id, &repo).await?;
    Ok(Json(RepoHead { head }))
}

#[derive(Deserialize)]
struct PackQuery {
    commit: String,
}

async fn pack(
    State(ctx): Ctx,
    Extension(client): Extension<ClientRow>,
    Path(repo): Path<String>,
    Query(q): Query<PackQuery>,
    body: Body,
) -> ApiResult<Json<RepoHead>> {
    ctx.remote_work()
        .worker
        .receive(&client.id, &repo, &q.commit, body.into_data_stream())
        .await?;
    Ok(Json(RepoHead {
        head: Some(q.commit),
    }))
}

async fn submit(
    State(ctx): Ctx,
    Extension(client): Extension<ClientRow>,
    Json(req): Json<SubmitJob>,
) -> ApiResult<Json<JobView>> {
    let detail = json!({"client": client.name, "repo": req.repo_name, "command": req.command});
    let id = req.id.clone();
    let job = ctx.remote_work().worker.submit(&client.id, req).await?;
    let mut e = entry(None, "remote_work.job", Some(&id), detail);
    e.ip = client.last_ip;
    ctx.audit(e).await;
    Ok(Json(job))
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
    Extension(client): Extension<ClientRow>,
    Path(id): Path<String>,
    Query(q): Query<OutputQuery>,
) -> ApiResult<Json<JobOutput>> {
    let wait = Duration::from_secs(q.wait);
    Ok(Json(
        ctx.remote_work()
            .worker
            .output(&client.id, &id, q.offset, q.known.as_deref(), wait)
            .await?,
    ))
}

async fn cancel(
    State(ctx): Ctx,
    Extension(client): Extension<ClientRow>,
    Path(id): Path<String>,
) -> ApiResult<Json<JobView>> {
    Ok(Json(
        ctx.remote_work().worker.cancel(&client.id, &id).await?,
    ))
}

async fn result(
    State(ctx): Ctx,
    Extension(client): Extension<ClientRow>,
    Path((id, n)): Path<(String, usize)>,
) -> ApiResult<Response> {
    let (path, file) = ctx.remote_work().worker.result(&client.id, &id, n).await?;
    file_body(&path, &file).await
}

/// The other computer removed this one: its rights end here too.
async fn leave(
    State(ctx): Ctx,
    Extension(client): Extension<ClientRow>,
) -> ApiResult<Json<serde_json::Value>> {
    ctx.remote_work().remove_client(&client.id).await?;
    let mut e = entry(
        None,
        "remote_work.client.left",
        Some(&client.id),
        json!({"name": client.name}),
    );
    e.ip = client.last_ip;
    ctx.audit(e).await;
    Ok(Json(json!({"ok": true})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_proxied_request_is_not_direct() {
        let uri = "/x".parse().unwrap();
        let at = |ip: &str| Some(SocketAddr::new(ip.parse().unwrap(), 5000));
        let headers = |pairs: &[(&'static str, &str)]| {
            let mut h = HeaderMap::new();
            for (k, v) in pairs {
                h.insert(*k, v.parse().unwrap());
            }
            h
        };
        let lan = headers(&[("host", "192.168.1.20:7701")]);
        assert!(is_direct(at("192.168.1.9"), &lan, &uri));
        assert!(is_direct(at("::ffff:192.168.1.9"), &lan, &uri));
        let local = headers(&[("host", "127.0.0.1:7701")]);
        assert!(is_direct(at("127.0.0.1"), &local, &uri));
        // tailscaled and cloudflared connect from this Mac.
        for h in [
            headers(&[("host", "mac.tail1.ts.net")]),
            headers(&[("host", "otto.example.com")]),
            headers(&[("host", "127.0.0.1:7700"), ("cf-connecting-ip", "9.9.9.9")]),
            headers(&[
                ("host", "127.0.0.1:7700"),
                ("x-forwarded-for", "100.64.0.9"),
            ]),
            headers(&[]),
        ] {
            assert!(!is_direct(at("127.0.0.1"), &h, &uri), "{h:?}");
        }
        assert!(!is_direct(None, &lan, &uri));
    }
}
