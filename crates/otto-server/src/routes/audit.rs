//! Trust & Safety Center: the security audit log + a derived posture snapshot
//! (both root only). The audit log is written best-effort by `ServerCtx::audit`
//! at sensitive sites; this module only reads it. The posture summary derives
//! from the live listener, saved settings and the auth store — no new tables.

use axum::extract::{Query, State};
use axum::Json;
use otto_core::api::{
    evaluate_security_posture, AuditLogQuery, AuditLogResp, SecurityPostureFacts,
    SecurityPostureResp,
};
use otto_rbac::AuthRepo;
use otto_state::{AuditRepo, SettingsRepo};
use serde_json::Value;

use crate::auth::{require_root, CurrentUser};
use crate::error::ApiResult;
use crate::state::ServerCtx;

/// `GET /api/v1/audit-log?from=&to=&action=&user_id=&limit=&offset=` (root only)
/// — a filtered, paged page of audit entries (newest first) plus the total
/// matching the filters.
pub async fn list(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Query(q): Query<AuditLogQuery>,
) -> ApiResult<Json<AuditLogResp>> {
    require_root(&user)?;
    let repo = AuditRepo::new(ctx.pool.clone());
    let (entries, total) = tokio::try_join!(repo.list(&q), repo.count(&q))?;
    Ok(Json(AuditLogResp { entries, total }))
}

