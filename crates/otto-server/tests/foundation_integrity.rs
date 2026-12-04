//! Regression coverage for atomic access changes and portable restore safety.
use axum::{body::Body, http::Request, routing::put, Extension, Router};
use otto_core::auth::AuthUser;
use otto_server::{state_archive::*, ServerCtx};
use otto_state::{DbPool, UsersRepo};
use tower::ServiceExt;

#[tokio::test]
async fn safety_posture_distinguishes_saved_configuration_from_bound_listener() {
    let pool = pool().await;
    seed(&pool).await;
    sqlx::query(
        "INSERT INTO settings VALUES('network_listener','{\"enabled\":true,\"port\":7799}')",
    )
    .execute(&pool)
    .await
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let ctx = ServerCtx::for_tests(&pool, dir.path()).await;
    let owner = UsersRepo::new(pool).get(&"owner".into()).await.unwrap();
    let response = otto_server::routes::audit::posture(
        axum::extract::State(ctx),
        otto_server::auth::CurrentUser(owner),
    )
    .await
    .unwrap()
    .0;
    assert!(
        !response.network_listener,
        "saving enabled does not bind a listener"
    );
    assert!(response.loopback_only);
    assert!(response.network_listener_restart_required);
}

async fn pool() -> DbPool {
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(
            sqlx::sqlite::SqliteConnectOptions::new()
                .in_memory(true)
                .foreign_keys(true),
        )
        .await
        .unwrap();
    otto_state::migrator().run(&pool).await.unwrap();
    pool.into()
}

async fn seed(pool: &DbPool) {
    for sql in [
        "INSERT INTO users(id,username,password_hash,is_root,created_at) VALUES('owner','owner','unused',1,'2026-10-08T00:00:00Z')",
        "INSERT INTO workspaces(id,name,root_path,created_at) VALUES('ws','Test','/external/repo','2026-10-08T00:00:00Z')",
        "INSERT INTO workspace_members VALUES('ws','owner','admin')",
    ] { sqlx::query(sql).execute(pool).await.unwrap(); }
}

#[tokio::test]
async fn failed_membership_replacement_preserves_existing_members() {
    let pool = pool().await;
    seed(&pool).await;
    let dir = tempfile::tempdir().unwrap();
    let ctx = ServerCtx::for_tests(&pool, dir.path()).await;
    let owner = UsersRepo::new(pool.clone())
        .get(&"owner".into())
        .await
        .unwrap();
    let app = Router::new()
        .route(
            "/workspaces/{id}/members",
            put(otto_server::routes::workspaces::set_members),
        )
        .layer(Extension(AuthUser(owner)))
        .with_state(ctx);
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/workspaces/ws/members")
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"members":[{"user_id":"nonexistent","role":"editor"}]}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::BAD_REQUEST);
    let members: Vec<(String, String)> = sqlx::query_as(
        "SELECT user_id,role FROM workspace_members WHERE workspace_id='ws' ORDER BY user_id",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        members,
        vec![("owner".into(), "admin".into())],
        "failed PUT must leave prior access intact"
    );
    for (body, expected) in [
        (
            r#"{"members":[{"user_id":"owner","role":"editor"},{"user_id":"owner","role":"admin"}]}"#,
            axum::http::StatusCode::BAD_REQUEST,
        ),
        (
            r#"{"members":[{"user_id":"owner","role":"editor"}]}"#,
            axum::http::StatusCode::OK,
        ),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/workspaces/ws/members")
                    .header("content-type", "application/json")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
        let role: String = sqlx::query_scalar(
            "SELECT role FROM workspace_members WHERE workspace_id='ws' AND user_id='owner'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            role,
            if expected.is_success() {
                "editor"
            } else {
                "admin"
            }
        );
    }
}

