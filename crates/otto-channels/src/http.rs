//! Axum router for workspace channel-integration endpoints.
//! All paths are relative to the `/api/v1` mount point.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Extension, Json, Router};
use otto_core::api::{Problem, UpsertIntegrationReq};
use otto_core::auth::{AuthUser, RoleChecker};
use otto_core::domain::{Channel, Integration, WorkspaceRole};
use otto_core::secrets::SecretStore;
use otto_core::{Error, Id};
use otto_state::{IntegrationsRepo, WorkspacesRepo};
use serde::Serialize;

use crate::adapter::Adapter;
use crate::seed;
use crate::slack::SlackAdapter;
use crate::telegram::TelegramAdapter;

/// Dependencies the channels router needs from the host application state.
pub trait ChannelsCtx: Send + Sync + 'static {
    fn integrations(&self) -> &IntegrationsRepo;
    fn secrets(&self) -> &Arc<dyn SecretStore>;
    fn roles(&self) -> &Arc<dyn RoleChecker>;
    fn workspaces(&self) -> &WorkspacesRepo;
    /// Which of the caller's connected Slack teams this credential may act in
    /// as the person (`as=user` Slack tools): every team for a person or a
    /// session they run directly; for a personal agent only the teams its
    /// owner allowed ("Can act as me in Slack", default none). See
    /// [`crate::slack_as_me::caller_scope`].
    fn slack_as_me<'a>(
        &'a self,
        auth: &'a otto_core::auth::AuthContext,
    ) -> otto_core::auth::BoxFuture<'a, otto_core::Result<crate::slack_user_tokens::AsMe>> {
        Box::pin(async move {
            crate::slack_as_me::caller_scope(&self.integrations().pool(), auth).await
        })
    }
    /// The Slack Web API root (tests point it at a loopback mock).
    fn slack_api_base(&self) -> String {
        crate::slack_api::SLACK_API.to_string()
    }
}

impl ChannelsCtx for Arc<dyn ChannelsCtx> {
    fn integrations(&self) -> &IntegrationsRepo {
        (**self).integrations()
    }
    fn secrets(&self) -> &Arc<dyn SecretStore> {
        (**self).secrets()
    }
    fn roles(&self) -> &Arc<dyn RoleChecker> {
        (**self).roles()
    }
    fn workspaces(&self) -> &WorkspacesRepo {
        (**self).workspaces()
    }
    fn slack_as_me<'a>(
        &'a self,
        auth: &'a otto_core::auth::AuthContext,
    ) -> otto_core::auth::BoxFuture<'a, otto_core::Result<crate::slack_user_tokens::AsMe>> {
        (**self).slack_as_me(auth)
    }
    fn slack_api_base(&self) -> String {
        (**self).slack_api_base()
    }
}

// ---------------------------------------------------------------------------
// Error → response
// ---------------------------------------------------------------------------

struct ApiErr(Error);

impl From<Error> for ApiErr {
    fn from(e: Error) -> Self {
        Self(e)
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

type ApiResult<T> = std::result::Result<T, ApiErr>;

// ---------------------------------------------------------------------------
// Router
// ---------------------------------------------------------------------------

/// Build the channels router. Paths are relative to the `/api/v1` mount point.
pub fn router(ctx: Arc<dyn ChannelsCtx>) -> Router {
    let r = Router::new()
        .route("/workspaces/{id}/integrations", get(list_integrations))
        .route(
            "/workspaces/{id}/integrations/status",
            get(integration_status),
        )
        .route(
            "/workspaces/{id}/integrations/{channel}",
            put(upsert_integration).delete(delete_integration),
        )
        .route(
            "/workspaces/{id}/integrations/{channel}/test",
            post(test_integration),
        )
        .route(
            "/workspaces/{id}/integrations/seed-from-loom",
            post(seed_from_loom),
        )
        .route(
            "/workspaces/{id}/integrations/slack/directory",
            get(slack_directory),
        );
    crate::slack_tools::routes(r).with_state(ctx)
}

/// Response body for a test-message call.
#[derive(Serialize)]
pub struct TestMessageResp {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

async fn list_integrations(
    State(s): State<Arc<dyn ChannelsCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
) -> ApiResult<Json<Vec<Integration>>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Viewer)
        .await?;
    let list = s.integrations().list(&ws_id).await?;
    Ok(Json(list))
}

/// `GET /api/v1/workspaces/{id}/integrations/status` — the live state of each
/// enabled Slack / Telegram listener (connecting, connected, reconnecting with
/// the last error, waiting for a token, …). In-memory; an integration that is
/// disabled (or a webhook, which has no listener) has no entry.
async fn integration_status(
    State(s): State<Arc<dyn ChannelsCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
) -> ApiResult<Json<Vec<crate::health::ListenerStatus>>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Viewer)
        .await?;
    Ok(Json(crate::health::snapshot(&ws_id)))
}

