//! Decisions on existing findings. The original fingerprints remain unchanged for
//! exports and external consumers. Never persist source lines or secret matches.
use crate::store::{db_error, decode, encode};
use crate::{Check, Finding, FindingAnnotations, FindingDecision, LinkedPr};
use otto_core::{Error, Result};
use otto_state::DbPool;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

fn reported_file(root: &Path, relative: &str, remaining: &mut u64) -> Option<String> {
    // A scanner's reported path is untrusted. Never use imported SARIF paths.
    let mut path = root.to_path_buf();
    for part in Path::new(relative).components() {
        let Component::Normal(part) = part else {
            return None;
        };
        path.push(part);
        if path.symlink_metadata().ok()?.is_symlink() {
            return None;
        }
    }
    let meta = path.metadata().ok()?;
    if !meta.is_file() || meta.len() > *remaining || meta.len() > 4 * 1024 * 1024 {
        return None;
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK);
    }
    let file = opts.open(&path).ok()?;
    if !file.metadata().ok()?.is_file() || !path.canonicalize().ok()?.starts_with(root) {
        return None;
    }
    *remaining -= meta.len();
    let mut content = String::new();
    file.take(meta.len() + 1)
        .read_to_string(&mut content)
        .ok()?;
    (content.len() as u64 == meta.len()).then_some(content)
}

fn digest(f: &Finding, roots: &[PathBuf], text: Option<&[&str]>) -> String {
    // Line offsets move with unrelated edits. Keep indentation and internal
    // whitespace, which may change program meaning. Trace lines can move too.
    let trace = f.reachability.as_ref().map(|r| {
        (
            r.state,
            r.truncated,
            r.steps
                .iter()
                // A project can reorder its repositories between reports.
                .map(|s| (s.root_index.map(|i| roots.get(i)), &s.path, &s.symbol))
                .collect::<Vec<_>>(),
        )
    });
    let identifiers = |ids: &[String]| {
        let mut sorted = ids.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        sorted
    };
    let material = (
        &f.root,
        &f.path,
        &f.engine,
        f.check,
        &f.rule,
        f.severity,
        f.relevance,
        &f.package_name,
        &f.installed_version,
        &f.fixed_version,
        identifiers(&f.cve_ids),
        identifiers(&f.cwe_ids),
        trace,
        text,
    );
    hex::encode(Sha256::digest(
        serde_json::to_vec(&material).expect("finding key serializes"),
    ))
}

fn keys(scan: &str, roots: &[PathBuf], rows: &[Finding]) -> BTreeMap<String, String> {
    let mut files = BTreeMap::<(&str, &str), Vec<&Finding>>::new();
    let mut result = BTreeMap::new();
    let mut counts = HashMap::new();
    for f in rows {
        match f.check {
            Check::Sast => files.entry((&f.root, &f.path)).or_default().push(f),
            Check::Vulnerability if f.package_name.is_some() && f.installed_version.is_some() => {
                result.insert(f.fingerprint.clone(), digest(f, roots, None));
            }
            _ => {
                result.insert(f.fingerprint.clone(), f.fingerprint.clone());
            }
        }
    }
    // Bound both file reads and repeated overlapping spans independently.
    // Falling back to a report-only decision is preferable to guessing.
    let mut remaining = 128 * 1024 * 1024;
    let mut span_budget = 128usize * 1024 * 1024;
    for ((root, path), findings) in files {
        let source = roots
            .iter()
            .find(|r| r.as_path() == Path::new(root))
            .and_then(|r| reported_file(r, path, &mut remaining));
        let lines: Vec<_> = source.as_deref().unwrap_or_default().lines().collect();
        for f in findings {
            let span = f
                .line
                .and_then(|n| {
                    let start = usize::try_from(n.checked_sub(1)?).ok()?;
                    let end = usize::try_from(f.end_line.unwrap_or(n)).ok()?;
                    let span = lines.get(start..end)?;
                    if span.len() > 4096 {
                        return None;
                    }
                    let bytes = span.iter().map(|s| s.len() + 1).sum::<usize>();
                    span_budget = span_budget.checked_sub(bytes)?;
                    Some(span)
                })
                .filter(|s| s.iter().any(|line| !line.trim().is_empty()));
            let key = span.map(|s| digest(f, roots, Some(s))).unwrap_or_default();
            result.insert(f.fingerprint.clone(), key);
        }
    }
    for key in result.values() {
        *counts.entry(key.clone()).or_insert(0) += 1;
    }
    for (fp, key) in &mut result {
        if key.is_empty() || counts[key] > 1 {
            *key = format!("{scan}:{fp}");
        }
    }
    result
}

