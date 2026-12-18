//! The Workflows tab's status column (engine.md §10.1): each workflow's
//! latest run and how many of its runs are in flight, in one grouped query.

use crate::convert::{dberr, ts};
use crate::DbPool;
use otto_core::{Id, Result};
use serde::Serialize;
use sqlx::Row;

/// `last_run` of a `GET /workspaces/{wid}/workflows` row.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct LastRun {
    pub id: Id,
    pub status: String,
    /// `overview.state` when the stored one is fresh (its `rev` is the row's).
    pub overview_state: Option<String>,
    pub attention: bool,
    pub ended_at: Option<String>,
    pub duration_ms: Option<i64>,
}

/// Per workflow of `workspace_id`: `(workflow_id, latest run, running_count)`.
pub async fn last_runs(pool: &DbPool, workspace_id: &Id) -> Result<Vec<(Id, LastRun, u32)>> {
    let rows = sqlx::query(
        "SELECT r.workflow_id, r.id, r.status, r.started_at, r.finished_at,
                CASE WHEN r.status = 'running' THEN r.attention ELSE 0 END AS attention,
                CASE WHEN json_extract(r.overview_json, '$.rev') = r.rev
                     THEN json_extract(r.overview_json, '$.state') END AS overview_state,
                (SELECT COUNT(*)
                   FROM workflow_runs r2
                  WHERE r2.workflow_id = w.id
                    AND r2.status IN ('pending', 'running')) AS running
         FROM workflows w
         JOIN workflow_runs r
           ON r.id = (
                SELECT r1.id
                  FROM workflow_runs r1
                 WHERE r1.workflow_id = w.id
                 ORDER BY r1.started_at DESC, r1.id DESC
                 LIMIT 1
              )
         WHERE w.workspace_id = ?
           AND r.workspace_id = w.workspace_id",
    )
    .bind(workspace_id)
    .fetch_all(pool)
    .await
    .map_err(dberr("last runs"))?;
    Ok(rows
        .iter()
        .map(|r| {
            let ended: Option<String> = r.get("finished_at");
            let started: String = r.get("started_at");
            let duration_ms = match (ts(&started), ended.as_deref().map(ts)) {
                (Ok(s), Some(Ok(e))) => Some((e - s).num_milliseconds()),
                _ => None,
            };
            let run = LastRun {
                id: r.get("id"),
                status: r.get("status"),
                overview_state: r.get("overview_state"),
                attention: r.get::<i64, _>("attention") != 0,
                ended_at: ended,
                duration_ms,
            };
            (
                r.get("workflow_id"),
                run,
                u32::try_from(r.get::<i64, _>("running")).unwrap_or(0),
            )
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::WorkflowsRepo;

    #[tokio::test]
    async fn latest_run_and_running_count_per_workflow() {
        let opts = sqlx::sqlite::SqliteConnectOptions::new()
            .in_memory(true)
            .foreign_keys(false);
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .unwrap();
        crate::migrator().run(&pool).await.unwrap();
        let pool: DbPool = pool.into();
        let repo = WorkflowsRepo::new(pool.clone());
        let graph = Default::default();
        let (ws, u) = (Id::from("ws"), Id::from("u"));
        let a = repo.create(&ws, "A", "", "", &graph, &u).await.unwrap();
        let b = repo.create(&ws, "B", "", "", &graph, &u).await.unwrap();
        let mut ids = vec![];
        for (i, status) in ["success", "running", "pending"].iter().enumerate() {
            let run = repo
                .create_run(&a.id, &ws, &serde_json::json!({}), None)
                .await
                .unwrap();
            sqlx::query("UPDATE workflow_runs SET status = ?, started_at = ? WHERE id = ?")
                .bind(status)
                .bind(format!("2026-11-0{}T00:00:00Z", i + 1))
                .bind(&run.id)
                .execute(&pool)
                .await
                .unwrap();
            ids.push(run.id);
        }
        let done = repo
            .create_run(&b.id, &ws, &serde_json::json!({}), None)
            .await
            .unwrap();
        sqlx::query("UPDATE workflow_runs SET status = 'error', started_at = '2026-11-01T00:00:00Z', finished_at = '2026-11-01T00:01:30Z', rev = rev + 1, overview_json = json_object('state', 'failed', 'rev', rev + 1) WHERE id = ?")
            .bind(&done.id)
            .execute(&pool)
            .await
            .unwrap();
        let mut got = last_runs(&pool, &ws).await.unwrap();
        got.sort_by(|x, y| x.0.cmp(&y.0));
        let by = |id: &Id| got.iter().find(|g| &g.0 == id).unwrap().clone();
        let (_, last, running) = by(&a.id);
        assert_eq!(
            (last.id, last.status.as_str(), running),
            (ids[2].clone(), "pending", 2)
        );
        let (_, last, running) = by(&b.id);
        assert_eq!(running, 0);
        assert_eq!(
            (last.overview_state.as_deref(), last.duration_ms),
            (Some("failed"), Some(90_000))
        );
        // A stale overview (another rev: a status write, an older build's
        // write-back) and the attention of a run no longer running are not read.
        let c = repo.create(&ws, "C", "", "", &graph, &u).await.unwrap();
        let stale = repo
            .create_run(&c.id, &ws, &serde_json::json!({}), None)
            .await
            .unwrap();
        sqlx::query("UPDATE workflow_runs SET status = 'error', attention = 1, overview_json = json_object('state', 'needs_you', 'rev', rev - 1) WHERE id = ?")
            .bind(&stale.id)
            .execute(&pool)
            .await
            .unwrap();
        let got = last_runs(&pool, &ws).await.unwrap();
        let (_, last, _) = got.iter().find(|g| g.0 == c.id).unwrap();
        assert_eq!(
            (last.overview_state.as_deref(), last.attention),
            (None, false)
        );
        assert!(last_runs(&pool, &"other".into()).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn perf_guard_state_hot_queries_zero_full_scan() {
        let opts = sqlx::sqlite::SqliteConnectOptions::new()
            .in_memory(true)
            .foreign_keys(false);
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .unwrap();
        crate::migrator().run(&pool).await.unwrap();

        let queries = [
            (
                "workflow_last_runs",
                "SELECT r.workflow_id, r.id, r.status, \
                        (SELECT COUNT(*) FROM workflow_runs r2 \
                         WHERE r2.workflow_id = w.id AND r2.status IN ('pending', 'running')) \
                 FROM workflows w \
                 JOIN workflow_runs r ON r.id = ( \
                     SELECT r1.id FROM workflow_runs r1 \
                     WHERE r1.workflow_id = w.id \
                     ORDER BY r1.started_at DESC, r1.id DESC LIMIT 1 \
                 ) WHERE w.workspace_id = 'ws1' AND r.workspace_id = w.workspace_id",
            ),
            (
                "workflow_run_search_unfiltered",
                "SELECT r.id FROM workflow_runs r JOIN workflows w ON w.id = r.workflow_id \
                 WHERE r.workspace_id = 'ws1' ORDER BY r.started_at DESC, r.id DESC LIMIT 31",
            ),
            (
                "workflow_run_search_attention",
                "SELECT r.id FROM workflow_runs r JOIN workflows w ON w.id = r.workflow_id \
                 WHERE r.workspace_id = 'ws1' AND (r.status = 'running' OR r.hold_json IS NOT NULL) \
                 ORDER BY r.started_at DESC, r.id DESC LIMIT 31",
            ),
            (
                "mcp_find_usable_in",
                "SELECT id FROM mcp_approvals \
                 WHERE status = 'approved' AND consumed_at IS NULL \
                   AND tool = 't' AND args_hash = 'h' AND requested_by IS 'u' \
                 ORDER BY decided_at DESC LIMIT 1",
            ),
            (
                "mcp_find_pending_in",
                "SELECT id FROM mcp_approvals \
                 WHERE status = 'pending' AND tool = 't' AND args_hash = 'h' AND requested_by = 'u' \
                 ORDER BY created_at DESC LIMIT 1",
            ),
            (
                "sessions_list_workspace",
                "SELECT id FROM sessions WHERE workspace_id = 'ws1' AND archived = 0 ORDER BY created_at DESC",
            ),
            (
                "db_history_list_conn_user",
                "SELECT id FROM db_query_history WHERE connection_id = 'c1' AND user_id = 'u1' \
                 ORDER BY created_at DESC LIMIT 50",
            ),
        ];

        for (name, sql) in queries {
            let plan: Vec<(i64, i64, i64, String)> =
                sqlx::query_as(sqlx::AssertSqlSafe(format!("EXPLAIN QUERY PLAN {sql}")))
                    .fetch_all(&pool)
                    .await
                    .unwrap();
            let joined: Vec<&str> = plan.iter().map(|(.., d)| d.as_str()).collect();
            assert!(
                !joined.iter().any(|d| d.contains("SCAN ")),
                "state query [{name}] regressed to full SCAN: {joined:?}"
            );
            assert!(
                !joined.iter().any(|d| d.contains("USE TEMP B-TREE")),
                "state query [{name}] regressed to TEMP B-TREE: {joined:?}"
            );
        }
    }

    #[tokio::test]
    async fn perf_guard_iter1_index_plans_zero_temp_btree_and_use_partial_indexes() {
        let opts = sqlx::sqlite::SqliteConnectOptions::new()
            .in_memory(true)
            .foreign_keys(false);
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .unwrap();
        crate::migrator().run(&pool).await.unwrap();

        let checks: [(&str, &str, &str); 6] = [
            (
                "audit_log_target_ts",
                "SELECT action FROM audit_log WHERE target = 't1' ORDER BY ts, rowid",
                "idx_audit_log_target_ts",
            ),
            (
                "sessions_working_exists",
                "SELECT EXISTS(SELECT 1 FROM sessions WHERE status = 'working')",
                "idx_sessions_working",
            ),
            (
                "agent_runtime_sessions_open",
                "SELECT id FROM agent_runtime_sessions WHERE closed = 0",
                "idx_agent_runtime_sessions_open",
            ),
            (
                "agent_runtime_entities_raw",
                "SELECT kind, entity_id, payload_json FROM agent_runtime_entities \
                 WHERE session_id = 's1' ORDER BY sequence ASC",
                "idx_agent_runtime_entities_session_seq",
            ),
            (
                "api_history_ws_offset",
                "SELECT id FROM api_history WHERE workspace_id = 'w1' \
                 ORDER BY executed_at DESC, id DESC LIMIT 1 OFFSET 10",
                "idx_api_history_ws_exec_id",
            ),
            (
                "database_changes_recent",
                "SELECT id FROM database_changes ORDER BY created_at DESC, id DESC LIMIT 50",
                "idx_database_changes_created_id",
            ),
        ];

        for (name, sql, expected_index) in checks {
            let plan: Vec<(i64, i64, i64, String)> =
                sqlx::query_as(sqlx::AssertSqlSafe(format!("EXPLAIN QUERY PLAN {sql}")))
                    .fetch_all(&pool)
                    .await
                    .unwrap();
            let joined: Vec<&str> = plan.iter().map(|(.., d)| d.as_str()).collect();
            assert!(
                joined.iter().any(|d| d.contains(expected_index)),
                "iter1 query [{name}] did not use expected index {expected_index}: {joined:?}"
            );
            assert!(
                !joined.iter().any(|d| d.contains("USE TEMP B-TREE")),
                "iter1 query [{name}] regressed to TEMP B-TREE: {joined:?}"
            );
        }
    }
}
