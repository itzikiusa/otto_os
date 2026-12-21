use super::*;

#[tokio::test]
async fn r02_touch_replaces_a_changed_transcript_identity() {
    let dir = tempfile::tempdir().unwrap();
    let pool = crate::test_support::mem_pool().await;
    let ctx = ServerCtx::for_tests(&pool, dir.path()).await;
    let session = Session {
        id: "r02-tail-recapture".into(),
        workspace_id: "r02-workspace".into(),
        kind: otto_core::domain::SessionKind::Agent,
        provider: "shell".into(),
        title: "nested agent".into(),
        status: otto_core::domain::SessionStatus::Running,
        cwd: dir.path().to_string_lossy().into_owned(),
        provider_session_id: Some("new-conversation".into()),
        connection_id: None,
        created_by: "r02-owner".into(),
        created_at: chrono::Utc::now(),
        last_active_at: chrono::Utc::now(),
        archived: false,
        meta: serde_json::json!({"nested_provider": "codex"}),
    };
    let old_path = dir.path().join("old-claude.jsonl");
    let new_path = dir.path().join("new-codex.jsonl");
    std::fs::write(&old_path, "{}\n").unwrap();
    std::fs::write(&new_path, "{}\n").unwrap();
    touch(&ctx, &session, Provider::Claude, &old_path);
    assert!(engine::follows(&session.id, Provider::Claude, &old_path));
    // A second nested CLI in the same shell changes the provider/path;
    // the normal GET and keep-alive routes call touch with that new pair.
    touch(&ctx, &session, Provider::Codex, &new_path);
    let follows_new = engine::follows(&session.id, Provider::Codex, &new_path);
    let follows_old = engine::follows(&session.id, Provider::Claude, &old_path);
    stop(&session.id);
    assert!(
        follows_new,
        "touch must switch the live tail to the newly captured transcript"
    );
    assert!(
        !follows_old,
        "the prior nested conversation must stop owning this session's live events"
    );
}