/// `GET /api/v1/workspaces/{id}/integrations/slack/directory[?refresh=1]` —
/// the Slack workspace's members and channels (via the saved bot token) so
/// the settings card can show names next to ids. Editor-gated like the rest
/// of the card's configuration; never errors on a Slack-side failure — each
/// part carries its own `*_error` and the UI falls back to bare ids.
async fn slack_directory(
    State(s): State<Arc<dyn ChannelsCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
    Query(params): Query<HashMap<String, String>>,
) -> ApiResult<Json<crate::slack_directory::SlackDirectory>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Editor)
        .await?;
    let token = otto_core::secrets::get_async(s.secrets(), &format!("chan-bot-{ws_id}-slack"))
        .await
        .ok()
        .flatten()
        .filter(|t| !t.trim().is_empty());
    let Some(token) = token else {
        let missing = "Save a Slack bot token first.".to_string();
        return Ok(Json(crate::slack_directory::SlackDirectory {
            users_error: Some(missing.clone()),
            channels_error: Some(missing),
            ..Default::default()
        }));
    };
    let refresh = params
        .get("refresh")
        .is_some_and(|v| matches!(v.as_str(), "1" | "true"));
    Ok(Json(crate::slack_directory::lookup(&token, refresh).await))
}

/// Configuring a bridge (tokens, allowed users, `open_to_all`, the webhook
/// key) decides who may drive sessions and runs that execute AS THE OWNER
/// (`Bridge::root_user_id`, webhook runs `created_by = root`). So only the
/// owner — root, on their own credential — may set one up; a non-root
/// workspace editor would otherwise mint themselves root-identity agents.
fn require_owner_for_bridge(user: &otto_core::domain::User) -> Result<(), Error> {
    if otto_core::auth::root_authority(user) {
        Ok(())
    } else {
        Err(Error::Forbidden(
            "only the owner can configure a channel bridge: its sessions run as the owner".into(),
        ))
    }
}

async fn upsert_integration(
    State(s): State<Arc<dyn ChannelsCtx>>,
    Extension(user): Extension<AuthUser>,
    Path((ws_id, channel_str)): Path<(Id, String)>,
    Json(req): Json<UpsertIntegrationReq>,
) -> ApiResult<Json<Integration>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Editor)
        .await?;
    require_owner_for_bridge(&user.0)?;
    let channel = Channel::parse(&channel_str)
        .ok_or_else(|| Error::Invalid(format!("unknown channel '{channel_str}'")))?;

    // One listener per bot: refuse to ENABLE an integration whose inbound
    // token (Slack app token / Telegram bot token) another workspace's enabled
    // integration already listens with. Checked before any secret is stored so
    // a refused request changes nothing.
    if req.enabled {
        let incoming = match channel {
            Channel::Slack => req.app_token.as_deref(),
            Channel::Telegram => req.bot_token.as_deref(),
            Channel::Webhook => None,
        }
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string);
        // Fall back to the stored listener token (read off the worker pool).
        let incoming = match (incoming, listener_token_ref(&ws_id, channel)) {
            (Some(t), _) => Some(t),
            (None, Some(r)) => otto_core::secrets::get_async(s.secrets(), &r)
                .await
                .ok()
                .flatten()
                .filter(|t| !t.is_empty()),
            (None, None) => None,
        };
        if let Some(token) = incoming {
            ensure_listener_token_unique(&s, &ws_id, channel, &token).await?;
        }
    }

    // Store bot token if provided and non-empty.
    let bot_token_ref = if let Some(tok) = req.bot_token.as_deref().filter(|t| !t.trim().is_empty())
    {
        let r = format!("chan-bot-{}-{}", ws_id, channel.as_str());
        otto_core::secrets::put_async(s.secrets(), &r, tok).await?;
        Some(r)
    } else {
        None
    };

    // Store app token if provided and non-empty (Slack-only in practice).
    let app_token_ref = if let Some(tok) = req.app_token.as_deref().filter(|t| !t.trim().is_empty())
    {
        let r = format!("chan-app-{}-{}", ws_id, channel.as_str());
        otto_core::secrets::put_async(s.secrets(), &r, tok).await?;
        Some(r)
    } else {
        None
    };

    s.integrations()
        .upsert(
            &ws_id,
            channel,
            req.enabled,
            bot_token_ref,
            app_token_ref,
            &req.allowed_users,
            req.agent_reply,
            &req.reply_instructions,
            &req.channel_id,
            &req.preferred_cli,
        )
        .await?;
    if let Some(open) = req.open_to_all {
        s.integrations()
            .set_open_to_all(&ws_id, channel, open)
            .await?;
    }

    let integration = s
        .integrations()
        .get(&ws_id, channel)
        .await?
        .ok_or_else(|| Error::Internal("integration not found after upsert".into()))?;
    Ok(Json(integration))
}

