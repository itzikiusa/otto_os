//! Optional review labels. Old clients still read the same primary decision.
//! A later event (including a bulk write or expiry) supersedes the label.
use super::*;
use crate::ReviewOutcome;
use sqlx::SqliteConnection;

pub(super) async fn validate(
    conn: &mut SqliteConnection,
    project: &str,
    key: &str,
    fp: &str,
    decision: &FindingDecision,
    options: &ReviewOptions<'_>,
) -> Result<()> {
    let Some(outcome) = options.outcome else {
        if options.expected_event.is_some() {
            return Err(Error::Invalid("Choose a review outcome.".into()));
        }
        return Ok(());
    };
    let valid = match outcome {
        ReviewOutcome::Confirmed | ReviewOutcome::Open => {
            matches!(decision, FindingDecision::Reopen)
        }
        _ => matches!(
            decision,
            FindingDecision::NotRelevant {
                false_positive: false,
                ..
            }
        ),
    };
    if !valid || (outcome == ReviewOutcome::Deferred) != options.expires_at.is_some() {
        return Err(Error::Invalid(
            "The outcome, decision and review date do not agree.".into(),
        ));
    }
    let last = sqlx::query_as::<_, (i64,Option<String>)>(
        "SELECT id,outcome FROM ide_security_review_events WHERE project_id=? AND review_key IN (?,?) ORDER BY id DESC LIMIT 1"
    ).bind(project).bind(key).bind(format!("legacy:{fp}")).fetch_optional(conn).await.map_err(db_error)?;
    let (id, prior) = last.unwrap_or_default();
    if options.expected_event != Some(id)
        || (outcome == ReviewOutcome::Open
            && prior.as_deref().map(decode).transpose()? != Some(ReviewOutcome::Confirmed))
    {
        return Err(Error::Conflict(
            "The review changed. Reload its history before updating it.".into(),
        ));
    }
    Ok(())
}

pub(super) async fn apply(
    pool: &DbPool,
    project: &str,
    scan: &str,
    notes: &mut FindingAnnotations,
) -> Result<()> {
    // Start at the sparse outcome index. Never unfold a large report again.
    let rows = sqlx::query_as::<_, (String, String, String)>(
        "SELECT coalesce(k.fingerprint,substr(e.review_key,length(?1)+2)), e.outcome, e.decision
         FROM ide_security_review_events e
         LEFT JOIN ide_security_review_keys k ON k.scan_id=?1 AND k.review_key=e.review_key
         WHERE e.project_id=?2 AND e.outcome IS NOT NULL
           AND (k.fingerprint IS NOT NULL OR substr(e.review_key,1,length(?1)+1)=?1||':')
           AND NOT EXISTS (SELECT 1 FROM ide_security_review_events n
             WHERE n.project_id=e.project_id AND n.review_key=e.review_key AND n.id>e.id)",
    )
    .bind(scan)
    .bind(project)
    .fetch_all(pool)
    .await
    .map_err(db_error)?;
    for (fp, label, saved) in rows {
        let outcome: ReviewOutcome = decode(&label)?;
        if outcome == ReviewOutcome::Open || notes.in_progress.contains_key(&fp) {
            continue;
        }
        let consistent = match decode::<FindingDecision>(&saved)? {
            FindingDecision::Reopen => !notes.suppressions.contains_key(&fp),
            FindingDecision::NotRelevant {
                reason,
                false_positive: false,
            } => {
                notes.suppressions.get(&fp) == Some(&reason) && !notes.false_positives.contains(&fp)
            }
            _ => false,
        };
        if consistent {
            notes.outcomes.insert(fp, outcome);
        }
    }
    Ok(())
}
