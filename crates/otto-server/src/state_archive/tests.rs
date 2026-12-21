use super::*;

fn row(value: Value) -> ArchiveRow {
    serde_json::from_value(value).unwrap()
}
/// The production export (`build_snapshot_parts`), never a copy of its loop:
/// the settings secret filter and every exclusion run exactly as shipped.
async fn snapshot_with(pool: &otto_state::DbPool, portable: bool) -> StateArchive {
    let data_dir = tempfile::tempdir().unwrap();
    build_snapshot_parts(
        pool,
        data_dir.path(),
        "test",
        SnapshotOptions {
            portable,
            include_files: false,
        },
    )
    .await
    .unwrap()
}
async fn snapshot(pool: &otto_state::DbPool) -> StateArchive {
    snapshot_with(pool, false).await
}
async fn fixture(pool: &otto_state::DbPool) {
    for statement in [
        "INSERT INTO users(id,username,password_hash,is_root,created_at) VALUES('old-user','same-name','do-not-export',1,'now')",
        "INSERT INTO workspaces(id,name,root_path,created_at) VALUES('ws','Test','/external/repo','now')",
        "INSERT INTO workspace_members VALUES('ws','old-user','admin')",
        "INSERT INTO sessions(id,workspace_id,kind,provider,title,status,cwd,created_by,created_at,last_active_at) VALUES('session','ws','agent','codex','Session','running','/external/repo','old-user','now','now')",
        "INSERT INTO vaults(id,ws_id,name,root_path,created_at) VALUES(300,'ws','Docs','/old/vault','now')",
        "INSERT INTO canvas_scenes(id,workspace_id,title,doc_json,created_by,created_at,updated_at) VALUES('scene','ws','Scene','{}','old-user','now','now')",
        "INSERT INTO scheduled_tasks(id,workspace_id,name,enabled,created_at,updated_at) VALUES('schedule','ws','Schedule',1,'now','now')",
        "INSERT INTO workflows(id,workspace_id,name,created_by,created_at,updated_at) VALUES('workflow','ws','Workflow','old-user','now','now')",
        "INSERT INTO workflow_runs(id,workflow_id,workspace_id,status,started_at) VALUES('run','workflow','ws','running','now')",
        "INSERT INTO swarms(id,workspace_id,name,status,created_by,created_at,updated_at) VALUES('swarm','ws','Swarm','active','old-user','now','now')",
        "INSERT INTO goal_loops(id,workspace_id,name,repo_path,definition_json,limits_json,config_json,status,created_by,created_at,updated_at) VALUES('loop','ws','Loop','/external/repo','{}','{}','{}','running','old-user','now','now')",
        "INSERT INTO goal_loop_iterations(id,loop_id,workspace_id,idx,status,started_at) VALUES('iteration','loop','ws',1,'executing','now')",
    ] {sqlx::query(statement).execute(pool).await.unwrap();}
}

#[tokio::test]
async fn cross_profile_rows_restore_with_real_constraints_and_inert_runtime() {
    let source = otto_state::db::test_pool().await;
    fixture(&source).await;
    let mut archive = snapshot(&source).await;
    assert!(!archive.records.contains_key("workspace_members"));
    assert!(!archive.records.contains_key("auth_sessions"));
    let text = serde_json::to_string(&archive).unwrap();
    assert!(!text.contains("do-not-export"));
    archive.roots.push(ArchiveRoot {
        id: "vault-300".into(),
        kind: "vault".into(),
        owner_id: Some("300".into()),
    });
    let target = otto_state::db::test_pool().await;
    sqlx::query("INSERT INTO users(id,username,password_hash,is_root,created_at) VALUES('local-user','same-name','retained',1,'now')").execute(&target).await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut tx = target.begin().await.unwrap();
    let tables = validate_archive(&mut tx, &archive).await.unwrap();
    let applied = apply_rows(&mut tx, dir.path(), &archive, &tables, "restored-test")
        .await
        .unwrap();
    assert!(applied.inserted > 8);
    tx.commit().await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT created_by FROM sessions WHERE id='session'")
            .fetch_one(&target)
            .await
            .unwrap(),
        "local-user"
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT password_hash FROM users WHERE id='local-user'")
            .fetch_one(&target)
            .await
            .unwrap(),
        "retained"
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM workspace_members")
            .fetch_one(&target)
            .await
            .unwrap(),
        0
    );
    for (table, id, status) in [
        ("sessions", "session", "exited"),
        ("workflow_runs", "run", "error"),
        ("swarms", "swarm", "paused"),
        ("goal_loops", "loop", "paused"),
        ("goal_loop_iterations", "iteration", "error"),
    ] {
        assert_eq!(
            sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(format!(
                "SELECT status FROM {table} WHERE id=?"
            )))
            .bind(id)
            .fetch_one(&target)
            .await
            .unwrap(),
            status
        );
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT enabled FROM scheduled_tasks WHERE id='schedule'")
            .fetch_one(&target)
            .await
            .unwrap(),
        0
    );
    files::publish(
        dir.path(),
        "restored/restored-test/vaults/300/readme.md",
        b"# Restored\nExact user document\n",
    )
    .unwrap();
    let vault = std::sync::Arc::new(otto_vault::VaultEngine::new(target.clone()));
    vault.scan(300).await.unwrap();
    let note = vault.note("ws", 300, "readme.md").await.unwrap();
    assert_eq!(note.raw, "# Restored\nExact user document\n");
}

