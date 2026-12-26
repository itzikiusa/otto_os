//! Endpoints #1 (health) and #2 (meta).

use std::time::Duration;

use axum::extract::State;
use axum::Json;
use otto_core::api::MetaResp;
use otto_state::{SettingsRepo, UsersRepo};
use serde_json::{json, Value};

use crate::error::{ApiError, ApiResult};
use crate::state::ServerCtx;

/// Current API contract version.
pub const API_VERSION: u32 = 1;

/// `GET /api/v1/health`
pub async fn health() -> Json<Value> {
    Json(json!({ "ok": true }))
}

/// `GET /api/v1/machine/status` — load, the background-agent queue and free
/// disk, for the status-bar chip and Settings ▸ Daemon (any signed-in user).
pub fn machine_routes() -> axum::Router<ServerCtx> {
    use crate::fast_routing::{get, FastRouter};
    FastRouter::new()
        .route(
            "/machine/status",
            get(|State(ctx): State<ServerCtx>| async move {
                Json(ctx.manager.machine_status().await)
            }),
        )
        .into_router()
}

/// `GET /api/v1/system/restart-impact` (root) — what a daemon restart keeps
/// running and what it ends, counted by the crates that own the work (the
/// update / restart dialog).
pub async fn restart_impact(
    State(ctx): State<ServerCtx>,
    crate::auth::CurrentAuthContext(auth): crate::auth::CurrentAuthContext,
) -> ApiResult<Json<otto_core::restart::RestartImpact>> {
    // Session titles, phones and rooms of every user: root's own person only.
    crate::auth::require_root(&auth.effective_user)?;
    crate::auth::require_human(&auth)?;
    let (mut items, rt_items, ctr_items, room_items, phone_items, remote_items) = tokio::join!(
        ctx.manager.restart_impact(),
        ctx.agent_runtime.restart_impact(),
        ctx.containers.restart_impact(),
        ctx.rooms.restart_impact(),
        otto_phone::restart_impact(&ctx.pool),
        otto_remote_work::restart_impact(&ctx.remote_work),
    );
    items.extend(rt_items);
    items.extend(ctx.ide.restart_impact());
    items.extend(ctr_items);
    items.extend(ctx.brokers.restart_impact());
    items.extend(room_items);
    items.extend(
        ctx.browser
            .live_if_started()
            .map(|l| l.restart_impact())
            .unwrap_or_default(),
    );
    items.extend(phone_items);
    items.extend(remote_items);
    items.extend(ctx.db_explorer.restart_impact());
    let docs = ctx.vault_docs_runs.lock().map_or(0, |r| {
        r.values().filter(|e| e.run.finished_at.is_none()).count()
    });
    let renders = crate::design_blender::running_jobs(&ctx.design_jobs);
    items.push(otto_core::restart::ImpactItem::jobs(&[
        ("Blender render", renders),
        ("docs run", docs),
    ]));
    Ok(Json(items.into()))
}

/// Whether the request carries a bearer that verifies as a full (unscoped,
/// non-MCP) account credential. A share link — verified or still OTP-pending —
/// and an MCP token are NOT "signed in" here (S8-308): a leaked share link
/// must not learn tool/provider versions or the second loopback base.
async fn caller_authenticated(ctx: &ServerCtx, headers: &axum::http::HeaderMap) -> bool {
    let Some(token) = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|t| !t.is_empty())
    else {
        return false;
    };
    ctx.authenticator
        .authenticate(token)
        .await
        .is_ok_and(|auth| !auth.is_scoped() && !auth.mcp_only)
}

