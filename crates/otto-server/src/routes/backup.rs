//! Settings export/import and state backup/restore (C3).
//!
//! Four root-only endpoints:
//!
//!   GET  /settings/export  — full settings JSON with secrets EXCLUDED (redacted)
//!   POST /settings/import  — apply a subset of non-secret settings
//!   GET  /state/backup     — portable non-secret snapshot (settings + manifest)
//!   POST /state/restore    — restore non-secret settings from a backup
//!
//! Secrets never leave this trust boundary. Every mutation and the export reads
//! append an audit row via `record_action`.
//!
//! The `record_action` helper at the bottom of this module is re-used by
//! `settings.rs` and `auth_routes.rs` for the few additional high-value sites
//! we wire without touching cross-cutting call sites.

use axum::extract::{DefaultBodyLimit, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use otto_state::{NewAuditEntry, SettingsRepo};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::auth::{require_root, CurrentUser};
use crate::error::{ApiError, ApiResult};
use crate::fast_routing::{get, post, FastRouter};
use crate::state::ServerCtx;

// ---------------------------------------------------------------------------
// Route assembly
// ---------------------------------------------------------------------------

pub fn backup_routes() -> Router<ServerCtx> {
    FastRouter::new()
        .route("/settings/export", get(export_settings))
        .route("/settings/import", post(import_settings))
        .route("/state/backup", get(state_backup))
        .route("/state/restore", post(state_restore))
        .merge(
            FastRouter::new()
                .route("/state/archive", get(full_archive))
                .route("/state/archive/preview", post(archive_preview))
                .route("/state/archive/restore", post(archive_restore))
                .into_router()
                .layer(DefaultBodyLimit::max(
                    crate::state_archive::MAX_ARCHIVE_BYTES + 1024 * 1024,
                )),
        )
        .into_router()
}

// ---------------------------------------------------------------------------
// Secret-key filter
//
// Top-level setting keys whose names match any of these patterns are excluded
// from exports wholesale. Value-level heuristics in `otto_core::redact` catch
// embedded secrets in non-excluded values; this list handles settings whose
// values are Keychain refs or raw credentials that the heuristic might miss.
// ---------------------------------------------------------------------------

/// Returns `true` when a top-level settings key should be withheld from exports.
/// Import uses the same filter so a re-ingested file can never smuggle secrets in.
pub use otto_state::archive_schema::is_secret_key;

/// Run a redaction pass on a raw settings map and return the scrubbed output
/// plus the list of top-level keys that were excluded entirely.
fn scrub_settings(raw: Map<String, Value>) -> (Map<String, Value>, Vec<String>) {
    let mut out = Map::with_capacity(raw.len());
    let mut excluded = Vec::new();
    for (k, v) in raw {
        if is_secret_key(&k) {
            excluded.push(k);
            continue;
        }
        // Value-level: strip embedded JWTs, Bearer tokens, PEM blocks, emails
        // that might appear inside config blobs such as `pr_review`.
        let redacted = otto_core::redact::redact_json(&v);
        out.insert(k, redacted.value);
    }
    excluded.sort();
    (out, excluded)
}

// ---------------------------------------------------------------------------
// GET /settings/export
// ---------------------------------------------------------------------------

/// Response body for `GET /settings/export`.
#[derive(Debug, Serialize, Deserialize)]
pub struct SettingsExportResp {
    /// Scrubbed settings (no secrets, no Keychain refs).
    pub settings: Map<String, Value>,
    /// Top-level keys excluded because they matched the secret filter.
    pub excluded_keys: Vec<String>,
    /// Format version; bump when the shape changes.
    pub export_format: u32,
}

/// `GET /api/v1/settings/export` — daemon settings JSON with secrets excluded.
///
/// Root only. The response is safe to download and store outside the trust
/// boundary. An audit row is written (action `settings.export`).
pub async fn export_settings(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<SettingsExportResp>> {
    require_root(&user)?;

    let raw = SettingsRepo::new(ctx.pool.clone()).all().await?;
    let (settings, excluded_keys) = scrub_settings(raw);

    record_action(
        &ctx,
        &user.id,
        "settings.export",
        None,
        Some(serde_json::json!({ "excluded_key_count": excluded_keys.len() })),
    )
    .await;

    Ok(Json(SettingsExportResp {
        settings,
        excluded_keys,
        export_format: 1,
    }))
}

// ---------------------------------------------------------------------------
// POST /settings/import
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct SettingsImportReq {
    /// Settings map to merge. Secret-keyed entries are rejected silently.
    pub settings: Map<String, Value>,
}

/// `POST /api/v1/settings/import` — merge non-secret settings.
///
/// Root only. Secret-keyed entries are rejected; Keychain refs are never
/// imported. Returns the full settings after the merge. Providers are reloaded
/// immediately if `providers` was in the payload, matching `PUT /settings`.
pub async fn import_settings(
    State(ctx): State<ServerCtx>,
    auth: crate::auth::CurrentAuthContext,
    CurrentUser(user): CurrentUser,
    Json(req): Json<SettingsImportReq>,
) -> ApiResult<Json<Map<String, Value>>> {
    require_root(&user)?;
    crate::auth::require_human(&auth.0)?;

    let repo = SettingsRepo::new(ctx.pool.clone());
    let mut filtered = Map::with_capacity(req.settings.len());
    let mut accepted: Vec<String> = Vec::with_capacity(req.settings.len());
    let mut rejected: Vec<String> = Vec::new();

    for (key, value) in &req.settings {
        if is_secret_key(key) {
            rejected.push(key.clone());
            continue;
        }
        filtered.insert(key.clone(), value.clone());
        accepted.push(key.clone());
    }

    // Apply the exact same validation & atomic commit guarantees as `PUT /settings`.
    let extra_plugins = crate::routes::settings::validate_settings_patch(&filtered)?;
    repo.put_many(&filtered).await?;
    crate::routes::settings::apply_setting_side_effects(
        &ctx,
        &repo,
        &filtered,
        extra_plugins.as_deref(),
    )
    .await;

    accepted.sort();
    rejected.sort();

    if !rejected.is_empty() {
        tracing::info!(
            user = %user.id,
            "settings.import: rejected secret-keyed entries: {:?}",
            rejected
        );
    }

    record_action(
        &ctx,
        &user.id,
        "settings.import",
        None,
        Some(serde_json::json!({
            "accepted_keys": accepted,
            "rejected_secret_keys": rejected,
        })),
    )
    .await;

    Ok(Json(repo.all().await?))
}

// ---------------------------------------------------------------------------
// GET /state/backup
// ---------------------------------------------------------------------------

/// Non-sensitive live-state manifest included in the backup.
#[derive(Debug, Serialize, Deserialize)]
pub struct StateManifest {
    /// Non-sensitive display names of active (non-archived) workspaces.
    pub workspace_names: Vec<String>,
    /// Total non-archived workspace count.
    pub workspace_count: usize,
    /// Highest applied migration version number.
    pub migration_level: String,
    /// Daemon version at snapshot time.
    pub daemon_version: String,
    /// RFC3339 timestamp.
    pub snapshot_at: String,
}

/// Response body for `GET /state/backup`.
#[derive(Debug, Serialize, Deserialize)]
pub struct StateBackupResp {
    /// Scrubbed settings (same filtering as export).
    pub settings: Map<String, Value>,
    /// Top-level setting keys excluded by the secret filter.
    pub excluded_keys: Vec<String>,
    /// Live-state manifest.
    pub manifest: StateManifest,
    /// Format version of the backup envelope.
    pub backup_format: u32,
}

/// `GET /api/v1/state/backup` — portable non-secret snapshot. Root only.
///
/// Includes: scrubbed settings + a manifest (workspace names/counts, migration
/// level, daemon version, timestamp). Does NOT include raw DB rows, session data,
/// PTY output, Keychain secrets, or any file from disk.
pub async fn state_backup(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<StateBackupResp>> {
    require_root(&user)?;

    // Settings (scrubbed).
    let raw = SettingsRepo::new(ctx.pool.clone()).all().await?;
    let (settings, excluded_keys) = scrub_settings(raw);

    // Workspace manifest: non-archived names + count (via direct SQL on ctx.pool
    // — avoids needing WorkspacesRepo::list which isn't yet publicly surfaced).
    let ws_rows: Vec<(String, i64)> =
        sqlx::query_as("SELECT name, archived FROM workspaces ORDER BY created_at ASC")
            .fetch_all(&ctx.pool)
            .await
            .map_err(|e| ApiError(otto_core::Error::Internal(format!("list workspaces: {e}"))))?;

    let workspace_names: Vec<String> = ws_rows
        .iter()
        .filter(|(_, archived)| *archived == 0)
        .map(|(name, _)| name.clone())
        .collect();
    let workspace_count = workspace_names.len();

    // Highest applied migration version from sqlx's internal tracking table.
    let migration_level: String = sqlx::query_scalar::<_, i64>(
        "SELECT COALESCE(MAX(version), 0) FROM _sqlx_migrations WHERE success = 1",
    )
    .fetch_one(&ctx.pool)
    .await
    .map(|v| v.to_string())
    .unwrap_or_else(|_| "unknown".to_string());

    let snapshot_at = chrono::Utc::now().to_rfc3339();

    record_action(
        &ctx,
        &user.id,
        "state.backup",
        None,
        Some(serde_json::json!({
            "snapshot_at": snapshot_at,
            "workspace_count": workspace_count,
        })),
    )
    .await;

    Ok(Json(StateBackupResp {
        settings,
        excluded_keys,
        manifest: StateManifest {
            workspace_names,
            workspace_count,
            migration_level,
            daemon_version: ctx.version.clone(),
            snapshot_at,
        },
        backup_format: 1,
    }))
}

// ---------------------------------------------------------------------------
// POST /state/restore
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct StateRestoreReq {
    /// A backup as produced by `GET /state/backup`.
    pub backup: StateBackupResp,
    /// Must be `true` — explicit confirmation guard (mirrors the DB write-gate).
    #[serde(default)]
    pub confirm: bool,
}

/// `POST /api/v1/state/restore` — restore non-secret settings from a backup.
///
/// Root only. Requires `{ "confirm": true }`. Merges `backup.settings` into
/// the live settings store exactly like `POST /settings/import`. Does NOT wipe
/// the DB, drop tables, delete sessions or workspaces, or overwrite secrets.
pub async fn state_restore(
    State(ctx): State<ServerCtx>,
    auth: crate::auth::CurrentAuthContext,
    CurrentUser(user): CurrentUser,
    Json(req): Json<StateRestoreReq>,
) -> ApiResult<StatusCode> {
    require_root(&user)?;
    crate::auth::require_human(&auth.0)?;

    if !req.confirm {
        return Err(ApiError(otto_core::Error::Invalid(
            "state restore requires { \"confirm\": true }".into(),
        )));
    }

    let repo = SettingsRepo::new(ctx.pool.clone());
    let mut filtered = Map::with_capacity(req.backup.settings.len());
    let mut accepted: Vec<String> = Vec::with_capacity(req.backup.settings.len());

    for (key, value) in &req.backup.settings {
        if is_secret_key(key) {
            // Belt-and-suspenders: the backup should already be scrubbed.
            tracing::warn!(key = %key, "state.restore: rejected secret-keyed entry in backup");
            continue;
        }
        filtered.insert(key.clone(), value.clone());
        accepted.push(key.clone());
    }

    let extra_plugins = crate::routes::settings::validate_settings_patch(&filtered)?;
    repo.put_many(&filtered).await?;
    crate::routes::settings::apply_setting_side_effects(
        &ctx,
        &repo,
        &filtered,
        extra_plugins.as_deref(),
    )
    .await;

    accepted.sort();

    record_action(
        &ctx,
        &user.id,
        "state.restore",
        None,
        Some(serde_json::json!({
            "accepted_keys": accepted,
            "backup_format": req.backup.backup_format,
            "backup_daemon_version": req.backup.manifest.daemon_version,
            "backup_snapshot_at": req.backup.manifest.snapshot_at,
        })),
    )
    .await;

    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------------------
// Shared action-audit helper
// ---------------------------------------------------------------------------

/// Write one security audit row. Best-effort — failures are logged by
/// [`ServerCtx::audit`] and never propagate to the caller.
///
/// Imported by `settings.rs` and `auth_routes.rs` as
/// `crate::routes::backup::record_action` for the few additional sites we wire
/// without touching cross-cutting call sites (git push, channel send, etc. —
/// those are left as a documented follow-up).
pub async fn record_action(
    ctx: &ServerCtx,
    user_id: &str,
    action: &str,
    target: Option<&str>,
    detail: Option<Value>,
) {
    ctx.audit(NewAuditEntry {
        user_id: Some(user_id.to_string()),
        action: action.to_string(),
        target: target.map(str::to_string),
        detail,
        ip: None,
    })
    .await;
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn secret_key_filter() {
        assert!(is_secret_key("github_token"));
        assert!(is_secret_key("api_key"));
        assert!(is_secret_key("password"));
        assert!(is_secret_key("client_secret"));
        assert!(is_secret_key("KEYCHAIN_REF"));
        assert!(!is_secret_key("default_provider"));
        assert!(!is_secret_key("pr_review"));
        assert!(!is_secret_key("network_listener"));
    }

    #[test]
    fn scrub_removes_secret_keys_and_redacts_values() {
        let raw: Map<String, Value> = serde_json::from_value(json!({
            "default_provider": "claude",
            "github_token": "ghp_supersecret",
            "pr_review": {
                "agents": [],
                "password": "also_secret"
            }
        }))
        .unwrap();

        let (scrubbed, excluded) = scrub_settings(raw);

        // Secret key is excluded at the top level.
        assert!(scrubbed.get("github_token").is_none());
        assert_eq!(excluded, vec!["github_token"]);

        // Non-secret key survives.
        assert_eq!(scrubbed["default_provider"], json!("claude"));

        // Nested secret sub-key is redacted by the redact_json pass.
        let pr = scrubbed["pr_review"].as_object().unwrap();
        assert_eq!(pr["password"], json!("[redacted]"));
    }

    #[test]
    fn validate_settings_patch_rejects_shells_in_kubeconfig_exec_plugins() {
        let mut bad = Map::new();
        bad.insert(
            otto_core::kubeconfig_policy::EXTRA_PLUGINS_SETTING.into(),
            json!(["sh"]),
        );
        let err = crate::routes::settings::validate_settings_patch(&bad)
            .expect_err("shell exec plugin must be rejected");
        assert!(matches!(err.0, otto_core::Error::Invalid(_)));

        let mut good = Map::new();
        good.insert(
            otto_core::kubeconfig_policy::EXTRA_PLUGINS_SETTING.into(),
            json!(["my-corp-kube-auth"]),
        );
        assert_eq!(
            crate::routes::settings::validate_settings_patch(&good).unwrap(),
            Some(vec!["my-corp-kube-auth".into()])
        );
    }
}

#[derive(Deserialize)]
struct ArchivePreviewRequest {
    archive: Option<crate::state_archive::StateArchive>,
    #[serde(default)]
    rehearse: bool,
    check_bindings: Option<Vec<String>>,
    #[serde(default)]
    conflicts: crate::state_archive::ConflictPolicy,
}
#[derive(Deserialize)]
struct ArchiveRestoreRequest {
    archive: crate::state_archive::StateArchive,
    #[serde(flatten)]
    options: crate::state_archive::RestoreOptions,
}
#[derive(Deserialize, Default, PartialEq)]
#[serde(rename_all = "snake_case")]
enum ExportMode {
    #[default]
    Full,
    Records,
    Estimate,
}
#[derive(Deserialize)]
struct ArchiveQuery {
    #[serde(default)]
    mode: ExportMode,
}

async fn full_archive(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Query(query): Query<ArchiveQuery>,
) -> ApiResult<Response> {
    require_root(&user)?;
    if query.mode == ExportMode::Estimate {
        let estimate =
            crate::state_archive::recovery::estimate(&ctx.pool, ctx.data_dir.clone(), &ctx.version)
                .await?;
        record_action(&ctx, &user.id, "state.archive.estimate", None, None).await;
        return Ok(Json(estimate).into_response());
    }
    let (file, bytes) = crate::state_archive::download_snapshot(
        &ctx.pool,
        &ctx.data_dir,
        &ctx.version,
        query.mode != ExportMode::Records,
    )
    .await?;
    record_action(&ctx, &user.id, "state.archive.export", None, None).await;
    let stream =
        tokio_util::io::ReaderStream::with_capacity(tokio::fs::File::from_std(file), 128 * 1024);
    use axum::http::header;
    Ok((
        [
            (header::CONTENT_TYPE, "application/json".to_owned()),
            (header::CACHE_CONTROL, "no-store".to_owned()),
            (header::CONTENT_LENGTH, bytes.to_string()),
        ],
        axum::body::Body::from_stream(stream),
    )
        .into_response())
}

/// Stream authenticated uploads to an unnamed, private file. A dropped
/// request can only discard this handle. No live DB access occurs during
/// upload or decoding. Body extractors don't honor DefaultBodyLimit, so
/// enforce the same limit over actual received bytes, including chunked IO.
async fn read_upload<T: serde::de::DeserializeOwned + Send + 'static>(
    request: axum::extract::Request,
) -> ApiResult<T> {
    use futures_util::StreamExt;
    use otto_core::Error;
    use tokio::io::{AsyncSeekExt, AsyncWriteExt};
    let media = request
        .headers()
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|h| h.to_str().ok())
        .and_then(|s| s.split(';').next())
        .unwrap_or_default();
    if !media.trim().eq_ignore_ascii_case("application/json") {
        return Err(Error::UnsupportedMedia("Expected a JSON archive request".into()).into());
    }
    let io_error = |e: std::io::Error| Error::Internal(format!("Temporary archive upload: {e}"));
    let temp = crate::offload::blocking(tempfile::tempfile)
        .await
        .map_err(io_error)?;
    let mut file = tokio::io::BufWriter::with_capacity(128 * 1024, tokio::fs::File::from_std(temp));
    let mut stream = request.into_body().into_data_stream();
    let mut remaining = crate::state_archive::MAX_ARCHIVE_BYTES + 1024 * 1024;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| {
            Error::Invalid("Archive upload interrupted. Select the archive and retry.".into())
        })?;
        remaining = remaining
            .checked_sub(chunk.len())
            .ok_or_else(|| Error::PayloadTooLarge("Archive request exceeds 257 MiB".into()))?;
        file.write_all(&chunk).await.map_err(io_error)?;
    }
    file.flush().await.map_err(io_error)?;
    let mut file = file.into_inner();
    file.rewind().await.map_err(io_error)?;
    let file = file.into_std().await;
    crate::offload::blocking(move || {
        serde_json::from_reader(std::io::BufReader::with_capacity(128 * 1024, file)).map_err(|_| {
            ApiError(Error::Invalid(
                "Incomplete or invalid archive request. Check all parts and retry.".into(),
            ))
        })
    })
    .await
}

