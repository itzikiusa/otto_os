//! Settings → Storage, the `otto.db` side: bytes per table (SQLite's
//! `dbstat`) and the row cleaners of the two groups whose old rows can go
//! without touching anything a person still works with — finished code reviews
//! and finished Thread Flow runs. A cleaner is a list of [`RowStep`]s run by
//! [`run_steps`]: the preview and the delete go through the same WHERE
//! clauses, so the preview counts exactly the rows the delete removes.
//!
//! Safety, enforced in the steps themselves:
//! - only terminal rows (a review `done` / `error` / `cancelled`, a flow run
//!   `completed` / `failed` / `cancelled`) older than the cutoff;
//! - a review linked to a finding or observation keeps all evidence,
//!   including retry data, even when the run itself has finished;
//! - children are deleted explicitly before their parent, so nothing depends
//!   on `ON DELETE CASCADE` being enabled, and nothing outside the listed
//!   tables is touched.

use otto_core::Result;
use serde::Serialize;

use crate::convert::dberr;
use crate::retention::{RetentionRepo, BATCH};
use crate::DbPool;

/// Bytes one table holds on disk (its indexes counted with it). FTS5 shadow
/// tables (`vault_fts_data`, …) appear under their own names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TableBytes {
    pub table: String,
    pub bytes: i64,
}

/// Every table's bytes, largest first. Reads every page of the file once
/// (`dbstat` in aggregate mode): run it on demand, never on a hot path.
pub async fn table_bytes(pool: &DbPool) -> Result<Vec<TableBytes>> {
    let rows: Vec<(String, i64)> = sqlx::query_as(
        "SELECT COALESCE(m.tbl_name, s.name) AS t, SUM(s.pgsize) AS b \
         FROM dbstat('main', 1) s LEFT JOIN sqlite_master m ON m.name = s.name \
         GROUP BY t ORDER BY b DESC",
    )
    .fetch_all(pool)
    .await
    .map_err(dberr("storage: table bytes"))?;
    Ok(rows
        .into_iter()
        .map(|(table, bytes)| TableBytes { table, bytes })
        .collect())
}

/// One table's rows a cleaner removes: `DELETE FROM {table} WHERE {filter}`,
/// where `?1` in the filter is the cleaner's one bind.
#[derive(Debug, Clone)]
pub struct RowStep {
    pub table: &'static str,
    pub filter: String,
}

/// What one step removes (preview) or removed (apply). `bytes` is the
/// table's share by row count — an estimate, rows vary in size.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RowsGone {
    pub table: String,
    pub rows: u64,
    pub bytes: u64,
}

/// Count (and with `apply`, delete in small batches) the rows each step
/// selects, in order. Steps whose filter selects nothing are left out.
pub async fn run_steps(
    pool: &DbPool,
    steps: &[RowStep],
    bind: &str,
    apply: bool,
) -> Result<Vec<RowsGone>> {
    let mut out = Vec::with_capacity(steps.len());
    for s in steps {
        let (t, f) = (s.table, &s.filter);
        // `t` and `f` are compile-time text from this module; the
        // only input is `bind`.
        let rows: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT COUNT(*) FROM {t} WHERE {f}"
        )))
        .bind(bind)
        .fetch_one(pool)
        .await
        .map_err(dberr("storage: count"))?;
        if rows == 0 {
            continue;
        }
        let bytes = share_bytes(pool, t, rows).await?;
        let rows = if apply {
            RetentionRepo::new(pool.clone())
                .delete_batched(
                    &format!(
                        "DELETE FROM {t} WHERE rowid IN \
                         (SELECT rowid FROM {t} WHERE {f} LIMIT {BATCH})"
                    ),
                    &[bind],
                    "storage: clean",
                )
                .await?
        } else {
            rows as u64
        };
        out.push(RowsGone {
            table: t.to_string(),
            rows,
            bytes,
        });
    }
    Ok(out)
}

/// `rows` of `table`'s total, as a share of the table's own b-tree bytes.
async fn share_bytes(pool: &DbPool, table: &str, rows: i64) -> Result<u64> {
    let (bytes, total): (i64, i64) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT (SELECT COALESCE(SUM(pgsize), 0) FROM dbstat('main', 1) WHERE name = ?1), \
                (SELECT COUNT(*) FROM {table})"
    )))
    .bind(table)
    .fetch_one(pool)
    .await
    .map_err(dberr("storage: table share"))?;
    Ok((bytes.max(0) as u128 * rows.max(0) as u128 / total.max(1) as u128) as u64)
}

/// Also used by the independent hourly retry-artifact cleaner. A finding can
/// have observations from reviews other than the first, last or current one.
pub(crate) const REVIEW_LINKS: &str =
    "SELECT review_id FROM review_findings WHERE review_id IS NOT NULL
    UNION SELECT first_seen_review_id FROM review_findings WHERE first_seen_review_id IS NOT NULL
    UNION SELECT last_seen_review_id FROM review_findings WHERE last_seen_review_id IS NOT NULL
    UNION SELECT review_id FROM review_occurrences";

