use chrono::Utc;
use otto_core::{Error, Result};
use otto_state::DbPool;
use serde::{de::DeserializeOwned, Serialize};

use crate::{
    EngineNote, EngineRun, Finding, ProjectScans, ScanDetail, ScanSettings, ScanStatus,
    ScanSummary, ScanTrigger, SeverityCounts,
};

/// What a finished scan job produced: engine runs and findings, plus the
/// engines that were refused or failed without failing the whole scan.
#[derive(Default)]
pub struct JobOutput {
    pub runs: Vec<EngineRun>,
    pub findings: Vec<Finding>,
    pub skipped: Vec<EngineNote>,
    pub truncated: bool,
}

impl From<(Vec<EngineRun>, Vec<Finding>)> for JobOutput {
    fn from((runs, findings): (Vec<EngineRun>, Vec<Finding>)) -> Self {
        Self {
            runs,
            findings,
            skipped: Vec::new(),
            truncated: false,
        }
    }
}

pub(crate) fn now() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub(crate) fn encode<T: Serialize>(value: &T) -> Result<String> {
    serde_json::to_string(value).map_err(|e| Error::Internal(e.to_string()))
}

pub(crate) fn decode<T: DeserializeOwned>(json: &str) -> Result<T> {
    serde_json::from_str(json).map_err(|e| Error::Internal(e.to_string()))
}

pub(crate) fn db_error(error: sqlx::Error) -> Error {
    Error::Internal(format!("security scan storage: {error}"))
}

struct Row {
    id: String,
    status: String,
    created_at: String,
    started_at: Option<String>,
    finished_at: Option<String>,
    engine: Option<String>,
    metrics: Option<String>,
    error: Option<String>,
    count: u32,
    engines: String,
    trigger: String,
    skipped: Option<String>,
    scanned_roots: String,
    truncated: i64,
}

impl<'r> sqlx::FromRow<'r, sqlx::sqlite::SqliteRow> for Row {
    fn from_row(row: &'r sqlx::sqlite::SqliteRow) -> sqlx::Result<Self> {
        Ok(Self {
            id: sqlx::Row::try_get(row, "id")?,
            status: sqlx::Row::try_get(row, "status")?,
            created_at: sqlx::Row::try_get(row, "created_at")?,
            started_at: sqlx::Row::try_get(row, "started_at")?,
            finished_at: sqlx::Row::try_get(row, "finished_at")?,
            engine: sqlx::Row::try_get(row, "engine")?,
            metrics: sqlx::Row::try_get(row, "metrics")?,
            error: sqlx::Row::try_get(row, "error")?,
            count: sqlx::Row::try_get(row, "count")?,
            engines: sqlx::Row::try_get(row, "engines")?,
            trigger: sqlx::Row::try_get(row, "trigger")?,
            skipped: sqlx::Row::try_get(row, "skipped")?,
            scanned_roots: sqlx::Row::try_get(row, "scanned_roots")?,
            truncated: sqlx::Row::try_get(row, "truncated")?,
        })
    }
}

impl TryFrom<Row> for ScanSummary {
    type Error = Error;