#[tokio::test]
async fn preview_binding_ignores_unrelated_rows_but_changes_on_import_conflict() {
    let source = otto_state::db::test_pool().await;
    sqlx::query("INSERT INTO settings VALUES('archive-fixture','{\"value\":1}')")
        .execute(&source)
        .await
        .unwrap();
    let mut archive = snapshot(&source).await;
    archive.records.retain(|t, _| t == "settings");
    let target = otto_state::db::test_pool().await;
    let dir = tempfile::tempdir().unwrap();
    async fn signature(
        pool: &otto_state::DbPool,
        dir: &std::path::Path,
        archive: &StateArchive,
    ) -> String {
        let mut tx = pool.begin().await.unwrap();
        let tables = validate_archive(&mut tx, archive).await.unwrap();
        let rows = apply_rows(&mut tx, dir, archive, &tables, "test")
            .await
            .unwrap();
        tx.rollback().await.unwrap();
        rows.target_signature
    }
    let before = signature(&target, dir.path(), &archive).await;
    sqlx::query("INSERT INTO settings VALUES('unrelated-background-update','1')")
        .execute(&target)
        .await
        .unwrap();
    assert_eq!(signature(&target, dir.path(), &archive).await, before);
    sqlx::query("INSERT INTO settings VALUES('archive-fixture','2')")
        .execute(&target)
        .await
        .unwrap();
    assert_ne!(signature(&target, dir.path(), &archive).await, before);
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT value_json FROM settings WHERE key='archive-fixture'"
        )
        .fetch_one(&target)
        .await
        .unwrap(),
        "2"
    );
}

#[tokio::test]
async fn invalid_foreign_keys_roll_back_every_insert_and_permissions_are_rejected() {
    let pool = otto_state::db::test_pool().await;
    let mut archive = snapshot(&pool).await;
    archive.records.clear();
    archive.records.insert("sessions".into(),vec![row(json!({"id":"bad","workspace_id":"missing","title":"bad","kind":"agent","provider":"codex","status":"running","cwd":"/tmp","created_by":"missing","created_at":"now","last_active_at":"now"}))]);
    let dir = tempfile::tempdir().unwrap();
    let mut tx = pool.begin().await.unwrap();
    let tables = validate_archive(&mut tx, &archive).await.unwrap();
    assert!(apply_rows(&mut tx, dir.path(), &archive, &tables, "test")
        .await
        .is_err());
    tx.rollback().await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM sessions WHERE id='bad'")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    archive.records.insert("workspace_members".into(), vec![]);
    let mut conn = pool.acquire().await.unwrap();
    assert!(validate_archive(&mut conn, &archive).await.is_err());
}

#[tokio::test]
async fn credentials_are_removed_by_structure_and_declared_secret_names() {
    let pool = otto_state::db::test_pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let tables = schema::schema(&mut conn).await.unwrap();
    let mut mcp_row = row(
        json!({"id":"mcp","env_json":"{\"NONSTANDARD\":\"env-secret\",\"PUBLIC\":\"keep\"}","headers_json":"{\"X-Custom\":\"header-secret\"}","secret_env_keys":"[\"NONSTANDARD\"]","secret_header_keys":"[\"X-Custom\"]"}),
    );
    schema::sanitize(
        "mcp_servers",
        &tables["mcp_servers"],
        &mut mcp_row,
        &mut BTreeSet::new(),
    );
    let output = serde_json::to_string(&mcp_row).unwrap();
    assert!(!output.contains("env-secret"));
    assert!(!output.contains("header-secret"));
    assert!(output.contains("keep"));
    let mut workflow = row(
        json!({"id":"workflow","graph_json":json!({"nodes":[{"id":"http","params":{"headers":[{"name":"Authorization","value":"Bearer workflow-secret"}],"prompt":"Keep the complete prompt","max_tokens":120,"token_budget":400}}]}).to_string()}),
    );
    schema::sanitize(
        "workflows",
        &tables["workflows"],
        &mut workflow,
        &mut BTreeSet::new(),
    );
    let output = serde_json::to_string(&workflow).unwrap();
    assert!(!output.contains("workflow-secret"));
    assert!(output.contains("Keep the complete prompt"));
    assert!(output.contains("max_tokens"));
    assert!(output.contains("token_budget"));
    let mut config = json!({"mongodb":"mongodb://user:uri-secret@a:27017,b:27017/db?api_key=query-secret&replicaSet=r", "url":"https://user:web-secret@example.test/path?api_key=query-secret&public=yes", "headers":[{"name":"Authorization","value":"Bearer auth-secret"}], "opaque":"keychain:some-ref", "$nested":{"$secret":"ref"},"api_auth":{"type":"api_key","key":"X-Custom","value":"apikey-secret"},"custom_headers":[{"name":"X-API-Key","value":"apikey-header-secret"}]});
    schema::scrub_json(&mut config);
    let output = config.to_string();
    for secret in [
        "uri-secret",
        "web-secret",
        "query-secret",
        "auth-secret",
        "some-ref",
        "apikey-secret",
        "apikey-header-secret",
    ] {
        assert!(!output.contains(secret), "{output}");
    }
    assert!(output.contains("public=yes"));
    assert!(output.contains("replicaSet=r"));
}

