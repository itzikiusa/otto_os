//! Exercise large histories through the ordinary runtime, isolated fake CLI
//! and in-memory database. Replay and inbox sizes are read windows.
use super::*;

async fn acp_client(cwd: &str, config: RuntimeConfig) -> (AgentRuntime, Arc<TestHost>, Id) {
    let mut host = TestHost::new(cwd, false);
    Arc::get_mut(&mut host).unwrap().fake_acp = true;
    let rt = AgentRuntime::new(
        AgentRuntimeRepo::new(pool().await),
        Arc::clone(&host) as Arc<dyn RuntimeHost>,
        otto_agent_protocol::default_drivers(),
        RuntimeConfig {
            attachments_dir: std::path::Path::new(cwd).join("attachments"),
            ..config
        },
    );
    let id = create_as(&rt, cwd, RuntimeProvider::Grok).await.id;
    host.wait(is_ready).await;
    (rt, host, id)
}

#[tokio::test]
async fn a_silent_client_terminal_wait_gets_the_tool_allowance_without_a_tool_row() {
    let dir = tempfile::tempdir().unwrap();
    let (rt, host, id) = acp_client(
        dir.path().to_str().unwrap(),
        RuntimeConfig {
            stall_after: Duration::from_millis(450),
            stall_tool_after: Duration::from_secs(5),
            ..RuntimeConfig::default()
        },
    )
    .await;
    rt.prompt(&id, "term-wait").await.unwrap();
    let RuntimeEventBody::RuntimeRequestUpdated { runtime_request } =
        host.wait(is_pending_request).await.body
    else {
        unreachable!()
    };
    rt.respond(&id, &runtime_request.id, ApprovalDecision::Accept)
        .await
        .unwrap();
    let end = host.wait(is_terminal).await;
    assert!(
        matches!(&end.body, RuntimeEventBody::TurnTerminal {
            status: TurnTerminalStatus::Completed, reason, ..
        } if reason.as_deref() != Some("stalled")),
        "{end:?}"
    );
    assert_eq!(last_assistant_text(&host), "finished waiting");
    rt.close(&id).await.unwrap();
}

#[tokio::test]
async fn a_silent_agent_turn_settles_after_its_last_client_read() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("README.md"), "checked").unwrap();
    let (rt, host, id) = acp_client(
        dir.path().to_str().unwrap(),
        RuntimeConfig {
            stream_coalesce: Duration::ZERO,
            autonomous_settle: Duration::from_millis(90),
            ..RuntimeConfig::default()
        },
    )
    .await;
    rt.prompt(&id, "fs-autonomous").await.unwrap();
    host.wait(is_agent_turn_running).await;
    let end = tokio::time::timeout(Duration::from_secs(2), host.wait_n(is_terminal, 2))
        .await
        .expect("a finished client read must wake the idle-settle timer");
    assert_eq!(terminal(&end), Some(TurnTerminalStatus::Completed));
    assert_eq!(last_assistant_text(&host), "checking");
    rt.prompt(&id, "next").await.unwrap();
    host.wait_n(is_terminal, 3).await;
    assert_eq!(last_assistant_text(&host), "echo: next");
    rt.close(&id).await.unwrap();
}

fn question(turn: u32) -> String {
    format!("Question {turn} • {}", "z".repeat(1024))
}