pub(crate) async fn remember(
    pool: &DbPool,
    scan: &str,
    roots: Vec<PathBuf>,
    rows: Vec<Finding>,
) -> Result<Vec<Finding>> {
    if rows.is_empty() {
        return Ok(rows);
    }
    let id = scan.to_owned();
    let (rows, encoded) = tokio::task::spawn_blocking(move || {
        let map = keys(&id, &roots, &rows);
        (rows, encode(&map))
    })
    .await
    .map_err(|_| Error::Internal("review key worker stopped".into()))?;
    sqlx::query(
        "INSERT INTO ide_security_review_keys(scan_id,fingerprint,review_key)
                 SELECT ?, key, value FROM json_each(?)",
    )
    .bind(scan)
    .bind(encoded?)
    .execute(pool)
    .await
    .map_err(db_error)?;
    Ok(rows)
}

/// One bounded write transaction for the whole selection. Resolve every key
/// against the same snapshot and never overwrite a concurrent review or PR.
pub async fn dismiss(
    pool: &DbPool,
    project: &str,
    scan: &str,
    fingerprints: &[String],
    reason: &str,
    false_positive: bool,
) -> Result<()> {
    dismiss_by(
        pool,
        project,
        scan,
        fingerprints,
        reason,
        false_positive,
        None,
    )
    .await
}