#[test]
fn assets_are_exclusive_and_symlinks_cannot_redirect_publish_or_rollback() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    assert!(files::publish(dir.path(), "canvas/scene/canvas.d2", b"a -> b").unwrap());
    assert!(!files::publish(dir.path(), "canvas/scene/canvas.d2", b"replacement").unwrap());
    assert_eq!(
        std::fs::read(dir.path().join("canvas/scene/canvas.d2")).unwrap(),
        b"a -> b"
    );
    files::remove_matching(dir.path(), "canvas/scene/canvas.d2", &digest(b"different")).unwrap();
    assert!(dir.path().join("canvas/scene/canvas.d2").exists());
    std::os::unix::fs::symlink(outside.path(), dir.path().join("linked")).unwrap();
    assert!(files::publish(dir.path(), "linked/private", b"bad").is_err());
    assert!(files::remove_matching(dir.path(), "linked/private", &digest(b"bad")).is_err());
    assert!(!outside.path().join("private").exists());
    files::remove_matching(dir.path(), "canvas/scene/canvas.d2", &digest(b"a -> b")).unwrap();
    assert!(!dir.path().join("canvas/scene/canvas.d2").exists());
    assert!(files::relative("../escape").is_err());
    assert!(files::relative("a//b").is_err());
}

#[test]
fn partial_publication_is_removed_and_manifest_rejects_unsafe_assets() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    assert!(files::publish_using(dir.path(), "product/partial", |file| {
        file.write_all(b"partial")?;
        Err(std::io::Error::other("simulated sync failure"))
    })
    .is_err());
    assert!(!dir.path().join("product/partial").exists());
    let mut archive = StateArchive {
        archive_format: 2,
        schema_version: 0,
        daemon_version: "test".into(),
        snapshot_at: "test".into(),
        records: BTreeMap::new(),
        roots: vec![ArchiveRoot {
            id: "data-library".into(),
            kind: "data".into(),
            owner_id: Some("library".into()),
        }],
        files: vec![ArchiveFile {
            root: "data-library".into(),
            path: "safe.md".into(),
            sha256: digest(b"safe"),
            content_base64: STANDARD.encode(b"safe"),
        }],
        excluded: vec![],
        reconnect: vec![],
    };
    assert!(files::validate_files(&archive).is_ok());
    for path in [
        "../escape",
        "nested/PRIVATE.PEM",
        "nested/.env.production",
        "nested/id_ed25519",
        ".otto-sync/snapshot.json",
    ] {
        archive.files[0].path = path.into();
        assert!(files::validate_files(&archive).is_err(), "{path}");
    }
    archive.files[0].path = "safe.md".into();
    archive.files[0].sha256 = digest(b"tampered");
    assert!(files::validate_files(&archive).is_err());
}

