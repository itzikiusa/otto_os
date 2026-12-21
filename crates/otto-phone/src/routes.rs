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
//!   only from a tailnet peer (`PeerKind::Tailnet`); rate-limited per peer.
//!   The code travels in the POST body, so it never lands in a URL log.
//! * `/phone/device/me` — any credential: "am I a paired phone?" / unpair me.
//!
//! Audit: `phone.serve.{on,off}`, `phone.pair.{create,claim,refused,approve,deny}`,
//! `phone.device.{paired,rename,revoke,revoke_all,unpair}`. Codes, secrets and
//! tokens are never written to the audit log or tracing.

use std::collections::{hash_map::DefaultHasher, HashMap};
use std::hash::Hasher;
use std::net::IpAddr;
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::{Duration, Instant};

use axum::extract::{Path, Query, State};
use axum::http::header::HeaderName;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Extension, Json, Router};
use otto_core::api::Problem;
use otto_core::auth::{root_authority, AuthContext};
use otto_core::domain::User;
use otto_core::peer::{PeerKind, RequestPeer};
use otto_core::phone::{
    validate_next_route, PairClaimResult, PairPollResult, PairingCreated, PairingView,
    PhoneAccessStatus, PhoneDevice,
};
use otto_core::{Error, Id};
use otto_rbac::devices::{DevicesRepo, PollOutcome};
use otto_state::audit::NewAuditEntry;
use serde::Deserialize;
use serde_json::json;

use crate::budget::{
    pack_triage_bundle, TriageBundle, TriageDecision, TriageEvidenceItem, TriageHistoryItem,
    TriageMode, HEADER_BUDGET_BYTES, HEADER_DEFERRED_BYTES, HEADER_TRANSFER_BYTES,
    HEADER_TRIAGE_MODE,
};
use crate::handoff::{
    AcceptAnswerOutcome, HandoffBinding, HandoffSnapshot, HandoffStore, HandoffSurface,
};
use crate::identity::{
    default_machine_id, verify_machine_headers, MachineIdentity, MachineMismatchError,
};
use crate::mobile_ops::{
    build_compact_change_excerpt, classify_mac_reachability, decode_base64, detect_hostname_change,
    diagnose_pairing_failure, evaluate_invitation_expiry, format_mobile_notification_preview,
    is_device_recently_active, trim_scrollback, ApprovalChangeExcerpt, ComputerDiagnosticRecord,
    DesktopOpenReceipt, DesktopOpenRequest, HostnameChangeGuide, InvitationExpiryForecast,
    MacReachability, MobileOpsStore, NotificationPreviewPolicy, PairingFailureDiagnosis,
    PendingUpload, RecordDiagnosticReq, RevokeImpactPreview, ScrollbackMode, TrimmedScrollback,
    VerifiedConnectionRecord,
};
use crate::throttle::Throttle;
use crate::{tailscale, PhoneCtx};

/// Error → JSON `Problem`, plus a 429 for the throttle and 409 for machine mismatches.
pub enum PhoneErr {
    Api(Error),
    RateLimited(u64),
    MachineMismatch(Box<MachineMismatchError>),
}

impl From<Error> for PhoneErr {
    fn from(e: Error) -> Self {
        PhoneErr::Api(e)
    }
}

