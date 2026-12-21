use super::*;
use crate::convert::fmt;
use chrono::{Duration, Utc};

/// A migrated in-memory database on ONE connection. Fixtures go in with
/// foreign keys off (no workspace / repo rows needed); the cleaners then run
/// with them ON, as in the daemon, so a cascade that reached a row we keep
/// would show up as a missing row.
async fn pool() -> DbPool {
    let opts = sqlx::sqlite::SqliteConnectOptions::new()
        .in_memory(true)
        .foreign_keys(false);
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(opts)
        .await
        .unwrap();
    crate::migrator().run(&pool).await.unwrap();
    pool.into()
}

async fn fk_on(pool: &DbPool) {
    sqlx::query("PRAGMA foreign_keys = ON")
        .execute(pool)
        .await
        .unwrap();
}

fn ago(days: i64) -> String {
    fmt(Utc::now() - Duration::days(days))
}

async fn exec(pool: &DbPool, sql: &str) {
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .execute(pool)
        .await
        .unwrap();
}

async fn ids(pool: &DbPool, sql: &str) -> Vec<String> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .fetch_all(pool)
        .await
        .unwrap()
}

/// A review with one row in each of its tables.
async fn review(pool: &DbPool, id: &str, status: &str, created: &str) {
    exec(
        pool,
        &format!(
            "INSERT INTO pr_reviews (id, repo_id, pr_number, status, created_at) \
             VALUES ('{id}', 'repo', 1, '{status}', '{created}');
             INSERT INTO review_agent_prompts (review_id, agent_index, prompt, created_at) \
             VALUES ('{id}', 0, 'prompt text', '{created}');
             INSERT INTO review_diffs (review_id, diff, created_at) VALUES ('{id}', 'diff', '{created}');
             INSERT INTO review_run_context (review_id, cwd, created_at) VALUES ('{id}', '/tmp/x', '{created}');
             INSERT INTO pr_review_comments (id, review_id, body, created_at) \
             VALUES ('c-{id}', '{id}', 'body', '{created}');
             INSERT INTO review_proof_packs \
             (id, review_id, workspace_id, format, content, summary_json, created_by, created_at) \
             VALUES ('p-{id}', '{id}', 'ws', 'md', 'pack', '{{}}', 'u', '{created}');"
        ),
    )
    .await;
}

async fn finding(pool: &DbPool, id: &str, column: &str, review: &str) {
    exec(
        pool,
        &format!(
            "INSERT INTO review_findings \
             (id, workspace_id, repo_id, pr_number, fingerprint, {column}, created_at, updated_at) \
             VALUES ('{id}', 'ws', 'repo', 1, 'fp-{id}', '{review}', '{now}', '{now}')",
            now = ago(0)
        ),
    )
    .await;
}

