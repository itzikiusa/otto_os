//! Compute saved queue counts from one SQLite snapshot. No prior report,
//! scanner context, file reads or display metadata is needed for this view.
use crate::store::{db_error, decode};
use otto_core::{Error, Result};
use otto_state::DbPool;
use std::path::{Path, PathBuf};

/// Effective state for one saved occurrence. Legacy annotations can overlap
/// with a linked PR. Match the IDE and count the occurrence exactly once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReviewState {
    Open,
    InProgress,
    NotRelevant,
    FalsePositive,
}

impl crate::FindingAnnotations {
    pub(crate) fn review_state(&self, fingerprint: &str) -> ReviewState {
        if self.in_progress.contains_key(fingerprint) {
            ReviewState::InProgress
        } else if !self.suppressions.contains_key(fingerprint) {
            ReviewState::Open
        } else if self.false_positives.contains(fingerprint) {
            ReviewState::FalsePositive
        } else {
            ReviewState::NotRelevant
        }
    }
}

#[derive(Debug, Default, serde::Serialize)]
pub struct ReviewStatus {
    pub total: u64,
    pub open: u64,
    pub in_progress: u64,
    pub not_relevant: u64,
    pub false_positives: u64,
    pub truncated: bool,
    pub skipped_engines: usize,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub scope_changed: bool,
}

pub async fn review_status(
    pool: &DbPool,
    project: &str,
    scan: &str,
    roots: &[PathBuf],
) -> Result<ReviewStatus> {
    super::history::expire(pool, project).await?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let (status, truncated, skipped, recorded) = sqlx::query_as::<_, (String, bool, Option<String>, String)>(
        "SELECT status,truncated,skipped,scanned_roots FROM ide_security_scans WHERE project_id=? AND id=?",
    )
    .bind(project).bind(scan).fetch_optional(&mut *tx).await.map_err(db_error)?
    .ok_or_else(|| Error::NotFound("security scan".into()))?;
    if status != "completed" {
        return Err(Error::Conflict(
            "Choose a completed security report.".into(),
        ));
    }
    // A new project often has no reviews at all. In that case only inspect
    // occurrence roots. The scan's recorded count alone could include removed
    // folders. The same read transaction covers the test and the projection.
    let reviewed: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM ide_security_decisions WHERE project_id=?1)
             OR EXISTS(SELECT 1 FROM ide_security_suppressions WHERE project_id=?1)",
    )
    .bind(project)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    let projection = if !reviewed {
        "SELECT json_extract(j.value,'$.root'),'open',0,count(*)
         FROM ide_security_scans s CROSS JOIN json_each(s.findings) j
         WHERE s.project_id=?1 AND s.id=?2 GROUP BY 1"
    } else {
        // Preserve occurrence multiplicity. One decision can cover several rows.
        // Report-only keys, versioned keys and legacy project suppressions follow
        // the same precedence as the annotations shown in the IDE.
        "WITH items(root,fp) AS MATERIALIZED (
            SELECT json_extract(j.value,'$.root'),json_extract(j.value,'$.fingerprint')
            FROM ide_security_scans s CROSS JOIN json_each(s.findings) j
            WHERE s.project_id=?1 AND s.id=?2)
         SELECT i.root,
            CASE WHEN d.decision IS NOT NULL THEN json_extract(d.decision,'$.state')
                 WHEN l.reason IS NOT NULL THEN 'not_relevant' ELSE 'open' END,
            coalesce(json_extract(d.decision,'$.false_positive'),0),count(*)
         FROM items i
         LEFT JOIN ide_security_review_keys k ON k.scan_id=?2 AND k.fingerprint=i.fp
         LEFT JOIN ide_security_decisions d ON d.project_id=?1 AND d.review_key=coalesce(k.review_key,?2||':'||i.fp)
         LEFT JOIN ide_security_suppressions l ON l.project_id=?1 AND l.fingerprint=i.fp
         GROUP BY 1,2,3"
    };
    let groups = sqlx::query_as::<_, (String, String, bool, i64)>(projection)
        .bind(project)
        .bind(scan)
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;

    let visible = |root: &str| roots.iter().any(|p| p == Path::new(root));
    let mut counts = ReviewStatus {
        truncated,
        skipped_engines: decode::<Vec<crate::EngineNote>>(skipped.as_deref().unwrap_or("[]"))?
            .len(),
        scope_changed: decode::<Vec<String>>(&recorded)?
            .iter()
            .any(|r| !visible(r)),
        ..Default::default()
    };
    for (root, state, flagged, count) in groups {
        if !visible(&root) {
            counts.scope_changed = true;
            continue;
        }
        let n = count as u64;
        match state.as_str() {
            "open" => counts.open += n,
            "in_progress" => counts.in_progress += n,
            "not_relevant" => {
                counts.not_relevant += n;
                if flagged {
                    counts.false_positives += n;
                }
            }
            _ => return Err(Error::Internal("Invalid saved review state".into())),
        }
        counts.total += n;
    }
    Ok(counts)
}
