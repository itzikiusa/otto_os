#[tokio::test]
async fn thread_flow_schema_is_additive_and_cascades_run_children() {
    let pool = sqlx::SqlitePool::connect("sqlite::memory:").await.unwrap();
    let ddl = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../otto-state/migrations/0257_thread_flows.sql"
    ))
    .expect("Thread Flows must have an append-only migration");
    for _ in 0..2 {
        sqlx::raw_sql(sqlx::AssertSqlSafe(ddl.as_str()))
            .execute(&pool)
            .await
            .unwrap();
    }
    let tables: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name LIKE 'thread_flow_%'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(tables, 8);
    let cascade: String =
        sqlx::query_scalar("SELECT on_delete FROM pragma_foreign_key_list('thread_flow_steps')")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(cascade, "CASCADE");
}
