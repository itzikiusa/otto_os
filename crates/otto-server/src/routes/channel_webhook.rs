//! Inbound webhook channel: `POST /api/v1/webhooks/{workspace_id}`.
//!
//! Public (no Otto session) — authenticated purely by a per-webhook secret key,
//! mirroring the `/workflows/{id}/webhook/{token}` trigger. A valid request
//! triggers an agent session via the channel `Bridge` (reused verbatim); the
//! agent's reply is POSTed to a callback URL by the `WebhookAdapter`.
//!
//! The key is supplied in the `X-Otto-Webhook-Key` header (or
//! `Authorization: Bearer <key>`) and compared against the keychain value in
//! constant time. Processing is spawned in the background so the caller gets a
//! prompt `202 Accepted` and never blocks on agent startup.

use std::sync::Arc;
use std::time::Instant;

use axum::extract::{Extension, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use otto_channels::webhook::{auth_rate_limiter, resolve_callback_url};
use otto_channels::{Adapter, Inbound, WebhookAdapter};
use otto_core::api::Problem;
use otto_core::domain::Channel;
use otto_core::Id;
use otto_sessions::share_throttle::ClientIp;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::state::ServerCtx;

/// Inbound webhook payload.
#[derive(Debug, Deserialize)]
pub struct InboundReq {
    /// The prompt for the agent (required, non-empty).
    pub text: String,
    /// Conversation key — reuses the same agent session across calls. When
    /// omitted, falls back to `user`, then to a fresh unique id (so distinct
    /// callers are never silently merged into one session).
    #[serde(default)]
    pub conversation: Option<String>,
    /// Secondary reuse key within a conversation.
    #[serde(default)]
    pub thread: Option<String>,
    /// Caller identity, matched against the integration's `allowed_users` filter.
    #[serde(default)]
    pub user: Option<String>,
    /// Where to POST the agent's reply when the integration has no admin-configured
    /// callback URL (`channel_id`). Ignored if the integration configures a default
    /// callback URL (locked to the admin-configured destination). Omit for fire-and-forget.
    #[serde(default)]
    pub callback_url: Option<String>,
}

/// `202 Accepted` body.
#[derive(Debug, Serialize)]
pub struct InboundResp {
    pub accepted: bool,
    pub conversation: String,
}

/// Admission precedes spawning or callback delivery, so 429 is retryable.
fn admit_webhook(
    admission: &otto_channels::admission::InboundAdmission,
    workspace: &str,
    chat: &str,
    thread: Option<&str>,
) -> Result<otto_channels::admission::WorkPermit, Box<Response>> {
    match admission.admit(&format!("webhook:{workspace}"), chat, thread) {
        otto_channels::admission::Admission::Work(permit) => Ok(permit),
        _ => Err(Box::new(problem(
            StatusCode::TOO_MANY_REQUESTS,
            "busy",
            "Inbound message queue is full; retry later",
        ))),
    }
}

/// Build a `{code,message}` problem response with an explicit status.
fn problem(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        Json(Problem {
            code: code.to_string(),
            message: message.to_string(),
        }),
    )
        .into_response()
}

/// Pull the webhook key from `X-Otto-Webhook-Key`, falling back to a
/// `Authorization: Bearer <key>` header.
fn extract_key(headers: &HeaderMap) -> Option<String> {
    if let Some(k) = headers
        .get("x-otto-webhook-key")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(k.to_string());
    }
    headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| {
            v.strip_prefix("Bearer ")
                .or_else(|| v.strip_prefix("bearer "))
        })
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Constant-time byte equality that does not early-return on length mismatch:
/// hashes both inputs with SHA-256 and compares all 32 digest bytes in a
/// fixed-length loop so key validation does not leak key length via timing.
pub(crate) fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    let da = Sha256::digest(a);
    let db = Sha256::digest(b);
    let mut diff = 0u8;
    for (x, y) in da.iter().zip(db.iter()) {
        diff |= x ^ y;
    }
    (diff == 0) & (a.len() == b.len())
}

/// Resolve the rate-limit client key from the host guard's verified
/// [`ClientIp`] extension (never raw `X-Forwarded-For` / `X-Real-Ip` headers,
/// which an unauthenticated caller can spoof to evade or flood throttles).
pub(crate) fn client_ip_key(client: Option<&ClientIp>) -> String {
    client
        .map(|c| c.ip.to_string())
        .unwrap_or_else(|| "unknown".to_string())
}