#[tokio::test]
async fn over_a_thousand_messages_survive_restart_paging_and_another_turn() {
    const TURNS: u32 = 513;
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let id = create(&rt, cwd).await.id;
    host.wait(is_ready).await;
    for n in 1..=TURNS {
        // Keep the test observer small. Otto retains the actual timeline.
        host.events.lock().unwrap().clear();
        rt.prompt(&id, &question(n)).await.unwrap();
        let end = host.wait(is_terminal).await;
        assert_eq!(terminal(&end), Some(TurnTerminalStatus::Completed));
    }
    rt.flush(&id).await;
    rt.shutdown().await;
    drop(rt);

    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    rt.recover().await.unwrap();
    let mut before = None;
    let mut remaining = TURNS;
    let mut bytes = 0;
    while remaining > 0 {
        let RuntimeReplay::Snapshot { snapshot, .. } = rt
            .replay_paged(&id, 0, Some(60), before, Some(60))
            .await
            .unwrap()
        else {
            panic!("a cold history read must return a snapshot")
        };
        assert_eq!(snapshot.turns.len(), remaining.min(60) as usize);
        for turn in snapshot.turns.iter().rev() {
            assert_eq!(turn.ordinal, remaining);
            let messages: Vec<_> = snapshot
                .turn_items
                .iter()
                .filter(|i| i.turn_id.as_ref() == Some(&turn.id))
                .filter_map(|i| match &i.kind {
                    TurnItemKind::UserMessage { text, .. }
                    | TurnItemKind::AssistantMessage { text, .. } => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            let q = question(remaining);
            assert_eq!(messages, [q.as_str(), &format!("echo: {q}")]);
            bytes += messages.iter().map(|s| s.len()).sum::<usize>();
            remaining -= 1;
        }
        assert_eq!(snapshot.older_turns, remaining);
        assert_eq!(snapshot.has_older, remaining > 0);
        before = snapshot.oldest_turn_ordinal;
    }
    assert!(bytes > 1024 * 1024);
    assert!(host.prepared.lock().unwrap().is_empty());

    rt.prompt(&id, "one more").await.unwrap();
    assert_eq!(
        terminal(&host.wait(is_terminal).await),
        Some(TurnTerminalStatus::Completed)
    );
    assert_eq!(last_assistant_text(&host), "echo: one more");
    assert_eq!(turns(&host).last().unwrap().ordinal, TURNS + 1);
    rt.close(&id).await.unwrap();
}

#[tokio::test]
async fn closed_threads_beyond_the_inbox_are_searchable_and_do_not_block_creation() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool().await, &host, RuntimeConfig::default());
    let repo = rt.repo();
    let owner = "u1".to_string();
    let workspaces = ["w1".to_string()];
    for n in 0..512 {
        let id = format!("archive-{n:03}");
        repo.create(otto_state::NewRuntimeSession {
            id: id.clone(),
            workspace_id: workspaces[0].clone(),
            title: id.clone(),
            cwd: cwd.into(),
            provider: RuntimeProvider::Gemini,
            model: None,
            access_mode: RuntimeAccessMode::ApprovalRequired,
            created_by: owner.clone(),
            parent_id: None,
            meta: None,
        })
        .await
        .unwrap();
        repo.set_closed(&id).await.unwrap();
    }
    let fresh = create(&rt, cwd).await;
    host.wait(is_ready).await;
    let inbox = rt.list_all(Some(&owner)).await.unwrap();
    assert_eq!(inbox.len(), 500);
    assert!(inbox.iter().all(|s| s.id != "archive-000"));
    let scope = Some((&owner, workspaces.as_slice()));
    let mut seen = std::collections::HashSet::new();
    let mut cursor: Option<(String, String)> = None;
    loop {
        let before = cursor.as_ref().map(|(at, id)| (at.as_str(), id.as_str()));
        let page = repo.browse_threads(scope, "", before).await.unwrap();
        for row in page.iter().take(50) {
            assert!(seen.insert(row.id.clone()), "duplicate {}", row.id);
        }
        if page.len() <= 50 {
            break;
        }
        cursor = Some((page[49].last_active_at.clone(), page[49].id.clone()));
    }
    assert_eq!(seen.len(), 513);
    assert!(seen.contains(&fresh.id));
    let hits = repo
        .browse_threads(scope, "archive-000", None)
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].id, "archive-000");
    assert_eq!(
        rt.get(&hits[0].id).await.unwrap().status,
        RuntimeSessionStatus::Closed
    );
    rt.close(&fresh.id).await.unwrap();
}