async fn archive_preview(
    State(ctx): State<ServerCtx>,
    auth: crate::auth::CurrentAuthContext,
    CurrentUser(user): CurrentUser,
    request: axum::extract::Request,
) -> ApiResult<Response> {
    require_root(&user)?;
    let req: ArchivePreviewRequest = read_upload(request).await?;
    if let Some(ids) = req.check_bindings {
        crate::auth::require_human(&auth.0)?;
        let verified =
            crate::state_archive::recovery::verify_bindings(&ctx.pool, &ctx.secrets, &ids).await?;
        record_action(&ctx, &user.id, "state.archive.bindings", None, None).await;
        return Ok(Json(verified).into_response());
    }
    let archive = req
        .archive
        .ok_or_else(|| otto_core::Error::Invalid("Choose an archive".into()))?;
    if req.rehearse {
        let result = crate::state_archive::recovery::rehearse(archive).await?;
        record_action(&ctx, &user.id, "state.archive.rehearse", None, None).await;
        return Ok(Json(result).into_response());
    }
    let preview = crate::state_archive::preview_restore(&ctx, &archive, req.conflicts).await?;
    record_action(&ctx, &user.id, "state.archive.preview", None, None).await;
    Ok(Json(preview).into_response())
}
async fn archive_restore(
    State(ctx): State<ServerCtx>,
    auth: crate::auth::CurrentAuthContext,
    CurrentUser(user): CurrentUser,
    request: axum::extract::Request,
) -> ApiResult<Json<crate::state_archive::RestoreResult>> {
    require_root(&user)?;
    crate::auth::require_human(&auth.0)?;
    let req: ArchiveRestoreRequest = read_upload(request).await?;
    tokio::spawn(async move {
        let fresh = otto_state::UsersRepo::new(ctx.pool.clone())
            .get(&user.id)
            .await
            .map_err(ApiError)?;
        if fresh.disabled {
            return Err(ApiError(otto_core::Error::Forbidden(
                "User is disabled".into(),
            )));
        }
        require_root(&fresh)?;
        let result =
            crate::state_archive::restore_snapshot(&ctx, &req.archive, req.options).await?;
        // The snapshot may have replaced grant rows behind GrantsRepo's back.
        if let Some(cache) = ctx.auth_cache.grant_cache() {
            cache.clear();
        }
        record_action(&ctx, &fresh.id, "state.archive.restore", None, None).await;
        Ok(Json(result))
    })
    .await
    .map_err(|e| ApiError(otto_core::Error::Internal(format!("Restore task: {e}"))))?
}

