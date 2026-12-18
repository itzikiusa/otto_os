//! Query-plan guards for migration 0186: the timer-driven / page-load queries
//! it indexes must use those indexes instead of scanning their tables.

use sqlx::{Row, SqlitePool};

async fn pool() -> SqlitePool {
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    otto_state::migrator().run(&pool).await.unwrap();
    pool
}

/// `EXPLAIN QUERY PLAN` details for `sql` (literal values, no binds).
async fn plan(pool: &SqlitePool, sql: &str) -> Vec<String> {
    sqlx::query(sqlx::AssertSqlSafe(format!("EXPLAIN QUERY PLAN {sql}")))
        .fetch_all(pool)
        .await
        .unwrap()
        .iter()
        .map(|row| row.get::<String, _>("detail"))
        .collect()
}

fn uses(details: &[String], index: &str) {
    assert!(
        details.iter().any(|d| d.contains(index)),
        "expected {index}: {details:?}"
    );
    // `SCAN t USING INDEX idx` over a PARTIAL index walks only its rows.
    assert!(
        !details
            .iter()
            .any(|d| d.starts_with("SCAN ") && !d.contains(" USING ")),
        "full table scan: {details:?}"
    );
}

#[tokio::test]
async fn timer_and_list_queries_use_their_indexes() {
    let pool = pool().await;
    // workflows.rs list_active_run_ids_global — the 60 s orphan sweep.
    let d = plan(
        &pool,
        "SELECT id FROM workflow_runs WHERE status IN ('pending','running') \
         ORDER BY started_at DESC LIMIT 200",
    )
    .await;
    uses(&d, "idx_workflow_runs_active");
    assert!(!d.iter().any(|s| s.contains("TEMP B-TREE")), "{d:?}");

    // assistant.rs expired_incognito — the 30 s assistant tick.
    let d = plan(
        &pool,
        "SELECT * FROM assistant_threads WHERE incognito = 1 \
         AND COALESCE(last_turn_at, created_at) < '2026-01-01'",
    )
    .await;
    uses(&d, "idx_assistant_threads_incognito");

    // canvas.rs list_for_user — the Canvas page.
    let d = plan(
        &pool,
        "SELECT id, title FROM canvas_scenes WHERE created_by = 'u' ORDER BY updated_at DESC",
    )
    .await;
    uses(&d, "idx_canvas_scenes_owner_updated");
    assert!(!d.iter().any(|s| s.contains("TEMP B-TREE")), "{d:?}");

    // swarm.rs pending_task_results — a task's latest run.
    let d = plan(
        &pool,
        "SELECT latest.id FROM swarm_runs latest WHERE latest.task_id = 't' \
         ORDER BY latest.enqueued_at DESC, latest.rowid DESC LIMIT 1",
    )
    .await;
    uses(&d, "idx_swarm_runs_task_enqueued");
    assert!(!d.iter().any(|s| s.contains("TEMP B-TREE")), "{d:?}");
}

