//! Append-only attribution for saved decisions. Never copy report contents.
use super::*;
use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{Row, SqliteConnection};

#[derive(Debug, Serialize)]
pub struct ReviewTransition {
    pub id: i64,
    pub created_at: String,
    pub actor_id: Option<String>,
    pub scan_id: Option<String>,
    pub scope: String,
    pub previous: Option<FindingDecision>,
    pub decision: FindingDecision,
    pub expires_at: Option<String>,
    pub expired: bool,
    pub outcome: Option<crate::ReviewOutcome>,
    pub previous_outcome: Option<crate::ReviewOutcome>,
}

#[derive(Debug, Serialize)]
pub struct ReviewHistory {
    pub outcome: Option<crate::ReviewOutcome>,
    pub latest_event: i64,
    pub current: Option<FindingDecision>,
    pub events: Vec<ReviewTransition>,
    pub next_before: Option<i64>,
}

pub(crate) struct Change<'a> {
    pub actor: Option<&'a str>,
    pub project: &'a str,
    pub scan: Option<&'a str>,
    pub key: &'a str,
    pub previous: Option<&'a FindingDecision>,
    pub decision: &'a FindingDecision,
    pub expires: Option<DateTime<Utc>>,
    pub outcome: Option<crate::ReviewOutcome>,
}

impl Change<'_> {
    pub(crate) async fn record(self, conn: &mut SqliteConnection) -> Result<()> {
        let scope = match self.scan {
            None => "project",
            Some(id)
                if self
                    .key
                    .strip_prefix(id)
                    .is_some_and(|rest| rest.starts_with(':')) =>
            {
                "report"
            }
            _ => "occurrence",
        };
        let event = sqlx::query(
            "INSERT INTO ide_security_review_events(project_id,review_key,scope,actor_id,scan_id,previous,decision,expires_at,outcome)
             VALUES(?,?,?,?,?,?,?,?,?)",
        ).bind(self.project).bind(self.key).bind(scope).bind(self.actor).bind(self.scan)
        .bind(self.previous.map(encode).transpose()?).bind(encode(self.decision)?)
        .bind(self.expires.map(|d|d.to_rfc3339())).bind(self.outcome.as_ref().map(encode).transpose()?).execute(&mut *conn).await.map_err(db_error)?;
        if self.scan.is_some() {
            sqlx::query(
                "DELETE FROM ide_security_review_deadlines WHERE project_id=? AND review_key=?",
            )
            .bind(self.project)
            .bind(self.key)
            .execute(&mut *conn)
            .await
            .map_err(db_error)?;
        }
        if let Some(at) = self.expires {
            sqlx::query("INSERT INTO ide_security_review_deadlines(project_id,review_key,event_id,due_ms) VALUES(?,?,?,?)")
                .bind(self.project).bind(self.key).bind(event.last_insert_rowid()).bind(at.timestamp_millis())
                .execute(&mut *conn).await.map_err(db_error)?;
        }
        Ok(())
    }
}

// Avoid taking the write lock on ordinary reads. Select again under the
// lock, and compare the saved state in case a prior build replaced the row.
pub(super) async fn expire(pool: &DbPool, project: &str) -> Result<()> {
    let now = Utc::now().timestamp_millis();
    let due: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM ide_security_review_deadlines WHERE project_id=? AND due_ms<=?)")
        .bind(project).bind(now).fetch_one(pool).await.map_err(db_error)?;
    if !due {
        return Ok(());
    }
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await.map_err(db_error)?;
    sqlx::query(
        "INSERT INTO ide_security_review_events(project_id,review_key,scope,scan_id,previous,decision,expired)
         SELECT e.project_id,e.review_key,e.scope,e.scan_id,e.decision,?,1
         FROM ide_security_review_deadlines t
         JOIN ide_security_review_events e ON e.id=t.event_id
         JOIN ide_security_decisions d ON d.project_id=t.project_id AND d.review_key=t.review_key
         WHERE t.project_id=? AND t.due_ms<=? AND d.decision=e.decision",
    ).bind(encode(&FindingDecision::Reopen)?).bind(project).bind(now)
     .execute(&mut *tx).await.map_err(db_error)?;
    sqlx::query(
        "DELETE FROM ide_security_decisions WHERE project_id=? AND (review_key,decision) IN
         (SELECT t.review_key,e.decision FROM ide_security_review_deadlines t
          JOIN ide_security_review_events e ON e.id=t.event_id WHERE t.project_id=? AND t.due_ms<=?)"
    ).bind(project).bind(project).bind(now).execute(&mut *tx).await.map_err(db_error)?;
    sqlx::query("DELETE FROM ide_security_review_deadlines WHERE project_id=? AND due_ms<=?")
        .bind(project)
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    tx.commit().await.map_err(db_error)
}