    fn try_from(row: Row) -> Result<Self> {
        let status = match row.status.as_str() {
            "queued" => ScanStatus::Queued,
            "running" => ScanStatus::Running,
            "completed" => ScanStatus::Completed,
            "failed" => ScanStatus::Failed,
            "cancelled" => ScanStatus::Cancelled,
            _ => return Err(Error::Internal("unknown security scan status".into())),
        };
        let engines: Vec<EngineRun> = decode(&row.engines)?;
        let vcs_provenance = engines
            .iter()
            .filter_map(|e| e.provenance.as_ref())
            .find(|p| !p.vcs_provenance.is_empty())
            .map(|p| p.vcs_provenance.clone())
            .unwrap_or_default();
        let workspace_graph_digest = engines
            .iter()
            .filter_map(|e| e.provenance.as_ref())
            .find_map(|p| p.workspace_graph_digest.clone());
        let manifest_health = engines
            .iter()
            .filter_map(|e| e.provenance.as_ref())
            .find(|p| !p.manifest_health.is_empty())
            .map(|p| p.manifest_health.clone())
            .unwrap_or_default();
        let workspaces = engines
            .iter()
            .filter_map(|e| e.provenance.as_ref())
            .find(|p| !p.workspaces.is_empty())
            .map(|p| p.workspaces.clone())
            .unwrap_or_default();
        let installed_packages = engines
            .iter()
            .filter_map(|e| e.provenance.as_ref())
            .find_map(|p| p.installed_packages.clone());
        Ok(Self {
            id: row.id,
            status,
            created_at: row.created_at,
            started_at: row.started_at,
            finished_at: row.finished_at,
            engine: row.engine.as_deref().map(decode).transpose()?,
            metrics: row.metrics.as_deref().map(decode).transpose()?,
            error: row.error,
            count: row.count,
            engines,
            trigger: if row.trigger == "scheduled" {
                ScanTrigger::Scheduled
            } else {
                ScanTrigger::Manual
            },
            skipped: row
                .skipped
                .as_deref()
                .map(decode)
                .transpose()?
                .unwrap_or_default(),
            scanned_roots: decode(&row.scanned_roots).unwrap_or_default(),
            truncated: row.truncated != 0,
            progress: None,
            vcs_provenance,
            workspace_graph_digest,
            manifest_health,
            workspaces,
            installed_packages,
        })
    }
}

macro_rules! summary_query {
    ($prefix:literal, $suffix:literal) => {
        concat!(
            $prefix,
            "id, status, created_at, started_at, finished_at, engine, metrics, error, count, engines, trigger, skipped, scanned_roots, truncated",
            $suffix,
        )
    };
}

pub(crate) async fn recover(pool: &DbPool) -> Result<()> {
    sqlx::query(
        "UPDATE ide_security_scans SET status = 'failed', finished_at = ?, error = ?          WHERE status IN ('queued', 'running')",
    )
    .bind(now())
    .bind("Otto restarted before the scan finished. Start a new scan to retry.")
    .execute(pool)
    .await
    .map_err(db_error)?;
    Ok(())
}

pub(crate) async fn settings(pool: &DbPool, project: &str) -> Result<ScanSettings> {
    sqlx::query_scalar::<_, String>(
        "SELECT settings FROM ide_security_settings WHERE project_id = ?",
    )
    .bind(project)
    .fetch_optional(pool)
    .await
    .map_err(db_error)?
    .as_deref()
    .map(decode)
    .transpose()
    .map(Option::unwrap_or_default)
}

pub(crate) async fn save_settings(
    pool: &DbPool,
    project: &str,
    settings: &ScanSettings,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO ide_security_settings (project_id, settings) VALUES (?, ?)          ON CONFLICT(project_id) DO UPDATE SET settings = excluded.settings",
    )
    .bind(project)
    .bind(encode(settings)?)
    .execute(pool)
    .await
    .map_err(db_error)?;
    Ok(())
}

pub(crate) async fn list(pool: &DbPool, project: &str) -> Result<ProjectScans> {
    let query = summary_query!(
        "SELECT ",
        " FROM ide_security_scans WHERE project_id = ? ORDER BY created_at DESC, id DESC LIMIT 30"
    );
    let scans_fut = async {
        sqlx::query_as::<_, Row>(query)
            .bind(project)
            .fetch_all(pool)
            .await
            .map_err(db_error)?
            .into_iter()
            .map(ScanSummary::try_from)
            .collect::<Result<Vec<_>>>()
    };
    let (scans, settings, schedule, baseline) = tokio::try_join!(
        scans_fut,
        settings(pool, project),
        crate::schedule::get(pool, project),
        crate::preferences::baseline(pool, project),
    )?;
    Ok(ProjectScans {
        settings,
        engine: None,
        scans,
        opengrep: None,
        nuclei: None,
        gosec: None,
        gitleaks: None,
        govulncheck: None,
        zap: None,
        schedule,
        baseline,
        roots: Vec::new(),
        latest_detail: None,
    })
}

pub(crate) struct RawScanDetail {
    pub(crate) scan: ScanSummary,
    pub(crate) annotations: crate::FindingAnnotations,
    pub(crate) findings_json: String,
}