#[tokio::test]
async fn perf_indexes_0300_are_used_and_duplicates_are_dropped() {
    let pool = pool().await;

    // Vault okf_type filter uses idx_vault_notes_type.
    let d = plan(
        &pool,
        "SELECT n.path, n.title FROM vault_notes n \
         WHERE n.vault_id = 1 AND n.okf_type = 'runbook' COLLATE NOCASE \
         ORDER BY n.path LIMIT 50",
    )
    .await;
    uses(&d, "idx_vault_notes_type");

    // Vault status filter uses idx_vault_notes_fm_status.
    let d = plan(
        &pool,
        "SELECT n.path, n.title FROM vault_notes n \
         WHERE n.vault_id = 1 \
           AND json_extract(n.frontmatter_json, '$.status') IS NOT NULL \
           AND json_extract(n.frontmatter_json, '$.status') != '' \
           AND lower(json_extract(n.frontmatter_json, '$.status')) = lower('draft') \
         ORDER BY n.path LIMIT 50",
    )
    .await;
    uses(&d, "idx_vault_notes_fm_status");

    // Vault stale=true filter uses partial index idx_vault_notes_stale_flag.
    let d = plan(
        &pool,
        "SELECT n.path, n.title FROM vault_notes n \
         WHERE n.vault_id = 1 \
           AND (lower(COALESCE(json_extract(n.frontmatter_json, '$.status'), '')) = 'stale' \
                OR lower(CAST(COALESCE(json_extract(n.frontmatter_json, '$.stale'), '') AS TEXT)) IN ('1', 'true') \
                OR (json_extract(n.frontmatter_json, '$.review_at') IS NOT NULL \
                    AND trim(CAST(json_extract(n.frontmatter_json, '$.review_at') AS TEXT)) != '')) \
         ORDER BY n.path LIMIT 50",
    )
    .await;
    uses(&d, "idx_vault_notes_stale_flag");

    // Vault links_to: uses idx_vault_links_dst_base_lc and idx_vault_links_raw_base_lc.
    let d = plan(
        &pool,
        "SELECT n.path FROM vault_notes n WHERE n.vault_id = 1 AND n.path IN (\
            SELECT l.src_path FROM vault_links l INDEXED BY idx_vault_links_dst_base_lc \
            WHERE l.vault_id = 1 AND l.dst_path IS NOT NULL \
              AND substr(lower(l.dst_path), length(rtrim(lower(l.dst_path), replace(lower(l.dst_path), '/', ''))) + 1) IN ('target', 'target.md') \
            UNION ALL \
            SELECT l.src_path FROM vault_links l INDEXED BY idx_vault_links_raw_base_lc \
            WHERE l.vault_id = 1 \
              AND substr(lower(trim(l.raw_target)), length(rtrim(lower(trim(l.raw_target)), replace(lower(trim(l.raw_target)), '/', ''))) + 1) = 'target' \
              AND lower(l.raw_target) = 'target'\
         ) ORDER BY n.path LIMIT 50",
    )
    .await;
    uses(&d, "idx_vault_links_dst_base_lc");
    uses(&d, "idx_vault_links_raw_base_lc");

    // Vault links_mentioning uses idx_vault_links_raw_base_lc.
    let d = plan(
        &pool,
        "SELECT rowid, src_path, raw_target, dst_path \
         FROM vault_links INDEXED BY idx_vault_links_raw_base_lc \
         WHERE vault_id = 1 \
           AND substr(lower(trim(raw_target)), length(rtrim(lower(trim(raw_target)), replace(lower(trim(raw_target)), '/', ''))) + 1) \
               IN ('target', 'target.md', '', '.', '..') \
           AND instr(lower(raw_target), 'target') > 0",
    )
    .await;
    uses(&d, "idx_vault_links_raw_base_lc");

    // Active workflow_runs per workflow_id uses partial index idx_workflow_runs_wf_active
    // once the table has completed runs (checked with ANALYZE stats).
    sqlx::query("INSERT INTO users(id,username,password_hash,is_root,created_at) VALUES('u','u','unused',1,'2026-01-01T00:00:00Z')")
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO workspaces(id,name,root_path,created_at) VALUES('w','W','/tmp','2026-01-01T00:00:00Z')")
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO workflows(id,workspace_id,name,description,graph_json,created_by,created_at,updated_at) VALUES('wf','w','WF','','{}','u','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z')")
        .execute(&pool).await.unwrap();
    for i in 0..50 {
        sqlx::query("INSERT INTO workflow_runs(id,workflow_id,workspace_id,status,started_at) VALUES(?,'wf','w','success','2026-01-01T00:00:00Z')")
            .bind(format!("r{i}"))
            .execute(&pool)
            .await
            .unwrap();
    }
    sqlx::query("ANALYZE").execute(&pool).await.unwrap();
    let d = plan(
        &pool,
        "SELECT 1 FROM workflow_runs WHERE workflow_id = 'wf' AND status IN ('pending','running')",
    )
    .await;
    uses(&d, "idx_workflow_runs_wf_active");

    // All 24 dropped strict-prefix duplicate indexes are gone.
    let dropped: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'index' AND name IN (\
            'idx_vault_links_src','idx_vault_tags_path','idx_audit_log_action',\
            'idx_audit_log_user','idx_work_artifacts_item','idx_api_requests_ws',\
            'idx_auth_sessions_user','idx_connection_sections_ws','idx_goal_loop_iters',\
            'idx_ide_local_sdks_host','idx_mcp_allowlist_ws','idx_mcp_servers_ws',\
            'idx_mcp_tools_server','idx_memories_ws','idx_notifications_user',\
            'idx_product_versions_story','idx_product_transcripts_story_created_id',\
            'idx_product_transcripts_story','idx_provider_accounts_owner',\
            'idx_scheduled_tasks_enabled','idx_swarm_runs_task','idx_swarm_tasks_swarm',\
            'idx_work_edges_from','idx_workflow_runs_wf'\
        )",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert!(
        dropped.is_empty(),
        "duplicate indexes still present: {dropped:?}"
    );
}