#[test]
fn design_blobs_are_archived_best_effort_and_restore_by_hash() {
    let dir = tempfile::tempdir().unwrap();
    let blobs = dir.path().join(files::DESIGN_BLOBS_DIR);
    std::fs::create_dir_all(&blobs).unwrap();
    let (version, thumb) = (b"version-bytes".as_slice(), b"thumb-bytes".as_slice());
    for bytes in [version, thumb] {
        std::fs::write(blobs.join(digest(bytes)), bytes).unwrap();
    }
    // Not referenced by any row: never archived.
    std::fs::write(blobs.join(".tmp-partial"), b"partial").unwrap();
    let mut records = BTreeMap::new();
    records.insert(
        "design_versions".to_string(),
        vec![
            row(json!({"id": "v1", "blob_sha256": digest(version)})),
            row(json!({"id": "v2", "blob_sha256": "0".repeat(64)})),
        ],
    );
    records.insert(
        "design_artifacts".to_string(),
        vec![
            row(json!({"id": "A", "thumb_blob": digest(thumb)})),
            row(json!({"id": "B", "thumb_blob": null})),
        ],
    );
    let refs = files::design_blob_refs(&records);
    assert_eq!(refs.len(), 3);

    let (mut out, mut excluded, mut total) = (vec![], vec![], 0usize);
    let n =
        files::design_blob_files(dir.path(), &refs, &mut out, &mut excluded, &mut total).unwrap();
    assert_eq!(n, 2);
    assert!(out
        .iter()
        .all(|f| f.root == files::DESIGN_BLOBS_ROOT_ID && f.path == f.sha256));
    assert!(
        excluded.iter().any(|e| e.contains("missing")),
        "{excluded:?}"
    );
    assert!(total > 0);

    // Over the budget: skipped with ONE note, never an error.
    let (mut out2, mut excluded2, mut total2) = (vec![], vec![], MAX_ARCHIVE_BYTES - 1);
    let n = files::design_blob_files(dir.path(), &refs, &mut out2, &mut excluded2, &mut total2)
        .unwrap();
    assert_eq!(n, 0);
    assert!(out2.is_empty());
    assert_eq!(total2, MAX_ARCHIVE_BYTES - 1);
    assert!(
        excluded2.iter().any(|e| e.contains("archive cap")),
        "{excluded2:?}"
    );

    // No blob dir at all: noted, not an error.
    let empty = tempfile::tempdir().unwrap();
    let mut excluded3 = vec![];
    let n =
        files::design_blob_files(empty.path(), &refs, &mut vec![], &mut excluded3, &mut 0).unwrap();
    assert_eq!(n, 0);
    assert!(!excluded3.is_empty());

    // The manifest takes hash-named blobs only; they restore under design/blobs.
    let mut archive = StateArchive {
        archive_format: 2,
        schema_version: 0,
        daemon_version: "test".into(),
        snapshot_at: "test".into(),
        records: BTreeMap::new(),
        roots: vec![files::design_blobs_root()],
        files: out,
        excluded: vec![],
        reconnect: vec![],
    };
    assert!(files::validate_files(&archive).is_ok());
    assert_eq!(
        files::root_relative(&archive.roots[0], "r").unwrap(),
        "design/blobs"
    );
    archive.files[0].path = format!("nested/{}", archive.files[0].sha256);
    assert!(files::validate_files(&archive).is_err());
}

#[test]
fn imported_terminal_history_keeps_its_status() {
    for status in [
        "draft",
        "paused",
        "blocked",
        "succeeded",
        "exhausted",
        "failed",
        "stopped",
    ] {
        let mut record = row(json!({"id":"loop","status":status}));
        schema::inert("goal_loops", &mut record);
        assert_eq!(
            record["status"],
            json!(status),
            "historical goal-loop status {status} must survive restore"
        );
    }
    let mut aborted = row(json!({"id":"swarm","status":"aborted"}));
    schema::inert("swarms", &mut aborted);
    assert_eq!(aborted["status"], "aborted");
    for (table, status) in [
        ("goal_loops", "running"),
        ("swarms", "active"),
        ("swarm_agents", "active"),
    ] {
        let mut record = row(json!({"id":"active","status":status}));
        schema::inert(table, &mut record);
        assert_eq!(record["status"], "paused");
    }
}

#[tokio::test]
async fn export_drops_secret_settings_hashes_and_tokens_portable_or_not() {
    let pool = otto_state::db::test_pool().await;
    for statement in [
        "INSERT INTO settings VALUES('slack_bot_token','\"xoxb-plain\"')",
        "INSERT INTO settings VALUES('openai_api_key','\"sk-plain\"')",
        "INSERT INTO settings VALUES('mailer','{\"smtp\":{\"password\":\"smtp-plain\"}}')",
        "INSERT INTO settings VALUES('default_provider','\"codex-harmless\"')",
        "INSERT INTO users(id,username,password_hash,is_root,created_at) VALUES('u','name','hash-plain',1,'now')",
        "INSERT INTO auth_sessions(id,user_id,token_hash,created_at,expires_at,last_seen_at) VALUES('login','u','session-hash-plain','now','later','now')",
        "INSERT INTO auth_sessions(id,user_id,token_hash,created_at,expires_at,last_seen_at,kind,label,token_prefix) VALUES('api','u','api-hash-plain','now','later','now','api','ci','otto_plain')",
    ] {
        sqlx::query(statement).execute(&pool).await.unwrap();
    }
    for portable in [false, true] {
        let archive = snapshot_with(&pool, portable).await;
        let text = serde_json::to_string(&archive).unwrap();
        for raw in [
            "xoxb-plain",
            "sk-plain",
            "smtp-plain",
            "hash-plain",
            "session-hash-plain",
            "api-hash-plain",
        ] {
            assert!(!text.contains(raw), "portable={portable}: {raw} leaked");
        }
        assert!(
            text.contains("codex-harmless"),
            "portable={portable}: a harmless setting must survive"
        );
        assert!(!archive.records.contains_key("auth_sessions"));
    }
}