pub(crate) async fn detail_raw(pool: &DbPool, project: &str, id: &str) -> Result<RawScanDetail> {
    struct Detail {
        row: Row,
        findings: String,
    }
    impl<'r> sqlx::FromRow<'r, sqlx::sqlite::SqliteRow> for Detail {
        fn from_row(row: &'r sqlx::sqlite::SqliteRow) -> sqlx::Result<Self> {
            Ok(Self {
                row: <Row as sqlx::FromRow<'r, sqlx::sqlite::SqliteRow>>::from_row(row)?,
                findings: sqlx::Row::try_get(row, "findings")?,
            })
        }
    }
    let query = summary_query!(
        "SELECT ",
        ", findings FROM ide_security_scans WHERE project_id = ? AND id = ?"
    );
    let row = sqlx::query_as::<_, Detail>(query)
        .bind(project)
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(db_error)?
        .ok_or_else(|| Error::NotFound("security scan".into()))?;
    let scan: ScanSummary = row.row.try_into()?;
    let annotations = crate::preferences::annotations(pool, project, &scan).await?;
    Ok(RawScanDetail {
        scan,
        annotations,
        findings_json: row.findings,
    })
}

#[allow(dead_code)]
pub(crate) async fn detail(pool: &DbPool, project: &str, id: &str) -> Result<ScanDetail> {
    let raw = detail_raw(pool, project, id).await?;
    let findings: Vec<Finding> = decode(&raw.findings_json)?;
    let by_severity = SeverityCounts::from_findings(&findings);
    let finding_count = findings.len() as u32;
    let truncated = raw.scan.truncated;
    Ok(ScanDetail {
        scan: raw.scan,
        findings,
        annotations: raw.annotations,
        progress: None,
        truncated,
        by_severity: Some(by_severity),
        finding_count: Some(finding_count),
        remediation_proofs: Vec::new(),
    })
}