/// `GET /api/v1/meta`
///
/// Public (the login / onboarding screens need it), but an UNAUTHENTICATED
/// caller once onboarding is done gets only `{version, api_version,
/// needs_onboarding}` — tool and provider versions, the listener flag and the
/// second loopback base are for signed-in callers (S8-04: this route is
/// reachable by anyone through the tunnel's public hostname). Before
/// onboarding there is no account to protect, so the first-run screen still
/// sees the tool checks.
async fn has_any_users(pool: &otto_state::DbPool) -> otto_core::Result<bool> {
    static KNOWN: std::sync::OnceLock<std::sync::RwLock<std::collections::HashSet<u64>>> =
        std::sync::OnceLock::new();
    let set = KNOWN.get_or_init(Default::default);
    if set.read().is_ok_and(|g| g.contains(&pool.id())) {
        return Ok(true);
    }
    let has = UsersRepo::new(pool.clone()).count().await? > 0;
    if has {
        if let Ok(mut g) = set.write() {
            g.insert(pool.id());
        }
    }
    Ok(has)
}

pub async fn meta(
    State(ctx): State<ServerCtx>,
    headers: axum::http::HeaderMap,
) -> ApiResult<Json<MetaResp>> {
    let needs_onboarding = !has_any_users(&ctx.pool).await?;
    if !needs_onboarding && !caller_authenticated(&ctx, &headers).await {
        return Ok(Json(MetaResp {
            version: ctx.version.clone(),
            api_version: API_VERSION,
            needs_onboarding,
            ..Default::default()
        }));
    }

    let settings = SettingsRepo::new(ctx.pool.clone());
    let (net_val, def_val) = tokio::try_join!(
        settings.get_cached("network_listener", Duration::from_secs(5)),
        settings.get_cached(
            otto_state::settings::DEFAULT_PROVIDER_KEY,
            Duration::from_secs(5)
        ),
    )?;
    let network_listener = net_val
        .and_then(|v| v.get("enabled").and_then(Value::as_bool))
        .unwrap_or(false);
    let providers = ctx.manager.providers().names();
    let model_flags = providers
        .iter()
        .map(|p| (p.clone(), ctx.manager.providers().supports_model(p)))
        .collect();
    let default_provider = def_val
        .as_ref()
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|s| !s.is_empty() && providers.iter().any(|p| p == s));

    // Probe the configured executable, not merely a provider's display name.
    // This makes custom providers and builtin command overrides first-class in
    // every launch readiness surface without executing custom version commands.
    let tool_specs = otto_sessions::tool_probe::tool_specs(
        providers
            .iter()
            .map(|name| (name.as_str(), ctx.manager.providers().program_for(name))),
    );
    let probe = otto_sessions::provider_models::ModelProbe::for_registry(ctx.manager.providers());
    let provider_families: std::collections::HashMap<String, String> =
        probe.families.iter().cloned().collect();
    // The shell needs identity and settings before it can open any page.
    // Give fast local discovery half a frame, then let the same single-flight
    // probes finish behind the response. Refresh even if only tools were late.
    const INLINE: Duration = Duration::from_millis(8);
    let ((tools, tools_pending), (provider_models, models_pending)) = tokio::join!(
        otto_sessions::tool_probe::probe_tools_within(tool_specs, INLINE),
        otto_sessions::provider_models::probe_provider_models_within(&probe, INLINE),
    );
    let provider_models_provisional = tools_pending || models_pending;

    Ok(Json(MetaResp {
        version: ctx.version.clone(),
        api_version: API_VERSION,
        needs_onboarding,
        network_listener,
        tools,
        providers,
        default_provider,
        model_flags,
        provider_models,
        provider_models_provisional,
        runtime_capabilities: otto_core::agent_runtime::RuntimeProvider::ALL
            .into_iter()
            .map(|p| {
                let caps = otto_core::agent_runtime::RuntimeCapabilities::for_provider(p);
                (p.as_str().to_string(), caps)
            })
            .collect(),
        provider_families,
        provider_account_parents: ctx.manager.providers().account_parents(),
        provider_resumable: ctx.manager.providers().resume_flags(),
        provider_terminal_effort: ctx.manager.provider_terminal_effort(),
        alt_loopback_base: crate::transport::alt_loopback_base(),
    }))
}