/// backend-performance-3-03: rows come out in primary-key order from SQL (the
/// old in-memory sort compared re-serialized JSON, so id 10 sorted before 2).
#[tokio::test]
async fn exported_rows_follow_the_primary_key() {
    let pool = otto_state::db::test_pool().await;
    for statement in [
        "INSERT INTO workspaces(id,name,root_path,created_at) VALUES('ws','Test','/r','now')",
        "INSERT INTO vaults(id,ws_id,name,root_path,created_at) VALUES(10,'ws','Ten','/v10','now')",
        "INSERT INTO vaults(id,ws_id,name,root_path,created_at) VALUES(2,'ws','Two','/v2','now')",
    ] {
        sqlx::query(statement).execute(&pool).await.unwrap();
    }
    let archive = snapshot(&pool).await;
    let ids: Vec<i64> = archive.records["vaults"]
        .iter()
        .filter_map(|r| r.get("id").and_then(Value::as_i64))
        .collect();
    assert_eq!(ids, vec![2, 10]);
}

/// Composer drafts past their 30 days (`updated_at` is unix seconds) are
/// left out of the export.
#[tokio::test]
async fn expired_composer_drafts_are_not_exported() {
    let pool = otto_state::db::test_pool().await;
    let mut conn = pool.acquire().await.unwrap();
    sqlx::query("PRAGMA foreign_keys = OFF")
        .execute(&mut *conn)
        .await
        .unwrap();
    let now = chrono::Utc::now().timestamp();
    for (session, at) in [("fresh", now), ("expired", now - 31 * 86_400)] {
        sqlx::query(
            "INSERT INTO runtime_composer_drafts(user_id,workspace_id,session_id,payload_json,updated_at) VALUES('u','ws',?,'{}',?)",
        )
        .bind(session)
        .bind(at)
        .execute(&mut *conn)
        .await
        .unwrap();
    }
    let rows = schema::read_rows(&mut conn, "runtime_composer_drafts")
        .await
        .unwrap();
    let kept: Vec<&str> = rows
        .iter()
        .filter_map(|r| r.get("session_id").and_then(Value::as_str))
        .collect();
    assert_eq!(kept, vec!["fresh"]);
}

