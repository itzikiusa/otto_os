//! `/secret-requests` routes: thin handlers over the runtime's private
//! secret requests (`otto_agent_protocol::runtime` `secret_request`,
//! T3 Code #15907). The value is never logged, stored or put in an event.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use otto_agent_protocol::{answer_secret_request, pending_secret_requests};
use otto_core::agent_runtime::{RuntimeSession, RuntimeSessionStatus};
use otto_core::domain::{User, WorkspaceRole};
use otto_core::{Error, Id};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::auth::CurrentAuthContext;
use crate::error::{ApiError, ApiResult};
use crate::state::ServerCtx;

/// `GET /secret-requests` — the caller's pending requests.
pub async fn list(CurrentAuthContext(auth): CurrentAuthContext) -> ApiResult<Json<Value>> {
    crate::auth::require_human(&auth)?;
    let items = pending_secret_requests(&auth.effective_user.id);
    Ok(Json(json!({ "items": items })))
}

#[derive(Deserialize)]
pub struct AnswerReq {
    /// The secret; absent (or `decline: true`) declines.
    #[serde(default)]
    value: Option<String>,
    #[serde(default)]
    decline: bool,
}

/// `POST /secret-requests/{id}` — the thread's owner answers, with their own
/// sign-in (not an agent's, not an impersonation). **404** once settled.
pub async fn answer(
    State(_ctx): State<ServerCtx>,
    CurrentAuthContext(auth): CurrentAuthContext,
    Path(id): Path<Id>,
    Json(req): Json<AnswerReq>,
) -> ApiResult<StatusCode> {
    crate::auth::require_human(&auth)?;
    let value =
        if req.decline {
            None
        } else {
            Some(req.value.filter(|v| !v.trim().is_empty()).ok_or_else(|| {
                ApiError(Error::Invalid("give `value`, or `decline: true`".into()))
            })?)
        };
    answer_secret_request(&id, &auth.effective_user.id, &auth.real_user.id, value)?;
    Ok(StatusCode::NO_CONTENT)
}

const VERIFY_TOKEN: &str = "otto.verify_own_api_token";

/// Owner-only even for workspace administrators. Recheck after waiting for
/// the private answer, since membership or session status can change.
async fn owned_thread(ctx: &ServerCtx, user: &User, sid: &Id) -> otto_core::Result<RuntimeSession> {
    let thread = ctx.agent_runtime.get(sid).await?;
    if thread.created_by != user.id {
        return Err(Error::NotFound("thread".into()));
    }
    ctx.roles
        .check(user, &thread.workspace_id, WorkspaceRole::Viewer)
        .await?;
    Ok(thread)
}

/// Only this exact host operation consumes a lease. Never take a handle,
/// destination, owner, expected purpose or session ID from tool arguments.
pub(crate) async fn execute(
    ctx: &ServerCtx,
    user: &User,
    args: &Value,
    session: Option<&Id>,
) -> otto_core::Result<Value> {
    let runtime = &ctx.agent_runtime;
    let Some(purpose) = args.get("purpose") else {
        return runtime.request_secret(&ctx.events, args, session).await;
    };
    let purpose = purpose
        .as_str()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| Error::Invalid("provide a nonempty secret purpose".into()))?;
    // Even older runtimes accept an explicit raw mode over a purpose.
    // Validate both spellings, including conflicting or malformed values.
    for key in ["delivery", "mode"] {
        if let Some(mode) = args.get(key) {
            let mode = mode
                .as_str()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            if !matches!(mode.as_str(), "handle" | "lease" | "reference") {
                return Err(Error::Invalid("a purpose requires handle delivery".into()));
            }
        }
    }
    if purpose != VERIFY_TOKEN {
        // All purpose-scoped MCP requests are single-use. Only the fixed
        // operation below is authorized to consume one on this host.
        let mut scoped = args.clone();
        scoped["delivery"] = json!("handle");
        scoped["max_uses"] = json!(1);
        return runtime.request_secret(&ctx.events, &scoped, session).await;
    }
    let sid = session.ok_or_else(|| Error::Forbidden("a bound thread is required".into()))?;
    let original = owned_thread(ctx, user, sid).await?;
    if original.status == RuntimeSessionStatus::Closed {
        return Err(Error::Forbidden("thread is closed".into()));
    }
    // The owner sees a host-authored explanation, even after a window reload.
    let mut card = json!({
        "purpose": VERIFY_TOKEN, "delivery": "handle", "max_uses": 1,
        "prompt": "Check your personal Otto API token once on this device. The agent sees only the reference and whether the token is valid for your account."
    });
    if let Some(ttl) = args.get("ttl_seconds").or_else(|| args.get("ttl_secs")) {
        card["ttl_seconds"] = ttl.clone();
    }
    let reply = runtime
        .request_secret(&ctx.events, &card, Some(sid))
        .await?;
    match reply["status"].as_str() {
        Some(status @ ("declined" | "no_answer")) => return Ok(json!({"status": status})),
        Some("provided") if reply["delivery"] == "handle" => {}
        _ => return Err(Error::Invalid("unexpected credential response".into())),
    }
    let handle = reply["handle"]
        .as_str()
        .filter(|h| h.starts_with("otto-secret://"))
        .ok_or_else(|| Error::Invalid("missing scoped credential".into()))?;
    let current = owned_thread(ctx, user, sid).await;
    if !matches!(current, Ok(ref t) if t.status != RuntimeSessionStatus::Closed && t.workspace_id == original.workspace_id)
    {
        let _ = runtime.revoke_secret_lease(sid, handle);
        return Err(Error::Forbidden("thread no longer available".into()));
    }
    // No login, cache fill, token refresh, network destination or session
    // mutation. Only the digest crosses the database await.
    let hash = {
        let token = runtime.redeem_secret_lease(sid, handle, VERIFY_TOKEN)?;
        let hash = otto_rbac::tokens::token_hash(&token);
        let mut bytes = token.into_bytes();
        bytes.fill(0);
        std::hint::black_box(&bytes);
        hash
    };
    let valid: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM auth_sessions a JOIN users u ON u.id = a.user_id
         WHERE a.user_id = ? AND a.token_hash = ? AND a.kind = 'api'
         AND a.session_scope IS NULL AND a.acting_as_user_id IS NULL
         AND a.revoked = 0 AND u.disabled = 0 AND julianday(a.expires_at) > julianday('now'))",
    )
    .bind(&user.id)
    .bind(hash)
    .fetch_one(&ctx.pool)
    .await
    .map_err(|_| Error::Internal("local token check failed".into()))?;
    Ok(json!({
        "status": "provided", "delivery": "handle", "handle": handle,
        "outcome": if valid { "valid" } else { "invalid" },
        "expires_in_secs": 0, "max_uses": 1
    }))
}