#[tokio::test]
async fn iter1_0307_indexes_eliminate_scans_on_5k_rows() {
    use std::time::Instant;

    let pool = pool().await;

    // Seed parent rows required by foreign keys.
    sqlx::query(
        "INSERT INTO users(id,username,password_hash,is_root,created_at) \
         VALUES('u1','u1','unused',1,'2026-01-01T00:00:00Z')",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO workspaces(id,name,root_path,created_at) \
         VALUES('w1','W1','/tmp/w1','2026-01-01T00:00:00Z')",
    )
    .execute(&pool)
    .await
    .unwrap();

    // Bulk-seed 5,000 rows into phone_devices, mcp_call_log, design_signals, and agent_rooms.
    let mut tx = pool.begin().await.unwrap();
    for i in 0..5_000usize {
        let ts = format!(
            "2026-01-{:02}T{:02}:{:02}:{:02}Z",
            (i % 28) + 1,
            (i / 60) % 24,
            i % 60,
            i % 60
        );
        let exp = if i < 20 {
            "2025-12-01T00:00:00Z"
        } else {
            "2027-01-01T00:00:00Z"
        };
        let last_seen = if i >= 4_980 {
            "2026-12-18T00:00:00Z"
        } else {
            "2026-01-01T00:00:00Z"
        };
        sqlx::query(
            "INSERT INTO phone_devices(id,user_id,token_hash,token_prefix,name,created_at,last_seen_at,idle_expires_at,expires_at) \
             VALUES(?,'u1',?,'pf','dev',?,?,?,?)",
        )
        .bind(format!("pd_{i}"))
        .bind(format!("th_{i}"))
        .bind(&ts)
        .bind(last_seen)
        .bind(exp)
        .bind(exp)
        .execute(&mut *tx)
        .await
        .unwrap();

        let decision = if i % 5 == 0 { "denied" } else { "allowed" };
        sqlx::query(
            "INSERT INTO mcp_call_log(id,workspace_id,server_id,server_name,tool,decision,dry_run,ok,latency_ms,bytes,created_at) \
             VALUES(?,'w1',?,'srv',?,?,0,1,12,256,?)",
        )
        .bind(format!("cl_{i}"))
        .bind(format!("srv_{}", i % 25))
        .bind(format!("tool_{}", i % 40))
        .bind(decision)
        .bind(&ts)
        .execute(&mut *tx)
        .await
        .unwrap();

        sqlx::query(
            "INSERT INTO design_signals(id,workspace_id,artifact_id,version_id,kind,actor_kind,actor_id,payload_json,created_at) \
             VALUES(?,'w1',?,?,'view','user','u1','{}',?)",
        )
        .bind(format!("ds_{i}"))
        .bind(format!("art_{}", i % 50))
        .bind(format!("ver_{i}"))
        .bind(&ts)
        .execute(&mut *tx)
        .await
        .unwrap();

        let msg_count = if i >= 4_990 { 5_000 } else { (i % 100) as i64 };
        sqlx::query(
            "INSERT INTO agent_rooms(id,workspace_id,name,created_by,created_at,updated_at,message_count) \
             VALUES(?,'w1',?,'u1',?,?,?)",
        )
        .bind(format!("rm_{i}"))
        .bind(format!("Room {i}"))
        .bind(&ts)
        .bind(&ts)
        .bind(msg_count)
        .execute(&mut *tx)
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
    sqlx::query("ANALYZE").execute(&pool).await.unwrap();

    // 1. phone_devices expiry sweep (MULTI-INDEX OR using idx_phone_devices_expiry + idx_phone_devices_idle_expiry).
    let q_phone_exp = "SELECT rowid FROM phone_devices \
        WHERE expires_at < '2026-06-01T00:00:00Z' OR idle_expires_at < '2026-06-01T00:00:00Z' LIMIT 100";
    let d = plan(&pool, q_phone_exp).await;
    uses(&d, "idx_phone_devices_expiry");
    uses(&d, "idx_phone_devices_idle_expiry");
    let t0 = Instant::now();
    let expired_rows: Vec<(i64,)> = sqlx::query_as(q_phone_exp).fetch_all(&pool).await.unwrap();
    let dt_phone_exp = t0.elapsed();
    assert_eq!(expired_rows.len(), 20);

    // 2. phone_devices recent lookup (covering index).
    let q_phone_recent = "SELECT name FROM phone_devices \
        WHERE last_seen_at > '2026-12-01T00:00:00Z' \
          AND expires_at > '2026-06-01T00:00:00Z' \
          AND idle_expires_at > '2026-06-01T00:00:00Z'";
    let d = plan(&pool, q_phone_recent).await;
    uses(&d, "idx_phone_devices_recent");
    assert!(
        d.iter().any(|s| s.contains("COVERING INDEX")),
        "expected covering index: {d:?}"
    );
    let t0 = Instant::now();
    let recent: Vec<(String,)> = sqlx::query_as(q_phone_recent)
        .fetch_all(&pool)
        .await
        .unwrap();
    let dt_phone_recent = t0.elapsed();
    assert_eq!(recent.len(), 20);

    // 3. mcp_call_log stats (covering partial index, no TEMP B-TREE for GROUP BY).
    let q_mcp_stats = "SELECT server_id, server_name, tool, COUNT(*) AS calls, \
        SUM(CASE WHEN ok = 0 THEN 1 ELSE 0 END) AS errors, \
        COALESCE(AVG(latency_ms), 0.0), COALESCE(MAX(latency_ms), 0), \
        SUM(COALESCE(bytes, 0)), MAX(created_at) \
        FROM mcp_call_log \
        WHERE decision != 'denied' AND decision != 'pending_approval' \
          AND decision != 'dry_run' AND dry_run = 0 \
        GROUP BY server_id, tool";
    let d = plan(&pool, q_mcp_stats).await;
    uses(&d, "idx_mcp_call_log_stats_executed");
    assert!(
        d.iter().any(|s| s.contains("COVERING INDEX")),
        "expected covering partial index: {d:?}"
    );
    assert!(
        !d.iter().any(|s| s.contains("TEMP B-TREE FOR GROUP BY")),
        "unexpected group-by temp b-tree: {d:?}"
    );
    let t0 = Instant::now();
    let stats_rows = sqlx::query(q_mcp_stats).fetch_all(&pool).await.unwrap();
    let dt_mcp_stats = t0.elapsed();
    assert!(!stats_rows.is_empty());

    // 4. design_signals global recent listing (ORDER BY created_at DESC LIMIT 50, no TEMP B-TREE).
    let q_signals = "SELECT id FROM design_signals ORDER BY created_at DESC LIMIT 50";
    let d = plan(&pool, q_signals).await;
    uses(&d, "idx_design_signals_created");
    assert!(!d.iter().any(|s| s.contains("TEMP B-TREE")), "{d:?}");
    let t0 = Instant::now();
    let sig_rows: Vec<(String,)> = sqlx::query_as(q_signals).fetch_all(&pool).await.unwrap();
    let dt_signals = t0.elapsed();
    assert_eq!(sig_rows.len(), 50);

    // 5. agent_rooms retention scan (covering index SEARCH on message_count > 1000).
    let q_rooms = "SELECT id FROM agent_rooms WHERE message_count > 1000";
    let d = plan(&pool, q_rooms).await;
    uses(&d, "idx_agent_rooms_msg_count");
    assert!(
        d.iter()
            .any(|s| s.contains("SEARCH") && s.contains("COVERING INDEX")),
        "expected covering index SEARCH: {d:?}"
    );
    let t0 = Instant::now();
    let room_rows: Vec<(String,)> = sqlx::query_as(q_rooms).fetch_all(&pool).await.unwrap();
    let dt_rooms = t0.elapsed();
    assert_eq!(room_rows.len(), 10);

    // 6. Verify remaining 0307 query plans use their indexes without full-table SCANs or TEMP B-TREEs.
    for (sql, idx) in [
        (
            "SELECT * FROM skill_reviews WHERE status = 'running'",
            "idx_skill_reviews_running",
        ),
        (
            "SELECT * FROM goal_loops WHERE status = 'running' OR (status = 'paused' AND run_started_at IS NOT NULL)",
            "idx_goal_loops_status_run_started",
        ),
        (
            "SELECT * FROM mcp_policies ORDER BY priority, created_at",
            "idx_mcp_policies_priority_created",
        ),
        (
            "SELECT id FROM design_artifacts ORDER BY created_at",
            "idx_design_artifacts_created",
        ),
        (
            "SELECT * FROM product_learnings ORDER BY created_at DESC",
            "idx_product_learnings_created",
        ),
        (
            "SELECT * FROM agent_runtime_sessions ORDER BY last_active_at DESC LIMIT 50",
            "idx_agent_runtime_sessions_last_active",
        ),
        (
            "SELECT * FROM connections ORDER BY name, id LIMIT 50",
            "idx_connections_name_id",
        ),
        (
            "SELECT * FROM repos ORDER BY name",
            "idx_repos_name",
        ),
        (
            "SELECT id, updated_at FROM canvas_scenes ORDER BY created_at",
            "idx_canvas_scenes_created",
        ),
        (
            "SELECT * FROM ide_named_projects ORDER BY pinned DESC, updated_at DESC",
            "idx_ide_named_projects_pinned_updated",
        ),
        (
            "SELECT * FROM media_tts_providers ORDER BY builtin DESC, created_at ASC, id ASC",
            "idx_media_tts_providers_order",
        ),
        (
            "SELECT * FROM connection_sections ORDER BY position, name",
            "idx_connection_sections_pos_name",
        ),
    ] {
        let d = plan(&pool, sql).await;
        uses(&d, idx);
        assert!(
            !d.iter().any(|s| s.contains("TEMP B-TREE")),
            "unexpected TEMP B-TREE for `{sql}`: {d:?}"
        );
    }

    eprintln!(
        "[0307 5k-row latency] phone_expiry={dt_phone_exp:?} phone_recent={dt_phone_recent:?} \
         mcp_stats={dt_mcp_stats:?} design_signals_top50={dt_signals:?} agent_rooms_retention={dt_rooms:?}"
    );
}
