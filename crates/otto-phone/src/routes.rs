//! `/phone/*` REST routes (contract: docs/contracts/api.md → *Phone access*).
//!
//! Who may call what:
//!
//! * **Owner routes** (status, devices) — a person's own credential: not an
//!   agent session / MCP / share token, not a paired phone's device token, not
//!   an impersonation overlay.
//! * **On-the-Mac routes** (serve on/off, create / read / approve / deny a
//!   pairing) — the owner rule AND, when the daemon can see the peer, a
//!   request from this Mac itself (`PeerKind::Local`): a password login from
//!   a phone cannot approve phones. Serve on/off additionally needs root.
//! * **Phone routes** (`/phone/pair/claim`, `/phone/pair/poll`) — public, but
//!   only from a tailnet peer (`PeerKind::Tailnet`) or through Otto's own
//!   Cloudflare tunnel (`PeerKind::Tunnel`); rate-limited per peer.
//!   The code travels in the POST body, so it never lands in a URL log.
//! * `/phone/device/me` — any credential: "am I a paired phone?" / unpair me.
//!
//! Audit: `phone.serve.{on,off}`, `phone.tunnel.{setup,on,off,remove}`,
//! `phone.pair.{create,claim,refused,approve,deny}`,
//! `phone.device.{paired,rename,revoke,revoke_all,unpair}`. Codes, secrets and
//! tokens are never written to the audit log or tracing.

use std::collections::{hash_map::DefaultHasher, HashMap};
use std::hash::Hasher;
use std::net::IpAddr;
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::{Duration, Instant};

use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Extension, Json, Router};
use otto_core::api::Problem;
use otto_core::auth::{root_authority, AuthContext};
use otto_core::domain::User;
use otto_core::peer::{PeerKind, RequestPeer};
use otto_core::phone::{
    validate_next_route, PairClaimResult, PairPollResult, PairVia, PairingCreated, PairingView,
    PhoneAccessStatus, PhoneDevice, PhoneTunnel,
};
use otto_core::{Error, Id};
use otto_rbac::devices::{DevicesRepo, PollOutcome};
use otto_state::audit::NewAuditEntry;
use serde::Deserialize;
use serde_json::json;

use crate::throttle::Throttle;
use crate::{tailscale, PhoneCtx};

/// Error → JSON `Problem`, plus a 429 for the throttle.
pub enum PhoneErr {
    Api(Error),
    RateLimited(u64),
}

impl From<Error> for PhoneErr {
    fn from(e: Error) -> Self {
        PhoneErr::Api(e)
    }
}

fn format_retry_wait(secs: u64) -> String {
    let secs = secs.max(1);
    if secs < 60 {
        return format!(
            "too many attempts — wait {secs} second{}",
            if secs == 1 { "" } else { "s" }
        );
    }
    let mins = secs.div_ceil(60);
    format!(
        "too many attempts — wait about {mins} minute{}",
        if mins == 1 { "" } else { "s" }
    )
}

impl IntoResponse for PhoneErr {
    fn into_response(self) -> Response {
        let retry_after = match &self {
            PhoneErr::RateLimited(secs) => Some((*secs).max(1)),
            PhoneErr::Api(_) => None,
        };
        let (status, code, message) = match self {
            PhoneErr::RateLimited(secs) => (
                StatusCode::TOO_MANY_REQUESTS,
                "rate_limited".to_string(),
                format_retry_wait(secs),
            ),
            PhoneErr::Api(e) => {
                let status = match &e {
                    Error::NotFound(_) => StatusCode::NOT_FOUND,
                    Error::Unauthorized => StatusCode::UNAUTHORIZED,
                    Error::Forbidden(_) => StatusCode::FORBIDDEN,
                    Error::Conflict(_) => StatusCode::CONFLICT,
                    Error::Invalid(_) => StatusCode::BAD_REQUEST,
                    Error::PayloadTooLarge(_) => StatusCode::PAYLOAD_TOO_LARGE,
                    Error::UnsupportedMedia(_) => StatusCode::UNSUPPORTED_MEDIA_TYPE,
                    Error::Upstream(_) => StatusCode::BAD_GATEWAY,
                    Error::Internal(_) => {
                        tracing::error!(error = %e, "phone route internal error");
                        StatusCode::INTERNAL_SERVER_ERROR
                    }
                };
                (status, e.code().to_string(), e.public_message())
            }
        };
        let mut resp = (status, Json(Problem { code, message })).into_response();
        if let Some(secs) = retry_after {
            if let Ok(val) = HeaderValue::from_str(&secs.to_string()) {
                resp.headers_mut().insert(header::RETRY_AFTER, val);
            }
        }
        resp
    }
}

type PResult<T> = Result<T, PhoneErr>;

/// Owner routes: `/phone/status`, `/phone/serve`, pairings, devices, device/me.
pub fn protected_router(ctx: Arc<dyn PhoneCtx>) -> Router {
    Router::new()
        .route("/phone/status", get(status))
        .route("/phone/serve", post(serve))
        .route(
            "/phone/tunnel",
            get(tunnel).put(set_up_tunnel).delete(remove_tunnel),
        )
        .route("/phone/tunnel/enable", post(turn_tunnel))
        .route("/phone/tunnel/check", post(check_tunnel))
        .route("/phone/pairings", post(create_pairing))
        .route("/phone/pairings/{id}", get(get_pairing))
        .route("/phone/pairings/{id}/approve", post(approve))
        .route("/phone/pairings/{id}/deny", post(deny))
        .route("/phone/devices", get(list_devices))
        .route(
            "/phone/devices/{id}",
            patch(rename_device).delete(revoke_device),
        )
        .route("/phone/devices/revoke-all", post(revoke_all))
        .route("/phone/device/me", get(device_me).delete(unpair_me))
        .with_state(ctx)
}

/// Phone-side public routes (no bearer): claim + poll.
pub fn public_router(ctx: Arc<dyn PhoneCtx>) -> Router {
    Router::new()
        .route("/phone/pair/claim", post(claim))
        .route("/phone/pair/poll", post(poll))
        .with_state(ctx)
}

