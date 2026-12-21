//! Optional metadata + count snapshots for plain UPDATE / DELETE. The author
//! needs their own query permission. Do not lend them an executor's credential.
use super::*;
use crate::QueryRequest;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

async fn observe(
    viewer: &crate::DbViewerService,
    change: &DatabaseChange,
    target: &ChangeTarget,
) -> Result<Value> {
    let read = |statement| async move {
        let request = QueryRequest {
            statement,
            node: Some(target.node.clone()),
            max_rows: Some(1),
            timeout_ms: Some(5000),
            ..Default::default()
        };
        viewer.run_read_only(&target.connection_id,&change.author_id,&request)
            .await.ok().filter(|r|!r.errored && !r.truncated && r.more_results.is_empty())
            .ok_or_else(||Error::Conflict("Cannot verify rows. Check the author's query access, column names and query time limit.".into()))
    };
    observe_with(&change.script, read).await
}

async fn observe_with<F, Fut>(script: &str, read: F) -> Result<Value>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = Result<crate::types::QueryResult>>,
{
    let (table, count) = rehearsal::probe(script).ok_or_else(|| {
        Error::Conflict("The reviewed row check no longer matches the script.".into())
    })?;
    let rows = read(count).await?;
    let matched = rows
        .rows
        .first()
        .and_then(|r| r.first())
        .and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse::<u64>().ok()))
        .ok_or_else(|| {
            Error::Conflict(
                "Could not verify the exact row count. Review the target before continuing.".into(),
            )
        })?;
    // The PostgreSQL stream obtains metadata from its first row. An outer
    // join against a constant false predicate yields one synthetic all-null
    // row even for empty relations and never reads a live row into the result.
    let columns = read(format!(
        "SELECT x.* FROM (SELECT 1 AS n) AS a LEFT JOIN {table} AS x ON 1=0"
    ))
    .await?;
    if columns.columns.is_empty() {
        return Err(Error::Conflict(
            "Cannot verify target column metadata. Check table access.".into(),
        ));
    }
    let metadata =
        serde_json::to_vec(&columns.columns).map_err(|e| Error::Internal(e.to_string()))?;
    Ok(
        json!({"matched":matched.to_string(),"columns":hex::encode(Sha256::digest(metadata)),"column_count":columns.columns.len()}),
    )
}

pub async fn capture(viewer: &crate::DbViewerService, change: &mut DatabaseChange) -> Result<()> {
    if rehearsal::probe(&change.script).is_none() {
        return Ok(());
    }
    let mut observations = Vec::new();
    for target in &change.targets {
        observations.push(observe(viewer, change, target).await?);
    }
    change.validation["observed"] = Value::Array(observations);
    Ok(())
}

pub async fn check(
    viewer: &crate::DbViewerService,
    pool: &otto_state::DbPool,
    change: &DatabaseChange,
    only: Option<usize>,
) -> Result<()> {
    let Some(reviewed) = change.validation.get("observed") else {
        return if rehearsal::probe(&change.script).is_some() {
            Err(Error::Conflict(
                "Validate again to bind a row count to this change.".into(),
            ))
        } else {
            Ok(())
        };
    };
    for (index, target) in change.targets.iter().enumerate() {
        // Prior targets may already have executed. They cannot be compared
        // against their pre-change row count on the second dispatch.
        if only.is_some_and(|i| i != index) {
            continue;
        }
        let current = observe(viewer, change, target).await?;
        verify(pool, change, &reviewed[index], &current).await?;
    }
    Ok(())
}

