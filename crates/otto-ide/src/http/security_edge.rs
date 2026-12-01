use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::{Extension, Json};
use chrono::{SecondsFormat, Utc};
use otto_core::auth::AuthUser;
use otto_core::secrets::{delete_async, get_async, put_async};
use otto_core::{Error, Result};
use otto_security::edge::{self, EdgeAuditInput, EdgeProviderRow};
use otto_security::{
    CancellationToken, EdgeAuditResponse, EdgeProviderConfig, EdgeProviderKind,
    ProjectEdgeSecurity, UpsertEdgeProviderRequest,
};

use super::{security::project_roots, ApiResult};
use crate::IdeCtx;

fn parse_provider(raw: &str) -> Result<EdgeProviderKind> {
    raw.parse()
}

async fn has_keychain_token(ctx: &dyn IdeCtx, key: &str) -> Result<bool> {
    Ok(get_async(ctx.secrets(), key)
        .await?
        .is_some_and(|val| !val.trim().is_empty()))
}

async fn row_to_config(ctx: &dyn IdeCtx, row: EdgeProviderRow) -> Result<EdgeProviderConfig> {
    let has_token = has_keychain_token(ctx, &row.token_key).await?;
    Ok(EdgeProviderConfig {
        provider: row.provider,
        resource_id: row.resource_id,
        label: row.label,
        account_id: row.account_id,
        has_token,
        updated_at: row.updated_at,
    })
}

pub(super) async fn list(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<String>,
) -> ApiResult<Json<ProjectEdgeSecurity>> {
    project_roots(&ctx, &user, &id).await?;
    let rows = edge::list_config_rows(&ctx.pool(), &id).await?;
    let mut providers = Vec::with_capacity(rows.len());
    for row in rows {
        providers.push(row_to_config(ctx.as_ref(), row).await?);
    }
    Ok(Json(ProjectEdgeSecurity {
        providers,
        supported: edge::supported_providers(),
    }))
}

pub(super) async fn upsert(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, provider_str)): Path<(String, String)>,
    Json(req): Json<UpsertEdgeProviderRequest>,
) -> ApiResult<Json<EdgeProviderConfig>> {
    project_roots(&ctx, &user, &id).await?;
    let kind = parse_provider(&provider_str)?;
    let provider = edge::provider_for(kind);
    let resource_id = provider.validate_resource_id(&req.resource_id)?;
    let label = edge::validate_optional_label(req.label.as_deref())?;
    let account_id = edge::validate_optional_account_id(req.account_id.as_deref())?;
    let token_key = edge::token_key(&id, kind);

    let provided_token = req
        .api_token
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty());

    if let Some(token) = provided_token {
        if token.len() > 2048 || token.chars().any(char::is_control) {
            return Err(Error::Invalid(
                "API token must be a single-line printable secret (<= 2048 chars).".into(),
            )
            .into());
        }
        put_async(ctx.secrets(), &token_key, token).await?;
    } else if !has_keychain_token(ctx.as_ref(), &token_key).await? {
        return Err(Error::Invalid(
            "An API token is required when configuring this edge security provider.".into(),
        )
        .into());
    }

    let row = edge::save_config_row(
        &ctx.pool(),
        &id,
        kind,
        &resource_id,
        &label,
        &account_id,
        "{}",
        &token_key,
    )
    .await?;

    Ok(Json(EdgeProviderConfig {
        provider: row.provider,
        resource_id: row.resource_id,
        label: row.label,
        account_id: row.account_id,
        has_token: true,
        updated_at: row.updated_at,
    }))
}

