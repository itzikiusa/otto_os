use std::fmt;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;

use otto_core::{Error, Result};
use otto_state::DbPool;
use tokio_util::sync::CancellationToken;

use crate::cloudflare::CloudflareProvider;
use crate::store::{db_error, now, record_completed_scan, JobOutput};
use crate::{
    EdgeProviderDescriptor, EdgeProviderKind, EngineNote, EngineRun, Finding, ScanSummary,
    ScanTrigger,
};

/// Provider-agnostic runtime input passed to an [`EdgePostureProvider`] audit.
pub struct EdgeAuditInput {
    pub resource_id: String,
    pub label: String,
    pub account_id: String,
    pub extra_json: String,
    pub api_token: String,
}

impl fmt::Debug for EdgeAuditInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EdgeAuditInput")
            .field("resource_id", &self.resource_id)
            .field("label", &self.label)
            .field("account_id", &self.account_id)
            .field("extra_json", &self.extra_json)
            .field("api_token", &"[REDACTED]")
            .finish()
    }
}

/// Output produced by a read-only edge/WAF/CDN posture & event audit.
pub struct EdgeAuditOutput {
    pub run: EngineRun,
    pub findings: Vec<Finding>,
    pub skipped: Vec<EngineNote>,
}

/// Abstraction for read-only Edge / CDN / WAF security posture & log-anomaly
/// providers (Cloudflare today; AWS WAF, GCP Cloud Armor, Fastly, etc. next).
pub trait EdgePostureProvider: Send + Sync {
    fn kind(&self) -> EdgeProviderKind;
    fn descriptor(&self) -> EdgeProviderDescriptor;
    fn validate_resource_id(&self, raw: &str) -> Result<String>;
    fn audit<'a>(
        &'a self,
        input: &'a EdgeAuditInput,
        root: &'a Path,
        cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<EdgeAuditOutput>> + Send + 'a>>;
}

/// Construct the concrete provider implementation for `kind`.
pub fn provider_for(kind: EdgeProviderKind) -> Box<dyn EdgePostureProvider> {
    match kind {
        EdgeProviderKind::Cloudflare => Box::new(CloudflareProvider::default()),
    }
}

/// Metadata descriptors for all supported edge security providers.
pub fn supported_providers() -> Vec<EdgeProviderDescriptor> {
    vec![CloudflareProvider::default().descriptor()]
}

/// Opaque macOS Keychain secret key for a project's edge provider token.
pub fn token_key(project_id: &str, provider: EdgeProviderKind) -> String {
    format!("ide-security-edge-{}-{project_id}", provider.as_str())
}

pub fn validate_optional_label(raw: Option<&str>) -> Result<String> {
    let Some(raw) = raw else {
        return Ok(String::new());
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.len() > 253 || trimmed.chars().any(char::is_control) {
        return Err(Error::Invalid(
            "Edge provider label must be at most 253 printable characters.".into(),
        ));
    }
    Ok(trimmed.to_owned())
}

pub fn validate_optional_account_id(raw: Option<&str>) -> Result<String> {
    let Some(raw) = raw else {
        return Ok(String::new());
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.len() > 64
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        return Err(Error::Invalid(
            "Account ID must contain at most 64 alphanumeric, '-', or '_' characters.".into(),
        ));
    }
    Ok(trimmed.to_owned())
}

/// Stored metadata row for an edge security provider (never holds the token).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EdgeProviderRow {
    pub project_id: String,
    pub provider: EdgeProviderKind,
    pub resource_id: String,
    pub label: String,
    pub account_id: String,
    pub extra_json: String,
    pub token_key: String,
    pub updated_at: String,
}

struct DbRow {
    project_id: String,
    provider: String,
    resource_id: String,
    label: String,
    account_id: String,
    extra_json: String,
    token_key: String,
    updated_at: String,
}

impl<'r> sqlx::FromRow<'r, sqlx::sqlite::SqliteRow> for DbRow {
    fn from_row(row: &'r sqlx::sqlite::SqliteRow) -> sqlx::Result<Self> {
        Ok(Self {
            project_id: sqlx::Row::try_get(row, "project_id")?,
            provider: sqlx::Row::try_get(row, "provider")?,
            resource_id: sqlx::Row::try_get(row, "resource_id")?,
            label: sqlx::Row::try_get(row, "label")?,
            account_id: sqlx::Row::try_get(row, "account_id")?,
            extra_json: sqlx::Row::try_get(row, "extra_json")?,
            token_key: sqlx::Row::try_get(row, "token_key")?,
            updated_at: sqlx::Row::try_get(row, "updated_at")?,
        })
    }
}