/// data-integrity-6-03: a custom default MCP profile, an edited preset and a
/// session naming the custom profile all survive a restore onto a fresh
/// install — the seeded presets merge instead of conflicting, and the
/// session does not widen to Full.
#[tokio::test]
async fn mcp_profiles_restore_onto_a_fresh_install_with_their_default() {
    let source = otto_state::db::test_pool().await;
    fixture(&source).await;
    let profiles = otto_state::McpProfileRepo::new(source.clone());
    let custom = profiles
        .create(
            &otto_state::McpProfileFields {
                name: "Reviewers".into(),
                description: "PR tools only".into(),
                all_tools: false,
                groups: vec!["git".into()],
                include_tools: vec![],
                exclude_tools: vec![],
            },
            Some("old-user"),
        )
        .await
        .unwrap();
    profiles.set_default(&custom.id).await.unwrap();
    profiles
        .update(
            "cloud",
            &otto_state::McpProfileFields {
                name: "Cloud".into(),
                description: "AWS only here".into(),
                all_tools: false,
                groups: vec!["aws".into()],
                include_tools: vec![],
                exclude_tools: vec![],
            },
        )
        .await
        .unwrap();
    sqlx::query("UPDATE sessions SET meta_json=json_object('mcp_profiles',json_array(?)) WHERE id='session'")
        .bind(&custom.id)
        .execute(&source)
        .await
        .unwrap();
    let archive = snapshot(&source).await;
    assert!(archive.records.contains_key("mcp_profiles"));

    let target = otto_state::db::test_pool().await;
    let dir = tempfile::tempdir().unwrap();
    let mut tx = target.begin().await.unwrap();
    let tables = validate_archive(&mut tx, &archive).await.unwrap();
    let applied = apply_rows(&mut tx, dir.path(), &archive, &tables, "restored-test")
        .await
        .unwrap();
    assert!(
        !applied
            .conflicts
            .iter()
            .any(|c| c.location.starts_with("mcp_profiles/")),
        "seeded presets merge, never conflict: {:?}",
        applied.conflicts
    );
    tx.commit().await.unwrap();

    let restored = otto_state::McpProfileRepo::new(target.clone());
    assert_eq!(restored.get(&custom.id).await.unwrap().name, "Reviewers");
    assert_eq!(restored.default_profile().await.unwrap().id, custom.id);
    let defaults: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM mcp_profiles WHERE is_default = 1")
            .fetch_one(&target)
            .await
            .unwrap();
    assert_eq!(defaults, 1, "exactly one default");
    assert_eq!(
        restored.get("cloud").await.unwrap().description,
        "AWS only here",
        "the edit to an untouched preset is restored"
    );
    let meta: String = sqlx::query_scalar("SELECT meta_json FROM sessions WHERE id='session'")
        .fetch_one(&target)
        .await
        .unwrap();
    let named: Vec<String> = serde_json::from_str::<Value>(&meta).unwrap()["mcp_profiles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    let resolved = restored.resolve(&named).await.unwrap();
    assert_eq!(resolved.len(), 1);
    assert_eq!(resolved[0].id, custom.id, "the session keeps its narrowing");
    assert!(!resolved[0].all_tools);
}

#[tokio::test]
async fn ide_tables_scrub_credentials_and_enforce_portable_export_rules() {
    use sqlx::Row;

    let source = otto_state::db::test_pool().await;
    fixture(&source).await;
    let mut conn = source.acquire().await.unwrap();
    let tables = schema::schema(&mut conn).await.unwrap();

    // Every core IDE configuration table is present and included in portable
    // exports (while any non-allowlisted runtime/cache `ide_*` table stays
    // excluded in portable mode).
    let allowlisted_ide = [
        "ide_project_environments",
        "ide_run_configs",
        "ide_local_sdks",
        "ide_named_projects",
    ];
    for t in allowlisted_ide {
        assert!(tables.contains_key(t), "expected IDE table {t} in schema");
        assert!(!schema::excluded_table(t, false), "{t} full export");
        assert!(!schema::excluded_table(t, true), "{t} portable export");
    }
    for t in tables.keys().filter(|t| t.starts_with("ide_")) {
        let should_include_portable = allowlisted_ide.contains(&t.as_str());
        assert_eq!(
            !schema::excluded_table(t, true),
            should_include_portable,
            "portable exclusion mismatch for {t}"
        );
    }

    async fn insert_ide_seed(
        conn: &mut sqlx::SqliteConnection,
        table: &str,
        spec: &schema::TableSpec,
        overrides: Value,
    ) {
        let ddl: String = sqlx::query_scalar(
            "SELECT COALESCE(sql, '') FROM sqlite_master WHERE type='table' AND name=?",
        )
        .bind(table)
        .fetch_one(&mut *conn)
        .await
        .unwrap();
        let check_literal = |col: &str| -> Option<String> {
            for pat in [format!("CHECK ({col} IN ('"), format!("CHECK({col} IN ('")] {
                if let Some(rest) = ddl.split(&pat).nth(1) {
                    if let Some((lit, _)) = rest.split_once('\'') {
                        return Some(lit.to_owned());
                    }
                }
            }
            None
        };
        let pragma = sqlx::query(sqlx::AssertSqlSafe(format!(
            "PRAGMA table_info({})",
            schema::quoted(table)
        )))
        .fetch_all(&mut *conn)
        .await
        .unwrap();
        let mut seed = ArchiveRow::new();
        let map = overrides.as_object().unwrap();
        for col in pragma {
            let name: String = col.get("name");
            let notnull: i64 = col.get("notnull");
            let pk: i64 = col.get("pk");
            let has_default = col
                .try_get::<Option<String>, _>("dflt_value")
                .unwrap()
                .is_some();
            if let Some(v) = map.get(&name) {
                seed.insert(name, v.clone());
            } else if spec.user_columns.contains(&name) {
                seed.insert(name, json!("old-user"));
            } else if name == "workspace_id" {
                seed.insert(name, json!("ws"));
            } else if (notnull != 0 || pk > 0) && !has_default {
                let col_type: String = col.get("type");
                let val = if let Some(lit) = check_literal(&name) {
                    json!(lit)
                } else if col_type.to_ascii_uppercase().contains("INT") {
                    json!(1)
                } else if name.ends_with("_json") {
                    json!("{}")
                } else if name == "language" {
                    json!("rust")
                } else if name == "kind" {
                    json!("shell")
                } else {
                    json!(format!("{table}-seed-{name}"))
                };
                seed.insert(name, val);
            }
        }
        assert!(
            schema::insert_row(conn, table, spec, &seed).await.unwrap(),
            "seed row insert for {table}"
        );
    }

    let env_vars = json!([
        {
            "key": "DB_SECRET",
            "value": "raw-keychain-value-1",
            "secret": true,
            "secret_ref": "keychain:ide/db-secret"
        },
        {
            "key": "OPENAI_API_KEY",
            "value": "sk-inline-secret-2",
            "secret": false
        },
        {
            "key": "DATABASE_URL",
            "value": "postgres://app:url-secret-3@db.internal:5432/main?token=query-secret-4&sslmode=disable",
            "secret": false
        },
        {
            "key": "__otto_module_sdks__",
            "value": "{\"rust\":\"stable-aarch64\"}",
            "secret": false
        },
        {
            "key": "RUST_LOG",
            "value": "info",
            "secret": false
        }
    ]);
    insert_ide_seed(
        &mut conn,
        "ide_project_environments",
        &tables["ide_project_environments"],
        json!({
            "project_key": "local:/external/repo",
            "env_vars_json": env_vars.to_string(),
        }),
    )
    .await;

    insert_ide_seed(
        &mut conn,
        "ide_run_configs",
        &tables["ide_run_configs"],
        json!({
            "id": "rc-main",
            "project_key": "local:/external/repo",
            "name": "API Server",
            "command": "PASSWORD=env_pw_5 API_KEY=\"env_key_6\" SECRET='env_sec_7' curl -H 'Authorization: Bearer bearer_tok_8' https://alice:url_pw_9@api.example.test/v1 --password=flag_pw_10 --token flag_tok_11 && mysql -u root -p short_pw_12 && cargo run -p demo-bin -- --port 8080",
            "before_launch": json!([
                {"kind": "shell", "command": "GITHUB_TOKEN=gh_sec_13 ./prep.sh --api-key=ak_sec_14 -p prep_pw_15"}
            ]).to_string(),
            "env_json": json!({"SERVICE_TOKEN": "json_env_tok_16", "PORT": "8080"}).to_string(),
        }),
    )
    .await;

    insert_ide_seed(
        &mut conn,
        "ide_run_configs",
        &tables["ide_run_configs"],
        json!({
            "id": "rc-plain-before",
            "project_key": "local:/external/repo",
            "name": "Worker",
            "command": "mkdir -p target/out && ./worker",
            "before_launch": "TOKEN=plain_tok_17 ./auth.sh https://bob:plain_pw_18@registry.example.test",
        }),
    )
    .await;

    insert_ide_seed(
        &mut conn,
        "ide_local_sdks",
        &tables["ide_local_sdks"],
        json!({"id": "sdk-rust-1", "name": "Rust Stable", "path": "/toolchains/rust"}),
    )
    .await;

    insert_ide_seed(
        &mut conn,
        "ide_named_projects",
        &tables["ide_named_projects"],
        json!({"id": "proj-1", "name": "External Repo", "root_path": "/external/repo"}),
    )
    .await;
    drop(conn);

    let archive = snapshot_with(&source, true).await;
    for t in allowlisted_ide {
        assert!(
            archive.records.get(t).is_some_and(|rows| !rows.is_empty()),
            "portable archive should carry seeded rows for {t}"
        );
    }

    let serialized = serde_json::to_string(&archive).unwrap();
    for secret in [
        "raw-keychain-value-1",
        "keychain:ide/db-secret",
        "sk-inline-secret-2",
        "url-secret-3",
        "query-secret-4",
        "env_pw_5",
        "env_key_6",
        "env_sec_7",
        "bearer_tok_8",
        "url_pw_9",
        "flag_pw_10",
        "flag_tok_11",
        "short_pw_12",
        "gh_sec_13",
        "ak_sec_14",
        "prep_pw_15",
        "json_env_tok_16",
        "plain_tok_17",
        "plain_pw_18",
    ] {
        assert!(
            !serialized.contains(secret),
            "portable archive leaked {secret}: {serialized}"
        );
    }

    // Non-secret SDK metadata, non-secret env vars, and benign `-p` flags (`cargo run -p`, `mkdir -p`) survive intact.
    assert!(serialized.contains("__otto_module_sdks__"));
    assert!(serialized.contains("stable-aarch64"));
    assert!(serialized.contains("sslmode=disable"));
    assert!(serialized.contains("cargo run -p demo-bin -- --port 8080"));
    assert!(serialized.contains("mkdir -p target/out && ./worker"));

    // Verify exact structure of scrubbed `ide_project_environments` entries.
    let env_row = &archive.records["ide_project_environments"][0];
    let parsed_entries: Vec<Value> =
        serde_json::from_str(env_row["env_vars_json"].as_str().unwrap()).unwrap();
    let by_key = |k: &str| {
        parsed_entries
            .iter()
            .find(|e| e["key"].as_str() == Some(k))
            .unwrap_or_else(|| panic!("missing env entry {k}"))
    };
    assert!(by_key("DB_SECRET")["value"].is_null());
    assert!(by_key("DB_SECRET")["secret_ref"].is_null());
    assert_eq!(by_key("OPENAI_API_KEY")["value"], json!(""));
    assert_eq!(
        by_key("__otto_module_sdks__")["value"],
        json!("{\"rust\":\"stable-aarch64\"}")
    );
    assert_eq!(by_key("RUST_LOG")["value"], json!("info"));

    assert!(
        archive
            .reconnect
            .iter()
            .any(|m| m.starts_with("ide_project_environments/")),
        "expected reconnect notice for ide_project_environments: {:?}",
        archive.reconnect
    );
    assert!(
        archive
            .reconnect
            .iter()
            .any(|m| m.starts_with("ide_run_configs/")),
        "expected reconnect notice for ide_run_configs: {:?}",
        archive.reconnect
    );
}

#[tokio::test]
async fn phone_device_and_pairing_credential_tables_are_excluded_from_full_export() {
    assert!(schema::excluded_table("phone_devices", false));
    assert!(schema::excluded_table("phone_devices", true));
    assert!(schema::excluded_table("phone_pairings", false));
    assert!(schema::excluded_table("phone_pairings", true));

    let pool = otto_state::db::test_pool().await;
    let user_id = "u-phone-test";
    let now = "2026-01-01T00:00:00Z";
    sqlx::query(
        "INSERT INTO users (id, username, display_name, password_hash, is_root, disabled, created_at)
         VALUES (?, 'owner', 'Owner', 'hash', 1, 0, ?)",
    )
    .bind(user_id)
    .bind(now)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO phone_pairings (id, user_id, code_hash, status, confirm_code, created_at, expires_at)
         VALUES ('pair-1', ?, 'secret-code-hash', 'waiting', '123456', ?, '2026-01-02T00:00:00Z')",
    )
    .bind(user_id)
    .bind(now)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO phone_devices (id, user_id, token_hash, token_prefix, name, created_at, last_seen_at, expires_at, idle_expires_at)
         VALUES ('dev-1', ?, 'secret-device-token-hash', 'otto_ph', 'iPhone', ?, ?, '2026-06-01T00:00:00Z', '2026-02-01T00:00:00Z')",
    )
    .bind(user_id)
    .bind(now)
    .bind(now)
    .execute(&pool)
    .await
    .unwrap();

    let archive = snapshot(&pool).await;
    assert!(!archive.records.contains_key("phone_devices"));
    assert!(!archive.records.contains_key("phone_pairings"));
    let serialized = serde_json::to_string(&archive).unwrap();
    assert!(!serialized.contains("secret-code-hash"));
    assert!(!serialized.contains("secret-device-token-hash"));
}