// ---------------------------------------------------------------------------
// Guards
// ---------------------------------------------------------------------------

/// A person's own, non-phone, non-impersonated credential.
fn require_owner<'a>(ctx: &dyn PhoneCtx, auth: &'a AuthContext) -> PResult<&'a User> {
    if auth.device_id.is_some() {
        return Err(Error::Forbidden(
            "a paired phone cannot manage Phone access — use Otto on your Mac".into(),
        )
        .into());
    }
    if !ctx.is_human(auth) {
        return Err(Error::Forbidden(
            "an agent, MCP or share credential cannot manage Phone access — \
             a person signed in to Otto must do this"
                .into(),
        )
        .into());
    }
    if auth.real_user.id != auth.effective_user.id {
        return Err(
            Error::Forbidden("Phone access is not available while impersonating".into()).into(),
        );
    }
    Ok(&auth.effective_user)
}

/// The owner rule, on this Mac (when the peer is known).
fn require_on_mac<'a>(ctx: &dyn PhoneCtx, auth: &'a AuthContext) -> PResult<&'a User> {
    let user = require_owner(ctx, auth)?;
    if otto_core::auth::request_peer().is_some_and(|p| p.kind != PeerKind::Local) {
        return Err(Error::Forbidden(
            "pairing phones and changing Phone access is done in Otto on your Mac".into(),
        )
        .into());
    }
    Ok(user)
}

fn on_mac() -> bool {
    otto_core::auth::request_peer().is_none_or(|p| p.kind == PeerKind::Local)
}

/// A public phone route's peer: the tailnet or Otto's own tunnel (fail closed
/// when unknown).
fn phone_peer() -> PResult<RequestPeer> {
    match otto_core::auth::request_peer() {
        Some(p) if matches!(p.kind, PeerKind::Tailnet | PeerKind::Tunnel) => {
            match Throttle::global().check(p.ip) {
                Ok(()) => Ok(p),
                Err(retry_after) => Err(PhoneErr::RateLimited(retry_after)),
            }
        }
        _ => Err(Error::Forbidden(
            "pairing only works over Tailscale or Otto's own tunnel: scan the code on your Mac \
             again"
                .into(),
        )
        .into()),
    }
}

fn entry(
    user: Option<&Id>,
    action: &str,
    target: Option<&str>,
    detail: serde_json::Value,
) -> NewAuditEntry {
    NewAuditEntry {
        user_id: user.cloned(),
        action: action.into(),
        target: target.map(str::to_string),
        detail: Some(detail),
        ip: otto_core::auth::request_peer().map(|p| p.ip.to_string()),
    }
}

// ---------------------------------------------------------------------------
// Owner / on-the-Mac handlers
// ---------------------------------------------------------------------------

async fn status(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
) -> PResult<Json<PhoneAccessStatus>> {
    let user = require_owner(ctx.as_ref(), &auth)?;
    let mut st = tailscale::status(ctx.tailscale().as_ref()).await;
    st.can_manage = root_authority(user) && on_mac();
    st.tunnel_url = ctx.tunnel().url();
    Ok(Json(st))
}

/// Root, on this Mac: who decides that the internet may knock.
fn require_tunnel_owner<'a>(ctx: &dyn PhoneCtx, auth: &'a AuthContext) -> PResult<&'a User> {
    let user = require_on_mac(ctx, auth)?;
    if !root_authority(user) {
        return Err(Error::Forbidden("the tunnel requires root".into()).into());
    }
    Ok(user)
}

async fn tunnel_view(ctx: &dyn PhoneCtx, can_manage: bool) -> PResult<Json<PhoneTunnel>> {
    let mut v = ctx.tunnel().view().await?;
    v.can_manage = can_manage;
    Ok(Json(v))
}