/// The ONE credential gate of `POST /webhooks/{ws}`:
/// sits in `public_routes`, outside the bearer chokepoint, so this guard
/// is all that stands between a caller and an agent running as root.
///
/// - the workspace's webhook integration must exist AND be enabled (404
///   otherwise — disabling it stops the key working even when the Keychain
///   entry is left in place);
/// - repeated failed attempts for a `(workspace, ip)` or `workspace` are
///   throttled with 429;
/// - a key must be configured (`chan-bot-{ws}-webhook`) and the presented one
///   (`X-Otto-Webhook-Key`, else `Authorization: Bearer`) must match it in
///   constant time (401 otherwise).
///
/// Returns the integration (the channel route needs its default callback).
/// Pinned end to end by `tests/public_entry_gates.rs`.
pub(crate) async fn webhook_key_guard(
    ctx: &ServerCtx,
    ws_id: &Id,
    headers: &HeaderMap,
    client: Option<&ClientIp>,
) -> Result<otto_core::domain::Integration, Box<Response>> {
    let ip = client_ip_key(client);
    let now = Instant::now();
    if auth_rate_limiter().is_limited_at(ws_id, &ip, now) {
        return Err(Box::new(problem(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            "too many failed webhook authentication attempts; retry later",
        )));
    }
    let integ = match ctx.integrations_store.get(ws_id, Channel::Webhook).await {
        Ok(Some(i)) if i.enabled => i,
        Ok(_) => {
            return Err(Box::new(problem(
                StatusCode::NOT_FOUND,
                "not_found",
                "no enabled webhook for this workspace",
            )))
        }
        Err(e) => {
            tracing::error!(workspace_id = %ws_id, "webhook lookup failed: {e}");
            return Err(Box::new(problem(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                &e.public_message(),
            )));
        }
    };
    // Per-webhook keychain read: cached, and a miss runs off the async worker
    // (an unauthenticated route must not park a runtime worker).
    let expected =
        otto_core::secrets::get_async(&ctx.secrets, &format!("chan-bot-{ws_id}-webhook"))
            .await
            .ok()
            .flatten()
            .filter(|k| !k.is_empty());
    let Some(expected) = expected else {
        auth_rate_limiter().record_failure_at(ws_id, &ip, now);
        return Err(Box::new(problem(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "webhook key not configured",
        )));
    };
    match extract_key(headers) {
        Some(p) if ct_eq(p.as_bytes(), expected.as_bytes()) => {
            auth_rate_limiter().clear_ip(ws_id, &ip);
            Ok(integ)
        }
        _ => {
            auth_rate_limiter().record_failure_at(ws_id, &ip, now);
            Err(Box::new(problem(
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "invalid or missing webhook key",
            )))
        }
    }
}