async fn verify(
    pool: &otto_state::DbPool,
    change: &DatabaseChange,
    reviewed: &Value,
    current: &Value,
) -> Result<()> {
    if reviewed != current {
        let repo = DatabaseChangesRepo::new(pool.clone());
        if change.status == "running" {
            repo.review_event(change,"drift_detected",json!({"note":"Dispatch stopped before sending this target. Review current row counts and columns in a new draft."}),"system","system").await?;
        } else {
            repo.invalidate_drift(change).await?;
        }
        return Err(Error::Conflict("The matching row count or schema changed. Dispatch stopped. Validate and review again.".into()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use otto_state::database_changes::TargetSnapshot;
    use sqlx::{Column as _, Row as _, SqlitePool};

    // Only the driver boundary is replaced. Both read-only probes, the row
    // count decoder, schema hash and approval invalidation are the real path.
    async fn observe_fixture(db: &SqlitePool, script: &str) -> Value {
        observe_with(script, |statement| async move {
            assert!(statement.starts_with("SELECT "));
            // The fixture changes the number of columns between probes.
            // Re-prepare SELECT x.* so SQLx refreshes its cached row metadata.
            let row = sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
                .persistent(false)
                .fetch_one(db)
                .await
                .unwrap();
            let mut result = crate::types::QueryResult::empty();
            result.columns = row
                .columns()
                .iter()
                .map(|col| crate::Column::new(col.name()))
                .collect();
            if statement.starts_with("SELECT COUNT(") {
                result.rows = vec![vec![json!(row.get::<i64, _>(0))]];
            }
            Ok(result)
        })
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn growing_ten_matches_to_ten_thousand_blocks_before_dispatch() {
        let dir = tempfile::tempdir().unwrap();
        let pool = otto_state::open(&dir.path().join("test.db")).await.unwrap();
        let repo = DatabaseChangesRepo::new(pool.clone());
        let fixture = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::query("CREATE TABLE orders(active INTEGER)")
            .execute(&fixture)
            .await
            .unwrap();
        sqlx::query("WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<10) INSERT INTO orders SELECT 0 FROM n").execute(&fixture).await.unwrap();
        let target = ChangeTarget {
            connection_id: "local".into(),
            node: "db:shop".into(),
        };
        let snapshots = [TargetSnapshot {
            target: target.clone(),
            environment: "dev".into(),
            policy_revision: 1,
            connection_fingerprint: "fixture".into(),
        }];
        let input = ChangeInput {
            title: "Backfill".into(),
            description: String::new(),
            targets: vec![target],
            script: "-- expect rows 10\nUPDATE orders SET active=1 WHERE active=0;".into(),
        };
        let mut draft = repo.create(&input, "author", "author").await.unwrap();
        let initial = observe_fixture(&fixture, &draft.script).await;
        assert_eq!(initial["matched"], "10");
        assert_eq!(initial["column_count"], 1);
        draft.validation["observed"] = json!([initial]);
        let validated = repo
            .validate(&draft, "executor", &snapshots, "author", "author")
            .await
            .unwrap();
        let submitted = repo
            .transition(&validated, "awaiting_review", "author", "author", "")
            .await
            .unwrap();
        let approved = repo
            .transition(&submitted, "approved", "approver", "approver", "")
            .await
            .unwrap();
        sqlx::query("WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<9990) INSERT INTO orders SELECT 0 FROM n").execute(&fixture).await.unwrap();
        let growth = observe_fixture(&fixture, &approved.script).await;
        assert_eq!(growth["matched"], "10000");
        assert_eq!(growth["columns"], initial["columns"]);
        assert!(verify(
            &pool,
            &approved,
            &approved.validation["observed"][0],
            &growth
        )
        .await
        .is_err());
        sqlx::query("ALTER TABLE orders ADD COLUMN created_at TEXT")
            .execute(&fixture)
            .await
            .unwrap();
        let altered = observe_fixture(&fixture, &approved.script).await;
        assert_eq!(growth["matched"], altered["matched"]);
        assert_ne!(growth["columns"], altered["columns"]);
        assert!(repo
            .claim(&approved, &snapshots, "executor", "executor")
            .await
            .is_err());
        assert!(repo.attempts(&approved.id).await.unwrap().is_empty());
        assert_eq!(repo.get(&approved.id).await.unwrap().status, "draft");
        let modified: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM orders WHERE active=1")
            .fetch_one(&fixture)
            .await
            .unwrap();
        assert_eq!(modified, 0);
    }
}