#[tokio::test]
async fn review_cleaner_removes_only_old_finished_reviews_and_spares_what_findings_use() {
    let pool = pool().await;
    review(&pool, "old-done", "done", &ago(60)).await;
    review(
        &pool,
        "old-cancelled-legacy-ts",
        "cancelled",
        "2020-01-02 03:04:05",
    )
    .await;
    review(&pool, "old-error-first-seen", "error", &ago(60)).await;
    review(&pool, "old-done-last-seen", "done", &ago(60)).await;
    review(&pool, "old-done-current", "done", &ago(60)).await;
    review(&pool, "old-running", "running", &ago(60)).await;
    review(&pool, "new-done", "done", &ago(1)).await;
    finding(&pool, "f1", "first_seen_review_id", "old-error-first-seen").await;
    finding(&pool, "f2", "last_seen_review_id", "old-done-last-seen").await;
    finding(&pool, "f3", "review_id", "old-done-current").await;
    finding(&pool, "f4", "review_id", "new-done").await;
    fk_on(&pool).await;

    let cutoff = ago(30);
    let preview = run_steps(&pool, &review_steps(), &cutoff, false)
        .await
        .unwrap();
    let count = |t: &str| preview.iter().find(|g| g.table == t).map_or(0, |g| g.rows);
    // All linked evidence, including retry inputs, is protected.
    let held = survivors(&pool, &cutoff, None).await.unwrap();
    assert_eq!(held.exceptions_total, 4);
    assert!(held
        .exceptions
        .iter()
        .any(|h| h.id == "old-running" && h.reason == "running"));
    assert_eq!(count("review_agent_prompts"), 2);
    assert_eq!(count("review_diffs"), 2);
    assert_eq!(count("review_run_context"), 2);
    assert_eq!(count("pr_reviews"), 2);
    assert_eq!(count("pr_review_comments"), 2);
    assert_eq!(count("review_proof_packs"), 2);
    assert!(preview.iter().all(|g| g.bytes > 0), "{preview:?}");
    assert_eq!(
        ids(&pool, "SELECT review_id FROM review_diffs").await.len(),
        7,
        "a preview deletes nothing"
    );

    let applied = run_steps(&pool, &review_steps(), &cutoff, true)
        .await
        .unwrap();
    let rows = |v: &[RowsGone]| {
        v.iter()
            .map(|g| (g.table.clone(), g.rows))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        rows(&applied),
        rows(&preview),
        "the preview is what the delete does"
    );

    assert_eq!(
        ids(&pool, "SELECT id FROM pr_reviews ORDER BY id").await,
        [
            "new-done",
            "old-done-current",
            "old-done-last-seen",
            "old-error-first-seen",
            "old-running"
        ]
    );
    assert_eq!(
        ids(
            &pool,
            "SELECT review_id FROM review_diffs ORDER BY review_id"
        )
        .await,
        [
            "new-done",
            "old-done-current",
            "old-done-last-seen",
            "old-error-first-seen",
            "old-running"
        ]
    );
    assert_eq!(
        ids(
            &pool,
            "SELECT review_id FROM pr_review_comments ORDER BY review_id"
        )
        .await,
        [
            "new-done",
            "old-done-current",
            "old-done-last-seen",
            "old-error-first-seen",
            "old-running"
        ]
    );
    assert_eq!(
        ids(&pool, "SELECT id FROM review_findings ORDER BY id").await,
        ["f1", "f2", "f3", "f4"],
        "no finding is deleted, directly or by cascade"
    );
    assert!(run_steps(&pool, &review_steps(), &cutoff, true)
        .await
        .unwrap()
        .is_empty());
}

async fn flow_run(pool: &DbPool, id: &str, status: &str, updated: &str, finished: Option<&str>) {
    let finished = finished.map_or("NULL".to_string(), |f| format!("'{f}'"));
    exec(
        pool,
        &format!(
            "INSERT INTO thread_flow_runs (id, workspace_id, preset_id, preset_name, title, prompt, \
             cwd, status, config_json, created_by, created_at, updated_at, finished_at) \
             VALUES ('{id}', 'ws', 'p', 'P', 't', 'p', '/r', '{status}', '{{}}', 'u', \
             '{updated}', '{updated}', {finished});
             INSERT INTO thread_flow_steps (id, run_id, step_key, title, step_order, status) \
             VALUES ('s-{id}', '{id}', 'k', 't', 0, 'completed');
             INSERT INTO thread_flow_tasks (id, run_id, seq, title, status, created_at, updated_at) \
             VALUES ('t-{id}', '{id}', 0, 't', 'done', '{updated}', '{updated}');
             INSERT INTO thread_flow_questions (id, run_id, question, status, created_at) \
             VALUES ('q-{id}', '{id}', 'q', 'open', '{updated}');
             INSERT INTO thread_flow_findings (id, run_id, lens, severity, title, claim, fingerprint, \
             status, created_at, updated_at) \
             VALUES ('f-{id}', '{id}', 'l', 'note', 't', 'c', 'fp', 'verified', '{updated}', '{updated}');
             INSERT INTO thread_flow_agents (id, run_id, role, label, provider, status, \
             last_heartbeat_at, started_at) \
             VALUES ('a-{id}', '{id}', 'planner', 'l', 'claude', 'done', '{updated}', '{updated}');
             INSERT INTO thread_flow_events (run_id, kind, payload_json, created_at) \
             VALUES ('{id}', 'k', '{{}}', '{updated}');
             INSERT INTO thread_flow_checks (id, run_id, seq, title, kind, priority, status, \
             created_at, updated_at) \
             VALUES ('k-{id}', '{id}', 0, 't', 'k', 'p', 'passed', '{updated}', '{updated}');"
        ),
    )
    .await;
}

