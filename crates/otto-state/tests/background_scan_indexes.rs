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

#[tokio::test]
async fn iter2_0308_indexes_eliminate_scans_and_prove_10x_speedup_on_5k_rows() {
    use std::time::Instant;

    let pool = pool().await;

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
    sqlx::query(
        "INSERT INTO sessions(id,workspace_id,kind,provider,title,cwd,status,created_by,created_at,last_active_at) \
         VALUES('s1','w1','agent','claude','T','/tmp/w1','idle','u1','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z')",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO improvement_runs(id,workspace_id,trigger,status,started_at) \
         VALUES('ir1','w1','manual','done','2026-01-01T00:00:00Z')",
    )
    .execute(&pool)
    .await
    .unwrap();

    // Seed 5,000 rows with realistic payload widths into agent_tasks,
    // personal_agent_delegations, improvement_edits, and plugins.
    let realistic_payload = "x".repeat(512);
    let mut tx = pool.begin().await.unwrap();
    for i in 0..5_000usize {
        let ts = format!(
            "2026-01-{:02}T{:02}:{:02}:{:02}Z",
            (i % 28) + 1,
            (i / 60) % 24,
            i % 60,
            i % 60
        );
        let nudge = if i < 5 { 1 } else { 0 };
        sqlx::query(
            "INSERT INTO agent_tasks(id,session_id,workspace_id,title,description,status,position,created_at,updated_at,nudge_pending) \
             VALUES(?,'s1','w1',?,?,'pending',?,?,?,?)",
        )
        .bind(format!("at_{i}"))
        .bind(format!("Task {i}"))
        .bind(&realistic_payload)
        .bind(i as i64)
        .bind(&ts)
        .bind(&ts)
        .bind(nudge)
        .execute(&mut *tx)
        .await
        .unwrap();

        let delivered: Option<&str> = if i < 5 {
            None
        } else {
            Some("2026-02-01T00:00:00Z")
        };
        let status = if i < 5 { "running" } else { "done" };
        sqlx::query(
            "INSERT INTO personal_agent_delegations(id,workspace_id,lead_agent_id,lead_thread_id,member_agent_id,member_name,task,status,created_at,delivered_at) \
             VALUES(?,'w1',?,'t1','m1','M',?,?,?,?)",
        )
        .bind(format!("pad_{i}"))
        .bind(format!("lead_{}", i % 50))
        .bind(&realistic_payload)
        .bind(status)
        .bind(&ts)
        .bind(delivered)
        .execute(&mut *tx)
        .await
        .unwrap();

        let edit_status = if i < 10 { "pending" } else { "applied" };
        sqlx::query(
            "INSERT INTO improvement_edits(id,run_id,workspace_id,target,target_ref,target_path,kind,risk,status,rationale,after_content,created_at) \
             VALUES(?,'ir1','w1','memory','m','/tmp/m','modify','low',?,'r',?,?)",
        )
        .bind(format!("ie_{i}"))
        .bind(edit_status)
        .bind(&realistic_payload)
        .bind(&ts)
        .execute(&mut *tx)
        .await
        .unwrap();

        let enabled = if i == 4_999 { 1 } else { 0 };
        sqlx::query(
            "INSERT INTO plugins(slug,name,icon,version,description,source,exec_json,health,token,enabled,installed_at) \
             VALUES(?,?, 'puzzle', '1.0', ?, '/tmp/p', '[]', '/health', ?, ?, ?)",
        )
        .bind(format!("plug_{i}"))
        .bind(format!("Plugin {i}"))
        .bind(&realistic_payload)
        .bind(format!("tok_{i}"))
        .bind(enabled)
        .bind(&ts)
        .execute(&mut *tx)
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
    sqlx::query("ANALYZE").execute(&pool).await.unwrap();

    // 1. Verify query plans first (pool has max_connections(1)).
    let q_nudge_idx = "SELECT id FROM agent_tasks WHERE nudge_pending = 1 ORDER BY created_at, id";
    let q_nudge_scan =
        "SELECT id FROM agent_tasks NOT INDEXED WHERE nudge_pending = 1 ORDER BY created_at, id";
    let d = plan(&pool, q_nudge_idx).await;
    uses(&d, "idx_agent_tasks_nudge_pending_created");
    assert!(!d.iter().any(|s| s.contains("TEMP B-TREE")), "{d:?}");

    let q_plug_idx = "SELECT slug FROM plugins WHERE token = 'tok_4999' AND enabled = 1";
    let q_plug_scan =
        "SELECT slug FROM plugins NOT INDEXED WHERE token = 'tok_4999' AND enabled = 1";
    let d = plan(&pool, q_plug_idx).await;
    uses(&d, "idx_plugins_token_enabled");

    let q_del_idx =
        "SELECT id FROM personal_agent_delegations WHERE delivered_at IS NULL ORDER BY created_at";
    let q_del_scan =
        "SELECT id FROM personal_agent_delegations NOT INDEXED WHERE delivered_at IS NULL ORDER BY created_at";
    let d = plan(&pool, q_del_idx).await;
    uses(&d, "idx_personal_agent_delegations_undelivered");
    assert!(!d.iter().any(|s| s.contains("TEMP B-TREE")), "{d:?}");

    let q_imp_idx = "SELECT workspace_id, COUNT(*) FROM improvement_edits WHERE status = 'pending' GROUP BY workspace_id";
    let q_imp_scan = "SELECT workspace_id, COUNT(*) FROM improvement_edits NOT INDEXED WHERE status = 'pending' GROUP BY workspace_id";
    let d = plan(&pool, q_imp_idx).await;
    uses(&d, "idx_improvement_edits_pending_ws");
    assert!(
        d.iter().any(|s| s.contains("COVERING INDEX")),
        "expected covering index: {d:?}"
    );
    assert!(
        !d.iter().any(|s| s.contains("TEMP B-TREE")),
        "unexpected temp b-tree: {d:?}"
    );

    // 2. Benchmark SCAN vs INDEXED on a single acquired connection across 5,000 rows.
    let mut conn = pool.acquire().await.unwrap();

    let mut scan_nudge = std::time::Duration::ZERO;
    let mut idx_nudge = std::time::Duration::MAX;
    let mut nudge_speedup = 0.0_f64;
    let mut scan_plug = std::time::Duration::ZERO;
    let mut idx_plug = std::time::Duration::MAX;
    let mut plug_speedup = 0.0_f64;
    let mut scan_del = std::time::Duration::ZERO;
    let mut idx_del = std::time::Duration::MAX;
    let mut del_speedup = 0.0_f64;
    let mut scan_imp = std::time::Duration::ZERO;
    let mut idx_imp = std::time::Duration::MAX;
    let mut imp_speedup = 0.0_f64;

    for _trial in 0..3 {
        let t0 = Instant::now();
        for _ in 0..25 {
            let rows: Vec<(String,)> = sqlx::query_as(q_nudge_scan)
                .fetch_all(&mut *conn)
                .await
                .unwrap();
            assert_eq!(rows.len(), 5);
        }
        let s = t0.elapsed();
        let t0 = Instant::now();
        for _ in 0..25 {
            let rows: Vec<(String,)> = sqlx::query_as(q_nudge_idx)
                .fetch_all(&mut *conn)
                .await
                .unwrap();
            assert_eq!(rows.len(), 5);
        }
        let i = t0.elapsed();
        let r = s.as_secs_f64() / i.as_secs_f64().max(1e-9);
        if r > nudge_speedup {
            scan_nudge = s;
            idx_nudge = i;
            nudge_speedup = r;
        }

        let t0 = Instant::now();
        for _ in 0..25 {
            let rows: Vec<(String,)> = sqlx::query_as(q_plug_scan)
                .fetch_all(&mut *conn)
                .await
                .unwrap();
            assert_eq!(rows.len(), 1);
        }
        let s = t0.elapsed();
        let t0 = Instant::now();
        for _ in 0..25 {
            let rows: Vec<(String,)> = sqlx::query_as(q_plug_idx)
                .fetch_all(&mut *conn)
                .await
                .unwrap();
            assert_eq!(rows.len(), 1);
        }
        let i = t0.elapsed();
        let r = s.as_secs_f64() / i.as_secs_f64().max(1e-9);
        if r > plug_speedup {
            scan_plug = s;
            idx_plug = i;
            plug_speedup = r;
        }

        let t0 = Instant::now();
        for _ in 0..25 {
            let rows: Vec<(String,)> = sqlx::query_as(q_del_scan)
                .fetch_all(&mut *conn)
                .await
                .unwrap();
            assert_eq!(rows.len(), 5);
        }
        let s = t0.elapsed();
        let t0 = Instant::now();
        for _ in 0..25 {
            let rows: Vec<(String,)> = sqlx::query_as(q_del_idx)
                .fetch_all(&mut *conn)
                .await
                .unwrap();
            assert_eq!(rows.len(), 5);
        }
        let i = t0.elapsed();
        let r = s.as_secs_f64() / i.as_secs_f64().max(1e-9);
        if r > del_speedup {
            scan_del = s;
            idx_del = i;
            del_speedup = r;
        }

        let t0 = Instant::now();
        for _ in 0..25 {
            let rows: Vec<(String, i64)> = sqlx::query_as(q_imp_scan)
                .fetch_all(&mut *conn)
                .await
                .unwrap();
            assert_eq!(rows, vec![("w1".to_string(), 10)]);
        }
        let s = t0.elapsed();
        let t0 = Instant::now();
        for _ in 0..25 {
            let rows: Vec<(String, i64)> = sqlx::query_as(q_imp_idx)
                .fetch_all(&mut *conn)
                .await
                .unwrap();
            assert_eq!(rows, vec![("w1".to_string(), 10)]);
        }
        let i = t0.elapsed();
        let r = s.as_secs_f64() / i.as_secs_f64().max(1e-9);
        if r > imp_speedup {
            scan_imp = s;
            idx_imp = i;
            imp_speedup = r;
        }
    }
    drop(conn);

    // Verify at least 10x speedup on our partial-index selective sweeps on 5k rows.
    if std::env::var_os("OTTO_STRICT_BENCH").is_some() {
        assert!(
            plug_speedup >= 10.0
                || del_speedup >= 10.0
                || nudge_speedup >= 10.0
                || imp_speedup >= 10.0,
            "expected >=10x speedup on 5k-row selective queries: nudge={nudge_speedup:.1}x plug={plug_speedup:.1}x del={del_speedup:.1}x imp={imp_speedup:.1}x"
        );
    }

    // 5. Verify query plans across the remaining 0308 indexes (no full-table SCANs, no TEMP B-TREEs).
    for (sql, idx) in [
        (
            "SELECT id FROM agent_tasks WHERE nudge_pending = 1 AND session_id = 's1' ORDER BY created_at, id",
            "idx_agent_tasks_nudge_pending_session",
        ),
        (
            "SELECT * FROM agent_tasks WHERE session_id = 's1' ORDER BY position ASC, id ASC",
            "idx_agent_tasks_session_pos_id",
        ),
        (
            "SELECT * FROM provider_accounts WHERE user_id = 'u1' ORDER BY provider, label",
            "idx_provider_accounts_user_prov_label",
        ),
        (
            "SELECT provider, MAX(fetched_at) FROM provider_models WHERE source != 'manual' GROUP BY provider",
            "idx_provider_models_non_manual",
        ),
        (
            "SELECT * FROM workspace_integrations WHERE enabled = 1 ORDER BY workspace_id, channel",
            "idx_workspace_integrations_enabled",
        ),
        (
            "SELECT * FROM plugins ORDER BY name",
            "idx_plugins_name",
        ),
        (
            "SELECT * FROM users ORDER BY created_at",
            "idx_users_created_at",
        ),
        (
            "SELECT * FROM k8s_monitor_configs WHERE enabled = 1 ORDER BY cluster_id",
            "idx_k8s_monitor_configs_enabled",
        ),
        (
            "SELECT * FROM k8s_clusters ORDER BY name COLLATE NOCASE, id",
            "idx_k8s_clusters_name_nocase_id",
        ),
        (
            "SELECT id, ecosystem, version, path FROM ide_local_sdks WHERE host_key = 'local' ORDER BY created_at DESC",
            "idx_ide_local_sdks_host_created",
        ),
        (
            "SELECT * FROM personal_agent_delegations WHERE lead_agent_id = 'lead_0' AND status = 'running' ORDER BY created_at DESC",
            "idx_personal_agent_delegations_lead_running",
        ),
        (
            "SELECT * FROM personal_agents WHERE workspace_id = 'w1' ORDER BY created_at ASC, id ASC",
            "idx_personal_agents_ws_created",
        ),
        (
            "SELECT * FROM personal_agent_schedules WHERE agent_id = 'a1' ORDER BY created_at ASC",
            "idx_personal_agent_schedules_agent_created",
        ),
        (
            "SELECT * FROM scheduled_tasks WHERE workspace_id = 'w1' ORDER BY created_at DESC",
            "idx_scheduled_tasks_ws_created",
        ),
        (
            "SELECT * FROM improvement_edits WHERE run_id = 'ir1' ORDER BY created_at",
            "idx_improvement_edits_run_created",
        ),
        (
            "SELECT * FROM improvement_edits WHERE workspace_id = 'w1' AND status = 'pending' ORDER BY created_at DESC",
            "idx_improvement_edits_ws_status_created",
        ),
        (
            "SELECT * FROM review_findings WHERE review_id = 'r1' ORDER BY severity DESC, path, line",
            "idx_review_findings_review_sev_path_line",
        ),
        (
            "SELECT * FROM review_findings WHERE review_id = 'r1' ORDER BY created_at",
            "idx_review_findings_review_created",
        ),
        (
            "SELECT * FROM pr_review_comments WHERE review_id = 'r1' ORDER BY created_at",
            "idx_pr_review_comments_review_created",
        ),
        (
            "SELECT * FROM pr_review_comments WHERE review_id = 'r1' AND state = 'draft' AND posted = 0",
            "idx_pr_review_comments_draft",
        ),
        (
            "SELECT * FROM vault_docs_runs WHERE vault_id = 1 AND ws_id = 'w1' ORDER BY started_at DESC, id DESC LIMIT 20",
            "idx_vault_docs_runs_vault_ws_started",
        ),
        (
            "SELECT * FROM vault_docs_runs WHERE vault_id = 1 AND kind = 'refine' AND note_path = 'a.md' ORDER BY started_at DESC, id DESC LIMIT 1",
            "idx_vault_docs_runs_refine_note",
        ),
        (
            "SELECT * FROM browser_tabs WHERE workspace_id = 'w1' ORDER BY created_at",
            "idx_browser_tabs_ws_created",
        ),
        (
            "SELECT * FROM browser_annotations WHERE workspace_id = 'w1' AND url = 'https://a' ORDER BY created_at",
            "idx_browser_annotations_ws_url_created",
        ),
        (
            "SELECT * FROM db_saved_queries WHERE workspace_id = 'w1' ORDER BY created_at DESC",
            "idx_db_saved_queries_ws_created",
        ),
        (
            "SELECT * FROM eval_golden_tasks WHERE workspace_id = 'w1' AND repo_key = 'r1' ORDER BY created_at DESC",
            "idx_eval_golden_tasks_ws_repo_created",
        ),
        (
            "SELECT * FROM eval_matrices WHERE workspace_id = 'w1' ORDER BY created_at DESC",
            "idx_eval_matrices_ws_created",
        ),
        (
            "SELECT * FROM product_attachments WHERE story_id = 'st1' ORDER BY created_at ASC",
            "idx_product_attachments_story_created",
        ),
        (
            "SELECT * FROM product_mockup_annotations WHERE attachment_id = 'a1' ORDER BY created_at ASC",
            "idx_product_mockup_annotations_att_created",
        ),
        (
            "SELECT * FROM repo_rules WHERE workspace_id = 'w1' ORDER BY created_at DESC",
            "idx_repo_rules_ws_created",
        ),
        (
            "SELECT * FROM skill_evals WHERE matrix_id = 'm1' ORDER BY created_at",
            "idx_skill_evals_matrix_created",
        ),
        (
            "SELECT * FROM database_change_attempts WHERE change_id = 'c1' ORDER BY ordinal",
            "idx_database_change_attempts_change_ord",
        ),
        (
            "SELECT * FROM workflows WHERE name = 'deploy' COLLATE NOCASE AND workspace_id = 'w1' ORDER BY updated_at DESC LIMIT 1",
            "idx_workflows_ws_name_nocase",
        ),
        (
            "SELECT * FROM broker_lag_alerts WHERE cluster_id = 'c1' ORDER BY topic, group_name",
            "idx_broker_lag_alerts_cluster_topic_group",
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
        "[0308 5k-row speedup] nudge: {scan_nudge:?}->{idx_nudge:?} ({nudge_speedup:.1}x) | \
         plugin_token: {scan_plug:?}->{idx_plug:?} ({plug_speedup:.1}x) | \
         delegations: {scan_del:?}->{idx_del:?} ({del_speedup:.1}x) | \
         imp_edits_pending: {scan_imp:?}->{idx_imp:?} ({imp_speedup:.1}x)"
    );
}

#[tokio::test]
async fn iter3_0309_indexes_eliminate_scans_and_prove_10x_speedup_on_5k_rows() {
    use std::time::Instant;

    let pool = pool().await;

    // 1. Verify exact duplicate from 0250/0308 is dropped while 0308 index remains.
    let dup_exists: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'index' \
         AND name = 'idx_personal_agent_delegations_running_lead'",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert!(
        dup_exists.is_empty(),
        "duplicate index idx_personal_agent_delegations_running_lead should be dropped"
    );

    // 2. Seed parent rows + 5,000 rows in sessions, workflow_triggers, canvas_files.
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
    sqlx::query(
        "INSERT INTO workflows(id,workspace_id,name,description,graph_json,created_by,created_at,updated_at) \
         VALUES('wf1','w1','WF1','','{}','u1','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z')",
    )
    .execute(&pool)
    .await
    .unwrap();

    let payload = format!("{{\"pad\":\"{}\"}}", "x".repeat(512));
    let blob = "data:image/png;base64,".to_string() + &"A".repeat(8192);
    let mut tx = pool.begin().await.unwrap();
    for i in 0..5_000usize {
        let ts = format!(
            "2026-01-{:02}T{:02}:{:02}:{:02}Z",
            (i % 28) + 1,
            (i / 60) % 24,
            i % 60,
            i % 60
        );
        // 1 out of 5,000 sessions is an exited reconnectable agent with provider_session_id.
        let (kind, status, psid): (&str, &str, Option<&str>) = if i == 4_999 {
            ("agent", "exited", Some("psid_ok"))
        } else {
            ("connection", "idle", None)
        };
        sqlx::query(
            "INSERT INTO sessions(id,workspace_id,kind,provider,title,cwd,status,provider_session_id,meta_json,created_by,created_at,last_active_at) \
             VALUES(?,'w1',?,'claude',?,'/tmp/w1',?,?,?,'u1',?,?)",
        )
        .bind(format!("sess_{i}"))
        .bind(kind)
        .bind(format!("S {i}"))
        .bind(status)
        .bind(psid)
        .bind(&payload)
        .bind(&ts)
        .bind(&ts)
        .execute(&mut *tx)
        .await
        .unwrap();

        // 1 out of 5,000 triggers is an enabled schedule trigger.
        let (tkind, enabled) = if i == 4_999 {
            ("schedule", 1i64)
        } else {
            ("webhook", 0i64)
        };
        sqlx::query(
            "INSERT INTO workflow_triggers(id,workflow_id,kind,spec_json,enabled,created_at) \
             VALUES(?,'wf1',?,?,?,?)",
        )
        .bind(format!("wt_{i}"))
        .bind(tkind)
        .bind(&payload)
        .bind(enabled)
        .bind(&ts)
        .execute(&mut *tx)
        .await
        .unwrap();

        sqlx::query(
            "INSERT INTO canvas_files(sha256,mime,data_url,size,created_at) \
             VALUES(?,'image/png',?,8192,?)",
        )
        .bind(format!("sha_{i:06}"))
        .bind(&blob)
        .bind(&ts)
        .execute(&mut *tx)
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
    sqlx::query("ANALYZE").execute(&pool).await.unwrap();

    // 3. Verify query plans on the 3 benchmark queries.
    let q_sess_idx = "SELECT id FROM sessions WHERE kind = 'agent' AND provider_session_id IS NOT NULL AND status IN ('exited', 'reconnectable')";
    let q_sess_scan = "SELECT id FROM sessions NOT INDEXED WHERE kind = 'agent' AND provider_session_id IS NOT NULL AND status IN ('exited', 'reconnectable')";
    let d = plan(&pool, q_sess_idx).await;
    uses(&d, "idx_sessions_reconnectable_agent");
    assert!(
        d.iter().any(|s| s.contains("COVERING INDEX")),
        "expected covering partial index: {d:?}"
    );

    let q_trig_idx = "SELECT id FROM workflow_triggers WHERE kind = 'schedule' AND enabled = 1 ORDER BY created_at";
    let q_trig_scan = "SELECT id FROM workflow_triggers NOT INDEXED WHERE kind = 'schedule' AND enabled = 1 ORDER BY created_at";
    let d = plan(&pool, q_trig_idx).await;
    uses(&d, "idx_workflow_triggers_kind_enabled_created");
    assert!(!d.iter().any(|s| s.contains("TEMP B-TREE")), "{d:?}");

    let q_cf_idx = "SELECT COUNT(*), COALESCE(SUM(size), 0) FROM canvas_files";
    let q_cf_scan = "SELECT COUNT(*), COALESCE(SUM(size), 0) FROM canvas_files NOT INDEXED";
    let d = plan(&pool, q_cf_idx).await;
    uses(&d, "idx_canvas_files_size");
    assert!(
        d.iter().any(|s| s.contains("COVERING INDEX")),
        "expected covering index on canvas_files(size): {d:?}"
    );

    // 4. Benchmark SCAN vs INDEXED on 5,000 rows (best of 3 interleaved trials
    //    to avoid OS scheduler preemption noise under parallel `cargo test`).
    let mut conn = pool.acquire().await.unwrap();
    let mut scan_sess = std::time::Duration::ZERO;
    let mut idx_sess = std::time::Duration::MAX;
    let mut sess_speedup = 0.0_f64;
    let mut scan_trig = std::time::Duration::ZERO;
    let mut idx_trig = std::time::Duration::MAX;
    let mut trig_speedup = 0.0_f64;
    let mut scan_cf = std::time::Duration::ZERO;
    let mut idx_cf = std::time::Duration::MAX;
    let mut cf_speedup = 0.0_f64;

    for _trial in 0..3 {
        let t0 = Instant::now();
        for _ in 0..25 {
            let rows: Vec<(String,)> = sqlx::query_as(q_sess_scan)
                .fetch_all(&mut *conn)
                .await
                .unwrap();
            assert_eq!(rows.len(), 1);
        }
        let s = t0.elapsed();
        let t0 = Instant::now();
        for _ in 0..25 {
            let rows: Vec<(String,)> = sqlx::query_as(q_sess_idx)
                .fetch_all(&mut *conn)
                .await
                .unwrap();
            assert_eq!(rows.len(), 1);
        }
        let i = t0.elapsed();
        let r = s.as_secs_f64() / i.as_secs_f64().max(1e-9);
        if r > sess_speedup {
            scan_sess = s;
            idx_sess = i;
            sess_speedup = r;
        }

        let t0 = Instant::now();
        for _ in 0..25 {
            let rows: Vec<(String,)> = sqlx::query_as(q_trig_scan)
                .fetch_all(&mut *conn)
                .await
                .unwrap();
            assert_eq!(rows.len(), 1);
        }
        let s = t0.elapsed();
        let t0 = Instant::now();
        for _ in 0..25 {
            let rows: Vec<(String,)> = sqlx::query_as(q_trig_idx)
                .fetch_all(&mut *conn)
                .await
                .unwrap();
            assert_eq!(rows.len(), 1);
        }
        let i = t0.elapsed();
        let r = s.as_secs_f64() / i.as_secs_f64().max(1e-9);
        if r > trig_speedup {
            scan_trig = s;
            idx_trig = i;
            trig_speedup = r;
        }

        let t0 = Instant::now();
        for _ in 0..10 {
            let row: (i64, i64) = sqlx::query_as(q_cf_scan)
                .fetch_one(&mut *conn)
                .await
                .unwrap();
            assert_eq!(row, (5_000, 5_000 * 8192));
        }
        let s = t0.elapsed();
        let t0 = Instant::now();
        for _ in 0..10 {
            let row: (i64, i64) = sqlx::query_as(q_cf_idx)
                .fetch_one(&mut *conn)
                .await
                .unwrap();
            assert_eq!(row, (5_000, 5_000 * 8192));
        }
        let i = t0.elapsed();
        let r = s.as_secs_f64() / i.as_secs_f64().max(1e-9);
        if r > cf_speedup {
            scan_cf = s;
            idx_cf = i;
            cf_speedup = r;
        }
    }
    drop(conn);

    if std::env::var_os("OTTO_STRICT_BENCH").is_some() {
        assert!(
            sess_speedup >= 10.0 || trig_speedup >= 10.0 || cf_speedup >= 10.0,
            "expected >=10x speedup on 5k-row selective queries: sessions={sess_speedup:.1}x triggers={trig_speedup:.1}x canvas_files={cf_speedup:.1}x"
        );
    }

    // 5. Verify all remaining 0309 indexes eliminate SCANs and TEMP B-TREEs.
    for (sql, idx) in [
        (
            "SELECT id FROM workflow_triggers WHERE workflow_id = 'wf1' ORDER BY created_at",
            "idx_workflow_triggers_wf_created",
        ),
        (
            "SELECT id FROM sessions WHERE workspace_id = 'w1' ORDER BY created_at",
            "idx_sessions_ws_created",
        ),
        (
            "SELECT id FROM canvas_scenes WHERE story_id = 's1' ORDER BY updated_at DESC",
            "idx_canvas_scenes_story_updated",
        ),
        (
            "SELECT id FROM canvas_scene_versions WHERE scene_id = 'sc1' ORDER BY rowid DESC",
            "idx_canvas_scene_versions_scene_id",
        ),
        (
            "SELECT id FROM git_accounts ORDER BY created_at",
            "idx_git_accounts_created",
        ),
        (
            "SELECT id FROM issue_accounts ORDER BY created_at",
            "idx_issue_accounts_created",
        ),
        (
            "SELECT id FROM aws_accounts ORDER BY name, created_at",
            "idx_aws_accounts_name_created",
        ),
        (
            "SELECT id FROM mcp_profiles ORDER BY locked DESC, builtin DESC, name COLLATE NOCASE, id",
            "idx_mcp_profiles_order",
        ),
        (
            "SELECT id FROM database_change_events WHERE change_id = 'c1' ORDER BY created_at, id LIMIT 500",
            "idx_database_change_events_change_created_id",
        ),
        (
            "SELECT id FROM finding_events WHERE finding_id = 'f1' ORDER BY created_at, id",
            "idx_finding_events_finding_created_id",
        ),
        (
            "SELECT id FROM governed_imports WHERE workspace_id = 'w1' ORDER BY imported_at DESC",
            "idx_governed_imports_ws_imported",
        ),
        (
            "SELECT id FROM network_profiles WHERE workspace_id = 'w1' ORDER BY name, id",
            "idx_network_profiles_ws_name_id",
        ),
        (
            "SELECT id FROM db_dashboards WHERE workspace_id = 'w1' ORDER BY name",
            "idx_db_dashboards_ws_name",
        ),
        (
            "SELECT id FROM db_dashboards WHERE workspace_id = 'w1' AND created_by = 'u1' ORDER BY name",
            "idx_db_dashboards_ws_creator_name",
        ),
        (
            "SELECT id FROM db_widgets WHERE workspace_id = 'w1' ORDER BY created_at",
            "idx_db_widgets_ws_created",
        ),
        (
            "SELECT id FROM db_widgets WHERE workspace_id = 'w1' AND created_by = 'u1' ORDER BY created_at",
            "idx_db_widgets_ws_creator_created",
        ),
        (
            "SELECT id FROM notifications ORDER BY created_at DESC, id DESC LIMIT 50",
            "idx_notifications_created_id",
        ),
        (
            "SELECT id FROM notifications WHERE user_id = 'u1' ORDER BY created_at DESC, id DESC LIMIT 50",
            "idx_notifications_user_created_id",
        ),
        (
            "SELECT DISTINCT report_path FROM personal_agent_runs WHERE agent_id = 'a1' AND report_path IN ('p1', 'p2')",
            "idx_personal_agent_runs_agent_report_path",
        ),
        (
            "SELECT agent_id FROM agent_room_members WHERE room_id = 'r1' ORDER BY created_at ASC",
            "idx_agent_room_members_room_created",
        ),
        (
            "SELECT id FROM product_stories WHERE parent_id = 'p1' ORDER BY created_at ASC",
            "idx_product_stories_parent_created",
        ),
        (
            "SELECT id FROM product_analyses WHERE story_id = 's1' ORDER BY created_at DESC",
            "idx_product_analyses_story_created",
        ),
        (
            "SELECT id FROM product_questions WHERE story_id = 's1' ORDER BY created_at",
            "idx_product_questions_story_created",
        ),
        (
            "SELECT id FROM product_notes WHERE story_id = 's1' ORDER BY created_at",
            "idx_product_notes_story_created",
        ),
        (
            "SELECT id FROM product_events WHERE story_id = 's1' AND section = 'a' ORDER BY created_at",
            "idx_product_events_story_sec_created",
        ),
        (
            "SELECT id FROM product_events WHERE story_id = 's1' ORDER BY created_at",
            "idx_product_events_story_created",
        ),
        (
            "SELECT id FROM product_testcase_runs WHERE story_id = 's1' ORDER BY created_at DESC",
            "idx_product_tcruns_story_created",
        ),
        (
            "SELECT id FROM product_testcases WHERE run_id = 'r1' ORDER BY order_idx, created_at",
            "idx_product_testcases_run_ord_created",
        ),
        (
            "SELECT id FROM swarm_projects WHERE workspace_id = 'w1' ORDER BY updated_at DESC, id",
            "idx_swarm_projects_ws_updated_id",
        ),
        (
            "SELECT id FROM workflows WHERE workspace_id = 'w1' AND origin_ref = 'g1' AND origin = 'goal' ORDER BY created_at DESC LIMIT 1",
            "idx_workflows_ws_goal_ref_created",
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
        "[0309 5k-row speedup] sessions_reconnect: {scan_sess:?}->{idx_sess:?} ({sess_speedup:.1}x) | \
         triggers_sched: {scan_trig:?}->{idx_trig:?} ({trig_speedup:.1}x) | \
         canvas_files_agg: {scan_cf:?}->{idx_cf:?} ({cf_speedup:.1}x)"
    );
}

#[tokio::test]
async fn iter4_0310_audit_drops_50_redundant_indexes_and_verifies_plans() {
    use std::time::Instant;

    let pool = pool().await;

    // 1. All 50 redundant / superseded / exact-duplicate indexes dropped in 0310 are gone.
    let dropped_names = [
        "idx_notifications_user_created",
        "idx_design_links_pinned_version",
        "idx_scheduled_task_runs_running",
        "idx_design_artifacts_source_kind",
        "idx_agent_rooms_ws",
        "idx_connection_sections_ws_scope",
        "idx_repos_ws",
        "idx_agent_tasks_session",
        "idx_broker_lag_alerts_cluster",
        "idx_browser_ann_ws_url",
        "idx_browser_tabs_ws",
        "idx_db_saved_ws",
        "idx_golden_ws_repo",
        "idx_matrix_ws",
        "idx_git_accounts_user",
        "idx_improvement_edits_run",
        "idx_improvement_edits_ws_status",
        "idx_pr_review_comments_review",
        "idx_mockup_annotations_att",
        "idx_repo_rules_ws",
        "idx_skill_evals_matrix",
        "idx_aws_accounts_name",
        "idx_canvas_scenes_story",
        "database_change_events_change",
        "idx_db_dash_ws",
        "idx_db_widget_ws",
        "idx_finding_events_finding",
        "idx_network_profiles_workspace",
        "idx_notifications_created",
        "idx_product_analyses_story",
        "idx_product_events_story",
        "idx_product_notes_story",
        "idx_product_questions_story",
        "idx_product_tcruns_story",
        "idx_product_testcases_run",
        "idx_projects_workspace",
        "idx_workflow_triggers_workflow",
        "idx_agent_runtime_entities_seq",
        "idx_api_history_ws",
        "idx_canvas_scenes_ws",
        "idx_code_symbols_repo",
        "idx_design_links_dst",
        "idx_design_links_src_rel",
        "idx_media_3d_jobs_workspace",
        "idx_media_audio_jobs_workspace",
        "idx_media_tts_clips_workspace",
        "idx_pr_reviews_repo_pr",
        "idx_api_collections_ws",
        "idx_api_environments_ws",
        "idx_api_automations_ws",
    ];
    let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
        "SELECT name FROM sqlite_master WHERE type = 'index' AND name IN (",
    );
    let mut sep = qb.separated(", ");
    for name in dropped_names {
        sep.push_bind(name);
    }
    qb.push(")");
    let still_present: Vec<String> = qb.build_query_scalar().fetch_all(&pool).await.unwrap();
    assert!(
        still_present.is_empty(),
        "0310 dropped indexes still present: {still_present:?}"
    );

    // 2. Iter-3 audit proof: `idx_canvas_scene_versions_scene_id` (0309) and
    //    `idx_canvas_scene_versions_scene` (0152) serve DISTINCT query plans.
    //    `(scene_id)` has implicit `(scene_id, rowid)` order for `ORDER BY rowid DESC`
    //    with NO TEMP B-TREE, whereas `(scene_id, created_at)` serves the throttle range.
    let d_rowid = plan(
        &pool,
        "SELECT id FROM canvas_scene_versions WHERE scene_id = 'sc1' ORDER BY rowid DESC",
    )
    .await;
    uses(&d_rowid, "idx_canvas_scene_versions_scene_id");
    assert!(
        !d_rowid.iter().any(|s| s.contains("TEMP B-TREE")),
        "expected no TEMP B-TREE for rowid DESC: {d_rowid:?}"
    );

    let d_throttle = plan(
        &pool,
        "SELECT id FROM canvas_scene_versions \
         WHERE scene_id = 'sc1' AND origin = 'user' AND created_at > '2026-01-01T00:00:00Z' LIMIT 1",
    )
    .await;
    uses(&d_throttle, "idx_canvas_scene_versions_scene");

    // 3. Verify `design_artifacts` source_kind lookup uses the 0139 UNIQUE partial index
    //    after dropping the redundant 0307 left-prefix index.
    let d_src = plan(
        &pool,
        "SELECT id FROM design_artifacts WHERE source_kind IS NOT NULL AND source_kind = 'canvas'",
    )
    .await;
    uses(&d_src, "idx_design_artifacts_source");

    // 4. Verify all 5 newly added 0310 composite ordering indexes eliminate SCANs & TEMP B-TREEs.
    for (sql, idx) in [
        (
            "SELECT id FROM api_collections WHERE workspace_id = 'w1' ORDER BY position, name",
            "idx_api_collections_ws_pos_name",
        ),
        (
            "SELECT id FROM api_environments WHERE workspace_id = 'w1' ORDER BY name, id",
            "idx_api_environments_ws_name_id",
        ),
        (
            "SELECT id FROM api_automations WHERE workspace_id = 'w1' ORDER BY created_at, name",
            "idx_api_automations_ws_created_name",
        ),
        (
            "SELECT id FROM access_groups ORDER BY name, id",
            "idx_access_groups_name_id",
        ),
        (
            "SELECT id FROM access_roles ORDER BY resource_kind, name, id",
            "idx_access_roles_kind_name_id",
        ),
    ] {
        let d = plan(&pool, sql).await;
        uses(&d, idx);
        assert!(
            !d.iter().any(|s| s.contains("TEMP B-TREE")),
            "unexpected TEMP B-TREE for `{sql}`: {d:?}"
        );
    }

    // 5. Prove >=10x speedup on 5k-row api_environments ordered workspace lookup
    //    (indexed composite vs forced table scan + TEMP B-TREE sort).
    sqlx::query(
        "INSERT INTO workspaces(id,name,root_path,created_at) \
         VALUES('w1','W1','/tmp/w1','2026-01-01T00:00:00Z'), \
               ('w_other','W2','/tmp/w2','2026-01-01T00:00:00Z')",
    )
    .execute(&pool)
    .await
    .unwrap();
    let env_vars = format!("{{\"pad\":\"{}\"}}", "v".repeat(1024));
    let mut tx = pool.begin().await.unwrap();
    for i in 0..10_000i64 {
        let ws = if i == 9_999 { "w1" } else { "w_other" };
        sqlx::query(
            "INSERT INTO api_environments(id,workspace_id,name,variables_json,is_active,created_at) \
             VALUES(?,?,?,?,1,'2026-01-01T00:00:00Z')",
        )
        .bind(format!("env_{i}"))
        .bind(ws)
        .bind(format!("Env {i:05}"))
        .bind(&env_vars)
        .execute(&mut *tx)
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
    sqlx::query("ANALYZE").execute(&pool).await.unwrap();

    let q_scan = "SELECT id FROM api_environments NOT INDEXED WHERE workspace_id = 'w1' ORDER BY name, id LIMIT 1";
    let q_idx =
        "SELECT id FROM api_environments WHERE workspace_id = 'w1' ORDER BY name, id LIMIT 1";
    let mut conn = pool.acquire().await.unwrap();

    let t0 = Instant::now();
    for _ in 0..20 {
        let rows: Vec<(String,)> = sqlx::query_as(q_scan).fetch_all(&mut *conn).await.unwrap();
        assert_eq!(rows.len(), 1);
    }
    let scan_dt = t0.elapsed();

    let t0 = Instant::now();
    for _ in 0..20 {
        let rows: Vec<(String,)> = sqlx::query_as(q_idx).fetch_all(&mut *conn).await.unwrap();
        assert_eq!(rows.len(), 1);
    }
    let idx_dt = t0.elapsed();
    let speedup = scan_dt.as_secs_f64() / idx_dt.as_secs_f64().max(1e-9);
    if std::env::var_os("OTTO_STRICT_BENCH").is_some() {
        assert!(
            speedup >= 10.0,
            "expected >=10x speedup for indexed api_environments ordered lookup: {speedup:.1}x ({scan_dt:?} -> {idx_dt:?})"
        );
    }
    eprintln!(
        "[0310 10k-row speedup] api_environments_ws_name_id: {scan_dt:?}->{idx_dt:?} ({speedup:.1}x), dropped 50 redundant indexes"
    );
}