/// Keychain ref of the token that identifies a channel's inbound listener: the
/// Slack **app** token (Socket Mode connection) or the Telegram bot token
/// (`getUpdates` long-poll). Webhooks have no listener.
pub(crate) fn listener_token_ref(ws_id: &str, channel: Channel) -> Option<String> {
    match channel {
        Channel::Slack => Some(format!("chan-app-{ws_id}-slack")),
        Channel::Telegram => Some(format!("chan-bot-{ws_id}-telegram")),
        Channel::Webhook => None,
    }
}

/// The workspace (other than `ws_id`) among the `enabled` integrations whose
/// `channel` listener uses `token`, reading stored tokens via `secret`.
fn workspace_listening_with(
    enabled: &[Integration],
    ws_id: &str,
    channel: Channel,
    token: &str,
    secret: impl Fn(&str) -> Option<String>,
) -> Option<Id> {
    enabled
        .iter()
        .filter(|o| o.channel == channel && o.workspace_id != ws_id)
        .find(|o| {
            listener_token_ref(&o.workspace_id, channel)
                .and_then(|r| secret(&r))
                .is_some_and(|t| t == token)
        })
        .map(|o| o.workspace_id.clone())
}

/// `Err(Conflict)` when another workspace's ENABLED `channel` integration
/// listens with the same `token`. Two Socket Mode connections on one Slack app
/// get each event delivered to only ONE of them at random, so messages would
/// land in a random workspace (wrong repos/cwd, wrong `allowed_users`) and a
/// thread could alternate between two agents; two Telegram pollers on one bot
/// fight over `getUpdates` (409s) the same way.
async fn ensure_listener_token_unique(
    s: &dyn ChannelsCtx,
    ws_id: &Id,
    channel: Channel,
    token: &str,
) -> std::result::Result<(), Error> {
    let enabled = s.integrations().list_all_enabled().await?;
    // Read the candidates' tokens up front via `get_async` (a Keychain miss
    // must not park a runtime worker), then match synchronously.
    let mut tokens: std::collections::HashMap<String, Option<String>> = Default::default();
    for o in enabled
        .iter()
        .filter(|o| o.channel == channel && o.workspace_id != *ws_id)
    {
        if let Some(r) = listener_token_ref(&o.workspace_id, channel) {
            if let std::collections::hash_map::Entry::Vacant(slot) = tokens.entry(r) {
                let v = otto_core::secrets::get_async(s.secrets(), slot.key())
                    .await
                    .ok()
                    .flatten();
                slot.insert(v);
            }
        }
    }
    let clash = workspace_listening_with(&enabled, ws_id, channel, token, |r| {
        tokens.get(r).cloned().flatten()
    });
    let Some(other_ws) = clash else {
        return Ok(());
    };
    let name = s
        .workspaces()
        .get(&other_ws)
        .await
        .map(|w| w.name)
        .unwrap_or_else(|_| other_ws.clone());
    let what = match channel {
        Channel::Slack => "Slack app token",
        _ => "bot token",
    };
    Err(Error::Conflict(format!(
        "this {what} is already used by the enabled {} integration of workspace \
         '{name}'. One bot can only feed one workspace — the platform delivers each \
         message to just one of its connections, so both workspaces would receive a \
         random share. Disable that integration first, or create a separate {} app/bot \
         for this workspace.",
        channel.as_str(),
        channel.as_str()
    )))
}