impl From<Box<MachineMismatchError>> for PhoneErr {
    fn from(e: Box<MachineMismatchError>) -> Self {
        PhoneErr::MachineMismatch(e)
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
            PhoneErr::Api(_) | PhoneErr::MachineMismatch(_) => None,
        };
        let (status, code, message) = match self {
            PhoneErr::RateLimited(secs) => (
                StatusCode::TOO_MANY_REQUESTS,
                "rate_limited".to_string(),
                format_retry_wait(secs),
            ),
            PhoneErr::MachineMismatch(m) => (
                StatusCode::CONFLICT,
                "machine_identity_mismatch".to_string(),
                m.message,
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

/// Owner & paired-phone routes: `/phone/status`, `/phone/serve`, pairings,
/// devices, device/me, machine identity, desktop↔phone handoffs, and bounded triage.
pub fn protected_router(ctx: Arc<dyn PhoneCtx>) -> Router {
    Router::new()
        .route("/phone/status", get(status))
        .route("/phone/identity", get(machine_identity))
        .route("/phone/reachability", get(mac_reachability))
        .route("/phone/hostname-change", get(hostname_change_guide))
        .route("/phone/serve", post(serve))
        .route("/phone/pairings", post(create_pairing))
        .route("/phone/pairings/{id}", get(get_pairing))
        .route("/phone/pairings/{id}/approve", post(approve))
        .route("/phone/pairings/{id}/deny", post(deny))
        .route("/phone/devices", get(list_devices))
        .route("/phone/devices/verified", get(list_verified_connections))
        .route(
            "/phone/devices/{id}/revoke-preview",
            get(revoke_device_preview),
        )
        .route(
            "/phone/devices/{id}",
            patch(rename_device).delete(revoke_device),
        )
        .route("/phone/devices/revoke-all", post(revoke_all))
        .route("/phone/device/me", get(device_me).delete(unpair_me))
        .route("/phone/handoffs", get(list_handoffs).post(create_handoff))
        .route("/phone/handoffs/resolve", post(resolve_handoff_by_binding))
        .route("/phone/handoffs/by-entity", get(resolve_handoff_by_entity))
        .route("/phone/handoffs/{id}", get(get_handoff))
        .route("/phone/handoffs/{id}/draft", post(save_handoff_draft))
        .route("/phone/handoffs/{id}/answer", post(accept_handoff_answer))
        .route("/phone/triage", get(get_triage))
        .route("/phone/triage/pack", post(pack_triage))
        .route("/phone/scrollback/trim", post(trim_terminal_scrollback))
        .route("/phone/approvals/excerpt", post(approval_change_excerpt))
        .route(
            "/phone/open-on-mac",
            get(list_open_on_mac).post(request_open_on_mac),
        )
        .route("/phone/open-on-mac/{id}/ack", post(ack_open_on_mac))
        .route("/phone/uploads", get(list_uploads).post(create_upload))
        .route("/phone/uploads/{id}/chunk", post(ack_upload_chunk))
        .route("/phone/uploads/{id}/resume", post(resume_upload))
        .route("/phone/uploads/{id}/content", get(get_upload_content))
        .route(
            "/phone/notification-policy",
            get(get_notification_policy).put(put_notification_policy),
        )
        .route(
            "/phone/notification-preview",
            post(format_notification_preview_route),
        )
        .route(
            "/phone/remote-diagnostics",
            get(list_remote_diagnostics).post(record_remote_diagnostic),
        )
        .with_state(ctx)
}

/// Phone-side public routes (no bearer): claim + poll + QR pairing diagnosis + reachability.
pub fn public_router(ctx: Arc<dyn PhoneCtx>) -> Router {
    Router::new()
        .route("/phone/pair/claim", post(claim))
        .route("/phone/pair/poll", post(poll))
        .route("/phone/pair/diagnose", post(diagnose_pairing))
        .route("/phone/pair/reachability", post(pair_reachability))
        .with_state(ctx)
}

// ---------------------------------------------------------------------------
// Guards
// ---------------------------------------------------------------------------

/// A person's own credential OR one of their paired phones (never agent / MCP / share / impersonation).
fn require_owner_or_phone<'a>(ctx: &dyn PhoneCtx, auth: &'a AuthContext) -> PResult<&'a User> {
    if !ctx.is_human(auth) {
        return Err(Error::Forbidden(
            "an agent, MCP or share credential cannot access phone handoffs or triage".into(),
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

/// Resolve this daemon's current machine identity for OT-36.02 verification.
async fn current_machine_identity(ctx: &dyn PhoneCtx) -> MachineIdentity {
    let port = tailscale::daemon_port();
    let serving = tailscale::serving_only(ctx.tailscale().as_ref())
        .await
        .ok()
        .flatten();
    let origin = serving
        .as_ref()
        .map(|s| s.url.clone())
        .unwrap_or_else(|| format!("http://127.0.0.1:{port}"));
    let self_name = serving.as_ref().and_then(|s| {
        s.url
            .strip_prefix("https://")
            .or_else(|| s.url.strip_prefix("http://"))
            .and_then(|rest| rest.split(['/', ':']).next())
            .filter(|h| !h.is_empty())
            .map(str::to_string)
    });
    let machine_id = ctx
        .machine_id()
        .unwrap_or_else(|| default_machine_id(self_name.as_deref(), port));
    MachineIdentity {
        machine_id,
        origin,
        fingerprint: ctx.machine_fingerprint(),
        label: ctx.machine_label(),
    }
}

/// Reject any mutating command carrying `X-Otto-Expected-*` headers that do not match this Mac.
async fn guard_machine_identity(ctx: &dyn PhoneCtx, headers: &HeaderMap) -> PResult<()> {
    let current = current_machine_identity(ctx).await;
    verify_machine_headers(headers, &current)?;
    Ok(())
}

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

/// A public phone route's peer: the tailnet only (fail closed when unknown).
fn tailnet_peer() -> PResult<RequestPeer> {
    match otto_core::auth::request_peer() {
        Some(p) if p.kind == PeerKind::Tailnet => match Throttle::global().check(p.ip) {
            Ok(()) => Ok(p),
            Err(retry_after) => Err(PhoneErr::RateLimited(retry_after)),
        },
        _ => Err(Error::Forbidden(
            "pairing only works from a device on your tailnet (open the link over Tailscale)"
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
    Ok(Json(st))
}

async fn machine_identity(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
) -> PResult<Json<MachineIdentity>> {
    let _user = require_owner_or_phone(ctx.as_ref(), &auth)?;
    let identity = current_machine_identity(ctx.as_ref()).await;
    record_phone_verified_connection(ctx.as_ref(), &auth, &identity).await;
    Ok(Json(identity))
}

async fn record_phone_verified_connection(
    _ctx: &dyn PhoneCtx,
    auth: &AuthContext,
    identity: &MachineIdentity,
) {
    if let Some(device_id) = auth.device_id.clone() {
        let peer_ip = otto_core::auth::request_peer().map(|p| p.ip.to_string());
        let transport = if identity.origin.starts_with("https://") {
            "Tailscale HTTPS"
        } else {
            "Tailscale WireGuard HTTP"
        };
        MobileOpsStore::global()
            .record_verified_connection(device_id, peer_ip, transport, identity);
    }
}

#[derive(Deserialize)]
struct ServeReq {
    enabled: bool,
}

async fn serve(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Json(req): Json<ServeReq>,
) -> PResult<Json<PhoneAccessStatus>> {
    let user = require_on_mac(ctx.as_ref(), &auth)?;
    if !root_authority(user) {
        return Err(Error::Forbidden("turning Phone access on or off requires root".into()).into());
    }
    guard_machine_identity(ctx.as_ref(), &headers).await?;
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
    /// Optional exact task binding (`machine_id`, `workspace_id`, `entity_kind`,
    /// `entity_id`, `revision`) to preserve across phone pairing (OT-36.01).
    #[serde(default)]
    handoff: Option<HandoffBinding>,
    /// Optional pending decision prompt, draft, and required evidence supplied
    /// through the normal phone handoff so compact triage renders the actual
    /// decision on first load instead of a generic placeholder (OT-36.03).
    #[serde(default)]
    prompt_summary: Option<String>,
    #[serde(default)]
    desktop_draft: Option<String>,
    #[serde(default)]
    evidence: Vec<TriageEvidenceItem>,
}

async fn create_pairing(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    body: Option<Json<CreatePairingReq>>,
) -> PResult<Json<PairingCreated>> {
    let user = require_on_mac(ctx.as_ref(), &auth)?;
    guard_machine_identity(ctx.as_ref(), &headers).await?;
    let req = body.map(|Json(b)| b).unwrap_or_default();
    let validated_handoff = match req.handoff {
        Some(binding) => Some(binding.validate()?),
        None => None,
    };
    let next = match req.next.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
        None => match &validated_handoff {
            Some(b) => Some(b.canonical_route()?),
            None => None,
        },
        Some(n) => {
            let valid = validate_next_route(n)
                .ok_or_else(|| Error::Invalid("next must be a session or thread route".into()))?;
            if let Some(b) = &validated_handoff {
                let expected = b.canonical_route()?;
                if valid != expected {
                    return Err(Error::Invalid(
                        "handoff binding route does not match next route".into(),
                    )
                    .into());
                }
            }
            Some(valid)
        }
    };
    let serving = tailscale::serving_only(ctx.tailscale().as_ref())
        .await
        .map_err(|_| {
            Error::Conflict("Phone access is off — turn it on in Settings → Phone access".into())
        })?
        .ok_or_else(|| {
            Error::Conflict("Phone access is off — turn it on in Settings → Phone access".into())
        })?;
    let handoff_snap = match &validated_handoff {
        Some(b) => Some(HandoffStore::global().create_with_evidence(
            &user.id,
            b.clone(),
            req.prompt_summary,
            req.desktop_draft,
            req.evidence,
            crate::handoff::HANDOFF_TTL,
        )?),
        None => None,
    };
    let repo = DevicesRepo::new(ctx.pool());
    let (id, code, expires_at) = repo.create_pairing(&user.id, next.as_deref()).await?;
    let mut url = format!("{}/#/pair/{code}", serving.url.trim_end_matches('/'));
    if let Some(n) = next.as_deref().filter(|n| !n.is_empty()) {
        url.push('/');
        url.push_str(n);
    }
    if let (Some(b), Some(snap)) = (&validated_handoff, &handoff_snap) {
        url.push('?');
        url.push_str(&b.fragment_query(Some(&snap.handoff_id)));
    }
    ctx.audit(entry(
        Some(&user.id),
        "phone.pair.create",
        Some(&id),
        json!({ "next": next, "handoff_id": handoff_snap.as_ref().map(|s| &s.handoff_id) }),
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

#[derive(Deserialize, Default)]
struct ApproveReq {
    /// Optional custom name set by the owner during pairing approval (OT-36.07).
    #[serde(default, alias = "device_name")]
    name: Option<String>,
}

async fn approve(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Id>,
    headers: HeaderMap,
    body: Option<Json<ApproveReq>>,
) -> PResult<Json<PairingView>> {
    let user = require_on_mac(ctx.as_ref(), &auth)?;
    guard_machine_identity(ctx.as_ref(), &headers).await?;
    let custom_name = body
        .and_then(|Json(req)| req.name)
        .and_then(|raw| otto_rbac::devices::clean_device_name(&raw));
    let user_id = user.id.clone();
    // OT-36.07: reserve the owner-chosen name BEFORE committing `approved` in DB
    // so any concurrent phone poll racing the commit always observes the name.
    // Conditional reservation + token-owned rollback guarantees a duplicate retry
    // after a lost response never overwrites or removes the already-committed name.
    let reservation_token = custom_name.as_ref().and_then(|name| {
        MobileOpsStore::global().reserve_approved_name(id.clone(), user_id.clone(), name.clone())
    });
    let mut resp = match decide(ctx, auth, id.clone(), true).await {
        Ok(r) => r,
        Err(e) => {
            if let Some(tok) = reservation_token {
                MobileOpsStore::global().rollback_approved_name(&id, tok);
            }
            return Err(e);
        }
    };
    if let Some(name) = custom_name {
        resp.0.device_label = Some(name);
    }
    Ok(resp)
}

async fn deny(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Id>,
    headers: HeaderMap,
) -> PResult<Json<PairingView>> {
    guard_machine_identity(ctx.as_ref(), &headers).await?;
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
    headers: HeaderMap,
    Json(req): Json<RenameReq>,
) -> PResult<Json<PhoneDevice>> {
    let user = require_owner(ctx.as_ref(), &auth)?;
    guard_machine_identity(ctx.as_ref(), &headers).await?;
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
    headers: HeaderMap,
) -> PResult<StatusCode> {
    let user = require_owner(ctx.as_ref(), &auth)?;
    guard_machine_identity(ctx.as_ref(), &headers).await?;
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
    headers: HeaderMap,
) -> PResult<Json<serde_json::Value>> {
    let user = require_owner(ctx.as_ref(), &auth)?;
    guard_machine_identity(ctx.as_ref(), &headers).await?;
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
            let identity = current_machine_identity(ctx.as_ref()).await;
            record_phone_verified_connection(ctx.as_ref(), &auth, &identity).await;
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
// Desktop ↔ Phone task handoffs (OT-36.01) & bounded triage (OT-36.03)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct CreateHandoffReq {
    binding: HandoffBinding,
    #[serde(default)]
    prompt_summary: Option<String>,
    #[serde(default)]
    desktop_draft: Option<String>,
    #[serde(default)]
    evidence: Vec<TriageEvidenceItem>,
}

async fn create_handoff(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Json(req): Json<CreateHandoffReq>,
) -> PResult<Json<HandoffSnapshot>> {
    let user = require_owner_or_phone(ctx.as_ref(), &auth)?;
    guard_machine_identity(ctx.as_ref(), &headers).await?;
    let snap = HandoffStore::global().create_with_evidence(
        &user.id,
        req.binding,
        req.prompt_summary,
        req.desktop_draft,
        req.evidence,
        crate::handoff::HANDOFF_TTL,
    )?;
    ctx.audit(entry(
        Some(&user.id),
        "phone.handoff.create",
        Some(&snap.handoff_id),
        json!({
            "machine_id": snap.binding.machine_id,
            "workspace_id": snap.binding.workspace_id,
            "entity_kind": snap.binding.entity_kind,
            "entity_id": snap.binding.entity_id,
            "revision": snap.binding.revision,
        }),
    ))
    .await;
    Ok(Json(snap))
}

async fn resolve_handoff_by_binding(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
    Json(binding): Json<HandoffBinding>,
) -> PResult<Json<HandoffSnapshot>> {
    let user = require_owner_or_phone(ctx.as_ref(), &auth)?;
    Ok(Json(
        HandoffStore::global().get_by_binding(&user.id, &binding)?,
    ))
}

#[derive(Deserialize)]
struct ResolveByEntityQuery {
    entity_kind: String,
    entity_id: String,
    #[serde(default)]
    revision: Option<String>,
}

async fn resolve_handoff_by_entity(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
    Query(q): Query<ResolveByEntityQuery>,
) -> PResult<Json<HandoffSnapshot>> {
    let user = require_owner_or_phone(ctx.as_ref(), &auth)?;
    let kind = crate::handoff::HandoffEntityKind::parse(&q.entity_kind)
        .ok_or_else(|| Error::Invalid("entity_kind must be session, thread, or approval".into()))?;
    let snap = HandoffStore::global()
        .find_for_entity(&user.id, kind, &q.entity_id, q.revision.as_deref())
        .ok_or_else(|| Error::NotFound("no active handoff for this entity".into()))?;
    Ok(Json(snap))
}

async fn list_handoffs(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
) -> PResult<Json<Vec<HandoffSnapshot>>> {
    let user = require_owner_or_phone(ctx.as_ref(), &auth)?;
    Ok(Json(HandoffStore::global().list_for_owner(&user.id)))
}

async fn get_handoff(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<String>,
) -> PResult<Json<HandoffSnapshot>> {
    let user = require_owner_or_phone(ctx.as_ref(), &auth)?;
    Ok(Json(HandoffStore::global().get(&user.id, &id)?))
}

#[derive(Deserialize)]
struct SaveDraftReq {
    #[serde(default)]
    surface: Option<HandoffSurface>,
    text: String,
    base_revision: String,
}

async fn save_handoff_draft(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<SaveDraftReq>,
) -> PResult<Json<HandoffSnapshot>> {
    let user = require_owner_or_phone(ctx.as_ref(), &auth)?;
    guard_machine_identity(ctx.as_ref(), &headers).await?;
    let surface = req.surface.unwrap_or(if auth.device_id.is_some() {
        HandoffSurface::Phone
    } else {
        HandoffSurface::Desktop
    });
    let snap = HandoffStore::global().save_draft(
        &user.id,
        &id,
        surface,
        req.text,
        &req.base_revision,
        auth.device_id.clone(),
    )?;
    Ok(Json(snap))
}

#[derive(Deserialize)]
struct AcceptAnswerReq {
    #[serde(default)]
    surface: Option<HandoffSurface>,
    text: String,
    expected_revision: String,
    idempotency_key: String,
}

async fn accept_handoff_answer(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<AcceptAnswerReq>,
) -> PResult<Json<AcceptAnswerOutcome>> {
    let user = require_owner_or_phone(ctx.as_ref(), &auth)?;
    guard_machine_identity(ctx.as_ref(), &headers).await?;
    let surface = req.surface.unwrap_or(if auth.device_id.is_some() {
        HandoffSurface::Phone
    } else {
        HandoffSurface::Desktop
    });
    let outcome = HandoffStore::global().accept_answer(
        &user.id,
        &id,
        surface,
        req.text,
        &req.expected_revision,
        &req.idempotency_key,
    )?;
    ctx.audit(entry(
        Some(&user.id),
        "phone.handoff.answer",
        Some(&id),
        json!({
            "surface": surface,
            "revision": outcome.snapshot.binding.revision,
            "idempotent_replay": outcome.idempotent_replay,
        }),
    ))
    .await;
    Ok(Json(outcome))
}

#[derive(Deserialize, Default)]
struct TriageQuery {
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    budget: Option<usize>,
    #[serde(default)]
    include_history: Option<bool>,
}

#[derive(Deserialize, Default)]
struct PackTriageReq {
    #[serde(default)]
    mode: Option<TriageMode>,
    #[serde(default)]
    budget_bytes: Option<usize>,
    #[serde(default)]
    include_history: bool,
    #[serde(default)]
    decisions: Vec<TriageDecision>,
    #[serde(default)]
    history: Vec<TriageHistoryItem>,
}

fn triage_response(bundle: TriageBundle) -> Response {
    let transferred = bundle.transferred_bytes;
    let budget = bundle.budget_bytes;
    let mode = bundle.mode.as_str();
    let deferred = bundle.deferred_bytes;
    let mut resp = (StatusCode::OK, Json(bundle)).into_response();
    if let Ok(v) = HeaderValue::from_str(&transferred.to_string()) {
        resp.headers_mut()
            .insert(HeaderName::from_static(HEADER_TRANSFER_BYTES), v);
    }
    if let Ok(v) = HeaderValue::from_str(&budget.to_string()) {
        resp.headers_mut()
            .insert(HeaderName::from_static(HEADER_BUDGET_BYTES), v);
    }
    if let Ok(v) = HeaderValue::from_str(mode) {
        resp.headers_mut()
            .insert(HeaderName::from_static(HEADER_TRIAGE_MODE), v);
    }
    if let Ok(v) = HeaderValue::from_str(&deferred.to_string()) {
        resp.headers_mut()
            .insert(HeaderName::from_static(HEADER_DEFERRED_BYTES), v);
    }
    resp
}

async fn get_triage(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
    Query(q): Query<TriageQuery>,
) -> PResult<Response> {
    let user = require_owner_or_phone(ctx.as_ref(), &auth)?;
    let mode = q
        .mode
        .as_deref()
        .and_then(TriageMode::parse)
        .unwrap_or(TriageMode::Compact);
    let include_history = q.include_history.unwrap_or(mode == TriageMode::Full);

    let policy = MobileOpsStore::global().notification_policy(&user.id);
    let identity = current_machine_identity(ctx.as_ref()).await;
    let machine_display = identity.display_name();
    // Build real pending triage decisions from active owner handoffs.
    let handoffs = HandoffStore::global().list_for_owner(&user.id);
    let mut decisions = Vec::new();
    let mut history = Vec::new();
    for h in handoffs {
        if let Some(ans) = &h.accepted_answer {
            history.push(TriageHistoryItem {
                id: h.handoff_id,
                summary: format!(
                    "Resolved {} ({}) on {}",
                    h.binding.entity_id,
                    h.binding.revision,
                    ans.surface.as_str()
                ),
                body: ans.text.clone(),
            });
        } else {
            let mut evidence = h.evidence;
            if !h.merged_draft.is_empty() {
                let full_len = h.merged_draft.len();
                evidence.push(TriageEvidenceItem {
                    kind: "draft".into(),
                    title: if h.has_divergent_drafts {
                        "Preserved desktop & phone drafts".into()
                    } else {
                        "Current draft".into()
                    },
                    summary: format!("Bound to revision {}", h.binding.revision),
                    excerpt: h.merged_draft,
                    byte_len: full_len,
                    full_bytes: full_len,
                    truncated: false,
                });
            }
            let title = h
                .prompt_summary
                .clone()
                .unwrap_or_else(|| format!("Pending {}", h.binding.entity_id));
            let prompt = h
                .prompt_summary
                .unwrap_or_else(|| format!("Continue {} at {}", h.route, h.binding.revision));
            // OT-36.21: apply mobile notification prompt-redaction policy at
            // actual pending triage delivery so mobile clients never leak raw
            // prompt text in previews when hiding is enabled.
            let notification_preview = Some(format_mobile_notification_preview(
                &machine_display,
                &title,
                &prompt,
                &policy,
            ));
            decisions.push(TriageDecision {
                id: h.handoff_id,
                title,
                prompt,
                machine_id: h.binding.machine_id,
                workspace_id: h.binding.workspace_id,
                entity_kind: h.binding.entity_kind.as_str().into(),
                entity_id: h.binding.entity_id,
                revision: h.binding.revision,
                required_evidence: evidence,
                notification_preview,
            });
        }
    }
    let mut bundle = pack_triage_bundle(decisions, history, q.budget, mode, include_history);
    bundle.hide_prompt_text = policy.hide_prompt_text;
    let mut resp = triage_response(bundle);
    resp.headers_mut().insert(
        HeaderName::from_static("x-otto-hide-prompt-preview"),
        HeaderValue::from_static(if policy.hide_prompt_text {
            "true"
        } else {
            "false"
        }),
    );
    Ok(resp)
}

async fn pack_triage(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<PackTriageReq>,
) -> PResult<Response> {
    let _user = require_owner_or_phone(ctx.as_ref(), &auth)?;
    let mode = req.mode.unwrap_or(TriageMode::Compact);
    let bundle = pack_triage_bundle(
        req.decisions,
        req.history,
        req.budget_bytes,
        mode,
        req.include_history,
    );
    Ok(triage_response(bundle))
}

// ---------------------------------------------------------------------------
// Pass 5 mobile reliability handlers (OT-36.05 .. OT-36.25)
// ---------------------------------------------------------------------------

#[derive(Deserialize, Default)]
struct ReachabilityQuery {
    #[serde(default)]
    peer: Option<String>,
    #[serde(default)]
    offline_for_secs: Option<u64>,
    #[serde(default)]
    error: Option<String>,
}

async fn mac_reachability(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
    Query(q): Query<ReachabilityQuery>,
) -> PResult<Json<MacReachability>> {
    let _user = require_owner_or_phone(ctx.as_ref(), &auth)?;
    let (logged_in, peers, err) = tailscale::peer_presence(ctx.tailscale().as_ref()).await;
    let target = q.peer.as_deref().map(|s| s.trim().to_ascii_lowercase());
    let matched = match target.as_deref().filter(|s| !s.is_empty()) {
        Some(want) => peers.iter().find(|p| {
            p.dns_name.to_ascii_lowercase() == want || p.name.to_ascii_lowercase() == want
        }),
        None => peers.first(),
    };
    let merged_err = q.error.as_deref().or(err.as_deref());
    Ok(Json(classify_mac_reachability(
        logged_in,
        matched,
        q.offline_for_secs,
        merged_err,
    )))
}

#[derive(Deserialize, Default)]
struct HostnameChangeQuery {
    #[serde(default)]
    previous_origin: Option<String>,
}

async fn hostname_change_guide(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
    Query(q): Query<HostnameChangeQuery>,
) -> PResult<Json<HostnameChangeGuide>> {
    let _user = require_owner_or_phone(ctx.as_ref(), &auth)?;
    let identity = current_machine_identity(ctx.as_ref()).await;
    let prev = q
        .previous_origin
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&identity.origin);
    Ok(Json(detect_hostname_change(prev, &identity)))
}

async fn list_verified_connections(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
) -> PResult<Json<HashMap<Id, VerifiedConnectionRecord>>> {
    let user = require_owner(ctx.as_ref(), &auth)?;
    let devices = DevicesRepo::new(ctx.pool()).list(&user.id, None).await?;
    let ids: Vec<Id> = devices.into_iter().map(|d| d.id).collect();
    Ok(Json(
        MobileOpsStore::global().verified_connections_for(&ids),
    ))
}

async fn revoke_device_preview(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Id>,
) -> PResult<Json<RevokeImpactPreview>> {
    let user = require_owner(ctx.as_ref(), &auth)?;
    let repo = DevicesRepo::new(ctx.pool());
    let device = repo
        .device(&user.id, &id, None)
        .await?
        .ok_or_else(|| Error::NotFound("device not found".into()))?;
    // OT-36.09: compute recency strictly from THIS owner's selected device ID
    // (its own `last_seen_at` and verified connection timestamp), never by
    // matching device names across users or same-name devices.
    let verified_epoch = MobileOpsStore::global()
        .verified_connections_for(std::slice::from_ref(&id))
        .get(&id)
        .map(|r| r.verified_at_epoch);
    let recently_active = is_device_recently_active(&device.last_seen_at, verified_epoch, 600);
    let host_sessions = ctx.active_sessions_for_device(&user.id, &id).await;
    Ok(Json(MobileOpsStore::global().build_revoke_preview(
        &user.id,
        &id,
        &device.name,
        recently_active,
        host_sessions,
    )))
}

#[derive(Deserialize)]
struct TrimScrollbackReq {
    lines: Vec<String>,
    #[serde(default)]
    mode: ScrollbackMode,
    #[serde(default)]
    max_lines: Option<usize>,
    #[serde(default)]
    max_bytes: Option<usize>,
}

async fn trim_terminal_scrollback(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<TrimScrollbackReq>,
) -> PResult<Json<TrimmedScrollback>> {
    let _user = require_owner_or_phone(ctx.as_ref(), &auth)?;
    Ok(Json(trim_scrollback(
        &req.lines,
        req.mode,
        req.max_lines,
        req.max_bytes,
    )))
}

#[derive(Deserialize)]
struct ApprovalExcerptReq {
    diff: String,
    #[serde(default)]
    max_bytes: Option<usize>,
    #[serde(default)]
    max_lines: Option<usize>,
}

async fn approval_change_excerpt(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<ApprovalExcerptReq>,
) -> PResult<Json<ApprovalChangeExcerpt>> {
    let _user = require_owner_or_phone(ctx.as_ref(), &auth)?;
    Ok(Json(build_compact_change_excerpt(
        &req.diff,
        req.max_bytes,
        req.max_lines,
    )))
}

async fn request_open_on_mac(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Json(req): Json<DesktopOpenRequest>,
) -> PResult<Json<DesktopOpenReceipt>> {
    let user = require_owner_or_phone(ctx.as_ref(), &auth)?;
    guard_machine_identity(ctx.as_ref(), &headers).await?;
    let identity = current_machine_identity(ctx.as_ref()).await;
    record_phone_verified_connection(ctx.as_ref(), &auth, &identity).await;
    let receipt = MobileOpsStore::global().queue_desktop_open(&user.id, req, &identity.origin)?;
    Ok(Json(receipt))
}

#[derive(Deserialize, Default)]
struct ListOpenOnMacQuery {
    #[serde(default)]
    pending: bool,
}

async fn list_open_on_mac(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
    Query(q): Query<ListOpenOnMacQuery>,
) -> PResult<Json<Vec<DesktopOpenReceipt>>> {
    let user = require_owner_or_phone(ctx.as_ref(), &auth)?;
    Ok(Json(
        MobileOpsStore::global().list_desktop_opens_filtered(&user.id, q.pending),
    ))
}

async fn ack_open_on_mac(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<String>,
) -> PResult<Json<DesktopOpenReceipt>> {
    let user = require_owner_or_phone(ctx.as_ref(), &auth)?;
    Ok(Json(
        MobileOpsStore::global().ack_desktop_open(&user.id, &id)?,
    ))
}

#[derive(Deserialize)]
struct CreateUploadReq {
    file_name: String,
    total_bytes: u64,
    #[serde(default = "default_upload_chunk_size")]
    chunk_size: u64,
}

fn default_upload_chunk_size() -> u64 {
    65_536
}

async fn create_upload(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Json(req): Json<CreateUploadReq>,
) -> PResult<Json<PendingUpload>> {
    let user = require_owner_or_phone(ctx.as_ref(), &auth)?;
    guard_machine_identity(ctx.as_ref(), &headers).await?;
    let identity = current_machine_identity(ctx.as_ref()).await;
    let up = MobileOpsStore::global().create_upload(
        &user.id,
        identity.machine_id,
        req.file_name,
        req.total_bytes,
        req.chunk_size,
    )?;
    Ok(Json(up))
}

async fn list_uploads(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
) -> PResult<Json<Vec<PendingUpload>>> {
    let user = require_owner_or_phone(ctx.as_ref(), &auth)?;
    Ok(Json(MobileOpsStore::global().list_uploads(&user.id)))
}

#[derive(Deserialize)]
struct UploadChunkReq {
    offset: u64,
    #[serde(default)]
    chunk_bytes: Option<u64>,
    /// Base64-encoded chunk bytes — required so completion always reflects real stored content (OT-36.19).
    data_b64: String,
}

async fn ack_upload_chunk(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<UploadChunkReq>,
) -> PResult<Json<PendingUpload>> {
    let user = require_owner_or_phone(ctx.as_ref(), &auth)?;
    guard_machine_identity(ctx.as_ref(), &headers).await?;
    let decoded = decode_base64(&req.data_b64)?;
    if let Some(declared) = req.chunk_bytes {
        if declared != decoded.len() as u64 {
            return Err(Error::Invalid(format!(
                "declared chunk_bytes ({declared}) does not match decoded content length ({})",
                decoded.len()
            ))
            .into());
        }
    }
    Ok(Json(
        MobileOpsStore::global().ack_upload_chunk(&user.id, &id, req.offset, &decoded)?,
    ))
}

async fn get_upload_content(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<String>,
) -> PResult<Response> {
    let user = require_owner_or_phone(ctx.as_ref(), &auth)?;
    let (up, bytes) = MobileOpsStore::global().get_upload_bytes(&user.id, &id)?;
    let mut resp = (StatusCode::OK, bytes).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    if let Some(sha) = up.sha256 {
        if let Ok(v) = HeaderValue::from_str(&sha) {
            resp.headers_mut()
                .insert(HeaderName::from_static("x-otto-upload-sha256"), v);
        }
    }
    Ok(resp)
}

#[derive(Deserialize, Default)]
struct ResumeUploadReq {
    #[serde(default)]
    network_switched: bool,
}

async fn resume_upload(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Option<Json<ResumeUploadReq>>,
) -> PResult<Json<PendingUpload>> {
    let user = require_owner_or_phone(ctx.as_ref(), &auth)?;
    guard_machine_identity(ctx.as_ref(), &headers).await?;
    let switched = body.is_some_and(|Json(r)| r.network_switched);
    Ok(Json(
        MobileOpsStore::global().resume_upload_after_network_switch(&user.id, &id, switched)?,
    ))
}

async fn get_notification_policy(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
) -> PResult<Json<serde_json::Value>> {
    let user = require_owner_or_phone(ctx.as_ref(), &auth)?;
    let policy = MobileOpsStore::global().notification_policy(&user.id);
    let identity = current_machine_identity(ctx.as_ref()).await;
    let sample = format_mobile_notification_preview(
        &identity.display_name(),
        "Approval needed",
        "Run database migration 0210_indexes.sql on staging?",
        &policy,
    );
    Ok(Json(json!({ "policy": policy, "sample_preview": sample })))
}

async fn put_notification_policy(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Json(policy): Json<NotificationPreviewPolicy>,
) -> PResult<Json<serde_json::Value>> {
    let user = require_owner_or_phone(ctx.as_ref(), &auth)?;
    guard_machine_identity(ctx.as_ref(), &headers).await?;
    let saved = MobileOpsStore::global().set_notification_policy(&user.id, policy);
    let identity = current_machine_identity(ctx.as_ref()).await;
    let sample = format_mobile_notification_preview(
        &identity.display_name(),
        "Approval needed",
        "Run database migration 0210_indexes.sql on staging?",
        &saved,
    );
    Ok(Json(json!({ "policy": saved, "sample_preview": sample })))
}

#[derive(Deserialize)]
struct FormatNotificationPreviewReq {
    action_title: String,
    prompt_text: String,
    #[serde(default)]
    machine_name: Option<String>,
}

async fn format_notification_preview_route(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<FormatNotificationPreviewReq>,
) -> PResult<Json<serde_json::Value>> {
    let user = require_owner_or_phone(ctx.as_ref(), &auth)?;
    let policy = MobileOpsStore::global().notification_policy(&user.id);
    let identity = current_machine_identity(ctx.as_ref()).await;
    let machine = req
        .machine_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| identity.display_name());
    let preview =
        format_mobile_notification_preview(&machine, &req.action_title, &req.prompt_text, &policy);
    Ok(Json(json!({ "policy": policy, "preview": preview })))
}

#[derive(Deserialize)]
struct DiagnosePairingReq {
    #[serde(default)]
    http_status: Option<u16>,
    phase: String,
    #[serde(default)]
    code_valid: bool,
    #[serde(default)]
    has_poll_secret: bool,
    #[serde(default)]
    detail: Option<String>,
    #[serde(default)]
    remaining_secs: Option<u64>,
    #[serde(default)]
    estimated_setup_secs: Option<u64>,
}

#[derive(serde::Serialize)]
struct DiagnosePairingResp {
    diagnosis: PairingFailureDiagnosis,
    #[serde(skip_serializing_if = "Option::is_none")]
    expiry_forecast: Option<InvitationExpiryForecast>,
}

async fn diagnose_pairing(
    State(_ctx): State<Arc<dyn PhoneCtx>>,
    Json(req): Json<DiagnosePairingReq>,
) -> PResult<Json<DiagnosePairingResp>> {
    let diagnosis = diagnose_pairing_failure(
        req.http_status,
        &req.phase,
        req.code_valid,
        req.has_poll_secret,
        req.detail.as_deref(),
    );
    let expiry_forecast = req
        .remaining_secs
        .map(|rem| evaluate_invitation_expiry(rem, req.estimated_setup_secs.unwrap_or(90)));
    Ok(Json(DiagnosePairingResp {
        diagnosis,
        expiry_forecast,
    }))
}

async fn list_remote_diagnostics(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
) -> PResult<Json<Vec<ComputerDiagnosticRecord>>> {
    let user = require_owner(ctx.as_ref(), &auth)?;
    Ok(Json(
        MobileOpsStore::global().list_computer_diagnostics(&user.id),
    ))
}

async fn record_remote_diagnostic(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Json(req): Json<RecordDiagnosticReq>,
) -> PResult<Json<ComputerDiagnosticRecord>> {
    let user = require_owner(ctx.as_ref(), &auth)?;
    guard_machine_identity(ctx.as_ref(), &headers).await?;
    Ok(Json(
        MobileOpsStore::global().record_computer_diagnostic(&user.id, req)?,
    ))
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
type ActivePairingSecrets = StdMutex<HashMap<Id, (u64, Instant)>>;

const PAIRING_SECRET_TTL: Duration = Duration::from_secs(15 * 60);

fn active_pairing_secrets() -> &'static ActivePairingSecrets {
    static SECRETS: OnceLock<ActivePairingSecrets> = OnceLock::new();
    SECRETS.get_or_init(|| StdMutex::new(HashMap::new()))
}

fn remember_pairing_secret(pairing_id: &Id, poll_secret: &str) {
    let mut guard = active_pairing_secrets()
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    guard.retain(|_, (_, at)| at.elapsed() < PAIRING_SECRET_TTL);
    if guard.len() >= CLAIM_CACHE_MAX {
        return;
    }
    guard.insert(
        pairing_id.clone(),
        (code_digest(poll_secret), Instant::now()),
    );
}

fn verify_pairing_secret(pairing_id: &Id, poll_secret: &str) -> bool {
    let mut guard = active_pairing_secrets()
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    guard.retain(|_, (_, at)| at.elapsed() < PAIRING_SECRET_TTL);
    guard
        .get(pairing_id)
        .is_some_and(|(digest, _)| *digest == code_digest(poll_secret))
}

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
    let peer = tailnet_peer()?;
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
            remember_pairing_secret(&result.pairing_id, &result.poll_secret);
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
struct PairReachabilityReq {
    pairing_id: Id,
    poll_secret: String,
    #[serde(default)]
    peer: Option<String>,
    #[serde(default)]
    offline_for_secs: Option<u64>,
    #[serde(default)]
    error: Option<String>,
}

#[derive(serde::Serialize)]
struct PairReachabilityResp {
    tailscale_logged_in: bool,
    peer_online: bool,
    in_network_map: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_seen_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    offline_for_secs: Option<u64>,
    reachability: MacReachability,
}

/// Verified Mac reachability during active tailnet pairing (authenticated by
/// the pairing's `poll_secret` without consuming an approved pairing, OT-36.05).
async fn pair_reachability(
    State(ctx): State<Arc<dyn PhoneCtx>>,
    Json(req): Json<PairReachabilityReq>,
) -> PResult<Json<PairReachabilityResp>> {
    let peer = tailnet_peer()?;
    if !verify_pairing_secret(&req.pairing_id, &req.poll_secret) {
        Throttle::global().fail(peer.ip);
        return Err(Error::NotFound("invalid or expired pairing handle".into()).into());
    }
    let (logged_in, peers, err) = tailscale::peer_presence(ctx.tailscale().as_ref()).await;
    let target = req.peer.as_deref().map(|s| s.trim().to_ascii_lowercase());
    let matched = match target.as_deref().filter(|s| !s.is_empty()) {
        Some(want) => peers.iter().find(|p| {
            p.dns_name.to_ascii_lowercase() == want
                || p.name.to_ascii_lowercase() == want
                || p.dns_name
                    .split('.')
                    .next()
                    .is_some_and(|h| h.eq_ignore_ascii_case(want))
        }),
        None => peers.first(),
    };
    let merged_err = req.error.as_deref().or(err.as_deref());
    let reachability =
        classify_mac_reachability(logged_in, matched, req.offline_for_secs, merged_err);
    Ok(Json(PairReachabilityResp {
        tailscale_logged_in: logged_in,
        peer_online: matched.is_some_and(|p| p.online),
        in_network_map: matched.is_some(),
        last_seen_at: matched.and_then(|p| p.last_seen.clone()),
        offline_for_secs: req.offline_for_secs,
        reachability,
    }))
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
    let peer = tailnet_peer()?;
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
            mut device,
        } => {
            // OT-36.07: apply any custom phone name chosen by the owner at approval time.
            if let Some((owner_id, custom_name)) =
                MobileOpsStore::global().take_approved_name(&req.pairing_id)
            {
                if let Ok(renamed) = DevicesRepo::new(ctx.pool())
                    .rename(&owner_id, &device.id, &custom_name)
                    .await
                {
                    *device = renamed;
                }
            }
            // OT-36.08: record initial verified connection on successful pairing.
            let identity = current_machine_identity(ctx.as_ref()).await;
            let transport = if identity.origin.starts_with("https://") {
                "Tailscale HTTPS"
            } else {
                "Tailscale WireGuard HTTP"
            };
            MobileOpsStore::global().record_verified_connection(
                device.id.clone(),
                Some(peer.ip.to_string()),
                transport,
                &identity,
            );
            ctx.audit(entry(
                None,
                "phone.device.paired",
                Some(&device.id),
                json!({ "pairing_id": req.pairing_id, "name": device.name }),
            ))
            .await;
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

    #[derive(Clone)]
    struct Ctx {
        pool: DbPool,
        cli: Arc<FakeCli>,
    }

    impl PhoneCtx for Ctx {
        fn pool(&self) -> DbPool {
            self.pool.clone()
        }
        fn tailscale(&self) -> Arc<dyn tailscale::TailscaleCli> {
            self.cli.clone()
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
                let _ = otto_state::AuditRepo::new(self.pool.clone())
                    .insert(entry)
                    .await;
            })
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
        let ctx = Ctx {
            pool: pool.into(),
            cli: Arc::new(FakeCli::new(
                &serve.replace("7700", &tailscale::daemon_port().to_string()),
            )),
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
        // The code is still claimable from the tailnet afterwards.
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

    async fn call_with_headers(
        ctx: &Ctx,
        auth: Option<AuthContext>,
        p: Option<RequestPeer>,
        method: &str,
        uri: &str,
        extra_headers: &[(&str, &str)],
        body: serde_json::Value,
    ) -> (StatusCode, HeaderMap, serde_json::Value) {
        let ctx: Arc<dyn PhoneCtx> = Arc::new(ctx.clone());
        let app = protected_router(ctx.clone()).merge(public_router(ctx));
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json")
            .header(
                "user-agent",
                "Mozilla/5.0 (iPhone; CPU iPhone OS 18_1) Version/18.1 Mobile Safari/604.1",
            );
        for (k, v) in extra_headers {
            builder = builder.header(*k, *v);
        }
        let mut req = builder.body(Body::from(body.to_string())).unwrap();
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
        let headers = resp.headers().clone();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            headers,
            serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
        )
    }

    #[tokio::test]
    async fn handoff_routes_preserve_both_drafts_and_accept_exactly_one_answer() {
        let (ctx, u) = setup(SERVED).await;
        let mut phone_auth = person(&u);
        phone_auth.device_id = Some("dev-iphone-1".into());
        let phone_peer = Some(peer(PeerKind::Tailnet, "100.111.7.125"));

        let (s, created) = call(
            &ctx,
            Some(person(&u)),
            local(),
            "POST",
            "/phone/handoffs",
            json!({
                "binding": {
                    "machine_id": "ts:mac.tail1.ts.net:7700",
                    "workspace_id": "ws-core",
                    "entity_kind": "thread",
                    "entity_id": "T-101",
                    "revision": "turn-7"
                },
                "prompt_summary": "Approve deploy to staging?",
                "desktop_draft": "Check canary metrics first"
            }),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{created}");
        let hid = created["handoff_id"].as_str().unwrap().to_string();

        // Phone edits draft on mobile.
        let (s, after_phone) = call(
            &ctx,
            Some(phone_auth.clone()),
            phone_peer.clone(),
            "POST",
            &format!("/phone/handoffs/{hid}/draft"),
            json!({
                "text": "Proceed after smoke tests pass",
                "base_revision": "turn-7"
            }),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{after_phone}");
        assert_eq!(after_phone["has_divergent_drafts"], true);
        assert_eq!(
            after_phone["desktop_draft"]["text"],
            "Check canary metrics first"
        );
        assert_eq!(
            after_phone["phone_draft"]["text"],
            "Proceed after smoke tests pass"
        );

        // Desktop also updates its draft before returning.
        let (s, after_desk) = call(
            &ctx,
            Some(person(&u)),
            local(),
            "POST",
            &format!("/phone/handoffs/{hid}/draft"),
            json!({
                "text": "Check canary metrics + rollback plan",
                "base_revision": "turn-7"
            }),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{after_desk}");
        assert_eq!(
            after_desk["phone_draft"]["text"],
            "Proceed after smoke tests pass"
        );
        assert_eq!(
            after_desk["desktop_draft"]["text"],
            "Check canary metrics + rollback plan"
        );

        // Phone accepts answer once.
        let (s, accepted) = call(
            &ctx,
            Some(phone_auth),
            phone_peer,
            "POST",
            &format!("/phone/handoffs/{hid}/answer"),
            json!({
                "text": "Approved with canary + rollback check",
                "expected_revision": "turn-7",
                "idempotency_key": "ans-key-1"
            }),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{accepted}");
        assert_eq!(accepted["idempotent_replay"], false);

        // Competing answer from desktop is rejected with 409 Conflict.
        let (s, conflict) = call(
            &ctx,
            Some(person(&u)),
            local(),
            "POST",
            &format!("/phone/handoffs/{hid}/answer"),
            json!({
                "text": "Deny deploy",
                "expected_revision": "turn-7",
                "idempotency_key": "ans-key-2"
            }),
        )
        .await;
        assert_eq!(s, StatusCode::CONFLICT, "{conflict}");
    }

    #[tokio::test]
    async fn machine_identity_mismatch_blocks_remote_mutations_with_409() {
        let (ctx, u) = setup(SERVED).await;
        let (s, id_body) = call(
            &ctx,
            Some(person(&u)),
            local(),
            "GET",
            "/phone/identity",
            json!({}),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{id_body}");
        assert_eq!(id_body["origin"], "https://mac.tail1.ts.net");

        // Sending a command tagged for a DIFFERENT machine fails with 409 machine_identity_mismatch.
        let (s, _headers, err_body) = call_with_headers(
            &ctx,
            Some(person(&u)),
            local(),
            "POST",
            "/phone/pairings",
            &[
                (
                    crate::identity::HEADER_EXPECTED_MACHINE,
                    "ts:other-studio.tail1.ts.net:7700",
                ),
                (
                    crate::identity::HEADER_EXPECTED_ORIGIN,
                    "https://other-studio.tail1.ts.net",
                ),
            ],
            json!({"next": "threads/T1"}),
        )
        .await;
        assert_eq!(s, StatusCode::CONFLICT, "{err_body}");
        assert_eq!(err_body["code"], "machine_identity_mismatch");
    }

    #[tokio::test]
    async fn triage_route_bounds_response_within_250kb_and_sets_transfer_headers() {
        let (ctx, u) = setup(SERVED).await;
        let mut phone_auth = person(&u);
        phone_auth.device_id = Some("dev-iphone-2".into());
        let phone_peer = Some(peer(PeerKind::Tailnet, "100.111.7.129"));

        let huge_diff = "+diff line\n".repeat(35_000);
        let history: Vec<_> = (0..40)
            .map(|i| {
                json!({
                    "id": format!("h-{i}"),
                    "summary": format!("Old turn {i}"),
                    "body": "y".repeat(4096)
                })
            })
            .collect();

        let (s, headers, body) = call_with_headers(
            &ctx,
            Some(phone_auth),
            phone_peer,
            "POST",
            "/phone/triage/pack",
            &[],
            json!({
                "mode": "compact",
                "budget_bytes": 250000,
                "include_history": false,
                "decisions": [{
                    "id": "dec-1",
                    "title": "Approve prod restart",
                    "prompt": "Restart worker pool?",
                    "machine_id": "ts:mac.tail1.ts.net:7700",
                    "workspace_id": "ws-ops",
                    "entity_kind": "approval",
                    "entity_id": "A1",
                    "revision": "rev-9",
                    "required_evidence": [{
                        "kind": "diff",
                        "title": "deploy.yaml",
                        "summary": "Replicas 2 -> 3",
                        "excerpt": huge_diff,
                        "byte_len": 0,
                        "full_bytes": 0,
                        "truncated": false
                    }]
                }],
                "history": history
            }),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{body}");
        let transferred: usize = headers
            .get(HEADER_TRANSFER_BYTES)
            .unwrap()
            .to_str()
            .unwrap()
            .parse()
            .unwrap();
        assert!(transferred <= 250_000, "transferred={transferred}");
        assert_eq!(
            headers.get(HEADER_TRIAGE_MODE).unwrap().to_str().unwrap(),
            "compact"
        );
        assert_eq!(body["decisions"].as_array().unwrap().len(), 1);
        assert_eq!(body["history"].as_array().unwrap().len(), 0);
        assert_eq!(body["deferred_history_count"], 40);
        assert_eq!(body["can_load_full_details"], true);
    }

    #[tokio::test]
    async fn pairing_with_handoff_binding_encodes_exact_task_coordinates() {
        let (ctx, u) = setup(SERVED).await;
        let (s, created) = call(
            &ctx,
            Some(person(&u)),
            local(),
            "POST",
            "/phone/pairings",
            json!({
                "handoff": {
                    "machine_id": "ts:mac.tail1.ts.net:7700",
                    "workspace_id": "ws-billing",
                    "entity_kind": "thread",
                    "entity_id": "T-88",
                    "revision": "turn-12"
                }
            }),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{created}");
        let url = created["url"].as_str().unwrap();
        assert!(url.contains("/threads/T-88?"), "{url}");
        assert!(url.contains("m=ts:mac.tail1.ts.net:7700"), "{url}");
        assert!(url.contains("w=ws-billing"), "{url}");
        assert!(url.contains("k=thread"), "{url}");
        assert!(url.contains("e=T-88"), "{url}");
        assert!(url.contains("r=turn-12"), "{url}");
        assert!(url.contains("&h="), "{url}");
    }

    #[tokio::test]
    async fn approval_custom_name_persists_and_verified_connection_is_recorded() {
        let (ctx, u) = setup(SERVED).await;
        let (s, created) = call(
            &ctx,
            Some(person(&u)),
            local(),
            "POST",
            "/phone/pairings",
            json!({}),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{created}");
        let pid = created["id"].as_str().unwrap();
        let code = created["code"].as_str().unwrap();

        let (s, claimed) = call(
            &ctx,
            None,
            Some(peer(PeerKind::Tailnet, "100.64.0.9")),
            "POST",
            "/phone/pair/claim",
            json!({ "code": code }),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{claimed}");
        let secret = claimed["poll_secret"].as_str().unwrap();

        // OT-36.07: owner names the phone during approval.
        let (s, approved) = call(
            &ctx,
            Some(person(&u)),
            local(),
            "POST",
            &format!("/phone/pairings/{pid}/approve"),
            json!({ "name": "Itzik Work iPhone" }),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{approved}");
        assert_eq!(approved["device_label"], "Itzik Work iPhone");

        let (s, polled) = call(
            &ctx,
            None,
            Some(peer(PeerKind::Tailnet, "100.64.0.9")),
            "POST",
            "/phone/pair/poll",
            json!({ "pairing_id": pid, "poll_secret": secret }),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{polled}");
        assert_eq!(polled["status"], "approved");
        assert_eq!(polled["device"]["name"], "Itzik Work iPhone");
        let dev_id = polled["device"]["id"].as_str().unwrap();

        // OT-36.08: last verified connection is recorded and queryable.
        let (s, verified) = call(
            &ctx,
            Some(person(&u)),
            local(),
            "GET",
            "/phone/devices/verified",
            json!({}),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{verified}");
        assert_eq!(verified[dev_id]["peer_ip"], "100.64.0.9");
        assert_eq!(verified[dev_id]["transport"], "Tailscale HTTPS");

        // OT-36.09: revoke preview reports impact before revoking.
        let (s, preview) = call(
            &ctx,
            Some(person(&u)),
            local(),
            "GET",
            &format!("/phone/devices/{dev_id}/revoke-preview"),
            json!({}),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{preview}");
        assert_eq!(preview["device_name"], "Itzik Work iPhone");
    }

    #[tokio::test]
    async fn pass5_routes_handle_reachability_hostname_open_uploads_policy_and_diagnostics() {
        let (ctx, u) = setup(SERVED).await;
        let auth = person(&u);

        // OT-36.05 reachability
        let (s, reach) = call(
            &ctx,
            Some(auth.clone()),
            local(),
            "GET",
            "/phone/reachability",
            json!({}),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{reach}");
        assert_eq!(reach["kind"], "online");

        // OT-36.06 hostname change guide
        let (s, hc) = call(
            &ctx,
            Some(auth.clone()),
            local(),
            "GET",
            "/phone/hostname-change?previous_origin=https://old-mac.tail1.ts.net",
            json!({}),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{hc}");
        assert_eq!(hc["changed"], true);
        assert_eq!(hc["requires_repairing"], true);

        // OT-36.18 open on Mac idempotency
        let req_body = json!({
            "machine_id": "ts:mac.tail1.ts.net:7700",
            "workspace_id": "ws-core",
            "route": "ide/editor",
            "file_path": "src/lib.rs",
            "line": 42,
            "idempotency_key": "open-route-1"
        });
        let (s, r1) = call(
            &ctx,
            Some(auth.clone()),
            local(),
            "POST",
            "/phone/open-on-mac",
            req_body.clone(),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{r1}");
        assert_eq!(r1["idempotent_replay"], false);
        let (s, r2) = call(
            &ctx,
            Some(auth.clone()),
            local(),
            "POST",
            "/phone/open-on-mac",
            req_body,
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{r2}");
        assert_eq!(r2["idempotent_replay"], true);

        // OT-36.21 notification preview policy
        let (s, pol) = call(
            &ctx,
            Some(auth.clone()),
            local(),
            "PUT",
            "/phone/notification-policy",
            json!({ "hide_prompt_text": true, "show_machine_name": true }),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{pol}");
        assert_eq!(pol["sample_preview"]["redacted"], true);

        // OT-36.23 & OT-36.24 diagnose pairing + expiry forecast
        let (s, diag) = call(
            &ctx,
            None,
            None,
            "POST",
            "/phone/pair/diagnose",
            json!({
                "http_status": 403,
                "phase": "not-tailnet",
                "code_valid": true,
                "has_poll_secret": false,
                "remaining_secs": 30,
                "estimated_setup_secs": 90
            }),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{diag}");
        assert_eq!(diag["diagnosis"]["stage"], "tailnet_reachability");
        assert_eq!(diag["expiry_forecast"]["at_risk"], true);

        // OT-36.25 per-computer diagnostics isolation
        let (s, d1) = call(
            &ctx,
            Some(auth.clone()),
            local(),
            "POST",
            "/phone/remote-diagnostics",
            json!({
                "origin": "https://mac-a.tail1.ts.net",
                "status": "error",
                "last_error": "Pin mismatch",
                "reconnect_count": 3
            }),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{d1}");
        let (s, d2) = call(
            &ctx,
            Some(auth.clone()),
            local(),
            "POST",
            "/phone/remote-diagnostics",
            json!({
                "origin": "https://mac-b.tail1.ts.net",
                "status": "ok",
                "latency_ms": 14,
                "reconnect_count": 0
            }),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{d2}");
        let (s, all_d) = call(
            &ctx,
            Some(auth),
            local(),
            "GET",
            "/phone/remote-diagnostics",
            json!({}),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{all_d}");
        assert_eq!(all_d.as_array().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn competing_answers_across_distinct_handoff_links_for_same_revision_are_rejected() {
        let (ctx, u) = setup(SERVED).await;
        let desktop_auth = person(&u);
        let mut phone_auth = person(&u);
        phone_auth.device_id = Some(Id::from("dev-iphone-competing"));

        let binding = json!({
            "machine_id": "ts:mac.tail1.ts.net:7700",
            "workspace_id": "ws-core",
            "entity_kind": "thread",
            "entity_id": "T-competing",
            "revision": "rev-55"
        });
        // Open "Continue on phone" TWICE for the same revision -> two distinct link IDs.
        let (s, h1) = call(
            &ctx,
            Some(desktop_auth.clone()),
            local(),
            "POST",
            "/phone/handoffs",
            json!({ "binding": binding, "prompt_summary": "Run prod deploy?" }),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{h1}");
        let (s, h2) = call(
            &ctx,
            Some(desktop_auth.clone()),
            local(),
            "POST",
            "/phone/handoffs",
            json!({ "binding": binding }),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{h2}");
        let id1 = h1["handoff_id"].as_str().unwrap();
        let id2 = h2["handoff_id"].as_str().unwrap();
        assert_ne!(id1, id2);

        // Phone accepts via link 1.
        let (s, ans1) = call(
            &ctx,
            Some(phone_auth),
            Some(peer(PeerKind::Tailnet, "100.64.0.22")),
            "POST",
            &format!("/phone/handoffs/{id1}/answer"),
            json!({
                "text": "Proceed with canary",
                "expected_revision": "rev-55",
                "idempotency_key": "ans-link1"
            }),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{ans1}");

        // Desktop attempts a competing answer via distinct link 2 -> 409 Conflict.
        let (s, ans2) = call(
            &ctx,
            Some(desktop_auth),
            local(),
            "POST",
            &format!("/phone/handoffs/{id2}/answer"),
            json!({
                "text": "Abort deploy",
                "expected_revision": "rev-55",
                "idempotency_key": "ans-link2-other"
            }),
        )
        .await;
        assert_eq!(s, StatusCode::CONFLICT, "{ans2}");
    }

    #[tokio::test]
    async fn pack_triage_route_caps_oversized_first_decision_title_within_250kb() {
        let (ctx, u) = setup(SERVED).await;
        let mut phone_auth = person(&u);
        phone_auth.device_id = Some(Id::from("dev-iphone-budget"));

        let (s, headers, body) = call_with_headers(
            &ctx,
            Some(phone_auth),
            Some(peer(PeerKind::Tailnet, "100.64.0.23")),
            "POST",
            "/phone/triage/pack",
            &[],
            json!({
                "mode": "compact",
                "budget_bytes": 250000,
                "include_history": false,
                "decisions": [{
                    "id": "dec-huge-title",
                    "title": "X".repeat(250_001),
                    "prompt": "Confirm?",
                    "machine_id": "ts:mac.tail1.ts.net:7700",
                    "workspace_id": "ws-ops",
                    "entity_kind": "approval",
                    "entity_id": "A-huge",
                    "revision": "rev-1",
                    "required_evidence": []
                }],
                "history": []
            }),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{body}");
        let transferred: usize = headers
            .get(HEADER_TRANSFER_BYTES)
            .unwrap()
            .to_str()
            .unwrap()
            .parse()
            .unwrap();
        assert!(transferred <= 250_000, "transferred={transferred}");
        assert_eq!(body["can_load_full_details"], true);
    }

    #[tokio::test]
    async fn interleaved_poll_during_approval_audit_still_receives_custom_phone_name() {
        let (base_ctx, u) = setup(SERVED).await;
        let gate_hit = Arc::new(tokio::sync::Notify::new());
        let gate_release = Arc::new(tokio::sync::Notify::new());

        #[derive(Clone)]
        struct DelayedAuditCtx {
            inner: Ctx,
            gate_hit: Arc<tokio::sync::Notify>,
            gate_release: Arc<tokio::sync::Notify>,
        }
        impl PhoneCtx for DelayedAuditCtx {
            fn pool(&self) -> DbPool {
                self.inner.pool()
            }
            fn tailscale(&self) -> Arc<dyn tailscale::TailscaleCli> {
                self.inner.tailscale()
            }
            fn is_human(&self, auth: &AuthContext) -> bool {
                self.inner.is_human(auth)
            }
            fn audit(&self, entry: NewAuditEntry) -> BoxFuture<'_, ()> {
                let inner = self.inner.clone();
                let is_approve = entry.action == "phone.pair.approve";
                let hit = self.gate_hit.clone();
                let rel = self.gate_release.clone();
                Box::pin(async move {
                    if is_approve {
                        hit.notify_one();
                        rel.notified().await;
                    }
                    inner.audit(entry).await;
                })
            }
        }

        let ctx = DelayedAuditCtx {
            inner: base_ctx.clone(),
            gate_hit: gate_hit.clone(),
            gate_release: gate_release.clone(),
        };

        let (s, created) = call(
            &base_ctx,
            Some(person(&u)),
            local(),
            "POST",
            "/phone/pairings",
            json!({}),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{created}");
        let pid = created["id"].as_str().unwrap().to_string();
        let code = created["code"].as_str().unwrap().to_string();

        let (s, claimed) = call(
            &base_ctx,
            None,
            Some(peer(PeerKind::Tailnet, "100.64.0.55")),
            "POST",
            "/phone/pair/claim",
            json!({ "code": code }),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{claimed}");
        let secret = claimed["poll_secret"].as_str().unwrap().to_string();

        // Start approve() in a task; it commits `approved` in DB, then pauses inside audit().
        let approve_app = protected_router(Arc::new(ctx));
        let auth = person(&u);
        let pid_for_approve = pid.clone();
        let approve_task = tokio::spawn(async move {
            let mut req = Request::builder()
                .method("POST")
                .uri(format!("/phone/pairings/{pid_for_approve}/approve"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&json!({ "name": "Interleaved Custom Phone" })).unwrap(),
                ))
                .unwrap();
            req.extensions_mut().insert(auth);
            otto_core::auth::with_request_peer(local().unwrap(), approve_app.oneshot(req))
                .await
                .unwrap()
        });

        // Wait until DB `approved` is committed and approve() is suspended in audit().
        gate_hit.notified().await;

        // Interleaved phone poll runs BEFORE approve() finishes audit()!
        let (s, polled) = call(
            &base_ctx,
            None,
            Some(peer(PeerKind::Tailnet, "100.64.0.55")),
            "POST",
            "/phone/pair/poll",
            json!({ "pairing_id": pid, "poll_secret": secret }),
        )
        .await;
        gate_release.notify_one();
        let approve_resp = approve_task.await.unwrap();
        assert_eq!(approve_resp.status(), StatusCode::OK);
        assert_eq!(s, StatusCode::OK, "{polled}");
        assert_eq!(polled["status"], "approved");
        assert_eq!(
            polled["device"]["name"], "Interleaved Custom Phone",
            "concurrent poll must observe owner-chosen name atomically"
        );
    }

    #[tokio::test]
    async fn revoke_preview_isolates_same_name_devices_across_same_and_different_owners() {
        let (ctx, u1) = setup(SERVED).await;
        // Create a second user u2.
        let u2_id = Id::from("user-2-same-name");
        sqlx::query(
            "INSERT INTO users (id, username, display_name, password_hash, is_root, disabled, created_at) \
             VALUES (?, 'other', 'Other User', 'dummy-hash', 1, 0, '2026-01-01T00:00:00Z')",
        )
        .bind(&u2_id)
        .execute(&ctx.pool)
        .await
        .unwrap();
        let u2 = otto_core::domain::User {
            id: u2_id.clone(),
            username: "other".into(),
            display_name: "Other User".into(),
            is_root: true,
            disabled: false,
            created_at: chrono::Utc::now(),
        };

        // Insert 3 devices all named "Work":
        // - dev_a (u1): stale last_seen_at (2 hours ago)
        // - dev_b (u1): active now
        // - dev_c (u2): active now
        let now = chrono::Utc::now();
        let old = (now - chrono::Duration::hours(2)).to_rfc3339();
        let recent = now.to_rfc3339();
        let future = (now + chrono::Duration::days(30)).to_rfc3339();
        for (id, uid, hash, seen) in [
            ("dev-work-a", &u1.id, "hash-a", &old),
            ("dev-work-b", &u1.id, "hash-b", &recent),
            ("dev-work-c", &u2.id, "hash-c", &recent),
        ] {
            sqlx::query(
                "INSERT INTO phone_devices (id, user_id, name, token_hash, created_at, last_seen_at, idle_expires_at, expires_at) \
                 VALUES (?, ?, 'Work', ?, ?, ?, ?, ?)",
            )
            .bind(id)
            .bind(uid)
            .bind(hash)
            .bind(&old)
            .bind(seen)
            .bind(&future)
            .bind(&future)
            .execute(&ctx.pool)
            .await
            .unwrap();
        }

        // Previewing idle dev_a must report recently_active=false even though u1's dev_b and u2's dev_c share the name "Work".
        let (s, prev_a) = call(
            &ctx,
            Some(person(&u1)),
            local(),
            "GET",
            "/phone/devices/dev-work-a/revoke-preview",
            json!({}),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{prev_a}");
        assert_eq!(prev_a["recently_active"], false);

        // Previewing active dev_b reports recently_active=true.
        let (s, prev_b) = call(
            &ctx,
            Some(person(&u1)),
            local(),
            "GET",
            "/phone/devices/dev-work-b/revoke-preview",
            json!({}),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{prev_b}");
        assert_eq!(prev_b["recently_active"], true);

        // u2 cannot preview u1's device.
        let (s, _) = call(
            &ctx,
            Some(person(&u2)),
            local(),
            "GET",
            "/phone/devices/dev-work-a/revoke-preview",
            json!({}),
        )
        .await;
        assert_eq!(s, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn uploads_route_stores_real_chunk_bytes_resumes_after_dropped_ack_and_serves_exact_file()
    {
        let (ctx, u) = setup(SERVED).await;
        let auth = person(&u);

        // Create upload for "hello-world-bytes!" (18 bytes).
        let (s, created) = call(
            &ctx,
            Some(auth.clone()),
            local(),
            "POST",
            "/phone/uploads",
            json!({ "file_name": "trace.txt", "total_bytes": 18, "chunk_size": 4096 }),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{created}");
        let up_id = created["upload_id"].as_str().unwrap();

        // Missing or empty data_b64 is rejected.
        let (s, _) = call(
            &ctx,
            Some(auth.clone()),
            local(),
            "POST",
            &format!("/phone/uploads/{up_id}/chunk"),
            json!({ "offset": 0, "chunk_bytes": 6, "data_b64": "" }),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST);

        // Chunk 1: "hello-" -> base64 "aGVsbG8t" (6 bytes).
        let (s, c1) = call(
            &ctx,
            Some(auth.clone()),
            local(),
            "POST",
            &format!("/phone/uploads/{up_id}/chunk"),
            json!({ "offset": 0, "chunk_bytes": 6, "data_b64": "aGVsbG8t" }),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{c1}");
        assert_eq!(c1["uploaded_bytes"], 6);
        assert_eq!(c1["stored_bytes"], 6);

        // Network switch + dropped ack replay of chunk 1 -> idempotent.
        let (s, paused) = call(
            &ctx,
            Some(auth.clone()),
            local(),
            "POST",
            &format!("/phone/uploads/{up_id}/resume"),
            json!({ "network_switched": true }),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{paused}");
        assert_eq!(paused["status"], "paused_network_switch");

        let (s, replay) = call(
            &ctx,
            Some(auth.clone()),
            local(),
            "POST",
            &format!("/phone/uploads/{up_id}/chunk"),
            json!({ "offset": 0, "chunk_bytes": 6, "data_b64": "aGVsbG8t" }),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{replay}");
        assert_eq!(replay["uploaded_bytes"], 6);

        // Chunk 2: "world-bytes!" -> base64 "d29ybGQtYnl0ZXMh" (12 bytes).
        let (s, c2) = call(
            &ctx,
            Some(auth.clone()),
            local(),
            "POST",
            &format!("/phone/uploads/{up_id}/chunk"),
            json!({ "offset": 6, "chunk_bytes": 12, "data_b64": "d29ybGQtYnl0ZXMh" }),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{c2}");
        assert_eq!(c2["status"], "completed");
        assert_eq!(c2["stored_bytes"], 18);
        assert!(c2["sha256"].as_str().unwrap().len() == 64);

        // Fetch assembled content bytes and compare byte-for-byte.
        let app = protected_router(Arc::new(ctx));
        let mut req = Request::builder()
            .method("GET")
            .uri(format!("/phone/uploads/{up_id}/content"))
            .body(Body::empty())
            .unwrap();
        req.extensions_mut().insert(auth);
        let resp = otto_core::auth::with_request_peer(local().unwrap(), app.oneshot(req))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let assembled = resp.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&assembled[..], b"hello-world-bytes!");
    }

    #[tokio::test]
    async fn open_on_mac_ack_and_paired_phone_notification_preview_work() {
        let (ctx, u) = setup(SERVED).await;
        let mut phone_auth = person(&u);
        phone_auth.device_id = Some(Id::from("dev-iphone-ops"));
        let phone_peer = Some(peer(PeerKind::Tailnet, "100.64.0.44"));

        // OT-36.18: queue from phone, list pending, ack once, verify pending list is now empty.
        let (s, q) = call(
            &ctx,
            Some(phone_auth.clone()),
            phone_peer.clone(),
            "POST",
            "/phone/open-on-mac",
            json!({
                "machine_id": "ts:mac.tail1.ts.net:7700",
                "workspace_id": "ws-app",
                "route": "ide/editor",
                "file_path": "src/app.ts",
                "line": 88,
                "idempotency_key": "open-ack-1"
            }),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{q}");
        let req_id = q["request_id"].as_str().unwrap();

        let (s, pending1) = call(
            &ctx,
            Some(person(&u)),
            local(),
            "GET",
            "/phone/open-on-mac?pending=true",
            json!({}),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{pending1}");
        assert_eq!(pending1.as_array().unwrap().len(), 1);

        let (s, acked) = call(
            &ctx,
            Some(person(&u)),
            local(),
            "POST",
            &format!("/phone/open-on-mac/{req_id}/ack"),
            json!({}),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{acked}");
        assert_eq!(acked["consumed"], true);

        let (s, pending2) = call(
            &ctx,
            Some(person(&u)),
            local(),
            "GET",
            "/phone/open-on-mac?pending=true",
            json!({}),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{pending2}");
        assert_eq!(pending2.as_array().unwrap().len(), 0);

        // OT-36.21: paired phone sets hide_prompt_text=true and formats real pending prompt preview.
        let (s, pol) = call(
            &ctx,
            Some(phone_auth.clone()),
            phone_peer.clone(),
            "PUT",
            "/phone/notification-policy",
            json!({ "hide_prompt_text": true, "show_machine_name": true }),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{pol}");

        let (s, prev) = call(
            &ctx,
            Some(phone_auth),
            phone_peer,
            "POST",
            "/phone/notification-preview",
            json!({
                "action_title": "Shell approval",
                "prompt_text": "rm -rf /tmp/secret-staging-dump"
            }),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{prev}");
        assert_eq!(prev["preview"]["redacted"], true);
        assert!(!prev["preview"]["body"]
            .as_str()
            .unwrap()
            .contains("secret-staging-dump"));
    }

    #[tokio::test]
    async fn duplicate_approve_retry_before_poll_preserves_custom_device_name_ot36_07() {
        let (ctx, u) = setup(SERVED).await;
        let phone_ip = Some(peer(PeerKind::Tailnet, "100.64.0.77"));

        let (s, created) = call(
            &ctx,
            Some(person(&u)),
            local(),
            "POST",
            "/phone/pairings",
            json!({}),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{created}");
        let pairing_id = created["id"].as_str().unwrap().to_string();
        let code = created["code"].as_str().unwrap().to_string();

        let (s, claimed) = call(
            &ctx,
            None,
            phone_ip.clone(),
            "POST",
            "/phone/pair/claim",
            json!({ "code": code }),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{claimed}");
        let poll_secret = claimed["poll_secret"].as_str().unwrap().to_string();

        // First approval commits with custom name "Field iPhone" (imagine response lost).
        let (s, approved) = call(
            &ctx,
            Some(person(&u)),
            local(),
            "POST",
            &format!("/phone/pairings/{pairing_id}/approve"),
            json!({ "name": "Field iPhone" }),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{approved}");

        // Duplicate retry before first poll gets 409 Conflict and MUST NOT delete or overwrite "Field iPhone".
        let (s, retry_same) = call(
            &ctx,
            Some(person(&u)),
            local(),
            "POST",
            &format!("/phone/pairings/{pairing_id}/approve"),
            json!({ "name": "Overwrite Attempt" }),
        )
        .await;
        assert_eq!(s, StatusCode::CONFLICT, "{retry_same}");

        // Phone now polls and MUST receive the original custom name "Field iPhone".
        let (s, polled) = call(
            &ctx,
            None,
            phone_ip,
            "POST",
            "/phone/pair/poll",
            json!({ "pairing_id": pairing_id, "poll_secret": poll_secret }),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{polled}");
        assert_eq!(polled["status"], "approved");
        assert_eq!(polled["device"]["name"], "Field iPhone");
    }

    #[tokio::test]
    async fn pairing_supplies_real_triage_evidence_privacy_and_entity_resolution_ot36_01_03_21() {
        let (ctx, u) = setup(SERVED).await;
        let big_diff = "+ALTER TABLE payments ADD COLUMN ledger_id TEXT;\n".repeat(7_500);
        assert!(big_diff.len() > 300_000);

        let binding = json!({
            "machine_id": "ts:mac.tail1.ts.net:7700",
            "workspace_id": "ws-billing",
            "entity_kind": "thread",
            "entity_id": "thr-real-03",
            "revision": "rev-42"
        });
        let (s, created) = call(
            &ctx,
            Some(person(&u)),
            local(),
            "POST",
            "/phone/pairings",
            json!({
                "handoff": binding,
                "prompt_summary": "Approve staging ledger migration?",
                "desktop_draft": "Looks safe after index check",
                "evidence": [{
                    "kind": "diff",
                    "title": "0215_ledger.sql",
                    "summary": "Adds ledger_id column",
                    "excerpt": big_diff,
                    "byte_len": big_diff.len(),
                    "full_bytes": big_diff.len(),
                    "truncated": false
                }]
            }),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{created}");

        // OT-36.01: desktop dock resolves active handoff by owner + entity + revision.
        let (s, resolved) = call(
            &ctx,
            Some(person(&u)),
            local(),
            "GET",
            "/phone/handoffs/by-entity?entity_kind=thread&entity_id=thr-real-03&revision=rev-42",
            json!({}),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{resolved}");
        assert_eq!(resolved["binding"]["entity_id"], "thr-real-03");
        assert_eq!(resolved["binding"]["revision"], "rev-42");

        // OT-36.21: hiding enabled -> triage delivers redacted notification_preview without raw prompt text.
        let (s, _) = call(
            &ctx,
            Some(person(&u)),
            local(),
            "PUT",
            "/phone/notification-policy",
            json!({ "hide_prompt_text": true, "show_machine_name": true }),
        )
        .await;
        assert_eq!(s, StatusCode::OK);

        // OT-36.03: compact triage contains real decision + bounded evidence within 250 KB.
        let (s, triage_hidden) = call(
            &ctx,
            Some(person(&u)),
            local(),
            "GET",
            "/phone/triage?mode=compact&include_history=false",
            json!({}),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{triage_hidden}");
        assert!(triage_hidden["transferred_bytes"].as_u64().unwrap() <= 250_000);
        assert!(triage_hidden["deferred_bytes"].as_u64().unwrap() > 0);
        assert_eq!(triage_hidden["can_load_full_details"], true);
        assert_eq!(triage_hidden["hide_prompt_text"], true);
        let dec = triage_hidden["decisions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["entity_id"] == "thr-real-03")
            .expect("paired decision present in compact triage");
        assert_eq!(dec["prompt"], "Approve staging ledger migration?");
        assert!(!dec["required_evidence"].as_array().unwrap().is_empty());
        assert_eq!(dec["notification_preview"]["redacted"], true);
        assert!(!dec["notification_preview"]["body"]
            .as_str()
            .unwrap()
            .contains("staging ledger migration"));

        // OT-36.21: hiding disabled -> notification_preview reveals prompt text.
        let (s, _) = call(
            &ctx,
            Some(person(&u)),
            local(),
            "PUT",
            "/phone/notification-policy",
            json!({ "hide_prompt_text": false, "show_machine_name": true }),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let (s, triage_shown) = call(
            &ctx,
            Some(person(&u)),
            local(),
            "GET",
            "/phone/triage?mode=compact&include_history=false",
            json!({}),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{triage_shown}");
        assert_eq!(triage_shown["hide_prompt_text"], false);
        let dec2 = triage_shown["decisions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["entity_id"] == "thr-real-03")
            .unwrap();
        assert_eq!(dec2["notification_preview"]["redacted"], false);
        assert!(dec2["notification_preview"]["body"]
            .as_str()
            .unwrap()
            .contains("staging ledger migration"));
    }

    #[tokio::test]
    async fn pair_reachability_returns_verified_peer_facts_without_consuming_pairing_ot36_05() {
        let (ctx, u) = setup(SERVED).await;
        let phone_ip = Some(peer(PeerKind::Tailnet, "100.64.0.88"));

        let (s, created) = call(
            &ctx,
            Some(person(&u)),
            local(),
            "POST",
            "/phone/pairings",
            json!({}),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let pairing_id = created["id"].as_str().unwrap().to_string();
        let code = created["code"].as_str().unwrap().to_string();

        let (s, claimed) = call(
            &ctx,
            None,
            phone_ip.clone(),
            "POST",
            "/phone/pair/claim",
            json!({ "code": code }),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let poll_secret = claimed["poll_secret"].as_str().unwrap().to_string();

        // Wrong secret rejected.
        let (s, _) = call(
            &ctx,
            None,
            phone_ip.clone(),
            "POST",
            "/phone/pair/reachability",
            json!({ "pairing_id": pairing_id, "poll_secret": "wrong" }),
        )
        .await;
        assert_eq!(s, StatusCode::NOT_FOUND);

        // Valid secret returns verified peer facts without consuming the pairing.
        let (s, reach) = call(
            &ctx,
            None,
            phone_ip.clone(),
            "POST",
            "/phone/pair/reachability",
            json!({ "pairing_id": pairing_id, "poll_secret": poll_secret, "peer": "mac" }),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{reach}");
        assert_eq!(reach["tailscale_logged_in"], true);
        assert!(reach["reachability"]["kind"].is_string());

        // Pairing is still pending and pollable.
        let (s, polled) = call(
            &ctx,
            None,
            phone_ip,
            "POST",
            "/phone/pair/poll",
            json!({ "pairing_id": pairing_id, "poll_secret": poll_secret }),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{polled}");
        assert_eq!(polled["status"], "pending");
    }
}