/// `POST /api/v1/webhooks/{workspace_id}` — trigger an agent session.
pub async fn inbound(
    Path(ws_id): Path<Id>,
    State(ctx): State<ServerCtx>,
    client: Option<Extension<ClientIp>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    // 1–2. Enabled webhook integration + a matching key (the shared guard).
    let integ = match webhook_key_guard(&ctx, &ws_id, &headers, client.as_ref().map(|c| &c.0)).await
    {
        Ok(i) => i,
        Err(response) => return *response,
    };

    // 3. Parse + validate the body.
    let req: InboundReq = match serde_json::from_slice(&body) {
        Ok(r) => r,
        Err(e) => {
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid",
                &format!("invalid JSON body: {e}"),
            )
        }
    };
    let text = req.text.trim().to_string();
    if text.is_empty() {
        return problem(
            StatusCode::BAD_REQUEST,
            "invalid",
            "`text` must not be empty",
        );
    }

    // 4. A root user must exist (the session is created on their behalf).
    let Some(bridge) = ctx.channel_bridge.clone() else {
        return problem(
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable",
            "no root user yet — finish onboarding first",
        );
    };

    // 5. Resolve the conversation key + reply callback, then dispatch in the
    //    background (never block the caller on agent startup).
    //
    // The conversation key drives session reuse (ConvKey = workspace+chat+thread).
    // Unlike a Slack/Telegram room — a single shared space — distinct webhook
    // callers are usually independent automations, so we must NOT silently fold
    // them into one shared session. Precedence: explicit `conversation` →
    // per-caller `user` → a fresh unique id (each anonymous call is isolated).
    // The resolved key is echoed back so a caller can pass it as `conversation`
    // to deliberately continue the same session.
    let user = req.user.filter(|u| !u.trim().is_empty());
    let conversation = req
        .conversation
        .filter(|c| !c.trim().is_empty())
        .or_else(|| user.clone())
        .unwrap_or_else(|| format!("wh-{}", uuid::Uuid::new_v4()));
    let callback = resolve_callback_url(&integ.channel_id, req.callback_url.as_deref());
    let msg = Inbound {
        workspace_id: ws_id.clone(),
        chat: conversation.clone(),
        thread: req.thread.filter(|t| !t.trim().is_empty()),
        user: user.unwrap_or_else(|| "webhook".to_string()),
        user_name: None,
        text,
        edited: false,
        attachments: vec![],
    };
    let permit = match admit_webhook(&bridge.admission, &ws_id, &msg.chat, msg.thread.as_deref()) {
        Ok(permit) => permit,
        Err(response) => return *response,
    };
    let adapter: Arc<dyn Adapter> = Arc::new(WebhookAdapter::new(callback));
    otto_core::supervise::spawn_boxed(async move {
        bridge.handle(&integ, adapter, msg, permit).await;
    });

    (
        StatusCode::ACCEPTED,
        Json(InboundResp {
            accepted: true,
            conversation,
        }),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_webhook_conversation_is_retryable_without_starting_more_work() {
        let admission = otto_channels::admission::InboundAdmission::default();
        let held: Vec<_> = (0..8)
            .map(|_| admit_webhook(&admission, "w", "chat", None).ok().unwrap())
            .collect();
        let response = admit_webhook(&admission, "w", "chat", None)
            .err()
            .expect("full conversation");
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert!(admit_webhook(&admission, "w", "other", None).is_ok());
        drop(held);
        assert!(admit_webhook(&admission, "w", "chat", None).is_ok());
    }

    #[test]
    fn ct_eq_matches_only_identical_keys() {
        assert!(ct_eq(b"s3cret-key", b"s3cret-key"));
        assert!(ct_eq(b"", b""));
        assert!(!ct_eq(b"s3cret-key", b"s3cret-keX"));
        assert!(!ct_eq(b"short", b"longer-key"));
        assert!(!ct_eq(b"longer-key", b"short"));
        assert!(!ct_eq(b"", b"nonempty"));
    }

    #[test]
    fn extract_key_prefers_custom_header_then_bearer() {
        let mut h = HeaderMap::new();
        h.insert("x-otto-webhook-key", "abc123".parse().unwrap());
        assert_eq!(extract_key(&h).as_deref(), Some("abc123"));

        let mut h = HeaderMap::new();
        h.insert(
            axum::http::header::AUTHORIZATION,
            "Bearer tok-987".parse().unwrap(),
        );
        assert_eq!(extract_key(&h).as_deref(), Some("tok-987"));

        assert_eq!(extract_key(&HeaderMap::new()), None);
    }

    #[test]
    fn client_ip_key_uses_verified_extension_and_ignores_spoofed_headers() {
        let verified = ClientIp {
            ip: std::net::IpAddr::V4(std::net::Ipv4Addr::new(203, 0, 113, 9)),
            local: false,
        };
        assert_eq!(client_ip_key(Some(&verified)), "203.0.113.9");
        assert_eq!(client_ip_key(None), "unknown");
    }

    #[tokio::test]
    async fn webhook_key_guard_scrubs_internal_store_errors_on_500() {
        let tmp = tempfile::tempdir().unwrap();
        let pool = crate::test_support::mem_pool().await;
        // Drop integrations table so ctx.integrations_store.get returns Error::Internal with SQLite details.
        sqlx::query("DROP TABLE workspace_integrations")
            .execute(&pool)
            .await
            .unwrap();
        let ctx = ServerCtx::for_tests(&pool, tmp.path().join("data")).await;
        let resp = webhook_key_guard(&ctx, &"ws-err-test".into(), &HeaderMap::new(), None)
            .await
            .unwrap_err();
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let bytes = axum::body::to_bytes(resp.into_body(), 4096).await.unwrap();
        let body = String::from_utf8_lossy(&bytes);
        assert!(body.contains("internal server error"), "{body}");
        assert!(
            !body.contains("no such table"),
            "internal error leaked: {body}"
        );
    }
}