pub async fn dismiss_by(
    pool: &DbPool,
    project: &str,
    scan: &str,
    fingerprints: &[String],
    reason: &str,
    false_positive: bool,
    actor: Option<&str>,
) -> Result<()> {
    let reason = reason.trim();
    if reason.is_empty()
        || reason.len() > 800
        || fingerprints.is_empty()
        || fingerprints.len() > crate::report::MAX_FINDINGS
    {
        return Err(Error::Invalid(
            "Select findings and give a reason of 1–800 bytes.".into(),
        ));
    }
    history::expire(pool, project).await?;
    let ids = encode(&fingerprints)?;
    let decision = encode(&FindingDecision::NotRelevant {
        reason: reason.into(),
        false_positive,
    })?;
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await.map_err(db_error)?;
    // The write lock makes the new event range exclusive to this transaction.
    let start: i64 =
        sqlx::query_scalar("SELECT coalesce(max(id),0) FROM ide_security_review_events")
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
    // A legacy or imported report has no occurrence keys. Parse its JSON once,
    // even for a selection spanning the entire report.
    let changed = sqlx::query(
        "WITH requested(fp) AS MATERIALIZED (SELECT DISTINCT value FROM json_each(?)),
         available(fp,review_key) AS MATERIALIZED (
           SELECT k.fingerprint,k.review_key FROM ide_security_review_keys k
             JOIN ide_security_scans s ON s.id=k.scan_id
             WHERE s.project_id=? AND s.id=? AND s.status='completed'
           UNION ALL
           SELECT DISTINCT json_extract(j.value,'$.fingerprint'),s.id || ':' || json_extract(j.value,'$.fingerprint')
             FROM ide_security_scans s CROSS JOIN json_each(s.findings) j
             WHERE s.project_id=? AND s.id=? AND s.status='completed'
             AND NOT EXISTS (SELECT 1 FROM ide_security_review_keys WHERE scan_id=?)
         )
         INSERT INTO ide_security_review_events(project_id,review_key,scope,actor_id,scan_id,decision)
         SELECT ?,a.review_key,CASE WHEN a.review_key=? || ':' || a.fp THEN 'report' ELSE 'occurrence' END,?,?,?
         FROM available a WHERE a.fp IN (SELECT fp FROM requested)
         AND NOT EXISTS (SELECT 1 FROM ide_security_suppressions WHERE project_id=? AND fingerprint=a.fp)
         AND NOT EXISTS (SELECT 1 FROM ide_security_decisions d WHERE d.project_id=? AND d.review_key=a.review_key)")
        .bind(ids).bind(project).bind(scan).bind(project).bind(scan).bind(scan)
        .bind(project).bind(scan).bind(actor).bind(scan).bind(decision).bind(project).bind(project)
        .execute(&mut *tx).await.map_err(db_error)?;
    if changed.rows_affected() != fingerprints.len() as u64 {
        tx.rollback().await.map_err(db_error)?;
        return Err(Error::Conflict(
            "A selected finding is missing or already reviewed. Refresh the report and retry."
                .into(),
        ));
    }
    sqlx::query("INSERT INTO ide_security_decisions(project_id,review_key,decision)
          SELECT project_id,review_key,decision FROM ide_security_review_events WHERE id>? AND project_id=?")
        .bind(start).bind(project).execute(&mut *tx).await.map_err(db_error)?;
    tx.commit().await.map_err(db_error)
}

async fn current_decision(
    conn: &mut sqlx::SqliteConnection,
    project: &str,
    key: &str,
    fp: &str,
) -> Result<Option<FindingDecision>> {
    let current: Option<String> = sqlx::query_scalar(
        "SELECT decision FROM ide_security_decisions WHERE project_id=? AND review_key=?",
    )
    .bind(project)
    .bind(key)
    .fetch_optional(&mut *conn)
    .await
    .map_err(db_error)?;
    Ok(if let Some(json) = current {
        Some(decode::<FindingDecision>(&json)?)
    } else {
        let legacy: Option<String> = sqlx::query_scalar(
            "SELECT reason FROM ide_security_suppressions WHERE project_id=? AND fingerprint=?",
        )
        .bind(project)
        .bind(fp)
        .fetch_optional(&mut *conn)
        .await
        .map_err(db_error)?;
        legacy.map(|reason| FindingDecision::NotRelevant {
            reason,
            false_positive: false,
        })
    })
}

#[derive(Default)]
pub struct ReviewOptions<'a> {
    pub actor: Option<&'a str>,
    pub outcome: Option<crate::ReviewOutcome>,
    pub expected_event: Option<i64>,
    pub expires_at: Option<chrono::DateTime<chrono::Utc>>,
}

pub async fn review(
    pool: &DbPool,
    project: &str,
    scan: &str,
    fp: &str,
    decision: FindingDecision,
    previous: Option<FindingDecision>,
) -> Result<()> {
    review_by(
        pool,
        project,
        scan,
        fp,
        decision,
        previous,
        ReviewOptions::default(),
    )
    .await
}

pub async fn review_by(
    pool: &DbPool,
    project: &str,
    scan: &str,
    fp: &str,
    mut decision: FindingDecision,
    previous: Option<FindingDecision>,
    options: ReviewOptions<'_>,
) -> Result<()> {
    if let Some(at) = options.expires_at {
        if at.timestamp_millis() <= chrono::Utc::now().timestamp_millis()
            || previous.is_some()
            || !matches!(decision, FindingDecision::NotRelevant { .. })
        {
            return Err(Error::Invalid(
                "Only a new dismissal can have a future review date.".into(),
            ));
        }
    }
    history::expire(pool, project).await?;
    match &mut decision {
        FindingDecision::NotRelevant { reason, .. } => {
            *reason = reason.trim().to_string();
            if reason.is_empty() || reason.len() > 800 {
                return Err(Error::Invalid("Enter a reason of 1–800 bytes.".into()));
            }
        }
        FindingDecision::InProgress { repo_id, number }
            if *number == 0
                || repo_id.is_empty()
                || repo_id.len() > 128
                || !repo_id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')) =>
        {
            return Err(Error::Invalid("Invalid pull request reference.".into()))
        }
        _ => {}
    }
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await.map_err(db_error)?;
    // Only reports belonging to this project may provide a key. Older reports
    // have no keys, so verify membership against the saved JSON instead.
    let key: String = sqlx::query_scalar(
        "SELECT COALESCE(k.review_key, s.id || ':' || ?) FROM ide_security_scans s
        LEFT JOIN ide_security_review_keys k ON k.scan_id=s.id AND k.fingerprint=?
        WHERE s.project_id=? AND s.id=? AND s.status='completed' AND
        (k.review_key IS NOT NULL OR EXISTS (SELECT 1 FROM json_each(s.findings)
            WHERE json_extract(value, '$.fingerprint')=?))",
    )
    .bind(fp)
    .bind(fp)
    .bind(project)
    .bind(scan)
    .bind(fp)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?
    .ok_or_else(|| Error::NotFound("completed report finding".into()))?;
    // Compare under the write lock. Omitted previous means the tab saw an
    // open finding. An old tab cannot overwrite a dismissal or unlink a PR.
    let actual = current_decision(&mut tx, project, &key, fp).await?;
    outcomes::validate(&mut tx, project, &key, fp, &decision, &options).await?;
    if options.outcome.is_some() && (actual.is_some() || previous.is_some()) {
        return Err(Error::Conflict(
            "Restore the finding before changing its outcome.".into(),
        ));
    }
    // Retrying the same link after a lost response must not create extra work.
    if (previous.is_none() && actual.as_ref() == Some(&decision))
        || (options.outcome.is_none()
            && previous.is_none()
            && actual.is_none()
            && matches!(decision, FindingDecision::Reopen))
    {
        if actual.is_some() {
            let due: Option<i64> = sqlx::query_scalar("SELECT due_ms FROM ide_security_review_deadlines WHERE project_id=? AND review_key=?")
                .bind(project).bind(&key).fetch_optional(&mut *tx).await.map_err(db_error)?;
            if due != options.expires_at.map(|at| at.timestamp_millis()) {
                return Err(Error::Conflict(
                    "The review deadline changed. Refresh this report.".into(),
                ));
            }
        }
        return tx.commit().await.map_err(db_error);
    }
    if actual != previous {
        tx.rollback().await.map_err(db_error)?;
        return Err(Error::Conflict(
            "The review changed. Refresh this report before updating it.".into(),
        ));
    }
    if matches!(actual, Some(FindingDecision::InProgress { .. }))
        && !matches!(decision, FindingDecision::Reopen)
    {
        tx.rollback().await.map_err(db_error)?;
        return Err(Error::Conflict(
            "A pull request is already linked. Restore this finding before changing its review."
                .into(),
        ));
    }
    sqlx::query("DELETE FROM ide_security_suppressions WHERE project_id=? AND fingerprint=?")
        .bind(project)
        .bind(fp)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    if matches!(decision, FindingDecision::Reopen) {
        sqlx::query("DELETE FROM ide_security_decisions WHERE project_id=? AND review_key=?")
            .bind(project)
            .bind(&key)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
    } else {
        sqlx::query(
            "INSERT INTO ide_security_decisions(project_id,review_key,decision) VALUES(?,?,?)
             ON CONFLICT(project_id,review_key) DO UPDATE SET decision=excluded.decision",
        )
        .bind(project)
        .bind(&key)
        .bind(encode(&decision)?)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    }
    history::Change {
        actor: options.actor,
        project,
        scan: Some(scan),
        key: &key,
        previous: actual.as_ref(),
        decision: &decision,
        expires: options.expires_at,
        outcome: options.outcome,
    }
    .record(&mut tx)
    .await?;
    tx.commit().await.map_err(db_error)
}

pub(crate) async fn apply(
    pool: &DbPool,
    project: &str,
    scan: &str,
    annotations: &mut FindingAnnotations,
) -> Result<()> {
    history::expire(pool, project).await?;
    let rows = sqlx::query_as::<_,(String,String)>("SELECT k.fingerprint, d.decision
        FROM ide_security_review_keys k JOIN ide_security_decisions d ON d.review_key=k.review_key
        WHERE d.project_id=? AND k.scan_id=?
        UNION ALL SELECT json_extract(j.value,'$.fingerprint'),d.decision
        FROM ide_security_scans s CROSS JOIN json_each(s.findings) j
        CROSS JOIN ide_security_decisions d ON d.project_id=s.project_id AND d.review_key=s.id || ':' || json_extract(j.value,'$.fingerprint')
        WHERE s.project_id=? AND s.id=? AND NOT EXISTS (
            SELECT 1 FROM ide_security_review_keys WHERE scan_id=?)")
        .bind(project).bind(scan).bind(project).bind(scan).bind(scan)
        .fetch_all(pool).await.map_err(db_error)?;
    for (fp, json) in rows {
        match decode(&json)? {
            FindingDecision::NotRelevant {
                reason,
                false_positive,
            } => {
                if false_positive {
                    annotations.false_positives.insert(fp.clone());
                }
                annotations.suppressions.insert(fp, reason);
            }
            FindingDecision::InProgress { repo_id, number } => {
                annotations
                    .in_progress
                    .insert(fp, LinkedPr { repo_id, number });
            }
            FindingDecision::Reopen => {}
        }
    }
    outcomes::apply(pool, project, scan, annotations).await
}

pub(crate) mod history;
mod outcomes;
pub use history::{history, ReviewHistory, ReviewTransition};
mod status;
pub(crate) use status::ReviewState;
pub use status::{review_status, ReviewStatus};

#[cfg(test)]
mod tests;
