use super::*;
use otto_core::domain::{Capability, Feature};
use otto_state::WorkflowsRepo;

#[tokio::test]
async fn search_respects_each_sources_feature_grant() {
    let pool = otto_state::db::test_pool().await;
    let dir = tempfile::tempdir().unwrap();
    sqlx::query("INSERT INTO users(id,username,password_hash,is_root,created_at) VALUES('reader','reader','unused',0,'2026-10-08T00:00:00Z')")
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO workspaces(id,name,root_path,created_at) VALUES('ws','Fixture',?,'2026-10-08T00:00:00Z')")
        .bind(dir.path().to_str().unwrap()).execute(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO workspace_members(workspace_id,user_id,role) VALUES('ws','reader','viewer')",
    )
    .execute(&pool)
    .await
    .unwrap();
    let user = otto_state::UsersRepo::new(pool.clone())
        .get(&"reader".into())
        .await
        .unwrap();
    let grants = otto_state::GrantsRepo::new(pool.clone());
    grants
        .set_grants(
            &user.id,
            &[
                (Feature::Agents, Capability::View),
                (Feature::Workflows, Capability::None),
            ],
        )
        .await
        .unwrap();
    let wf = WorkflowsRepo::new(pool.clone())
        .create(
            &"ws".into(),
            "Sensitive workflow",
            "",
            "",
            &Default::default(),
            &user.id,
        )
        .await
        .unwrap();
    sqlx::query("INSERT INTO users(id,username,password_hash,is_root,created_at) VALUES('other','other','unused',0,'2026-10-08T00:00:00Z')").execute(&pool).await.unwrap();
    let memories = MemoriesRepo::new(pool.clone());
    let mut ids = vec![];
    for (title, visibility, creator) in [
        ("Sensitive shared", "shared", "other"),
        ("Sensitive private", "private", "other"),
        ("Sensitive owned", "private", "reader"),
    ] {
        let new = serde_json::from_value(serde_json::json!({"scope":"workspace","kind":"note","title":title,"body":title,"source_kind":"manual","visibility":visibility})).unwrap();
        ids.push(memories.create("ws", creator, new).await.unwrap().id);
    }
    let ctx = ServerCtx::for_tests(&pool, dir.path()).await;
    let read = |user| {
        search(
            Path("ws".into()),
            State(ctx.clone()),
            CurrentUser(user),
            Query(SearchParams {
                q: "Sensitive".into(),
            }),
        )
    };
    let hidden = read(user.clone()).await.unwrap().0;
    assert!(
        !hidden.iter().any(|h| h.id == wf.id),
        "Agents View cannot reveal denied Workflows metadata"
    );
    assert!(
        hidden.iter().all(|h| !ids.contains(&h.id)),
        "denied Product source hides even owned/shared memory titles"
    );
    grants
        .set_grants(
            &user.id,
            &[
                (Feature::Agents, Capability::View),
                (Feature::Workflows, Capability::View),
                (Feature::Product, Capability::View),
            ],
        )
        .await
        .unwrap();
    let visible = read(user.clone()).await.unwrap().0;
    assert!(visible.iter().any(|h| h.id == wf.id));
    assert!(
        visible.iter().any(|h| h.id == ids[0]),
        "shared memory is visible"
    );
    assert!(
        !visible.iter().any(|h| h.id == ids[1]),
        "foreign private memory title is hidden"
    );
    assert!(
        visible.iter().any(|h| h.id == ids[2]),
        "owned private memory remains visible"
    );
    let mut root = user;
    root.is_root = true;
    let root_rows = read(root).await.unwrap().0;
    assert!(root_rows.iter().any(|h| h.id == wf.id));
    assert!(
        root_rows.iter().any(|h| h.id == ids[1]),
        "root retains existing visibility bypass"
    );
}

#[tokio::test]
async fn search_skips_vault_snippet_disk_reads_and_parallelizes_api_requests() {
    let pool = otto_state::db::test_pool().await;
    let dir = tempfile::tempdir().unwrap();
    let vault_dir = dir.path().join("vault");
    std::fs::create_dir_all(&vault_dir).unwrap();
    std::fs::write(
        vault_dir.join("runbook.md"),
        "# Deploy Playbook\n\nContains distinctive_cmdk_token for FTS matching.\n",
    )
    .unwrap();

    sqlx::query(
        "INSERT INTO users(id,username,password_hash,is_root,created_at) \
         VALUES('root','root','unused',1,'2026-10-08T00:00:00Z')",
    )
    .execute(&pool)
    .await
    .unwrap();
    for ws in ["ws1", "ws2", "ws3"] {
        sqlx::query(
            "INSERT INTO workspaces(id,name,root_path,created_at) \
             VALUES(?,?,?,'2026-10-08T00:00:00Z')",
        )
        .bind(ws)
        .bind(ws)
        .bind(dir.path().to_str().unwrap())
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO api_requests(id,workspace_id,name,method,url,position,created_at,updated_at) \
             VALUES(?,?,?,'GET','https://example.test/distinctive_cmdk_token',0,'2026-10-08T00:00:00Z','2026-10-08T00:00:00Z')",
        )
        .bind(format!("req-{ws}"))
        .bind(ws)
        .bind(format!("distinctive_cmdk_token {ws}"))
        .execute(&pool)
        .await
        .unwrap();
    }

    let ctx = ServerCtx::for_tests(&pool, dir.path()).await;
    let vault = ctx
        .vault
        .register(
            "ws1",
            "Docs",
            Some(vault_dir.to_str().unwrap().to_string()),
            false,
        )
        .await
        .unwrap();
    ctx.vault.scan(vault.id).await.unwrap();

    // Remove the markdown file on disk AFTER indexing: if ⌘K search skipped
    // `fill_snippets`, it still returns the vault note hit cleanly with zero
    // disk reads.
    std::fs::remove_file(vault_dir.join("runbook.md")).unwrap();

    let root = otto_state::UsersRepo::new(pool.clone())
        .get(&"root".into())
        .await
        .unwrap();
    let hits = search(
        Path("ws1".into()),
        State(ctx.clone()),
        CurrentUser(root),
        Query(SearchParams {
            q: "distinctive_cmdk_token".into(),
        }),
    )
    .await
    .unwrap()
    .0;

    assert!(
        hits.iter()
            .any(|h| h.kind == "vault_note" && h.id == format!("{}:runbook.md", vault.id)),
        "expected vault_note hit: {hits:?}"
    );
    let api_ids: Vec<&str> = hits
        .iter()
        .filter(|h| h.kind == "api_request")
        .map(|h| h.id.as_str())
        .collect();
    assert_eq!(
        api_ids.len(),
        3,
        "expected hits across all 3 workspaces: {hits:?}"
    );
}