fn eligible_reviews() -> String {
    format!(
        "SELECT id FROM pr_reviews WHERE status IN ('done','error','cancelled')
      AND julianday(created_at) < julianday(?1) AND id NOT IN ({REVIEW_LINKS})"
    )
}

pub fn review_steps() -> Vec<RowStep> {
    let unreferenced = eligible_reviews();
    [
        "review_agent_prompts",
        "review_diffs",
        "review_run_context",
        "review_prior_evidence",
        "review_proof_packs",
        "pr_review_comments",
    ]
    .into_iter()
    .map(|table| RowStep {
        table,
        filter: format!("review_id IN ({unreferenced})"),
    })
    .chain([RowStep {
        table: "pr_reviews",
        filter: format!("id IN ({unreferenced})"),
    }])
    .collect()
}

#[derive(Clone, Debug, Serialize)]
pub struct Hold {
    pub id: String,
    pub owner: String,
    pub reason: String,
    /// Evidence holds are condition-based, without a calendar deadline.
    pub until: String,
}

#[derive(Clone, Debug, Serialize, Default)]
pub struct Survivors {
    pub oldest: Option<String>,
    pub exceptions: Vec<Hold>,
    pub exceptions_total: usize,
}

/// Inspect the same ids the preview keeps, including old finished flows
/// held by their worktree. Cap display rows while retaining an exact count.
pub async fn survivors(pool: &DbPool, cutoff: &str, flow_ids: Option<&str>) -> Result<Survivors> {
    let (query, bind) = if let Some(ids) = flow_ids {
        ("SELECT f.id, COALESCE(u.username,f.created_by), COALESCE(f.finished_at,f.updated_at) AS stamp,
          CASE WHEN f.status IN ('completed','failed','cancelled') THEN 'Worktree retained' ELSE f.status END,
          CASE WHEN f.status IN ('completed','failed','cancelled') THEN 'Worktree removed' ELSE 'Run finished and worktree removed' END
          FROM thread_flow_runs f LEFT JOIN users u ON u.id=f.created_by
          WHERE f.id NOT IN (SELECT value FROM json_each(?2))".to_owned(),ids)
    } else {
        (format!("SELECT r.id, COALESCE(p.name,r.repo_id), r.created_at AS stamp,
            CASE WHEN r.status IN ('done','error','cancelled') THEN 'Linked finding or observation' ELSE r.status END,
            CASE WHEN r.status IN ('done','error','cancelled') THEN 'Finding references cleared' ELSE 'Review finished and unlinked' END
            FROM pr_reviews r LEFT JOIN repos p ON p.id=r.repo_id
            WHERE r.id NOT IN ({})", eligible_reviews()),cutoff)
    };
    let sql = format!("SELECT *, SUM(julianday(stamp)<julianday(?1)) OVER (), julianday(stamp)<julianday(?1) FROM ({query})
       WHERE julianday(stamp) IS NOT NULL ORDER BY julianday(stamp) LIMIT 100");
    let mut q = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(cutoff);
    if flow_ids.is_some() {
        q = q.bind(bind);
    }
    let rows = q
        .fetch_all(pool)
        .await
        .map_err(dberr("storage: retained evidence"))?;
    use sqlx::Row;
    let mut result = Survivors {
        oldest: rows.first().map(|row| row.get(2)),
        ..Default::default()
    };
    for row in rows {
        result.exceptions_total = row.get::<i64, _>(5) as usize;
        if row.get::<bool, _>(6) {
            result.exceptions.push(Hold {
                id: row.get(0),
                owner: row.get(1),
                reason: row.get(3),
                until: row.get(4),
            });
        }
    }
    Ok(result)
}

/// Ids of Thread Flow runs that finished (or last changed) before `cutoff`.
pub async fn finished_flow_runs(pool: &DbPool, cutoff: &str) -> Result<Vec<String>> {
    sqlx::query_scalar(
        "SELECT id FROM thread_flow_runs WHERE status IN ('completed','failed','cancelled') \
         AND julianday(COALESCE(finished_at, updated_at)) < julianday(?1) ORDER BY id",
    )
    .bind(cutoff)
    .fetch_all(pool)
    .await
    .map_err(dberr("storage: finished flow runs"))
}

/// The given flow runs (bind: a JSON array of run ids) with every child row.
pub fn flow_steps() -> Vec<RowStep> {
    const IDS: &str = "(SELECT value FROM json_each(?1))";
    [
        "thread_flow_steps",
        "thread_flow_tasks",
        "thread_flow_questions",
        "thread_flow_findings",
        "thread_flow_agents",
        "thread_flow_events",
        "thread_flow_checks",
    ]
    .map(|table| RowStep {
        table,
        filter: format!("run_id IN {IDS}"),
    })
    .into_iter()
    .chain([RowStep {
        table: "thread_flow_runs",
        filter: format!("id IN {IDS}"),
    }])
    .collect()
}

#[cfg(test)]
#[path = "storage_tests.rs"]
mod tests;