pub async fn history(
    pool: &DbPool,
    project: &str,
    scan: &str,
    fp: &str,
    roots: &[PathBuf],
    before: Option<i64>,
) -> Result<ReviewHistory> {
    const PAGE: usize = 40;
    expire(pool, project).await?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let entries = sqlx::query_as::<_,(String,String)>(
        "SELECT coalesce(k.review_key,s.id || ':' || ?),json_extract(j.value,'$.root')
         FROM ide_security_scans s CROSS JOIN json_each(s.findings) j
         LEFT JOIN ide_security_review_keys k ON k.scan_id=s.id AND k.fingerprint=?
         WHERE s.project_id=? AND s.id=? AND s.status='completed' AND json_extract(j.value,'$.fingerprint')=?"
    ).bind(fp).bind(fp).bind(project).bind(scan).bind(fp)
     .fetch_all(&mut *tx).await.map_err(db_error)?;
    let (key, _) = entries
        .iter()
        .find(|(_, root)| roots.iter().any(|r| r == Path::new(root)))
        .ok_or_else(|| Error::NotFound("completed report finding".into()))?;
    let current = super::current_decision(&mut tx, project, key, fp).await?;
    let last=sqlx::query_as::<_,(i64,Option<String>,String)>(
        "SELECT id,outcome,decision FROM ide_security_review_events WHERE project_id=? AND review_key IN (?,?) ORDER BY id DESC LIMIT 1"
    ).bind(project).bind(key).bind(format!("legacy:{fp}")).fetch_optional(&mut *tx).await.map_err(db_error)?;
    let mut outcome = None;
    let latest_event = last.as_ref().map_or(0, |r| r.0);
    if let Some((_, Some(label), saved)) = last {
        let expected = decode::<FindingDecision>(&saved)?;
        if current.as_ref().unwrap_or(&FindingDecision::Reopen) == &expected {
            outcome = Some(decode(&label)?);
        }
    }
    let rows = sqlx::query(
        "SELECT id,created_at,actor_id,scan_id,scope,previous,decision,expires_at,expired,outcome
         FROM ide_security_review_events
         WHERE project_id=? AND review_key IN (?,?) AND id<? ORDER BY id DESC LIMIT ?",
    )
    .bind(project)
    .bind(key)
    .bind(format!("legacy:{fp}"))
    .bind(before.unwrap_or(i64::MAX))
    .bind(PAGE as i64 + 1)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    let mut events = Vec::with_capacity(rows.len().min(PAGE));
    let read_outcome = |row: &sqlx::sqlite::SqliteRow| -> Result<Option<crate::ReviewOutcome>> {
        row.try_get::<Option<&str>, _>("outcome")
            .map_err(db_error)?
            .map(decode)
            .transpose()
    };
    for (i, row) in rows.iter().take(PAGE).enumerate() {
        events.push(ReviewTransition {
            outcome: read_outcome(row)?,
            previous_outcome: rows.get(i + 1).map(read_outcome).transpose()?.flatten(),
            id: row.try_get("id").map_err(db_error)?,
            created_at: row.try_get("created_at").map_err(db_error)?,
            actor_id: row.try_get("actor_id").map_err(db_error)?,
            scan_id: row.try_get("scan_id").map_err(db_error)?,
            scope: row.try_get("scope").map_err(db_error)?,
            previous: row
                .try_get::<Option<&str>, _>("previous")
                .map_err(db_error)?
                .map(decode)
                .transpose()?,
            decision: decode(row.try_get("decision").map_err(db_error)?)?,
            expires_at: row.try_get("expires_at").map_err(db_error)?,
            expired: row.try_get("expired").map_err(db_error)?,
        });
    }
    let next_before = events.last().filter(|_| rows.len() > PAGE).map(|e| e.id);
    Ok(ReviewHistory {
        outcome,
        latest_event,
        current,
        events,
        next_before,
    })
}
