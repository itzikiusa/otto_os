//! Opt-in report details. Read the same sources as usage_accounted, preserving
//! the durable runtime turn key for a strict join to structured measurements.
//! Never disaggregate session totals by their most recently used model.
use super::{since, ws_filter, UsageEngine, UsageScope};
use crate::types::UsageReport;
use otto_core::Result;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[path = "report_turns.rs"]
mod turns;

const ROW_LIMIT: usize = 20_000;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Breakdown {
    pub rows: Vec<Activity>,
    pub truncated: bool,
    pub today: String,
    pub resources: Option<Vec<HostDay>>,
    pub runtime_available: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostDay {
    day: String,
    samples: u64,
    cpu_pct: f64,
    peak_rss_mb: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Activity {
    pub day: String,
    pub provider: String,
    pub model: String,
    pub account_id: String,
    pub session_id: String,
    pub task: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<i64>,
    pub price_basis: String,
    pub priced_as_of: String,
    pub billing_mode: String,
    pub events: u64,
    pub tokens: u64,
    pub usd: f64,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub surface: String,
    #[serde(skip_serializing, default)]
    pub turn_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub turns: Vec<turns::Turn>,
}

fn activity_sql(days: u32, otto_only: bool, scope: UsageScope<'_>) -> String {
    let predicate = format!(
        "event_date >= today() - {} {} {}",
        since(days),
        ws_filter(otto_only),
        scope.filter()
    );
    let columns = "event_date, session_id, provider, model, account_id, price_basis,
        priced_as_of, billing_mode, input_tokens, output_tokens, cache_read_tokens,
        cache_write_tokens, cost_usd, swarm_task_id, workflow_id, review_id,
        story_id, pr_number, repo_id, origin";
    // Turn ids are retained solely for structured turns. External and legacy
    // rows are collapsed at the day/session/model/price/task grain.
    format!(
        "SELECT toString(event_date) AS day, session_id, provider, model, account_id,
            price_basis, priced_as_of, billing_mode, turn_id, origin AS category,
            multiIf(swarm_task_id != '', concat('Task ', swarm_task_id),
                    review_id != '', concat('Review ', review_id),
                    story_id != '', concat('Story ', story_id),
                    workflow_id != '', concat('Workflow ', workflow_id),
                    pr_number != '' AND repo_id != '', concat(repo_id, ' #', pr_number), '') AS task,
            count() AS events, sum(input_tokens + output_tokens + cache_read_tokens + cache_write_tokens) AS tokens,
            sum(cost_usd) AS usd
         FROM (
            SELECT {columns}, '' AS turn_id FROM usage_events WHERE {predicate}
            UNION ALL
            SELECT {columns}, if(startsWith(event_id, concat('runtime-turn:', session_id, ':')),
                substring(event_id, length(session_id) + 15), '') AS turn_id
            FROM usage_events_durable FINAL WHERE {predicate}
         )
         GROUP BY event_date, session_id, provider, model, account_id, price_basis,
            priced_as_of, billing_mode, turn_id, category, task
         ORDER BY event_date DESC, session_id, provider, model, account_id, task, turn_id
         LIMIT {}",
        ROW_LIMIT + 1
    )
}

// Even a user who owns every session may not see host-wide resource data.
fn resource_sql(days: u32, scope: UsageScope<'_>) -> Option<String> {
    matches!(scope, UsageScope::All).then(|| {
        format!(
            "SELECT toString(metric_date) AS day, count() AS samples,
                    avg(process_cpu_pct) AS cpu_pct, max(process_rss_mb) AS peak_rss_mb
             FROM system_metrics WHERE metric_date >= today() - {}
             GROUP BY metric_date ORDER BY metric_date",
            since(days)
        )
    })
}

// Scheduled retries create fresh sessions. A run's final counter also
// includes failures before a session opened. Only number the attempts when
// every session is in scope, strictly ordered, and the last id matches.
const ATTEMPTS: &str = r#"
WITH links AS (
 SELECT s.id AS sid,r.id AS run_id,r.task_id,r.attempts,r.session_id AS final_id,
        julianday(s.created_at) AS started
 FROM sessions s JOIN scheduled_task_runs r ON json_extract(s.meta_json,'$.run_id')=r.id
 AND json_extract(s.meta_json,'$.task_id')=r.task_id AND r.workspace_id=s.workspace_id
 WHERE s.id IN (SELECT value FROM json_each(?)) AND s.source='scheduled_task'
 AND json_valid(s.meta_json) AND r.finished_at IS NOT NULL
), numbered AS (
 SELECT *,row_number() OVER (PARTITION BY run_id ORDER BY started) AS position,
 last_value(sid) OVER (PARTITION BY run_id ORDER BY started
 ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING) AS last_id FROM links
), complete AS (
 SELECT run_id FROM numbered GROUP BY run_id
 HAVING count(*)=max(attempts) AND count(DISTINCT started)=count(*) AND max(last_id)=max(final_id)
)
SELECT sid,task_id,run_id,CASE WHEN run_id IN complete THEN position END FROM numbered
"#;

async fn add_attempts(pool: &otto_state::DbPool, rows: &mut [Activity]) -> sqlx::Result<()> {
    let ids: std::collections::HashSet<_> = rows
        .iter()
        .filter(|r| r.category == "scheduled_task")
        .map(|r| r.session_id.as_str())
        .collect();
    if ids.is_empty() {
        return Ok(());
    }
    let links = sqlx::query_as::<_, (String, String, String, Option<i64>)>(ATTEMPTS)
        .bind(serde_json::json!(ids).to_string())
        .fetch_all(pool)
        .await?;
    let runs: HashMap<_, _> = links
        .into_iter()
        .map(|(sid, task, run, attempt)| (sid, (task, run, attempt)))
        .collect();
    for row in rows {
        if let Some((task, run, attempt)) = runs.get(&row.session_id) {
            if row.task.is_empty() {
                row.task = format!("Scheduled task {task}");
            }
            row.run_id = Some(run.clone());
            row.attempt = *attempt;
        }
    }
    Ok(())
}

impl UsageEngine {
    /// Enrich a settled report only on explicit request. Details can expire
    /// earlier than rollups, so callers reconcile counts before claiming parity.
    pub async fn add_report_breakdown(
        &self,
        report: &mut UsageReport,
        scope: UsageScope<'_>,
        labels: &[otto_state::UsageLabelRow],
        pool: &otto_state::DbPool,
        caller: &str,
    ) -> Result<()> {
        let Some(ch) = self.dashboard_read().await? else {
            return Ok(());
        };
        let sql = activity_sql(report.days, report.otto_only, scope);
        let mut rows = ch
            .query_scoped::<Activity>(&sql, scope.external_ids())
            .await?;
        let truncated = rows.len() > ROW_LIMIT;
        rows.truncate(ROW_LIMIT);
        let sessions: HashMap<_, _> = labels.iter().map(|s| (s.id.as_str(), s)).collect();
        for row in &mut rows {
            if let Some(session) = sessions.get(row.session_id.as_str()) {
                row.surface = match session.kind.as_str() {
                    "thread" => "Threads",
                    "agent" => "Terminal",
                    _ => "Other",
                }
                .into();
                if let Some(source) = &session.source {
                    row.category.clone_from(source);
                }
            } else if !row.turn_id.is_empty() {
                row.surface = "Threads".into();
            }
        }
        if add_attempts(pool, &mut rows).await.is_err() {
            tracing::warn!("usage: scheduled retry links unavailable");
        }
        let resources = match resource_sql(report.days, scope) {
            Some(query) => ch.query_typed::<HostDay>(&query).await.ok(),
            None => None,
        };
        let runtime_available = turns::enrich(pool, caller, &mut rows).await.is_ok();
        report.breakdown = Some(Breakdown {
            rows,
            truncated,
            resources,
            runtime_available,
            today: chrono::Local::now().date_naive().to_string(),
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resource_metrics_are_root_only_even_with_all_sessions() {
        for ids in [vec![], vec![String::from("all-owned")]] {
            assert!(resource_sql(1, UsageScope::Sessions(&ids)).is_none());
        }
        let sql = resource_sql(7, UsageScope::All).unwrap();
        assert!(sql.contains("FROM system_metrics WHERE metric_date >= today() - 6"));
        assert!(sql.contains("GROUP BY metric_date"));
    }

    #[tokio::test]
    async fn retries_require_the_complete_ordered_run() {
        let pool: otto_state::DbPool = sqlx::SqlitePool::connect("sqlite::memory:")
            .await
            .unwrap()
            .into();
        sqlx::raw_sql(r#"
            CREATE TABLE sessions(id TEXT, workspace_id TEXT, source TEXT, created_at TEXT, meta_json TEXT);
            CREATE TABLE scheduled_task_runs(id TEXT, task_id TEXT, workspace_id TEXT,
                session_id TEXT, attempts INTEGER, finished_at TEXT);
            INSERT INTO scheduled_task_runs VALUES ('run','task','ws','b',2,'done');
            INSERT INTO sessions VALUES
                ('a','ws','scheduled_task','2026-12-20T11:00:00Z','{"task_id":"task","run_id":"run"}'),
                ('b','ws','scheduled_task','2026-12-20T11:02:00Z','{"task_id":"task","run_id":"run"}');
        "#).execute(&pool).await.unwrap();
        let mut rows = ["a", "b"].map(|id| Activity {
            session_id: id.to_owned(),
            category: "scheduled_task".into(),
            ..Default::default()
        });
        add_attempts(&pool, &mut rows[1..]).await.unwrap();
        assert_eq!(rows[1].attempt, None);
        add_attempts(&pool, &mut rows).await.unwrap();
        assert_eq!(rows[0].attempt, Some(1));
        assert_eq!(rows[1].attempt, Some(2));
        assert_eq!(rows[1].task, "Scheduled task task");
    }

    #[test]
    fn both_branches_apply_the_owner_and_workspace_filters() {
        let sql = activity_sql(7, true, UsageScope::Sessions(&[]));
        assert_eq!(sql.matches("AND 0").count(), 2);
        assert_eq!(sql.matches(&ws_filter(true)).count(), 2);
        assert!(sql.contains("usage_events_durable FINAL"));
        let ids = vec!["s".to_string(); 1025];
        let sql = activity_sql(7, false, UsageScope::Sessions(&ids));
        assert_eq!(sql.matches("FROM owned_sessions").count(), 2);
    }
}