#[tokio::test]
async fn portable_archive_with_session_attached_canvas_restores_on_fresh_profile() {
    let source = pool().await;
    seed(&source).await;
    for sql in [
        "INSERT INTO sessions(id,workspace_id,kind,provider,title,status,cwd,created_by,created_at,last_active_at) VALUES('session','ws','agent','codex','Session','exited','/external/repo','owner','2026-10-08T00:00:00Z','2026-10-08T00:00:00Z')",
        "INSERT INTO canvas_scenes(id,workspace_id,title,doc_json,created_by,created_at,updated_at) VALUES('scene','ws','Scene','{}','owner','2026-10-08T00:00:00Z','2026-10-08T00:00:00Z')",
        "INSERT INTO canvas_scene_refs VALUES('scene','session','ws','owner','2026-10-08T00:00:00Z')",
    ] { sqlx::query(sql).execute(&source).await.unwrap(); }
    let source_dir = tempfile::tempdir().unwrap();
    let source_ctx = ServerCtx::for_tests(&source, source_dir.path()).await;
    let archive = build_snapshot(
        &source_ctx,
        SnapshotOptions {
            portable: true,
            include_files: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(archive.records["canvas_scenes"].len(), 1);
    assert!(!archive.records.contains_key("sessions"));
    assert!(!archive.records.contains_key("canvas_scene_refs"));
    let full = build_snapshot(
        &source_ctx,
        SnapshotOptions {
            portable: false,
            include_files: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(full.records["canvas_scene_refs"].len(), 1);
    let target = pool().await;
    let target_dir = tempfile::tempdir().unwrap();
    let target_ctx = ServerCtx::for_tests(&target, target_dir.path()).await;
    // Older portable exports carried orphan references. Reject them explicitly
    // instead of silently losing links; preview must leave the target untouched.
    let mut old_portable = archive.clone();
    old_portable.records.insert(
        "canvas_scene_refs".into(),
        full.records["canvas_scene_refs"].clone(),
    );
    let old_preview = preview_restore(&target_ctx, &old_portable, ConflictPolicy::Abort)
        .await
        .unwrap();
    assert!(!old_preview.can_restore);
    assert!(old_preview
        .warnings
        .iter()
        .any(|w| w.contains("canvas_scene_refs")));
    let preview = preview_restore(&target_ctx, &archive, ConflictPolicy::Abort)
        .await
        .unwrap();
    assert!(
        preview.can_restore,
        "exported portable archive must restore: {:?}",
        preview.warnings
    );
    restore_snapshot(
        &target_ctx,
        &archive,
        RestoreOptions {
            conflicts: ConflictPolicy::Abort,
            preview_token: preview.preview_token,
            confirm: true,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM canvas_scenes WHERE id='scene'")
            .fetch_one(&target)
            .await
            .unwrap(),
        1
    );
    let full_target = pool().await;
    let full_dir = tempfile::tempdir().unwrap();
    let full_ctx = ServerCtx::for_tests(&full_target, full_dir.path()).await;
    let preview = preview_restore(&full_ctx, &full, ConflictPolicy::Abort)
        .await
        .unwrap();
    assert!(preview.can_restore, "{:?}", preview.warnings);
    restore_snapshot(
        &full_ctx,
        &full,
        RestoreOptions {
            conflicts: ConflictPolicy::Abort,
            preview_token: preview.preview_token,
            confirm: true,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM canvas_scene_refs WHERE session_id='session'"
        )
        .fetch_one(&full_target)
        .await
        .unwrap(),
        1
    );
}

#[tokio::test]
async fn restored_archive_does_not_activate_mcp_auto_approval() {
    let source = pool().await;
    seed(&source).await;
    sqlx::query("INSERT INTO mcp_auto_approve_rules(id,name,enabled,scope,target_kind,target,allow_irreversible,created_by,created_at,updated_at) VALUES('rule','Merge permission',1,'global','tool','merge_pr',1,'owner','2026-10-08T00:00:00Z','2026-10-08T00:00:00Z')").execute(&source).await.unwrap();
    let source_dir = tempfile::tempdir().unwrap();
    let source_ctx = ServerCtx::for_tests(&source, source_dir.path()).await;
    let mut archive = build_snapshot(
        &source_ctx,
        SnapshotOptions {
            portable: false,
            include_files: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        archive.records["mcp_auto_approve_rules"][0]["enabled"],
        serde_json::json!(0)
    );
    // Archives from older builds retained active rules: import must sanitize too.
    archive.records.get_mut("mcp_auto_approve_rules").unwrap()[0]
        .insert("enabled".into(), serde_json::json!(1));
    let target = pool().await;
    let target_dir = tempfile::tempdir().unwrap();
    let target_ctx = ServerCtx::for_tests(&target, target_dir.path()).await;
    let preview = preview_restore(&target_ctx, &archive, ConflictPolicy::Abort)
        .await
        .unwrap();
    assert!(preview.can_restore, "{:?}", preview.warnings);
    restore_snapshot(
        &target_ctx,
        &archive,
        RestoreOptions {
            conflicts: ConflictPolicy::Abort,
            preview_token: preview.preview_token,
            confirm: true,
        },
    )
    .await
    .unwrap();
    let active = otto_state::McpAutoApproveRepo::new(target.clone())
        .list_applicable(None, None)
        .await
        .unwrap();
    assert!(
        active.is_empty(),
        "restore must require renewed approval, found {active:?}"
    );
}

#[tokio::test]
async fn restore_preserves_workspace_flow_preset_override() {
    let source = pool().await;
    seed(&source).await;
    let source_dir = tempfile::tempdir().unwrap();
    let source_ctx = ServerCtx::for_tests(&source, source_dir.path()).await;
    source_ctx.flows.seed_presets().await.unwrap();
    // Insert a workspace-scoped builtin override in source (created_at == updated_at, builtin = 1).
    let ts = "2026-10-08T00:00:00Z";
    sqlx::query(
        "INSERT INTO thread_flow_presets(id,workspace_id,name,description,category,icon,shortcut,builtin,config_json,created_by,created_at,updated_at)
         VALUES('ws-override','ws','Archive Override','from archive','feature','split','/arch',1,'{}','owner',?,?)",
    )
    .bind(ts)
    .bind(ts)
    .execute(&source)
    .await
    .unwrap();
    let archive = build_snapshot(
        &source_ctx,
        SnapshotOptions {
            portable: false,
            include_files: false,
        },
    )
    .await
    .unwrap();

    // Target has its own seeded global builtins PLUS a different local workspace override with the same id.
    let target = pool().await;
    seed(&target).await;
    let target_dir = tempfile::tempdir().unwrap();
    let target_ctx = ServerCtx::for_tests(&target, target_dir.path()).await;
    target_ctx.flows.seed_presets().await.unwrap();
    sqlx::query(
        "INSERT INTO thread_flow_presets(id,workspace_id,name,description,category,icon,shortcut,builtin,config_json,created_by,created_at,updated_at)
         VALUES('ws-override','ws','Local Custom Name','kept locally','feature','split','/local',1,'{}','owner',?,?)",
    )
    .bind(ts)
    .bind(ts)
    .execute(&target)
    .await
    .unwrap();

    // Under SkipExisting, the local workspace override must NOT be overwritten.
    let preview = preview_restore(&target_ctx, &archive, ConflictPolicy::SkipExisting)
        .await
        .unwrap();
    assert!(preview.can_restore);
    assert!(
        preview
            .conflicts
            .iter()
            .any(|c| c.location.starts_with("thread_flow_presets/")
                && c.location.contains("ws-override")),
        "workspace override must go through normal conflict handling, not builtin merge: {:?}",
        preview.conflicts
    );
    restore_snapshot(
        &target_ctx,
        &archive,
        RestoreOptions {
            conflicts: ConflictPolicy::SkipExisting,
            preview_token: preview.preview_token,
            confirm: true,
        },
    )
    .await
    .unwrap();
    let name: String =
        sqlx::query_scalar("SELECT name FROM thread_flow_presets WHERE id='ws-override'")
            .fetch_one(&target)
            .await
            .unwrap();
    assert_eq!(name, "Local Custom Name");
}