async fn delete_integration(
    State(s): State<Arc<dyn ChannelsCtx>>,
    Extension(user): Extension<AuthUser>,
    Path((ws_id, channel_str)): Path<(Id, String)>,
) -> ApiResult<StatusCode> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Editor)
        .await?;
    require_owner_for_bridge(&user.0)?;
    let channel = Channel::parse(&channel_str)
        .ok_or_else(|| Error::Invalid(format!("unknown channel '{channel_str}'")))?;

    // Delete keychain secrets (ignore errors — they may already be absent).
    if let Ok(Some((bot_ref, app_ref))) = s.integrations().get_refs(&ws_id, channel).await {
        for r in [bot_ref, app_ref].into_iter().flatten() {
            let _ = otto_core::secrets::delete_async(s.secrets(), &r).await;
        }
    }

    s.integrations().delete(&ws_id, channel).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /api/v1/workspaces/{id}/integrations/{channel}/test`
///
/// Sends "Otto is connected ✅" to the integration's configured default chat.
/// Returns `{ ok: true }` on success or `{ ok: false, error: "…" }` on failure.
/// Editor role required (same as upsert).
async fn test_integration(
    State(s): State<Arc<dyn ChannelsCtx>>,
    Extension(user): Extension<AuthUser>,
    Path((ws_id, channel_str)): Path<(Id, String)>,
) -> ApiResult<Json<TestMessageResp>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Editor)
        .await?;
    let channel = Channel::parse(&channel_str)
        .ok_or_else(|| Error::Invalid(format!("unknown channel '{channel_str}'")))?;

    let integ = s
        .integrations()
        .get(&ws_id, channel)
        .await?
        .ok_or_else(|| Error::NotFound(format!("{channel_str} integration")))?;

    // Webhook has no bot/chat — its "test" probes the configured callback URL
    // (stored in channel_id) by POSTing the connected message to it. Use
    // `send_formatted` because the webhook adapter intentionally no-ops `send`
    // (the streaming activity feed is suppressed for webhooks).
    if channel == Channel::Webhook {
        let url = integ.channel_id.trim();
        if url.is_empty() {
            return Ok(Json(TestMessageResp {
                ok: false,
                error: Some(
                    "No callback URL configured — set one in the webhook settings first.".into(),
                ),
            }));
        }
        let adapter = crate::webhook::WebhookAdapter::new(Some(url.to_string()));
        return match adapter
            .send_formatted("test", None, "Otto is connected \u{2705}")
            .await
        {
            Ok(_) => Ok(Json(TestMessageResp {
                ok: true,
                error: None,
            })),
            Err(e) => {
                let msg = if let Some(core_err) = e.downcast_ref::<Error>() {
                    if matches!(core_err, Error::Internal(_)) {
                        tracing::error!(workspace_id = %ws_id, error = %core_err, "webhook test message internal error");
                    }
                    core_err.public_message()
                } else {
                    tracing::warn!(workspace_id = %ws_id, error = %e, "webhook test message failed");
                    e.to_string()
                };
                Ok(Json(TestMessageResp {
                    ok: false,
                    error: Some(msg),
                }))
            }
        };
    }

    if integ.channel_id.trim().is_empty() {
        return Ok(Json(TestMessageResp {
            ok: false,
            error: Some(
                "No default chat ID configured — set one in the integration settings first.".into(),
            ),
        }));
    }

    // Resolve the bot token from the keychain and build an adapter.
    let adapter: Arc<dyn Adapter> = match channel {
        Channel::Slack => {
            let token =
                otto_core::secrets::get_async(s.secrets(), &format!("chan-bot-{ws_id}-slack"))
                    .await
                    .ok()
                    .flatten();
            match token {
                Some(t) if !t.is_empty() => Arc::new(SlackAdapter::new(t)),
                _ => {
                    return Ok(Json(TestMessageResp {
                        ok: false,
                        error: Some("Slack bot token not set or empty.".into()),
                    }))
                }
            }
        }
        Channel::Telegram => {
            let token =
                otto_core::secrets::get_async(s.secrets(), &format!("chan-bot-{ws_id}-telegram"))
                    .await
                    .ok()
                    .flatten();
            match token {
                Some(t) if !t.is_empty() => Arc::new(TelegramAdapter::new(t)),
                _ => {
                    return Ok(Json(TestMessageResp {
                        ok: false,
                        error: Some("Telegram bot token not set or empty.".into()),
                    }))
                }
            }
        }
        // Handled by the dedicated branch above (callback-URL probe).
        Channel::Webhook => unreachable!("webhook test handled before adapter resolution"),
    };

    let chat = integ.channel_id.trim();
    match adapter.send(chat, None, "Otto is connected \u{2705}").await {
        Ok(_) => Ok(Json(TestMessageResp {
            ok: true,
            error: None,
        })),
        Err(e) => {
            let msg = if let Some(core_err) = e.downcast_ref::<Error>() {
                if matches!(core_err, Error::Internal(_)) {
                    tracing::error!(workspace_id = %ws_id, channel = ?channel, error = %core_err, "channel test message internal error");
                }
                core_err.public_message()
            } else {
                tracing::warn!(workspace_id = %ws_id, channel = ?channel, error = %e, "channel test message failed");
                e.to_string()
            };
            Ok(Json(TestMessageResp {
                ok: false,
                error: Some(msg),
            }))
        }
    }
}

async fn seed_from_loom(
    State(s): State<Arc<dyn ChannelsCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
) -> ApiResult<Json<Vec<Integration>>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Editor)
        .await?;
    require_owner_for_bridge(&user.0)?;
    let integrations = seed::seed_from_loom(&s, &ws_id).await?;
    Ok(Json(integrations))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_owner_configures_a_bridge() {
        let mut user = otto_core::domain::User {
            id: "u".into(),
            username: "u".into(),
            display_name: "u".into(),
            is_root: false,
            disabled: false,
            created_at: chrono::Utc::now(),
        };
        assert!(matches!(
            require_owner_for_bridge(&user),
            Err(Error::Forbidden(_))
        ));
        user.is_root = true;
        assert!(require_owner_for_bridge(&user).is_ok());
    }

    fn integ(ws: &str, channel: Channel) -> Integration {
        Integration {
            workspace_id: ws.to_string(),
            channel,
            enabled: true,
            allowed_users: String::new(),
            open_to_all: false,
            agent_reply: true,
            reply_instructions: String::new(),
            channel_id: String::new(),
            preferred_cli: String::new(),
            has_bot_token: true,
            has_app_token: channel == Channel::Slack,
            updated_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn a_listener_token_can_only_be_enabled_once() {
        let enabled = vec![
            integ("ws_a", Channel::Slack),
            integ("ws_b", Channel::Telegram),
        ];
        let secret = |r: &str| match r {
            "chan-app-ws_a-slack" => Some("xapp-1".to_string()),
            "chan-bot-ws_b-telegram" => Some("123:tg".to_string()),
            _ => None,
        };
        // Same Slack app token as ws_a → clash names ws_a.
        assert_eq!(
            workspace_listening_with(&enabled, "ws_c", Channel::Slack, "xapp-1", secret).as_deref(),
            Some("ws_a")
        );
        // A different app token, or re-saving ws_a itself, is fine.
        assert_eq!(
            workspace_listening_with(&enabled, "ws_c", Channel::Slack, "xapp-2", secret),
            None
        );
        assert_eq!(
            workspace_listening_with(&enabled, "ws_a", Channel::Slack, "xapp-1", secret),
            None
        );
        // Telegram compares the bot token, per channel.
        assert_eq!(
            workspace_listening_with(&enabled, "ws_c", Channel::Telegram, "123:tg", secret)
                .as_deref(),
            Some("ws_b")
        );
        assert_eq!(
            workspace_listening_with(&enabled, "ws_c", Channel::Slack, "123:tg", secret),
            None
        );
    }

    #[derive(Clone)]
    struct TestCtx {
        integrations: IntegrationsRepo,
        workspaces: WorkspacesRepo,
        secrets: Arc<dyn SecretStore>,
        roles: Arc<dyn RoleChecker>,
    }

    impl ChannelsCtx for TestCtx {
        fn integrations(&self) -> &IntegrationsRepo {
            &self.integrations
        }
        fn secrets(&self) -> &Arc<dyn SecretStore> {
            &self.secrets
        }
        fn roles(&self) -> &Arc<dyn RoleChecker> {
            &self.roles
        }
        fn workspaces(&self) -> &WorkspacesRepo {
            &self.workspaces
        }
    }

    struct AllowEditor;
    impl RoleChecker for AllowEditor {
        fn check<'a>(
            &'a self,
            _user: &'a otto_core::domain::User,
            _workspace_id: &'a Id,
            _min: WorkspaceRole,
        ) -> otto_core::auth::BoxFuture<'a, otto_core::Result<()>> {
            Box::pin(async { Ok(()) })
        }
    }

    #[derive(Default)]
    struct MemSecrets(std::sync::Mutex<HashMap<String, String>>);
    impl SecretStore for MemSecrets {
        fn put(&self, key: &str, value: &str) -> otto_core::Result<()> {
            self.0
                .lock()
                .unwrap()
                .insert(key.to_string(), value.to_string());
            Ok(())
        }
        fn get(&self, key: &str) -> otto_core::Result<Option<String>> {
            Ok(self.0.lock().unwrap().get(key).cloned())
        }
        fn delete(&self, key: &str) -> otto_core::Result<()> {
            self.0.lock().unwrap().remove(key);
            Ok(())
        }
    }

    #[tokio::test]
    async fn delete_integration_rejects_non_owner_editor_with_forbidden() {
        let dir =
            std::env::temp_dir().join(format!("otto-chan-http-delete-{}", otto_core::new_id()));
        let pool = otto_state::open(&dir.join("state.db")).await.unwrap();
        let users = otto_state::UsersRepo::new(pool.clone());
        let owner = users.create("owner", "hash", "Owner", true).await.unwrap();
        let editor = users
            .create("editor", "hash", "Editor", false)
            .await
            .unwrap();
        let workspaces = WorkspacesRepo::new(pool.clone());
        let ws = workspaces
            .create("ws", dir.to_str().unwrap(), &owner.id)
            .await
            .unwrap();
        let integrations = IntegrationsRepo::new(pool.clone());
        let mem = Arc::new(MemSecrets::default());
        let bot_ref = format!("chan-bot-{}-slack", ws.id);
        mem.put(&bot_ref, "xoxb-secret").unwrap();
        integrations
            .upsert(
                &ws.id,
                Channel::Slack,
                true,
                Some(bot_ref.clone()),
                None,
                "",
                false,
                "",
                "C123",
                "",
            )
            .await
            .unwrap();

        let ctx = TestCtx {
            integrations: integrations.clone(),
            workspaces,
            secrets: mem.clone(),
            roles: Arc::new(AllowEditor),
        };

        // Non-owner Editor must be rejected with Forbidden, leaving row + secret intact.
        let res = delete_integration(
            State(Arc::new(ctx.clone()) as Arc<dyn ChannelsCtx>),
            Extension(AuthUser(editor)),
            Path((ws.id.clone(), "slack".to_string())),
        )
        .await;
        match res {
            Err(ApiErr(Error::Forbidden(_))) => {}
            Ok(code) => panic!("expected Forbidden, got {code}"),
            Err(ApiErr(other)) => panic!("expected Forbidden, got {other:?}"),
        }
        assert!(integrations
            .get(&ws.id, Channel::Slack)
            .await
            .unwrap()
            .is_some());
        assert_eq!(mem.get(&bot_ref).unwrap().as_deref(), Some("xoxb-secret"));

        // Owner is allowed and removes both the row and keychain secret.
        let status = delete_integration(
            State(Arc::new(ctx) as Arc<dyn ChannelsCtx>),
            Extension(AuthUser(owner)),
            Path((ws.id.clone(), "slack".to_string())),
        )
        .await
        .map_err(|e| e.0)
        .unwrap();
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert!(integrations
            .get(&ws.id, Channel::Slack)
            .await
            .unwrap()
            .is_none());
        assert_eq!(mem.get(&bot_ref).unwrap(), None);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