pub async fn posture(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<SecurityPostureResp>> {
    require_root(&user)?;
    let now = chrono::Utc::now().to_rfc3339();
    let settings = SettingsRepo::new(ctx.pool.clone());
    let auth_repo = AuthRepo::new(ctx.pool.clone());
    let plugins_repo = ctx.plugins.repo();
    let (
        listener,
        active_api_tokens,
        active_shares,
        active_phone_devices,
        page_count,
        freelist_count,
        journal_mode,
        enabled_plugins,
    ) = tokio::join!(
        settings.get("network_listener"),
        auth_repo.count_active_api_tokens(),
        async {
            sqlx::query_scalar::<_, i64>(
                "SELECT COUNT(*) FROM auth_sessions WHERE kind = 'share' AND expires_at > ?",
            )
            .bind(&now)
            .fetch_one(&ctx.pool)
            .await
            .unwrap_or(0)
        },
        async {
            sqlx::query_scalar::<_, i64>(
                "SELECT COUNT(*) FROM phone_devices WHERE expires_at > ? AND idle_expires_at > ?",
            )
            .bind(&now)
            .bind(&now)
            .fetch_one(&ctx.pool)
            .await
            .unwrap_or(0)
        },
        async {
            sqlx::query_scalar::<_, i64>("PRAGMA page_count")
                .fetch_one(&ctx.pool)
                .await
                .unwrap_or(0)
        },
        async {
            sqlx::query_scalar::<_, i64>("PRAGMA freelist_count")
                .fetch_one(&ctx.pool)
                .await
                .unwrap_or(0)
        },
        async {
            sqlx::query_scalar::<_, String>("PRAGMA journal_mode")
                .fetch_one(&ctx.pool)
                .await
                .ok()
        },
        async { plugins_repo.list_enabled().await.unwrap_or_default() },
    );
    let listener = listener?;
    let work = ctx.remote_work.host_view(false).await?;
    let active_api_tokens = active_api_tokens?;
    let configured_enabled = listener
        .as_ref()
        .and_then(|v| v.get("enabled").and_then(Value::as_bool))
        .unwrap_or(false);
    let configured_port = listener
        .as_ref()
        .and_then(|v| v.get("port").and_then(Value::as_u64))
        .and_then(|p| u16::try_from(p).ok());
    let network_listener_port = crate::transport::network_listener_port();
    let network_listener = network_listener_port.is_some();
    let desired_port = configured_port.or_else(|| ctx.base_url.rsplit(':').next()?.parse().ok());
    let network_listener_restart_required = configured_enabled != network_listener
        || (configured_enabled && desired_port != network_listener_port);
    let plugin_sources: Vec<(String, String)> = enabled_plugins
        .iter()
        .map(|p| (p.slug.clone(), p.source.clone()))
        .collect();
    let data_dir = ctx.data_dir.clone();
    let fs_facts =
        crate::offload::blocking(move || probe_fs_posture(&data_dir, &plugin_sources)).await;
    let facts = SecurityPostureFacts {
        has_encrypted_secrets: fs_facts.has_encrypted_secrets,
        has_plaintext_secrets: fs_facts.has_plaintext_secrets,
        plaintext_backend: otto_keychain::control::global()
            .is_some_and(|store| store.mode() == otto_keychain::SecretsMode::Plaintext),
        orphaned_secret_files: fs_facts.orphaned_secret_files,
        db_mode: fs_facts.db_mode,
        tls_dir_mode: fs_facts.tls_dir_mode,
        tls_key_mode: fs_facts.tls_key_mode,
        network_listener,
        network_listener_port,
        allowed_hosts_env: std::env::var("OTTO_ALLOWED_HOSTS").ok(),
        active_shares,
        active_phone_devices,
        phone_tunnel_host: ctx.phone_tunnel.door().host(),
        remote_work_clients: if work.enabled {
            work.clients.iter().filter(|c| c.can_work).count() as i64
        } else {
            0
        },
        remote_control_clients: if work.control.enabled {
            work.clients.iter().filter(|c| c.can_control).count() as i64
        } else {
            0
        },
        active_api_tokens,
        enabled_plugins: enabled_plugins.len(),
        unrestricted_plugins: fs_facts.unrestricted_plugins,
        jira_cred_plugins: fs_facts.jira_cred_plugins,
        wal_bytes: fs_facts.wal_bytes,
        page_count,
        freelist_count,
        journal_mode,
    };
    let (overall, checks) = evaluate_security_posture(&facts);

    let (network_certificate_sha256, network_certificate_pem, network_origins) =
        crate::transport::network_identity(network_listener_port);
    Ok(Json(SecurityPostureResp {
        network_certificate_sha256,
        network_certificate_pem,
        network_origins,
        network_listener,
        network_listener_port,
        loopback_only: !network_listener,
        network_listener_restart_required,
        active_api_tokens,
        overall,
        checked_at: now,
        checks,
    }))
}

#[derive(Default)]
struct FsPostureProbe {
    has_encrypted_secrets: bool,
    has_plaintext_secrets: bool,
    orphaned_secret_files: usize,
    db_mode: Option<u32>,
    tls_dir_mode: Option<u32>,
    tls_key_mode: Option<u32>,
    wal_bytes: u64,
    unrestricted_plugins: Vec<String>,
    jira_cred_plugins: Vec<String>,
}

#[allow(clippy::disallowed_methods)] // runs inside crate::offload::blocking
fn probe_fs_posture(
    data_dir: &std::path::Path,
    plugin_sources: &[(String, String)],
) -> FsPostureProbe {
    #[cfg(unix)]
    let mode_of = |p: &std::path::Path| -> Option<u32> {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(p)
            .ok()
            .map(|m| m.permissions().mode() & 0o777)
    };
    #[cfg(not(unix))]
    let mode_of = |_p: &std::path::Path| -> Option<u32> { None };

    let orphaned_secret_files = std::fs::read_dir(data_dir)
        .ok()
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter(|e| {
                    e.file_name()
                        .to_str()
                        .is_some_and(|n| n.starts_with("secrets.enc.orphaned-"))
                })
                .count()
        })
        .unwrap_or(0);
    #[derive(serde::Deserialize)]
    struct PluginManifestCaps {
        capabilities: Option<Vec<String>>,
    }
    let mut unrestricted_plugins = Vec::new();
    let mut jira_cred_plugins = Vec::new();
    for (slug, src) in plugin_sources {
        let manifest_path = std::path::Path::new(src).join("otto-plugin.json");
        let caps = std::fs::read_to_string(&manifest_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<PluginManifestCaps>(&raw).ok())
            .and_then(|m| m.capabilities);
        match caps {
            None => unrestricted_plugins.push(slug.clone()),
            Some(list) => {
                if list.iter().any(|c| c == "jira:credentials") {
                    jira_cred_plugins.push(slug.clone());
                }
            }
        }
    }
    FsPostureProbe {
        has_encrypted_secrets: data_dir.join("secrets.enc").exists(),
        has_plaintext_secrets: data_dir.join("secrets.json").exists(),
        orphaned_secret_files,
        db_mode: mode_of(&data_dir.join("otto.db")),
        tls_dir_mode: mode_of(&data_dir.join("tls")),
        tls_key_mode: mode_of(&data_dir.join("tls").join("key.pem")),
        wal_bytes: std::fs::metadata(data_dir.join("otto.db-wal"))
            .map(|m| m.len())
            .unwrap_or(0),
        unrestricted_plugins,
        jira_cred_plugins,
    }
}