// ---------------------------------------------------------------------------
// Walkthrough video redirect resolver
// ---------------------------------------------------------------------------

/// The only origin the resolver will touch: walkthrough MP4s are assets of the
/// rolling `walkthroughs` GitHub release. GitHub answers with a 302 to a
/// short-lived signed `release-assets.githubusercontent.com` URL — and WebKit
/// (the desktop webview) refuses a `<video src>` that redirects
/// (`MEDIA_ERR_SRC_NOT_SUPPORTED`), while Chromium tolerates it. Resolving the
/// hop here lets the page point the element straight at the final URL.
const WALKTHROUGH_ORIGIN: &str = "https://github.com/";

#[derive(serde::Deserialize)]
pub struct ResolveWalkthroughQuery {
    pub url: String,
}

#[derive(serde::Serialize)]
pub struct ResolveWalkthroughResp {
    /// Final, directly-playable URL (after following GitHub's redirect), or
    /// the input unchanged when it did not redirect.
    pub url: String,
}

/// `GET /api/v1/walkthroughs/resolve?url=` — follow the GitHub release-asset
/// redirect (one hop, HEAD, no body) and return the final URL. Refuses any
/// URL outside `https://github.com/` so this can never become an open
/// redirect prober.
pub async fn resolve_walkthrough(
    axum::extract::Query(q): axum::extract::Query<ResolveWalkthroughQuery>,
) -> ApiResult<Json<ResolveWalkthroughResp>> {
    // Parse, then rebuild from the parsed parts: the request only ever
    // carries an `https://github.com/<path>` URL — never the caller's raw
    // string, and never another scheme / host / port.
    let parsed = reqwest::Url::parse(q.url.trim())
        .ok()
        .filter(|u| {
            u.scheme() == "https" && u.host_str() == Some("github.com") && u.port().is_none()
        })
        .ok_or_else(|| {
            ApiError(otto_core::Error::Invalid(
                "only github.com walkthrough assets can be resolved".into(),
            ))
        })?;
    let mut safe = reqwest::Url::parse(WALKTHROUGH_ORIGIN).map_err(|e| {
        ApiError(otto_core::Error::Internal(format!(
            "walkthrough origin: {e}"
        )))
    })?;
    safe.set_path(parsed.path());
    safe.set_query(parsed.query());
    let url = resolve_one_hop(safe.as_str())
        .await
        .map_err(|e| ApiError(otto_core::Error::Upstream(e)))?;
    Ok(Json(ResolveWalkthroughResp { url }))
}

/// HEAD `url` without following redirects; return its `Location` (only when
/// it is an https URL) or `url` itself for a non-redirect answer.
async fn resolve_one_hop(url: &str) -> Result<String, String> {
    static CLIENT: std::sync::OnceLock<Result<reqwest::Client, String>> =
        std::sync::OnceLock::new();
    otto_netguard::check_url(url).await?;
    let client = CLIENT
        .get_or_init(|| {
            otto_netguard::guarded_client_builder()
                .timeout(Duration::from_secs(10))
                .redirect(reqwest::redirect::Policy::none())
                .user_agent("otto-walkthroughs")
                .build()
                .map_err(|e| e.to_string())
        })
        .as_ref()
        .map_err(Clone::clone)?;
    let resp = client.head(url).send().await.map_err(|e| e.to_string())?;
    if resp.status().is_redirection() {
        let loc = resp
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| "redirect without Location".to_string())?;
        if !loc.starts_with("https://") {
            return Err("redirect target is not https".into());
        }
        return Ok(loc.to_string());
    }
    if !resp.status().is_success() {
        return Err(format!("{url}: HTTP {}", resp.status()));
    }
    Ok(url.to_string())
}

#[cfg(test)]
mod walkthrough_tests {
    use super::*;