pub(super) async fn remove(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, provider_str)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    project_roots(&ctx, &user, &id).await?;
    let kind = parse_provider(&provider_str)?;
    let default_key = edge::token_key(&id, kind);
    let previous_key = edge::delete_config_row(&ctx.pool(), &id, kind).await?;
    delete_async(ctx.secrets(), &default_key).await?;
    if let Some(prev) = previous_key {
        if prev != default_key {
            let _ = delete_async(ctx.secrets(), &prev).await;
        }
    }
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn audit(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, provider_str)): Path<(String, String)>,
) -> ApiResult<Json<EdgeAuditResponse>> {
    let roots = project_roots(&ctx, &user, &id).await?;
    let primary_root = roots
        .first()
        .ok_or_else(|| Error::Invalid("Project has no local root.".into()))?;
    let kind = parse_provider(&provider_str)?;
    let row = edge::get_config_row(&ctx.pool(), &id, kind)
        .await?
        .ok_or_else(|| {
            Error::Invalid(format!(
                "Edge security provider '{}' is not configured for this project.",
                kind.as_str()
            ))
        })?;
    let api_token = get_async(ctx.secrets(), &row.token_key)
        .await?
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            Error::Invalid(
                "Edge provider API token is missing from Keychain. Re-save the configuration."
                    .into(),
            )
        })?;

    let started_at = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    let provider = edge::provider_for(kind);
    let input = EdgeAuditInput {
        resource_id: row.resource_id,
        label: row.label,
        account_id: row.account_id,
        extra_json: row.extra_json,
        api_token,
    };
    let cancel = CancellationToken::new();
    let output = provider.audit(&input, primary_root, &cancel).await?;
    let summary =
        edge::record_audit_scan(&ctx.pool(), &id, primary_root, &started_at, output).await?;

    Ok(Json(EdgeAuditResponse {
        provider: kind,
        scan_id: summary.id.clone(),
        findings_count: summary.count,
        summary,
    }))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};

    use axum::http::{Method, StatusCode};
    use futures_util::future::BoxFuture;
    use otto_core::auth::RoleChecker;
    use otto_core::domain::{User, WorkspaceRole};
    use otto_core::secrets::SecretStore;
    use otto_core::{Error, Id, Result};
    use otto_state::{DbPool, UsersRepo};
    use serde_json::json;

    use super::super::security_dast::tests::send_json;
    use crate::types::{IdeSshSpec, IdeTargetSpec};
    use crate::{IdeCtx, IdeEngine};

    #[derive(Default)]
    struct MemorySecrets(Mutex<HashMap<String, String>>);

    impl MemorySecrets {
        fn peek(&self, key: &str) -> Option<String> {
            self.0.lock().unwrap().get(key).cloned()
        }
    }

    impl SecretStore for MemorySecrets {
        fn put(&self, key: &str, value: &str) -> Result<()> {
            self.0
                .lock()
                .unwrap()
                .insert(key.to_owned(), value.to_owned());
            Ok(())
        }
        fn get(&self, key: &str) -> Result<Option<String>> {
            Ok(self.0.lock().unwrap().get(key).cloned())
        }
        fn delete(&self, key: &str) -> Result<()> {
            self.0.lock().unwrap().remove(key);
            Ok(())
        }
    }

    struct AllowRoles;
    impl RoleChecker for AllowRoles {
        fn check<'a>(
            &'a self,
            _user: &'a User,
            _workspace_id: &'a Id,
            _min: WorkspaceRole,
        ) -> BoxFuture<'a, Result<()>> {
            Box::pin(async { Ok(()) })
        }
    }

    #[derive(Clone)]
    struct EdgeTestCtx {
        ide: Arc<IdeEngine>,
        pool: DbPool,
        secrets: Arc<dyn SecretStore>,
        roles: Arc<dyn RoleChecker>,
        data_dir: PathBuf,
    }

    impl IdeCtx for EdgeTestCtx {
        fn ide(&self) -> &Arc<IdeEngine> {
            &self.ide
        }
        fn pool(&self) -> DbPool {
            self.pool.clone()
        }
        fn secrets(&self) -> &Arc<dyn SecretStore> {
            &self.secrets
        }
        fn data_dir(&self) -> &Path {
            &self.data_dir
        }
        fn roles(&self) -> &Arc<dyn RoleChecker> {
            &self.roles
        }
        fn resolve_ssh_connection<'a>(
            &'a self,
            _user: &'a User,
            _connection_id: &'a Id,
        ) -> BoxFuture<'a, Result<IdeSshSpec>> {
            Box::pin(async { Err(Error::Invalid("ssh unused in test".into())) })
        }
        fn authorize_local_target<'a>(
            &'a self,
            _user: &'a User,
            _spec: &'a IdeTargetSpec,
            _write: bool,
        ) -> BoxFuture<'a, Result<()>> {
            Box::pin(async { Ok(()) })
        }
    }

    #[tokio::test]
    async fn edge_provider_crud_stores_token_only_in_keychain_and_never_in_sqlite_or_get() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let ws = root.join("workspace");
        let data_dir = root.join("data");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        let pool = otto_state::open(&data_dir.join("test.sqlite"))
            .await
            .unwrap();
        let user = UsersRepo::new(pool.clone())
            .create("owner", "unused", "Owner", true)
            .await
            .unwrap();
        let mem_secrets = Arc::new(MemorySecrets::default());
        let ctx = EdgeTestCtx {
            ide: Arc::new(IdeEngine::new(data_dir.clone())),
            pool: pool.clone(),
            secrets: mem_secrets.clone(),
            roles: Arc::new(AllowRoles),
            data_dir,
        };
        let app = crate::http::api_router(Arc::new(ctx));

        let (status, created) = send_json(
            &app,
            &user,
            Method::POST,
            "/ide/projects",
            Some(json!({
                "name": "Edge Demo",
                "primary_root": ws.to_string_lossy(),
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "create project: {created}");
        let project_id = created["project"]["id"].as_str().unwrap().to_string();

        // 1. Initial GET shows Cloudflare in `supported` and empty `providers`.
        let (status, initial) = send_json(
            &app,
            &user,
            Method::GET,
            &format!("/ide/projects/{project_id}/security/edge"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "initial get: {initial}");
        assert_eq!(initial["providers"], json!([]));
        assert_eq!(initial["supported"][0]["id"], json!("cloudflare"));

        // 2. Reject invalid zone ID and missing token on first save.
        let (status, _) = send_json(
            &app,
            &user,
            Method::PUT,
            &format!("/ide/projects/{project_id}/security/edge/cloudflare"),
            Some(json!({ "resource_id": "bad", "api_token": "tok" })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        let (status, _) = send_json(
            &app,
            &user,
            Method::PUT,
            &format!("/ide/projects/{project_id}/security/edge/cloudflare"),
            Some(json!({ "resource_id": "0123456789abcdef0123456789abcdef" })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        // 3. Reject unsupported provider.
        let (status, _) = send_json(
            &app,
            &user,
            Method::PUT,
            &format!("/ide/projects/{project_id}/security/edge/unknown_cdn"),
            Some(json!({ "resource_id": "0123456789abcdef0123456789abcdef", "api_token": "tok" })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        // 4. Save valid Cloudflare config with secret token.
        let secret_token = "cf_super_secret_readonly_token_xyz";
        let (status, saved) = send_json(
            &app,
            &user,
            Method::PUT,
            &format!("/ide/projects/{project_id}/security/edge/cloudflare"),
            Some(json!({
                "resource_id": "0123456789abcdef0123456789abcdef",
                "label": "example.com",
                "account_id": "acct_123456",
                "api_token": secret_token
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "save: {saved}");
        assert_eq!(saved["provider"], json!("cloudflare"));
        assert_eq!(saved["has_token"], json!(true));
        assert!(!serde_json::to_string(&saved)
            .unwrap()
            .contains(secret_token));

        // Verify token is stored in Keychain under expected opaque key.
        let expected_key = format!("ide-security-edge-cloudflare-{project_id}");
        assert_eq!(
            mem_secrets.peek(&expected_key).as_deref(),
            Some(secret_token)
        );

        // Verify SQLite NEVER stores the raw token anywhere in the table row.
        let raw_row: (String, String, String, String, String) = sqlx::query_as(
            "SELECT resource_id, label, account_id, extra_json, token_key \
             FROM ide_security_edge_providers WHERE project_id = ? AND provider = 'cloudflare'",
        )
        .bind(&project_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(raw_row.4, expected_key);
        assert!(!format!("{raw_row:?}").contains(secret_token));

        // 5. Update metadata without re-sending api_token -> preserves Keychain token.
        let (status, updated) = send_json(
            &app,
            &user,
            Method::PUT,
            &format!("/ide/projects/{project_id}/security/edge/cloudflare"),
            Some(json!({
                "resource_id": "0123456789abcdef0123456789abcdef",
                "label": "prod.example.com",
                "account_id": "acct_123456"
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "metadata update: {updated}");
        assert_eq!(updated["label"], json!("prod.example.com"));
        assert_eq!(updated["has_token"], json!(true));
        assert_eq!(
            mem_secrets.peek(&expected_key).as_deref(),
            Some(secret_token)
        );

        // 6. GET lists masked config without token.
        let (status, listed) = send_json(
            &app,
            &user,
            Method::GET,
            &format!("/ide/projects/{project_id}/security/edge"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "list: {listed}");
        assert_eq!(listed["providers"].as_array().unwrap().len(), 1);
        assert_eq!(listed["providers"][0]["label"], json!("prod.example.com"));
        assert!(!serde_json::to_string(&listed)
            .unwrap()
            .contains(secret_token));

        // 7. DELETE removes both SQLite row and Keychain secret.
        let (status, _) = send_json(
            &app,
            &user,
            Method::DELETE,
            &format!("/ide/projects/{project_id}/security/edge/cloudflare"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert_eq!(mem_secrets.peek(&expected_key), None);

        let (status, after_delete) = send_json(
            &app,
            &user,
            Method::GET,
            &format!("/ide/projects/{project_id}/security/edge"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(after_delete["providers"], json!([]));
    }
}