#[tokio::test]
async fn copy_only_restore_requires_fresh_preview_and_keeps_unselected_data() {
    let pool = otto_state::db::test_pool().await;
    let dir = tempfile::tempdir().unwrap();
    let ctx = ServerCtx::for_tests(&pool, dir.path()).await;
    let library = dir.path().join("library");
    std::fs::create_dir_all(&library).unwrap();
    std::fs::write(library.join("original.md"), b"keep").unwrap();
    sqlx::query("INSERT INTO workspaces(id,name,root_path,created_at) VALUES('copy-test','Retained','/untouched','now')")
        .execute(&pool).await.unwrap();
    let mut archive = snapshot(&pool).await;
    archive.records.clear();
    archive.schema_version = 310;
    archive.daemon_version = "0.8.4".into();
    archive.roots = vec![ArchiveRoot {
        id: "data-library".into(),
        kind: "data".into(),
        owner_id: Some("library".into()),
    }];
    archive.files = vec![ArchiveFile {
        root: "data-library".into(),
        path: "Recovered/First.md".into(),
        sha256: digest(b"selected"),
        content_base64: STANDARD.encode(b"selected"),
    }];
    let preview = |token| RestoreOptions {
        conflicts: ConflictPolicy::Abort,
        preview_token: token,
        confirm: true,
    };
    let first = preview_restore(&ctx, &archive, ConflictPolicy::Abort)
        .await
        .unwrap();
    assert!(first.can_restore);
    assert!(!library.join("Recovered/First.md").exists());
    archive.files[0].path = "Recovered/Renamed.md".into();
    assert!(
        restore_snapshot(&ctx, &archive, preview(first.preview_token))
            .await
            .is_err()
    );
    let copy = library.join("Recovered/Renamed.md");
    assert!(!copy.exists());
    let fresh = preview_restore(&ctx, &archive, ConflictPolicy::Abort)
        .await
        .unwrap();
    assert_eq!((fresh.record_count, fresh.file_count), (0, 1));
    let result = restore_snapshot(&ctx, &archive, preview(fresh.preview_token))
        .await
        .unwrap();
    assert_eq!((result.records_inserted, result.files_restored), (0, 1));
    assert_eq!(std::fs::read(copy).unwrap(), b"selected");
    assert_eq!(std::fs::read(library.join("original.md")).unwrap(), b"keep");
    let retained: String =
        sqlx::query_scalar("SELECT root_path FROM workspaces WHERE id='copy-test'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(retained, "/untouched");
}

#[tokio::test]
async fn conflict_preview_caps_differences_at_100_and_keeps_live_rows() {
    let pool = otto_state::db::test_pool().await;
    let dir = tempfile::tempdir().unwrap();
    let ctx = ServerCtx::for_tests(&pool, dir.path()).await;
    let mut archive = snapshot(&pool).await;
    archive.records.clear();
    let mut incoming = vec![];
    for i in 0..101 {
        let id = format!("conflict-{i}");
        sqlx::query(
            "INSERT INTO workspaces(id,name,root_path,created_at) VALUES(?,'Local','/live','now')",
        )
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
        incoming.push(row(
            json!({"id":id,"name":"Incoming","root_path":"/archive","created_at":"now"}),
        ));
    }
    archive.records.insert("workspaces".into(), incoming);
    let preview = preview_restore(&ctx, &archive, ConflictPolicy::SkipExisting)
        .await
        .unwrap();
    assert!(preview.can_restore);
    assert_eq!(preview.conflicts.len(), 101);
    assert!(preview.conflicts[..100]
        .iter()
        .all(|c| c.differences.len() == 1));
    assert!(preview.conflicts[100].differences.is_empty());
    let retained: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM workspaces WHERE name='Local' AND root_path='/live'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(retained, 101);
}