    /// S8-308: only a full account credential counts as "signed in" for
    /// `/meta`'s detail — never a share link or an MCP token.
    #[tokio::test]
    async fn share_and_mcp_tokens_are_not_signed_in_for_meta() {
        let pool = crate::test_support::mem_pool().await;
        let tmp = tempfile::tempdir().unwrap();
        let ctx = ServerCtx::for_tests(&pool, tmp.path()).await;
        let owner = otto_state::UsersRepo::new(pool.clone())
            .create("s8308", "x", "Owner", true)
            .await
            .unwrap();
        let repo = otto_rbac::AuthRepo::new(pool.clone());
        let login = repo.issue(&owner.id).await.unwrap();
        let (share, _) = repo
            .issue_share_token(
                &owner.id,
                &otto_core::Id::from("S1"),
                otto_core::domain::WorkspaceRole::Viewer,
                3600,
                None,
            )
            .await
            .unwrap();
        let mcp = repo.issue_mcp_token(&owner.id, None).await.unwrap();
        let headers = |t: &str| {
            let mut h = axum::http::HeaderMap::new();
            h.insert(
                axum::http::header::AUTHORIZATION,
                format!("Bearer {t}").parse().unwrap(),
            );
            h
        };
        assert!(caller_authenticated(&ctx, &headers(&login)).await);
        assert!(!caller_authenticated(&ctx, &headers(&share)).await);
        assert!(!caller_authenticated(&ctx, &headers(&mcp)).await);
    }

    /// D-016: every owner is asked and the JSON is the contract's shape; an
    /// idle daemon ends (and keeps) nothing.
    #[tokio::test]
    async fn restart_impact_of_an_idle_daemon_is_empty() {
        let pool = crate::test_support::mem_pool().await;
        let tmp = tempfile::tempdir().unwrap();
        let ctx = ServerCtx::for_tests(&pool, tmp.path()).await;
        let user = |is_root| otto_core::domain::User {
            id: "u".into(),
            username: "u".into(),
            display_name: "U".into(),
            is_root,
            disabled: false,
            created_at: chrono::Utc::now(),
        };
        let person = otto_core::auth::AuthContext::automation(&user(true), "test");
        let auth = |a: &otto_core::auth::AuthContext| crate::auth::CurrentAuthContext(a.clone());
        let Json(impact) = restart_impact(State(ctx.clone()), auth(&person))
            .await
            .unwrap();
        assert_eq!(
            serde_json::to_value(impact).unwrap(),
            json!({"keeps": [], "ends": []})
        );
        // C1-015: a non-root user, and root's own agent / MCP credentials,
        // are refused — the answer lists every user's sessions and phones.
        let non_root = otto_core::auth::AuthContext::automation(&user(false), "test");
        let mut agent = person.clone();
        agent.managed_session_id = Some("s1".into());
        let mut mcp = person.clone();
        mcp.mcp_only = true;
        for who in [non_root, agent, mcp] {
            assert!(restart_impact(State(ctx.clone()), auth(&who))
                .await
                .is_err());
        }
    }

    #[tokio::test]
    async fn rejects_non_github_urls() {
        let r = resolve_walkthrough(axum::extract::Query(ResolveWalkthroughQuery {
            url: "https://example.com/x.mp4".into(),
        }))
        .await;
        assert!(matches!(r, Err(ApiError(otto_core::Error::Invalid(_)))));
    }

    /// Network: follows GitHub's 302 to the signed release-assets URL.
    #[tokio::test]
    #[ignore = "needs network"]
    async fn resolves_github_release_asset() {
        let url = resolve_one_hop(
            "https://github.com/itzikiusa/otto_os/releases/download/walkthroughs/Intro.mp4",
        )
        .await
        .unwrap();
        assert!(
            url.starts_with("https://release-assets.githubusercontent.com/"),
            "{url}"
        );
    }
}