/// Return the project's explicit baseline scan ID (if distinct from `scan.id`)
/// or the immediately preceding completed scan ID for remediation proof
/// verification (OT-18.02).
pub(crate) async fn baseline_or_previous_completed_scan_id(
    pool: &DbPool,
    project: &str,
    scan: &ScanSummary,
) -> Result<Option<String>> {
    if scan.status != ScanStatus::Completed {
        return Ok(None);
    }
    let explicit: Option<String> = sqlx::query_scalar(
        "SELECT s.id FROM ide_security_baselines b
         JOIN ide_security_scans s ON s.id = b.scan_id AND s.project_id = b.project_id
         WHERE b.project_id = ? AND s.status = 'completed' AND s.id != ?",
    )
    .bind(project)
    .bind(&scan.id)
    .fetch_optional(pool)
    .await
    .map_err(db_error)?;
    if explicit.is_some() {
        return Ok(explicit);
    }
    let previous: Option<String> = sqlx::query_scalar(
        "SELECT id FROM ide_security_scans
         WHERE project_id = ? AND status = 'completed' AND (created_at, id) < (?, ?)
         ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(project)
    .bind(&scan.created_at)
    .bind(&scan.id)
    .fetch_optional(pool)
    .await
    .map_err(db_error)?;
    Ok(previous)
}

/// Read current candidate local roots configured on `ide_named_projects` (and
/// optional `ide_project_environments.additional_roots_json`) for verified
/// repository relocation resolution (OT-18.21). Authorization is still enforced
/// by the HTTP caller's `retain_visible_rows(&mut scan, &authorized_roots)`.
pub(crate) async fn project_candidate_roots(
    pool: &DbPool,
    project: &str,
) -> Vec<std::path::PathBuf> {
    let row: Option<(String, String)> =
        sqlx::query_as("SELECT primary_root, folders_json FROM ide_named_projects WHERE id = ?")
            .bind(project)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
    let Some((primary_root, folders_json)) = row else {
        return Vec::new();
    };
    let mut raw_roots = Vec::new();
    if !primary_root.trim().is_empty() {
        raw_roots.push(primary_root.clone());
    }
    if let Ok(folders) = decode::<Vec<String>>(&folders_json) {
        raw_roots.extend(folders);
    }
    if !primary_root.trim().is_empty() {
        if let Ok(Some(extra_json)) = sqlx::query_scalar::<_, String>(
            "SELECT additional_roots_json FROM ide_project_environments
             WHERE target_kind = 'local' AND root_path = ?",
        )
        .bind(&primary_root)
        .fetch_optional(pool)
        .await
        {
            if let Ok(extra) = decode::<Vec<String>>(&extra_json) {
                raw_roots.extend(extra);
            }
        }
    }
    let mut out = Vec::new();
    for raw in raw_roots {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let p = std::path::PathBuf::from(trimmed);
        if !p.is_dir() {
            continue;
        }
        let canon = std::fs::canonicalize(&p).unwrap_or(p);
        if !out.contains(&canon) {
            out.push(canon);
        }
    }
    out
}

pub(crate) async fn insert(
    pool: &DbPool,
    project: &str,
    trigger: ScanTrigger,
    scanned_roots: &[String],
) -> Result<ScanSummary> {
    let id = otto_core::new_id().to_string();
    let query = summary_query!(
        "INSERT INTO ide_security_scans (id, project_id, status, created_at, trigger, scanned_roots) VALUES (?, ?, 'queued', ?, ?, ?) RETURNING ",
        ""
    );
    sqlx::query_as::<_, Row>(query)
        .bind(id)
        .bind(project)
        .bind(now())
        .bind(match trigger {
            ScanTrigger::Manual => "manual",
            ScanTrigger::Scheduled => "scheduled",
        })
        .bind(encode(&scanned_roots)?)
        .fetch_one(pool)
        .await
        .map_err(|e| {
            if e.as_database_error()
                .is_some_and(|e| e.is_unique_violation())
            {
                Error::Conflict("This project already has a scan queued or running.".into())
            } else {
                db_error(e)
            }
        })?
        .try_into()
}

pub(crate) async fn set_scanned_roots(
    pool: &DbPool,
    id: &str,
    scanned_roots: &[String],
) -> Result<()> {
    sqlx::query("UPDATE ide_security_scans SET scanned_roots = ? WHERE id = ?")
        .bind(encode(&scanned_roots)?)
        .bind(id)
        .execute(pool)
        .await
        .map_err(db_error)?;
    Ok(())
}

pub(crate) async fn start(pool: &DbPool, id: &str) -> Result<bool> {
    let updated = sqlx::query(
        "UPDATE ide_security_scans SET status = 'running', started_at = ?          WHERE id = ? AND status = 'queued'",
    )
    .bind(now())
    .bind(id)
    .execute(pool)
    .await
    .map_err(db_error)?;
    Ok(updated.rows_affected() == 1)
}

pub(crate) async fn finish(pool: &DbPool, id: &str, result: Result<JobOutput>) -> Result<()> {
    let (status, engine, metrics, error, count, findings, engines, skipped, truncated) =
        match result {
            Ok(JobOutput {
                runs: engines,
                findings,
                skipped,
                truncated,
            }) => {
                let primary = engines
                    .first()
                    .map(|run| encode(&run.version))
                    .transpose()?;
                let mut metrics = crate::ScanMetrics::default();
                for run in &engines {
                    metrics.wall_ms += run.metrics.wall_ms;
                    metrics.peak_cpu_percent =
                        metrics.peak_cpu_percent.max(run.metrics.peak_cpu_percent);
                    metrics.peak_rss_bytes = metrics.peak_rss_bytes.max(run.metrics.peak_rss_bytes);
                }
                (
                    "completed",
                    primary,
                    Some(encode(&metrics)?),
                    None,
                    findings.len(),
                    encode(&findings)?,
                    encode(&engines)?,
                    (!skipped.is_empty())
                        .then(|| encode(&skipped))
                        .transpose()?,
                    if truncated { 1i64 } else { 0i64 },
                )
            }
            Err(error) => (
                "failed",
                None,
                None,
                Some(error.public_message()),
                0,
                "[]".into(),
                "[]".into(),
                None,
                0i64,
            ),
        };
    sqlx::query(
        "UPDATE ide_security_scans          SET status = ?, finished_at = ?, engine = ?, metrics = ?, error = ?, count = ?, findings = ?, engines = ?, skipped = ?, truncated = ?          WHERE id = ? AND status IN ('queued', 'running')",
    )
    .bind(status)
    .bind(now())
    .bind(engine)
    .bind(metrics)
    .bind(error)
    .bind(count as u32)
    .bind(findings)
    .bind(engines)
    .bind(skipped)
    .bind(truncated)
    .bind(id)
    .execute(pool)
    .await
    .map_err(db_error)?;
    Ok(())
}

pub(crate) async fn record_completed_scan(
    pool: &DbPool,
    project: &str,
    trigger: ScanTrigger,
    scanned_roots: &[String],
    started_at: &str,
    mut output: JobOutput,
) -> Result<ScanSummary> {
    output.truncated |= crate::report::sort_and_truncate_findings(
        &mut output.findings,
        crate::report::MAX_FINDINGS,
    );
    let id = otto_core::new_id().to_string();
    let finished_at = now();
    let primary = output
        .runs
        .first()
        .map(|run| encode(&run.version))
        .transpose()?;
    let mut metrics = crate::ScanMetrics::default();
    for run in &output.runs {
        metrics.wall_ms += run.metrics.wall_ms;
        metrics.peak_cpu_percent = metrics.peak_cpu_percent.max(run.metrics.peak_cpu_percent);
        metrics.peak_rss_bytes = metrics.peak_rss_bytes.max(run.metrics.peak_rss_bytes);
    }
    let query = summary_query!(
        "INSERT INTO ide_security_scans \
         (id, project_id, status, created_at, started_at, finished_at, engine, metrics, error, count, findings, engines, trigger, skipped, scanned_roots, truncated) \
         VALUES (?, ?, 'completed', ?, ?, ?, ?, ?, NULL, ?, ?, ?, ?, ?, ?, ?) RETURNING ",
        ""
    );
    sqlx::query_as::<_, Row>(query)
        .bind(&id)
        .bind(project)
        .bind(started_at)
        .bind(started_at)
        .bind(&finished_at)
        .bind(primary)
        .bind(encode(&metrics)?)
        .bind(output.findings.len() as u32)
        .bind(encode(&output.findings)?)
        .bind(encode(&output.runs)?)
        .bind(match trigger {
            ScanTrigger::Manual => "manual",
            ScanTrigger::Scheduled => "scheduled",
        })
        .bind(
            (!output.skipped.is_empty())
                .then(|| encode(&output.skipped))
                .transpose()?,
        )
        .bind(encode(&scanned_roots)?)
        .bind(if output.truncated { 1i64 } else { 0i64 })
        .fetch_one(pool)
        .await
        .map_err(db_error)?
        .try_into()
}

pub(crate) async fn cancel(pool: &DbPool, project: &str, id: &str) -> Result<ScanSummary> {
    sqlx::query(
        "UPDATE ide_security_scans SET status = 'cancelled', finished_at = ?          WHERE id = ? AND project_id = ? AND status IN ('queued', 'running')",
    )
    .bind(now())
    .bind(id)
    .bind(project)
    .execute(pool)
    .await
    .map_err(db_error)?;
    let query = summary_query!(
        "SELECT ",
        " FROM ide_security_scans WHERE project_id = ? AND id = ?"
    );
    sqlx::query_as::<_, Row>(query)
        .bind(project)
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(db_error)?
        .ok_or_else(|| Error::NotFound("security scan".into()))?
        .try_into()
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn database() -> DbPool {
        let pool = otto_state::db::test_pool().await;
        sqlx::query("INSERT INTO ide_named_projects (id) VALUES ('project'), ('other')")
            .execute(&pool)
            .await
            .unwrap();
        pool
    }

    #[tokio::test]
    async fn isolates_projects_and_only_allows_one_queued_or_running_scan_per_project() {
        let pool = database().await;
        let roots = vec!["/repo/a".to_string(), "/repo/b".to_string()];
        let scan = insert(&pool, "project", ScanTrigger::Manual, &roots)
            .await
            .unwrap();
        assert_eq!(scan.scanned_roots, roots);
        assert!(matches!(
            insert(&pool, "project", ScanTrigger::Manual, &[]).await,
            Err(Error::Conflict(_))
        ));
        assert!(matches!(
            detail(&pool, "other", &scan.id).await,
            Err(Error::NotFound(_))
        ));
        assert!(matches!(
            cancel(&pool, "other", &scan.id).await,
            Err(Error::NotFound(_))
        ));
        let loaded = detail(&pool, "project", &scan.id).await.unwrap();
        assert_eq!(loaded.scan.status, ScanStatus::Queued);
        assert_eq!(loaded.scan.scanned_roots, roots);
        assert!(start(&pool, &scan.id).await.unwrap());
        assert_eq!(
            cancel(&pool, "project", &scan.id).await.unwrap().status,
            ScanStatus::Cancelled
        );
        finish(&pool, &scan.id, Err(Error::Internal("late worker".into())))
            .await
            .unwrap();
        assert_eq!(
            detail(&pool, "project", &scan.id)
                .await
                .unwrap()
                .scan
                .status,
            ScanStatus::Cancelled
        );
        assert!(insert(&pool, "project", ScanTrigger::Manual, &[])
            .await
            .is_ok());
    }

    #[tokio::test]
    async fn persists_scanned_roots_and_truncated_flag() {
        let pool = database().await;
        let roots = vec!["/ws/api".to_string(), "/ws/web".to_string()];
        let scan = insert(&pool, "project", ScanTrigger::Manual, &roots)
            .await
            .unwrap();
        assert!(start(&pool, &scan.id).await.unwrap());
        finish(
            &pool,
            &scan.id,
            Ok(JobOutput {
                runs: Vec::new(),
                findings: Vec::new(),
                skipped: Vec::new(),
                truncated: true,
            }),
        )
        .await
        .unwrap();
        let loaded = detail(&pool, "project", &scan.id).await.unwrap();
        assert_eq!(loaded.scan.scanned_roots, roots);
        assert!(loaded.scan.truncated);
        assert!(loaded.truncated);
    }

    #[tokio::test]
    async fn recovery_ends_orphaned_scans_and_preserves_history() {
        let pool = database().await;
        let interrupted = insert(&pool, "project", ScanTrigger::Manual, &[])
            .await
            .unwrap();
        recover(&pool).await.unwrap();
        let status = list(&pool, "project").await.unwrap();
        assert_eq!(status.scans.len(), 1);
        assert_eq!(status.scans[0].id, interrupted.id);
        assert_eq!(status.scans[0].status, ScanStatus::Failed);
        assert!(insert(&pool, "project", ScanTrigger::Manual, &[])
            .await
            .is_ok());
    }

    #[tokio::test]
    async fn a_busy_mac_holds_the_global_queue_until_that_scan_is_cancelled() {
        use std::sync::Arc;
        use std::time::Duration;

        let pool = database().await;
        let temp = tempfile::tempdir().unwrap();
        let scans = Arc::new(crate::SecurityScans::new(temp.path()));
        let waiting = Arc::new(tokio::sync::Notify::new());
        let busy = waiting.clone();
        let first = scans
            .enqueue(
                pool.clone(),
                "project".into(),
                || async { panic!("a busy scan must not resolve its roots") },
                move || {
                    busy.notify_one();
                    async { true }
                },
            )
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(3), waiting.notified())
            .await
            .unwrap();

        let second = scans
            .enqueue(
                pool.clone(),
                "other".into(),
                || async { Err(Error::Invalid("Project folder was removed.".into())) },
                || async { false },
            )
            .await
            .unwrap();
        assert_eq!(
            detail(&pool, "other", &second.id)
                .await
                .unwrap()
                .scan
                .status,
            ScanStatus::Queued
        );
        scans.cancel(&pool, "project", &first.id).await.unwrap();

        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let scan = detail(&pool, "other", &second.id).await.unwrap().scan;
                if scan.status == ScanStatus::Failed {
                    assert_eq!(
                        scan.error.as_deref(),
                        Some("invalid: Project folder was removed.")
                    );
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
    }
}