impl TryFrom<DbRow> for EdgeProviderRow {
    type Error = Error;

    fn try_from(row: DbRow) -> Result<Self> {
        let provider: EdgeProviderKind = row.provider.parse()?;
        Ok(Self {
            project_id: row.project_id,
            provider,
            resource_id: row.resource_id,
            label: row.label,
            account_id: row.account_id,
            extra_json: row.extra_json,
            token_key: row.token_key,
            updated_at: row.updated_at,
        })
    }
}

pub async fn list_config_rows(pool: &DbPool, project_id: &str) -> Result<Vec<EdgeProviderRow>> {
    let rows = sqlx::query_as::<_, DbRow>(
        "SELECT project_id, provider, resource_id, label, account_id, extra_json, token_key, updated_at \
         FROM ide_security_edge_providers WHERE project_id = ? ORDER BY provider ASC",
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(db_error)?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        match EdgeProviderRow::try_from(row) {
            Ok(parsed) => out.push(parsed),
            Err(err) => {
                tracing::warn!(%err, project_id, "ignoring unrecognized edge security provider row");
            }
        }
    }
    Ok(out)
}

pub async fn get_config_row(
    pool: &DbPool,
    project_id: &str,
    provider: EdgeProviderKind,
) -> Result<Option<EdgeProviderRow>> {
    let row = sqlx::query_as::<_, DbRow>(
        "SELECT project_id, provider, resource_id, label, account_id, extra_json, token_key, updated_at \
         FROM ide_security_edge_providers WHERE project_id = ? AND provider = ?",
    )
    .bind(project_id)
    .bind(provider.as_str())
    .fetch_optional(pool)
    .await
    .map_err(db_error)?;
    row.map(EdgeProviderRow::try_from).transpose()
}

#[allow(clippy::too_many_arguments)]
pub async fn save_config_row(
    pool: &DbPool,
    project_id: &str,
    provider: EdgeProviderKind,
    resource_id: &str,
    label: &str,
    account_id: &str,
    extra_json: &str,
    token_key: &str,
) -> Result<EdgeProviderRow> {
    let updated_at = now();
    sqlx::query(
        "INSERT INTO ide_security_edge_providers \
         (project_id, provider, resource_id, label, account_id, extra_json, token_key, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT(project_id, provider) DO UPDATE SET \
           resource_id = excluded.resource_id, \
           label = excluded.label, \
           account_id = excluded.account_id, \
           extra_json = excluded.extra_json, \
           token_key = excluded.token_key, \
           updated_at = excluded.updated_at",
    )
    .bind(project_id)
    .bind(provider.as_str())
    .bind(resource_id)
    .bind(label)
    .bind(account_id)
    .bind(extra_json)
    .bind(token_key)
    .bind(&updated_at)
    .execute(pool)
    .await
    .map_err(db_error)?;

    Ok(EdgeProviderRow {
        project_id: project_id.to_owned(),
        provider,
        resource_id: resource_id.to_owned(),
        label: label.to_owned(),
        account_id: account_id.to_owned(),
        extra_json: extra_json.to_owned(),
        token_key: token_key.to_owned(),
        updated_at,
    })
}

pub async fn delete_config_row(
    pool: &DbPool,
    project_id: &str,
    provider: EdgeProviderKind,
) -> Result<Option<String>> {
    let existing = get_config_row(pool, project_id, provider).await?;
    sqlx::query("DELETE FROM ide_security_edge_providers WHERE project_id = ? AND provider = ?")
        .bind(project_id)
        .bind(provider.as_str())
        .execute(pool)
        .await
        .map_err(db_error)?;
    Ok(existing.map(|row| row.token_key))
}

/// Persist the results of an edge security audit as a completed scan row in
/// `ide_security_scans` so it appears in scan history, Problems, and filters.
pub async fn record_audit_scan(
    pool: &DbPool,
    project_id: &str,
    root: &Path,
    started_at: &str,
    output: EdgeAuditOutput,
) -> Result<ScanSummary> {
    let root_str = root.to_string_lossy().into_owned();
    record_completed_scan(
        pool,
        project_id,
        ScanTrigger::Manual,
        &[root_str],
        started_at,
        JobOutput {
            runs: vec![output.run],
            findings: output.findings,
            skipped: output.skipped,
            truncated: false,
        },
    )
    .await
}