async fn tunnel(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
) -> PResult<Json<PhoneTunnel>> {
    let user = require_owner(ctx.as_ref(), &auth)?;
    tunnel_view(ctx.as_ref(), root_authority(user) && on_mac()).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TunnelReq {
    hostname: String,
    #[serde(default)]
    token: Option<String>,
}

async fn set_up_tunnel(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<TunnelReq>,
) -> PResult<Json<PhoneTunnel>> {
    let user = require_tunnel_owner(ctx.as_ref(), &auth)?;
    let token = req.token.as_deref().filter(|t| !t.trim().is_empty());
    ctx.tunnel().set_up(&req.hostname, token).await?;
    let view = tunnel_view(ctx.as_ref(), true).await?;
    ctx.audit(entry(
        Some(&user.id),
        "phone.tunnel.setup",
        view.hostname.as_deref(),
        json!({ "new_token": token.is_some() }),
    ))
    .await;
    Ok(view)
}

async fn turn_tunnel(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<ServeReq>,
) -> PResult<Json<PhoneTunnel>> {
    let user = require_tunnel_owner(ctx.as_ref(), &auth)?;
    ctx.tunnel().turn(req.enabled).await?;
    let view = tunnel_view(ctx.as_ref(), true).await?;
    let action = if req.enabled {
        "phone.tunnel.on"
    } else {
        "phone.tunnel.off"
    };
    ctx.audit(entry(
        Some(&user.id),
        action,
        view.hostname.as_deref(),
        json!({}),
    ))
    .await;
    Ok(view)
}

async fn check_tunnel(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
) -> PResult<Json<PhoneTunnel>> {
    require_tunnel_owner(ctx.as_ref(), &auth)?;
    ctx.tunnel().check().await?;
    tunnel_view(ctx.as_ref(), true).await
}

async fn remove_tunnel(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
) -> PResult<StatusCode> {
    let user = require_tunnel_owner(ctx.as_ref(), &auth)?;
    ctx.tunnel().forget().await?;
    ctx.audit(entry(
        Some(&user.id),
        "phone.tunnel.remove",
        None,
        json!({}),
    ))
    .await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct ServeReq {
    enabled: bool,
}

async fn serve(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<ServeReq>,
) -> PResult<Json<PhoneAccessStatus>> {
    let user = require_on_mac(ctx.as_ref(), &auth)?;
    if !root_authority(user) {
        return Err(Error::Forbidden("turning Phone access on or off requires root".into()).into());
    }
    let cli = ctx.tailscale();
    let res = if req.enabled {
        tailscale::enable(cli.as_ref()).await
    } else {
        tailscale::disable(cli.as_ref()).await
    };
    let action = if req.enabled {
        "phone.serve.on"
    } else {
        "phone.serve.off"
    };
    match res {
        Ok(mut st) => {
            let url = st.serving.as_ref().map(|s| s.url.clone());
            ctx.audit(entry(
                Some(&user.id),
                action,
                url.as_deref(),
                json!({ "ok": true }),
            ))
            .await;
            st.can_manage = true;
            Ok(Json(st))
        }
        Err(e) => {
            ctx.audit(entry(
                Some(&user.id),
                action,
                None,
                json!({ "ok": false, "error": e }),
            ))
            .await;
            Err(Error::Upstream(e).into())
        }
    }
}

#[derive(Deserialize, Default)]
struct CreatePairingReq {
    #[serde(default)]
    next: Option<String>,
    /// Unset: Tailscale when it serves Otto, else the tunnel.
    #[serde(default)]
    via: Option<PairVia>,
}

/// The address the phone will open.
async fn phone_url(ctx: &dyn PhoneCtx, via: Option<PairVia>) -> Result<String, Error> {
    if via != Some(PairVia::Tunnel) {
        if let Ok(Some(s)) = tailscale::serving_only(ctx.tailscale().as_ref()).await {
            return Ok(s.url);
        }
    }
    let off = "Phone access is off — turn it on in Settings → Phone access";
    match via {
        Some(PairVia::Tailscale) => Err(Error::Conflict(off.into())),
        Some(PairVia::Tunnel) => ctx
            .tunnel()
            .url()
            .ok_or_else(|| Error::Conflict("the tunnel is not connected".into())),
        None => ctx
            .tunnel()
            .url()
            .ok_or_else(|| Error::Conflict(off.into())),
    }
}

async fn create_pairing(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
    body: Option<Json<CreatePairingReq>>,
) -> PResult<Json<PairingCreated>> {
    let user = require_on_mac(ctx.as_ref(), &auth)?;
    let req = body.map(|Json(b)| b).unwrap_or_default();
    let next = match req.next.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
        None => None,
        Some(n) => Some(
            validate_next_route(n)
                .ok_or_else(|| Error::Invalid("next must be a session or thread route".into()))?,
        ),
    };
    let base = phone_url(ctx.as_ref(), req.via).await?;
    let repo = DevicesRepo::new(ctx.pool());
    let (id, code, expires_at) = repo.create_pairing(&user.id, next.as_deref()).await?;
    let mut url = format!("{}/#/pair/{code}", base.trim_end_matches('/'));
    if let Some(n) = next.as_deref().filter(|n| !n.is_empty()) {
        url.push('/');
        url.push_str(n);
    }
    ctx.audit(entry(
        Some(&user.id),
        "phone.pair.create",
        Some(&id),
        json!({ "next": next }),
    ))
    .await;
    Ok(Json(PairingCreated {
        id,
        code,
        url,
        expires_at,
    }))
}

async fn get_pairing(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Id>,
) -> PResult<Json<PairingView>> {
    let user = require_on_mac(ctx.as_ref(), &auth)?;
    Ok(Json(
        DevicesRepo::new(ctx.pool()).pairing(&user.id, &id).await?,
    ))
}

async fn decide(
    ctx: Arc<dyn PhoneCtx>,
    auth: AuthContext,
    id: Id,
    approve: bool,
) -> PResult<Json<PairingView>> {
    let user = require_on_mac(ctx.as_ref(), &auth)?;
    let view = DevicesRepo::new(ctx.pool())
        .decide(&user.id, &id, approve)
        .await?;
    let action = if approve {
        "phone.pair.approve"
    } else {
        "phone.pair.deny"
    };
    ctx.audit(entry(
        Some(&user.id),
        action,
        Some(&id),
        json!({ "device_label": view.device_label, "peer_ip": view.peer_ip }),
    ))
    .await;
    Ok(Json(view))
}

async fn approve(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Id>,
) -> PResult<Json<PairingView>> {
    decide(ctx, auth, id, true).await
}

async fn deny(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Id>,
) -> PResult<Json<PairingView>> {
    decide(ctx, auth, id, false).await
}

async fn list_devices(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
) -> PResult<Json<Vec<PhoneDevice>>> {
    let user = require_owner(ctx.as_ref(), &auth)?;
    Ok(Json(
        DevicesRepo::new(ctx.pool()).list(&user.id, None).await?,
    ))
}

#[derive(Deserialize)]
struct RenameReq {
    name: String,
}

async fn rename_device(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Id>,
    Json(req): Json<RenameReq>,
) -> PResult<Json<PhoneDevice>> {
    let user = require_owner(ctx.as_ref(), &auth)?;
    let d = DevicesRepo::new(ctx.pool())
        .rename(&user.id, &id, &req.name)
        .await?;
    ctx.audit(entry(
        Some(&user.id),
        "phone.device.rename",
        Some(&id),
        json!({ "name": d.name }),
    ))
    .await;
    Ok(Json(d))
}

async fn revoke_device(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Id>,
) -> PResult<StatusCode> {
    let user = require_owner(ctx.as_ref(), &auth)?;
    if !DevicesRepo::new(ctx.pool()).revoke(&user.id, &id).await? {
        return Err(Error::NotFound("device not found".into()).into());
    }
    ctx.audit(entry(
        Some(&user.id),
        "phone.device.revoke",
        Some(&id),
        json!({}),
    ))
    .await;
    Ok(StatusCode::NO_CONTENT)
}

async fn revoke_all(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
) -> PResult<Json<serde_json::Value>> {
    let user = require_owner(ctx.as_ref(), &auth)?;
    let n = DevicesRepo::new(ctx.pool()).revoke_all(&user.id).await?;
    ctx.audit(entry(
        Some(&user.id),
        "phone.device.revoke_all",
        None,
        json!({ "revoked": n }),
    ))
    .await;
    Ok(Json(json!({ "revoked": n })))
}

async fn device_me(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
) -> PResult<Json<serde_json::Value>> {
    let device = match &auth.device_id {
        Some(id) => {
            DevicesRepo::new(ctx.pool())
                .device(&auth.real_user.id, id, Some(id))
                .await?
        }
        None => None,
    };
    Ok(Json(json!({ "device": device })))
}

async fn unpair_me(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
) -> PResult<StatusCode> {
    let id = auth
        .device_id
        .clone()
        .ok_or_else(|| Error::Invalid("this credential is not a paired phone".into()))?;
    DevicesRepo::new(ctx.pool())
        .revoke(&auth.real_user.id, &id)
        .await?;
    ctx.audit(entry(
        Some(&auth.real_user.id),
        "phone.device.unpair",
        Some(&id),
        json!({}),
    ))
    .await;
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------------------
// Public phone handlers
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct CachedClaim {
    at: Instant,
    result: PairClaimResult,
}

const CLAIM_CACHE_TTL: Duration = Duration::from_secs(120);
const CLAIM_CACHE_MAX: usize = 256;

type ClaimReplayCache = StdMutex<HashMap<(IpAddr, u64, String), CachedClaim>>;

fn claim_replay_cache() -> &'static ClaimReplayCache {
    static CACHE: OnceLock<ClaimReplayCache> = OnceLock::new();
    CACHE.get_or_init(|| StdMutex::new(HashMap::new()))
}

fn code_digest(code: &str) -> u64 {
    let mut h = DefaultHasher::new();
    h.write(code.as_bytes());
    h.finish()
}

fn lookup_cached_claim(ip: IpAddr, code: &str, nonce: &str) -> Option<PairClaimResult> {
    let key = (ip, code_digest(code), nonce.to_string());
    let mut guard = claim_replay_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    guard.retain(|_, v| v.at.elapsed() < CLAIM_CACHE_TTL);
    guard.get(&key).map(|v| v.result.clone())
}

fn store_cached_claim(ip: IpAddr, code: &str, nonce: &str, result: &PairClaimResult) {
    let mut guard = claim_replay_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    guard.retain(|_, v| v.at.elapsed() < CLAIM_CACHE_TTL);
    if guard.len() >= CLAIM_CACHE_MAX {
        return;
    }
    guard.insert(
        (ip, code_digest(code), nonce.to_string()),
        CachedClaim {
            at: Instant::now(),
            result: result.clone(),
        },
    );
}

#[derive(Deserialize)]
struct ClaimReq {
    code: String,
    #[serde(default)]
    claim_nonce: Option<String>,
}

async fn claim(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    headers: HeaderMap,
    Json(req): Json<ClaimReq>,
) -> PResult<Json<PairClaimResult>> {
    let peer = phone_peer()?;
    let ua = headers
        .get(axum::http::header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.chars().take(400).collect::<String>());
    let label = crate::ua::device_label(ua.as_deref().unwrap_or(""));
    let code = req.code.trim();
    let claim_nonce = req
        .claim_nonce
        .as_deref()
        .map(str::trim)
        .filter(|n| n.len() >= 16 && n.len() <= 128 && n.is_ascii());
    let well_formed = code.len() == 64 && code.bytes().all(|b| b.is_ascii_hexdigit());
    if well_formed {
        if let Some(nonce) = claim_nonce {
            // Replay of the same (peer, code, nonce): hand back the same
            // pairing. Never `poll` here — a poll of an approved pairing
            // consumes it and mints the device token, which this response
            // would discard; the phone's own poll reports the true state
            // (pending / approved / denied / expired).
            if let Some(cached) = lookup_cached_claim(peer.ip, code, nonce) {
                return Ok(Json(cached));
            }
        }
    }
    let res = if well_formed {
        DevicesRepo::new(ctx.pool())
            .claim(code, &label, ua.as_deref(), &peer.ip.to_string())
            .await
    } else {
        Err(Error::NotFound("invalid or expired pairing code".into()))
    };
    match res {
        Ok(c) => {
            ctx.audit(entry(
                None,
                "phone.pair.claim",
                Some(&c.pairing_id),
                json!({ "device_label": label }),
            ))
            .await;
            let result = PairClaimResult {
                pairing_id: c.pairing_id,
                poll_secret: c.poll_secret,
                confirm_code: c.confirm_code,
                expires_at: c.expires_at,
            };
            if let Some(nonce) = claim_nonce {
                store_cached_claim(peer.ip, code, nonce, &result);
            }
            Ok(Json(result))
        }
        Err(e @ Error::NotFound(_)) => {
            Throttle::global().fail(peer.ip);
            ctx.audit(entry(
                None,
                "phone.pair.refused",
                None,
                json!({ "device_label": label }),
            ))
            .await;
            Err(e.into())
        }
        Err(e) => Err(e.into()),
    }
}

#[derive(Deserialize)]
struct PollReq {
    pairing_id: Id,
    poll_secret: String,
}

async fn poll(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Json(req): Json<PollReq>,
) -> PResult<Json<PairPollResult>> {
    let peer = phone_peer()?;
    let res = DevicesRepo::new(ctx.pool())
        .poll(&req.pairing_id, &req.poll_secret)
        .await;
    let out = match res {
        Err(e @ Error::NotFound(_)) => {
            Throttle::global().fail(peer.ip);
            return Err(e.into());
        }
        Err(e) => return Err(e.into()),
        Ok(o) => o,
    };
    let simple = |s: &str| PairPollResult {
        status: s.into(),
        token: None,
        next: None,
        device: None,
    };
    Ok(Json(match out {
        PollOutcome::Pending => simple("pending"),
        PollOutcome::Denied => simple("denied"),
        PollOutcome::Expired => simple("expired"),
        PollOutcome::Approved {
            token,
            next,
            device,
        } => {
            ctx.audit(entry(
                None,
                "phone.device.paired",
                Some(&device.id),
                json!({ "pairing_id": req.pairing_id, "name": device.name }),
            ))
            .await;
            // The token below is handed out once: telling the Mac's open page
            // must never cost the phone its answer.
            match DevicesRepo::new(ctx.pool()).owner_of(&device.id).await {
                Ok(Some(owner)) => ctx.devices_changed(&owner),
                Ok(None) => {}
                Err(e) => tracing::warn!("phone paired, but its owner was not told: {e}"),
            }
            PairPollResult {
                status: "approved".into(),
                token: Some(token),
                next,
                device: Some(*device),
            }
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tailscale::fake::FakeCli;
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use otto_core::auth::BoxFuture;
    use otto_state::DbPool;
    use tower::ServiceExt;

    /// Nothing is kept, so no token is ever there.
    struct NoSecrets;
    impl otto_core::secrets::SecretStore for NoSecrets {
        fn put(&self, _: &str, _: &str) -> otto_core::Result<()> {
            Ok(())
        }
        fn get(&self, _: &str) -> otto_core::Result<Option<String>> {
            Ok(None)
        }
        fn delete(&self, _: &str) -> otto_core::Result<()> {
            Ok(())
        }
    }

    #[derive(Clone)]
    struct Ctx {
        pool: DbPool,
        cli: Arc<FakeCli>,
        told: Arc<StdMutex<Vec<Id>>>,
        tunnel: Arc<crate::tunnel::Tunnel>,
        /// The devices table goes away right after a phone was paired.
        lose_devices: Arc<std::sync::atomic::AtomicBool>,
    }

    impl PhoneCtx for Ctx {
        fn pool(&self) -> DbPool {
            self.pool.clone()
        }
        fn tailscale(&self) -> Arc<dyn tailscale::TailscaleCli> {
            self.cli.clone()
        }
        fn tunnel(&self) -> &Arc<crate::tunnel::Tunnel> {
            &self.tunnel
        }
        fn is_human(&self, auth: &AuthContext) -> bool {
            auth.managed_session_id.is_none() && !auth.mcp_only && auth.scope.is_none()
        }
        fn audit(&self, entry: NewAuditEntry) -> BoxFuture<'_, ()> {
            Box::pin(async move {
                // Codes / secrets / tokens must never reach the audit log.
                let text = serde_json::to_string(&entry.detail).unwrap();
                assert!(
                    !text.contains("poll_secret") && !text.contains("token\""),
                    "{text}"
                );
                let paired = entry.action == "phone.device.paired";
                let _ = otto_state::AuditRepo::new(self.pool.clone())
                    .insert(entry)
                    .await;
                if paired && self.lose_devices.load(std::sync::atomic::Ordering::SeqCst) {
                    sqlx::query("ALTER TABLE phone_devices RENAME TO phone_devices_gone")
                        .execute(&self.pool)
                        .await
                        .unwrap();
                }
            })
        }
        fn devices_changed(&self, owner: &Id) {
            self.told.lock().unwrap().push(owner.clone());
        }
    }

    const SERVED: &str = r#"{"TCP":{"443":{"HTTPS":true}},"Web":{"mac.tail1.ts.net:443":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:7700"}}}}}"#;

    async fn setup(serve: &str) -> (Ctx, otto_core::domain::User) {
        let opts = sqlx::sqlite::SqliteConnectOptions::new()
            .in_memory(true)
            .foreign_keys(true);
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .unwrap();
        otto_state::migrator().run(&pool).await.unwrap();
        let user = otto_core::domain::User {
            id: otto_core::new_id(),
            username: "owner".into(),
            display_name: "Owner".into(),
            is_root: true,
            disabled: false,
            created_at: chrono::Utc::now(),
        };
        sqlx::query("INSERT INTO users (id, username, password_hash, display_name, is_root, created_at) VALUES (?, 'owner', 'h', 'Owner', 1, ?)")
            .bind(&user.id)
            .bind(user.created_at.to_rfc3339())
            .execute(&pool)
            .await
            .unwrap();
        // Keep the daemon port the fake answers for stable.
        let pool: DbPool = pool.into();
        let ctx = Ctx {
            tunnel: crate::tunnel::Tunnel::with_program(
                pool.clone(),
                Arc::new(NoSecrets),
                7700,
                Some("/nonexistent/cloudflared".into()),
                || {},
            ),
            pool,
            cli: Arc::new(FakeCli::new(
                &serve.replace("7700", &tailscale::daemon_port().to_string()),
            )),
            told: Default::default(),
            lose_devices: Default::default(),
        };
        (ctx, user)
    }

    fn peer(kind: PeerKind, ip: &str) -> RequestPeer {
        RequestPeer {
            ip: ip.parse().unwrap(),
            kind,
        }
    }

    /// Run one request through the owner router as `auth`, from `p`.
    async fn call(
        ctx: &Ctx,
        auth: Option<AuthContext>,
        p: Option<RequestPeer>,
        method: &str,
        uri: &str,
        body: serde_json::Value,
    ) -> (StatusCode, serde_json::Value) {
        let ctx: Arc<dyn PhoneCtx> = Arc::new(ctx.clone());
        let app = protected_router(ctx.clone()).merge(public_router(ctx));
        let mut req = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json")
            .header(
                "user-agent",
                "Mozilla/5.0 (iPhone; CPU iPhone OS 18_1) Version/18.1 Mobile Safari/604.1",
            )
            .body(Body::from(body.to_string()))
            .unwrap();
        if let Some(a) = auth {
            req.extensions_mut().insert(a);
        }
        let fut = app.oneshot(req);
        let resp = match p {
            Some(p) => otto_core::auth::with_request_peer(p, fut).await,
            None => fut.await,
        }
        .unwrap();
        let status = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
        )
    }

    fn person(u: &otto_core::domain::User) -> AuthContext {
        AuthContext::automation(u, "test")
    }

    fn local() -> Option<RequestPeer> {
        Some(peer(PeerKind::Local, "127.0.0.1"))
    }

    #[tokio::test]
    async fn full_pairing_flow_lands_on_next() {
        let (ctx, u) = setup(SERVED).await;
        let (s, created) = call(
            &ctx,
            Some(person(&u)),
            local(),
            "POST",
            "/phone/pairings",
            json!({"next": "threads/T1"}),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{created}");
        let code = created["code"].as_str().unwrap().to_string();
        assert_eq!(
            created["url"].as_str().unwrap(),
            format!("https://mac.tail1.ts.net/#/pair/{code}/threads/T1")
        );
        let id = created["id"].as_str().unwrap().to_string();
        let phone = Some(peer(PeerKind::Tailnet, "100.111.7.125"));
        let (s, claimed) = call(
            &ctx,
            None,
            phone.clone(),
            "POST",
            "/phone/pair/claim",
            json!({"code": code}),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{claimed}");
        // The Mac sees the same confirmation code + the phone's label/ip.
        let (_, view) = call(
            &ctx,
            Some(person(&u)),
            local(),
            "GET",
            &format!("/phone/pairings/{id}"),
            json!({}),
        )
        .await;
        assert_eq!(view["status"], "claimed");
        assert_eq!(view["confirm_code"], claimed["confirm_code"]);
        assert_eq!(view["device_label"], "iPhone · Safari");
        assert_eq!(view["peer_ip"], "100.111.7.125");
        let poll_body =
            json!({"pairing_id": claimed["pairing_id"], "poll_secret": claimed["poll_secret"]});
        let (_, p) = call(
            &ctx,
            None,
            phone.clone(),
            "POST",
            "/phone/pair/poll",
            poll_body.clone(),
        )
        .await;
        assert_eq!(p["status"], "pending");
        assert!(ctx.told.lock().unwrap().is_empty(), "nothing is paired yet");
        let (s, _) = call(
            &ctx,
            Some(person(&u)),
            local(),
            "POST",
            &format!("/phone/pairings/{id}/approve"),
            json!({}),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let (_, p) = call(
            &ctx,
            None,
            phone.clone(),
            "POST",
            "/phone/pair/poll",
            poll_body.clone(),
        )
        .await;
        assert_eq!(p["status"], "approved");
        assert_eq!(p["next"], "threads/T1");
        // The owner's open Phone access page is told about the new phone.
        assert_eq!(*ctx.told.lock().unwrap(), std::slice::from_ref(&u.id));
        let token = p["token"].as_str().unwrap();
        assert_eq!(token.len(), 64);
        // The device token signs the phone in.
        let dev = otto_rbac::AuthRepo::new(ctx.pool.clone());
        let dctx =
            otto_core::auth::with_request_peer(phone.clone().unwrap(), dev.authenticate(token))
                .await
                .unwrap();
        assert!(dctx.device_id.is_some());
        // device/me for the phone; null for the Mac.
        let (_, me) = call(
            &ctx,
            Some(dctx.clone()),
            phone.clone(),
            "GET",
            "/phone/device/me",
            json!({}),
        )
        .await;
        assert_eq!(me["device"]["current"], true);
        let (_, me) = call(
            &ctx,
            Some(person(&u)),
            local(),
            "GET",
            "/phone/device/me",
            json!({}),
        )
        .await;
        assert!(me["device"].is_null());
        // A replayed poll gets no second token.
        let (_, p) = call(&ctx, None, phone, "POST", "/phone/pair/poll", poll_body).await;
        assert!(p.get("token").is_none());
    }

    /// The token is minted and handed out once, so a failed owner lookup must
    /// not turn that answer into an error.
    #[tokio::test]
    async fn full_pairing_survives_a_failed_owner_lookup() {
        let (ctx, u) = setup(SERVED).await;
        ctx.lose_devices
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let mac = || (Some(person(&u)), local());
        let phone = || Some(peer(PeerKind::Tailnet, "100.111.7.126"));
        let (a, p) = mac();
        let (_, created) = call(&ctx, a, p, "POST", "/phone/pairings", json!({})).await;
        let code = json!({"code": created["code"]});
        let (s, claimed) = call(&ctx, None, phone(), "POST", "/phone/pair/claim", code).await;
        assert_eq!(s, StatusCode::OK, "{claimed}");
        let approve = format!(
            "/phone/pairings/{}/approve",
            created["id"].as_str().unwrap()
        );
        let (a, p) = mac();
        let (s, _) = call(&ctx, a, p, "POST", &approve, json!({})).await;
        assert_eq!(s, StatusCode::OK);
        let poll =
            json!({"pairing_id": claimed["pairing_id"], "poll_secret": claimed["poll_secret"]});
        let (s, paired) = call(&ctx, None, phone(), "POST", "/phone/pair/poll", poll).await;
        assert_eq!(s, StatusCode::OK, "{paired}");
        assert_eq!(paired["token"].as_str().map(str::len), Some(64));
        assert!(ctx.told.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn phone_cannot_approve_create_or_manage() {
        let (ctx, u) = setup(SERVED).await;
        let mut dev = person(&u);
        dev.device_id = Some("D1".into());
        let phone = Some(peer(PeerKind::Tailnet, "100.111.7.125"));
        for (m, uri) in [
            ("POST", "/phone/pairings"),
            ("POST", "/phone/pairings/X/approve"),
            ("POST", "/phone/serve"),
            ("GET", "/phone/devices"),
            ("GET", "/phone/status"),
            ("POST", "/phone/devices/revoke-all"),
        ] {
            let (s, _) = call(
                &ctx,
                Some(dev.clone()),
                phone.clone(),
                m,
                uri,
                json!({"enabled": true}),
            )
            .await;
            assert_eq!(s, StatusCode::FORBIDDEN, "{m} {uri}");
        }
        // A password login from the phone (human, not a device) still cannot
        // create or approve pairings: that happens on the Mac.
        let (s, _) = call(
            &ctx,
            Some(person(&u)),
            phone,
            "POST",
            "/phone/pairings",
            json!({}),
        )
        .await;
        assert_eq!(s, StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn agent_share_and_mcp_credentials_cannot_create_or_approve() {
        let (ctx, u) = setup(SERVED).await;
        let mut agent = person(&u);
        agent.managed_session_id = Some("S1".into());
        let mut mcp = person(&u);
        mcp.mcp_only = true;
        let mut share = person(&u);
        share.scope = Some(otto_core::auth::SessionScope {
            session_id: "S1".into(),
            role: otto_core::domain::WorkspaceRole::Editor,
            otp_pending: false,
        });
        let mut imp = person(&u);
        imp.real_user.id = "admin".into();
        for a in [agent, mcp, share, imp] {
            let (s, _) = call(
                &ctx,
                Some(a.clone()),
                local(),
                "POST",
                "/phone/pairings",
                json!({}),
            )
            .await;
            assert_eq!(s, StatusCode::FORBIDDEN);
            let (s, _) = call(
                &ctx,
                Some(a),
                local(),
                "POST",
                "/phone/pairings/X/approve",
                json!({}),
            )
            .await;
            assert_eq!(s, StatusCode::FORBIDDEN);
        }
    }

    #[tokio::test]
    async fn the_tunnel_is_changed_by_root_at_this_mac_only() {
        let (ctx, user) = setup(SERVED).await;
        let local = || Some(peer(PeerKind::Local, "127.0.0.1"));
        let writes = [
            (
                "PUT",
                "/phone/tunnel",
                json!({"hostname": "otto.example.com"}),
            ),
            ("DELETE", "/phone/tunnel", json!({})),
            ("POST", "/phone/tunnel/enable", json!({"enabled": true})),
            ("POST", "/phone/tunnel/check", json!({})),
        ];
        let mut agent = person(&user);
        agent.managed_session_id = Some("s1".into());
        let mut phone = person(&user);
        phone.device_id = Some("d1".into());
        let mut guest = user.clone();
        guest.is_root = false;
        for (m, uri, body) in writes {
            for (who, from) in [
                (person(&user), Some(peer(PeerKind::Tailnet, "100.111.7.1"))),
                (person(&user), Some(peer(PeerKind::Tunnel, "203.0.113.1"))),
                (person(&user), Some(peer(PeerKind::Other, "192.168.1.5"))),
                (agent.clone(), local()),
                (phone.clone(), local()),
                (person(&guest), local()),
            ] {
                let (s, _) = call(&ctx, Some(who), from, m, uri, body.clone()).await;
                assert_eq!(s, StatusCode::FORBIDDEN, "{m} {uri}");
            }
        }
        // Off, and it stays off without a token and a hostname.
        let on = json!({"enabled": true});
        let me = || Some(person(&user));
        let (s, _) = call(&ctx, me(), local(), "POST", "/phone/tunnel/enable", on).await;
        assert_eq!(s, StatusCode::CONFLICT);
        let (s, v) = call(&ctx, me(), local(), "GET", "/phone/tunnel", json!({})).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(v["enabled"], false);
        assert_eq!(v["state"], "off");
        assert_eq!(v["can_manage"], true);
        // A code for the tunnel is not made while it is off.
        let via = json!({"via": "tunnel"});
        let (s, _) = call(&ctx, me(), local(), "POST", "/phone/pairings", via).await;
        assert_eq!(s, StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn a_phone_pairs_through_the_tunnel_and_waits_for_the_mac() {
        let (ctx, user) = setup(SERVED).await;
        let local = || Some(peer(PeerKind::Local, "127.0.0.1"));
        let me = || Some(person(&user));
        let (_, made) = call(&ctx, me(), local(), "POST", "/phone/pairings", json!({})).await;
        let phone = || Some(peer(PeerKind::Tunnel, "203.0.113.77"));
        let code = json!({"code": made["code"]});
        let (s, c) = call(&ctx, None, phone(), "POST", "/phone/pair/claim", code).await;
        assert_eq!(s, StatusCode::OK);
        let ask = json!({"pairing_id": c["pairing_id"], "poll_secret": c["poll_secret"]});
        let poll = || call(&ctx, None, phone(), "POST", "/phone/pair/poll", ask.clone());
        let (_, p) = poll().await;
        assert_eq!(p["status"], "pending");
        assert!(
            p.get("token").is_none(),
            "no token before a person approves"
        );
        // Not even the owner's own login approves it from outside.
        let id = made["id"].as_str().unwrap();
        let uri = format!("/phone/pairings/{id}/approve");
        let (s, _) = call(&ctx, me(), phone(), "POST", &uri, json!({})).await;
        assert_eq!(s, StatusCode::FORBIDDEN);
        let (s, _) = call(&ctx, me(), local(), "POST", &uri, json!({})).await;
        assert_eq!(s, StatusCode::OK);
        let (_, p) = poll().await;
        assert_eq!(p["status"], "approved");
        assert!(p["token"].is_string());
    }

    #[tokio::test]
    async fn non_tailnet_peers_cannot_claim() {
        let (ctx, u) = setup(SERVED).await;
        let (_, created) = call(
            &ctx,
            Some(person(&u)),
            local(),
            "POST",
            "/phone/pairings",
            json!({}),
        )
        .await;
        let code = created["code"].as_str().unwrap();
        for p in [
            None,
            Some(peer(PeerKind::Other, "192.168.1.5")),
            Some(peer(PeerKind::Other, "203.0.113.9")),
            Some(peer(PeerKind::Local, "127.0.0.1")),
        ] {
            let (s, _) = call(
                &ctx,
                None,
                p,
                "POST",
                "/phone/pair/claim",
                json!({"code": code}),
            )
            .await;
            assert_eq!(s, StatusCode::FORBIDDEN);
        }
        // The code is still claimable afterwards: from the tailnet, or through
        // the tunnel Otto runs (below).
        let (s, _) = call(
            &ctx,
            None,
            Some(peer(PeerKind::Tailnet, "100.64.0.7")),
            "POST",
            "/phone/pair/claim",
            json!({"code": code}),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
    }

    #[tokio::test]
    async fn pairing_needs_serving_and_a_valid_next() {
        let (ctx, u) = setup("{}").await;
        let (s, _) = call(
            &ctx,
            Some(person(&u)),
            local(),
            "POST",
            "/phone/pairings",
            json!({}),
        )
        .await;
        assert_eq!(s, StatusCode::CONFLICT);
        let (ctx, u) = setup(SERVED).await;
        let (s, _) = call(
            &ctx,
            Some(person(&u)),
            local(),
            "POST",
            "/phone/pairings",
            json!({"next": "settings/users"}),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let (s, _) = call(
            &ctx,
            Some(person(&u)),
            local(),
            "POST",
            "/phone/pairings",
            json!({"next": "https://evil.example"}),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn bad_codes_are_throttled() {
        let (ctx, _) = setup(SERVED).await;
        let p = Some(peer(PeerKind::Tailnet, "100.99.99.99"));
        for _ in 0..crate::throttle::CLAIM_FAILURES {
            let (s, _) = call(
                &ctx,
                None,
                p.clone(),
                "POST",
                "/phone/pair/claim",
                json!({"code": "ab"}),
            )
            .await;
            assert_eq!(s, StatusCode::NOT_FOUND);
        }
        let (s, _) = call(
            &ctx,
            None,
            p,
            "POST",
            "/phone/pair/claim",
            json!({"code": "ab"}),
        )
        .await;
        assert_eq!(s, StatusCode::TOO_MANY_REQUESTS);
    }

    #[tokio::test]
    async fn claim_with_same_nonce_and_peer_is_idempotent_while_pending() {
        let (ctx, u) = setup(SERVED).await;
        let (_, created) = call(
            &ctx,
            Some(person(&u)),
            local(),
            "POST",
            "/phone/pairings",
            json!({}),
        )
        .await;
        let code = created["code"].as_str().unwrap().to_string();
        let phone = Some(peer(PeerKind::Tailnet, "100.111.7.125"));
        let nonce = "nonce-1234567890abcdef";
        let (s1, c1) = call(
            &ctx,
            None,
            phone.clone(),
            "POST",
            "/phone/pair/claim",
            json!({"code": code, "claim_nonce": nonce}),
        )
        .await;
        assert_eq!(s1, StatusCode::OK);
        let (s2, c2) = call(
            &ctx,
            None,
            phone,
            "POST",
            "/phone/pair/claim",
            json!({"code": code, "claim_nonce": nonce}),
        )
        .await;
        assert_eq!(s2, StatusCode::OK);
        assert_eq!(c1["pairing_id"], c2["pairing_id"]);
        assert_eq!(c1["poll_secret"], c2["poll_secret"]);
        // Different peer IP still fails with 404.
        let (s3, _) = call(
            &ctx,
            None,
            Some(peer(PeerKind::Tailnet, "100.111.7.126")),
            "POST",
            "/phone/pair/claim",
            json!({"code": code, "claim_nonce": nonce}),
        )
        .await;
        assert_eq!(s3, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn claim_retry_after_approval_does_not_consume_the_token() {
        let (ctx, u) = setup(SERVED).await;
        let (_, created) = call(
            &ctx,
            Some(person(&u)),
            local(),
            "POST",
            "/phone/pairings",
            json!({}),
        )
        .await;
        let code = created["code"].as_str().unwrap().to_string();
        let id = created["id"].as_str().unwrap().to_string();
        let phone = Some(peer(PeerKind::Tailnet, "100.111.7.127"));
        let nonce = "nonce-retry-after-approve-1";
        let body = json!({"code": code, "claim_nonce": nonce});
        let (s1, c1) = call(
            &ctx,
            None,
            phone.clone(),
            "POST",
            "/phone/pair/claim",
            body.clone(),
        )
        .await;
        assert_eq!(s1, StatusCode::OK);
        let (s, _) = call(
            &ctx,
            Some(person(&u)),
            local(),
            "POST",
            &format!("/phone/pairings/{id}/approve"),
            json!({}),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        // Lost-response retry of the claim after approval.
        let (s2, c2) = call(&ctx, None, phone.clone(), "POST", "/phone/pair/claim", body).await;
        assert_eq!(s2, StatusCode::OK, "{c2}");
        assert_eq!(c1["pairing_id"], c2["pairing_id"]);
        assert_eq!(c1["poll_secret"], c2["poll_secret"]);
        // The approval is still there for the phone's own poll.
        let (_, p) = call(
            &ctx,
            None,
            phone,
            "POST",
            "/phone/pair/poll",
            json!({"pairing_id": c2["pairing_id"], "poll_secret": c2["poll_secret"]}),
        )
        .await;
        assert_eq!(p["status"], "approved", "{p}");
        assert_eq!(p["token"].as_str().unwrap().len(), 64);
    }

    #[tokio::test]
    async fn serve_toggle_is_root_on_mac_only() {
        let (ctx, mut u) = setup("{}").await;
        u.is_root = false;
        let (s, _) = call(
            &ctx,
            Some(person(&u)),
            local(),
            "POST",
            "/phone/serve",
            json!({"enabled": true}),
        )
        .await;
        assert_eq!(s, StatusCode::FORBIDDEN);
        u.is_root = true;
        let (s, st) = call(
            &ctx,
            Some(person(&u)),
            local(),
            "POST",
            "/phone/serve",
            json!({"enabled": true}),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{st}");
        assert_eq!(st["serving"]["https"], true);
        let (s, st) = call(
            &ctx,
            Some(person(&u)),
            local(),
            "POST",
            "/phone/serve",
            json!({"enabled": false}),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert!(st["serving"].is_null());
    }

    #[tokio::test]
    async fn phone_err_scrubs_internal_and_maps_413_415() {
        use http_body_util::BodyExt;

        async fn decode(err: PhoneErr) -> (StatusCode, serde_json::Value) {
            let resp = err.into_response();
            let status = resp.status();
            let bytes = resp.into_body().collect().await.unwrap().to_bytes();
            (status, serde_json::from_slice(&bytes).unwrap())
        }

        let (st, body) = decode(PhoneErr::Api(Error::Internal(
            "/secret/keychain/path".into(),
        )))
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(body["message"], "internal server error");
        assert!(!body.to_string().contains("/secret"));

        let (st, body) = decode(PhoneErr::Api(Error::internal_public("safe recovery hint"))).await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(body["message"], "safe recovery hint");
        assert!(!body["message"].as_str().unwrap().contains('\0'));

        let (st, _) = decode(PhoneErr::Api(Error::PayloadTooLarge("too big".into()))).await;
        assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE);

        let (st, _) = decode(PhoneErr::Api(Error::UnsupportedMedia("bad mime".into()))).await;
        assert_eq!(st, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    }
}