#[tokio::test]
async fn flow_cleaner_takes_finished_runs_past_the_window_with_every_child_row() {
    let pool = pool().await;
    let old = ago(60);
    flow_run(&pool, "old-completed", "completed", &old, Some(&old)).await;
    flow_run(&pool, "old-failed-no-finish", "failed", &old, None).await;
    flow_run(&pool, "old-running", "running", &old, None).await;
    flow_run(&pool, "old-paused", "paused", &old, None).await;
    flow_run(&pool, "new-cancelled", "cancelled", &ago(1), Some(&ago(1))).await;
    // Started long ago but only finished yesterday: still inside the window.
    flow_run(&pool, "finished-recently", "completed", &old, Some(&ago(1))).await;
    fk_on(&pool).await;

    let runs = finished_flow_runs(&pool, &ago(30)).await.unwrap();
    assert_eq!(runs, ["old-completed", "old-failed-no-finish"]);
    let bind = serde_json::to_string(&runs).unwrap();
    let held = survivors(&pool, &ago(30), Some(&bind)).await.unwrap();
    assert_eq!(held.oldest.as_deref(), Some(old.as_str()));
    assert_eq!(held.exceptions_total, 2);
    assert!(held
        .exceptions
        .iter()
        .any(|h| h.id == "old-paused" && h.reason == "paused"));
    let preview = run_steps(&pool, &flow_steps(), &bind, false).await.unwrap();
    assert_eq!(
        preview.len(),
        8,
        "seven child tables and the runs: {preview:?}"
    );
    assert!(preview.iter().all(|g| g.rows == 2), "{preview:?}");
    let applied = run_steps(&pool, &flow_steps(), &bind, true).await.unwrap();
    assert_eq!(applied, preview);

    let kept = [
        "finished-recently",
        "new-cancelled",
        "old-paused",
        "old-running",
    ];
    assert_eq!(
        ids(&pool, "SELECT id FROM thread_flow_runs ORDER BY id").await,
        kept
    );
    for table in [
        "thread_flow_steps",
        "thread_flow_tasks",
        "thread_flow_questions",
        "thread_flow_findings",
        "thread_flow_agents",
        "thread_flow_events",
        "thread_flow_checks",
    ] {
        assert_eq!(
            ids(
                &pool,
                &format!("SELECT run_id FROM {table} ORDER BY run_id")
            )
            .await,
            kept,
            "{table}"
        );
    }
    // An empty id list removes nothing.
    assert!(run_steps(&pool, &flow_steps(), "[]", true)
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn table_bytes_counts_every_table_with_its_indexes() {
    let pool = pool().await;
    review(&pool, "r", "done", &ago(1)).await;
    let bytes = table_bytes(&pool).await.unwrap();
    let of = |t: &str| bytes.iter().find(|b| b.table == t).map(|b| b.bytes);
    assert!(of("pr_reviews").is_some_and(|b| b > 0));
    // The index lands on its table, not as an entry of its own.
    assert!(of("idx_pr_reviews_repo_pr").is_none());
    assert!(
        bytes.windows(2).all(|w| w[0].bytes >= w[1].bytes),
        "largest first"
    );
}

#[tokio::test]
async fn hourly_and_manual_retention_keep_observations_and_paused_children() {
    let db = pool().await;
    let old = ago(120);
    review(&db, "observed", "done", &old).await;
    review(&db, "current", "done", &old).await;
    review(&db, "unlinked", "done", &old).await;
    finding(&db, "open", "review_id", "current").await;
    exec(&db,"INSERT INTO review_occurrences (review_id,finding_id,observation) VALUES ('observed','open','linked')").await;
    flow_run(&db, "pending", "paused", &old, None).await;
    let hourly = RetentionRepo::new(db.clone())
        .prune(&crate::retention::RetentionPolicy::default())
        .await
        .unwrap();
    assert_eq!((hourly.review_agent_prompts, hourly.review_diffs), (1, 1));
    let held = survivors(&db, &ago(30), None).await.unwrap();
    assert_eq!(held.oldest.as_deref(), Some(old.as_str()));
    assert_eq!(held.exceptions_total, 2);
    let held = survivors(&db, &ago(30), Some("[]")).await.unwrap();
    assert_eq!(held.exceptions[0].id, "pending");
    assert_eq!(held.exceptions[0].reason, "paused");
    run_steps(&db, &review_steps(), &ago(30), true)
        .await
        .unwrap();
    assert_eq!(
        ids(&db, "SELECT review_id FROM review_diffs ORDER BY review_id").await,
        ["current", "observed"]
    );
    assert_eq!(
        ids(&db, "SELECT review_id FROM review_occurrences").await,
        ["observed"]
    );
    assert_eq!(
        ids(&db, "SELECT run_id FROM thread_flow_events").await,
        ["pending"]
    );
}