#[cfg(test)]
mod upload_tests {
    use super::*;
    use axum::body::Body;

    #[tokio::test]
    async fn interrupted_upload_is_rejected_before_preview() {
        let request = |body| {
            axum::http::Request::builder()
                .header("content-type", "application/json")
                .body(Body::from(body))
                .unwrap()
        };
        let response =
            read_upload::<ArchivePreviewRequest>(request(r#"{"archive":{"archive_format":2"#))
                .await;
        assert!(matches!(
            response,
            Err(ApiError(otto_core::Error::Invalid(_)))
        ));
        let fresh = read_upload::<ArchivePreviewRequest>(request(r#"{"check_bindings":[]}"#))
            .await
            .unwrap();
        assert!(fresh.check_bindings.is_some());
    }

    #[tokio::test]
    async fn records_mode_excludes_assets_and_interrupted_download_can_restart() {
        use futures_util::StreamExt;
        let pool = otto_state::db::test_pool().await;
        let user = otto_state::UsersRepo::new(pool.clone())
            .create_first_root("local", "fixture", "Local")
            .await
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let library = dir.path().join("library");
        std::fs::create_dir_all(&library).unwrap();
        let bytes = vec![b'x'; 400_000];
        std::fs::write(library.join("large.md"), &bytes).unwrap();
        let ctx = ServerCtx::for_tests(&pool, dir.path()).await;
        let download = |uri: &str| {
            let query = Query::<ArchiveQuery>::try_from_uri(&uri.parse().unwrap()).unwrap();
            full_archive(State(ctx.clone()), CurrentUser(user.clone()), query)
        };
        let response = download("/state/archive?mode=full").await.unwrap();
        let length = response.headers()["content-length"]
            .to_str()
            .unwrap()
            .parse::<usize>()
            .unwrap();
        let mut stream = response.into_body().into_data_stream();
        let first = stream.next().await.unwrap().unwrap();
        assert!(!first.is_empty() && first.len() < length);
        drop(stream);
        for mode in ["records", "full"] {
            let response = download(&format!("/state/archive?mode={mode}"))
                .await
                .unwrap();
            assert_eq!(response.headers()["cache-control"], "no-store");
            let encoded = axum::body::to_bytes(
                response.into_body(),
                crate::state_archive::MAX_ARCHIVE_BYTES,
            )
            .await
            .unwrap();
            let archive: crate::state_archive::StateArchive =
                serde_json::from_slice(&encoded).unwrap();
            assert!(!archive.records["users"].is_empty());
            if mode == "records" {
                assert!(archive.files.is_empty());
                assert!(archive
                    .excluded
                    .iter()
                    .any(|s| s.contains("File assets excluded")));
            } else {
                let asset = archive
                    .files
                    .iter()
                    .find(|file| file.path == "large.md")
                    .unwrap();
                assert_eq!(asset.sha256, crate::state_archive::digest(&bytes));
            }
        }
        assert_eq!(std::fs::read(library.join("large.md")).unwrap(), bytes);
    }

    #[tokio::test]
    async fn credential_verification_rejects_root_owned_agent_token() {
        let pool = otto_state::db::test_pool().await;
        let user = otto_state::UsersRepo::new(pool.clone())
            .create_first_root("local", "fixture", "Local")
            .await
            .unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let ctx = ServerCtx::for_tests(&pool, tmp.path()).await;
        let mut auth = otto_core::auth::AuthContext::automation(&user, "workflow");
        auth.managed_session_id = Some("agent".into());
        let request = axum::http::Request::builder()
            .header("content-type", "application/json")
            .body(Body::from(r#"{"check_bindings":["connections/fixture"]}"#))
            .unwrap();
        let result = archive_preview(
            State(ctx),
            crate::auth::CurrentAuthContext(auth),
            CurrentUser(user),
            request,
        )
        .await;
        assert!(matches!(
            result,
            Err(ApiError(otto_core::Error::Forbidden(_)))
        ));
    }
}
