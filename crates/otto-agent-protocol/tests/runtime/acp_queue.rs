//! A and B each wait at a real ACP permission request. Only the fake agent
//! can produce the next request or C's echo, so observing the queue alone
//! cannot make these tests pass.
use super::*;
use otto_core::agent_runtime::PromptDelivery;
use serde_json::{json, Value};

#[test]
fn terminal_clears_abandoned_approvals_before_the_next_background_turn() {
    let mut driver = AcpDriver::agy("unused");
    driver.start(&otto_agent_protocol::driver::LaunchContext {
        session_id: "session".into(),
        cwd: "/tmp".into(),
        model: None,
        resume: None,
        sandboxed: false,
        access_mode: RuntimeAccessMode::default(),
        mcp_servers: vec![],
    });
    driver.on_line(r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}"#);
    driver.on_line(r#"{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s"}}"#);
    let prompt = driver.prompt("a", &RuntimePromptReq::of("go")).unwrap();
    let wire: Value = serde_json::from_str(&prompt.writes[0]).unwrap();
    let permission = r#"{"jsonrpc":"2.0","id":"perm","method":"session/request_permission","params":{"sessionId":"s","toolCall":{"toolCallId":"command","title":"ls","kind":"execute"},"options":[]}}"#;
    let wake = r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"finished"}}}}"#;
    let ask = driver.on_line(permission);
    assert!(!ask.events.is_empty());
    assert!(driver.steer(&RuntimePromptReq::of("more")).is_err());
    // Only an exact decimal echo of the request ID can finish the prompt.
    for wrong in [format!("0{}", wire["id"]), format!("{} ", wire["id"])] {
        let unrelated = driver.on_line(
            &json!({"jsonrpc":"2.0","id":wrong,"result":{"stopReason":"end_turn"}}).to_string(),
        );
        assert!(unrelated.events.is_empty());
    }
    // The provider ends its turn before the user answers. The runtime
    // cancels the question; an invisible ACP wait must not block the next
    // autonomous turn from idle-settling and waking the queue.
    driver.on_line(
        &json!({"jsonrpc":"2.0","id":wire["id"],"result":{"stopReason":"cancelled"}}).to_string(),
    );
    driver.on_line(wake);
    assert!(driver.needs_idle_turn_settle());
    // Agent-originated turns can also have a permission withdrawn by
    // their own explicit completion notification.
    driver.on_line(permission);
    assert!(!driver.needs_idle_turn_settle());
    driver.on_line(r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"turn_completed","stopReason":"end_turn"}}}"#);
    driver.on_line(wake);
    assert!(driver.needs_idle_turn_settle());
    driver.on_idle_settle();
    assert!(driver.prompt("b", &RuntimePromptReq::of("next")).is_ok());
}

async fn setup(cwd: &str, provider: RuntimeProvider) -> (AgentRuntime, Arc<TestHost>, Id) {
    let mut host = TestHost::new(cwd, false);
    Arc::get_mut(&mut host).unwrap().fake_acp = true;
    let rt = AgentRuntime::new(
        AgentRuntimeRepo::new(pool().await),
        Arc::clone(&host) as Arc<dyn RuntimeHost>,
        otto_agent_protocol::default_drivers(),
        RuntimeConfig {
            ring: RingLimits {
                max_events: 1, // force a snapshot on reconnect
                ..RingLimits::default()
            },
            attachments_dir: std::path::Path::new(cwd).join("attachments"),
            ..RuntimeConfig::default()
        },
    );
    let s = create_as(&rt, cwd, provider).await;
    (rt, host, s.id)
}

async fn permission(host: &TestHost, n: usize) -> Id {
    let RuntimeEventBody::RuntimeRequestUpdated { runtime_request } =
        host.wait_n(is_pending_request, n).await.body
    else {
        unreachable!()
    };
    runtime_request.id
}

async fn queue_abc(provider: RuntimeProvider, a: &str) {
    let dir = tempfile::tempdir().unwrap();
    let (rt, host, id) = setup(dir.path().to_str().unwrap(), provider).await;
    rt.prompt(&id, a).await.unwrap();
    let first = permission(&host, 1).await;
    for text in ["ask", "C"] {
        let accepted = rt
            .prompt_with(&id, &queued(PromptDelivery::Queue, text))
            .await
            .unwrap();
        assert!(accepted.queued_id.is_some() && !accepted.steered);
    }
    assert_eq!(user_texts(&host), [a]);
    assert_eq!(queue_texts(&host, &id).unwrap(), ["ask", "C"]);
    rt.respond(&id, &first, ApprovalDecision::Accept)
        .await
        .unwrap();
    let second = permission(&host, 2).await;
    assert_ne!(first, second);
    assert_eq!(user_texts(&host), [a, "ask"]);
    assert_eq!(queue_texts(&host, &id).unwrap(), ["C"]);
    // A second client opening the thread while B is waiting sees exactly C.
    let RuntimeReplay::Snapshot { snapshot, .. } = rt.replay(&id, 0).await.unwrap() else {
        panic!("expected a snapshot");
    };
    assert_eq!(snapshot.queued_prompts.len(), 1);
    assert_eq!(snapshot.queued_prompts[0].text, "C");
    rt.respond(&id, &second, ApprovalDecision::Accept)
        .await
        .unwrap();
    host.wait_n(is_terminal, 3).await;
    assert_eq!(user_texts(&host), [a, "ask", "C"]);
    assert_eq!(last_assistant_text(&host), "echo: C");
    assert!(queue_texts(&host, &id).unwrap().is_empty());
    assert_eq!(turns(&host).len(), 3);
    assert!(turns(&host)
        .iter()
        .all(|t| t.status == ProviderTurnStatus::Completed));
    rt.close(&id).await.unwrap();
}

#[tokio::test]
async fn each_acp_adapter_drains_queue_in_order_without_a_client() {
    for provider in [
        RuntimeProvider::Gemini,
        RuntimeProvider::Agy,
        RuntimeProvider::Opencode,
        RuntimeProvider::Muse,
        RuntimeProvider::Grok,
    ] {
        queue_abc(provider, "ask").await;
    }
}

#[tokio::test]
async fn quoted_prompt_id_and_duplicate_completion_do_not_strand_the_queue() {
    queue_abc(RuntimeProvider::Agy, "ask-quoted").await;
}

#[tokio::test]
async fn grok_interjection_waits_for_a_pending_approval() {
    let dir = tempfile::tempdir().unwrap();
    let (rt, host, id) = setup(dir.path().to_str().unwrap(), RuntimeProvider::Grok).await;
    rt.prompt(&id, "ask").await.unwrap();
    let first = permission(&host, 1).await;
    let accepted = rt
        .prompt_with(&id, &queued(PromptDelivery::Steer, "followup"))
        .await
        .unwrap();
    assert!(!accepted.steered && accepted.queued_id.is_some());
    rt.respond(&id, &first, ApprovalDecision::Accept)
        .await
        .unwrap();
    host.wait_n(is_terminal, 2).await;
    assert_eq!(last_assistant_text(&host), "echo: followup");
    rt.close(&id).await.unwrap();
}

#[tokio::test]
async fn grok_effort_change_waits_for_stop_then_goes_out_on_a_new_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let (rt, host, id) = setup(dir.path().to_str().unwrap(), RuntimeProvider::Grok).await;
    rt.prompt(&id, "hang").await.unwrap();
    host.wait(|e| matches!(&e.body, RuntimeEventBody::TurnItemUpdated { turn_item }
        if matches!(&turn_item.kind, TurnItemKind::AssistantMessage { text, .. } if text == "working"))).await;
    let accepted = rt
        .prompt_with(
            &id,
            &RuntimePromptReq {
                effort: Some("high".into()),
                ..queued(PromptDelivery::Steer, "effort")
            },
        )
        .await
        .unwrap();
    assert!(!accepted.steered && accepted.queued_id.is_some());
    assert!(rt.get(&id).await.unwrap().effort.is_none());
    assert!(rt.interrupt(&id).await.unwrap());
    assert_eq!(
        terminal(&host.wait(is_terminal).await),
        Some(TurnTerminalStatus::Interrupted)
    );
    host.wait_n(is_terminal, 2).await;
    assert_eq!(last_assistant_text(&host), "effort: high");
    assert_eq!(rt.get(&id).await.unwrap().effort.as_deref(), Some("high"));
    rt.close(&id).await.unwrap();
}

#[tokio::test]
async fn acp_provider_crash_does_not_repeat_the_failed_prompt_or_strand_the_queue() {
    let dir = tempfile::tempdir().unwrap();
    let (rt, host, id) = setup(dir.path().to_str().unwrap(), RuntimeProvider::Agy).await;
    rt.prompt(&id, "ask").await.unwrap();
    let first = permission(&host, 1).await;
    for text in ["crash", "C"] {
        rt.prompt_with(&id, &queued(PromptDelivery::Queue, text))
            .await
            .unwrap();
    }
    rt.respond(&id, &first, ApprovalDecision::Accept)
        .await
        .unwrap();
    assert_eq!(
        terminal(&host.wait_n(is_terminal, 2).await),
        Some(TurnTerminalStatus::Failed)
    );
    assert_eq!(
        terminal(&host.wait_n(is_terminal, 3).await),
        Some(TurnTerminalStatus::Completed)
    );
    assert_eq!(user_texts(&host), ["ask", "crash", "C"]);
    assert_eq!(last_assistant_text(&host), "echo: C");
    assert!(queue_texts(&host, &id).unwrap().is_empty());

    // A reconnect still shows the submitted prompt and its failed turn.
    let RuntimeReplay::Snapshot { snapshot, .. } = rt.replay(&id, 0).await.unwrap() else {
        panic!("expected a snapshot");
    };
    assert!(snapshot.queued_prompts.is_empty());
    let failed = snapshot
        .turns
        .iter()
        .find(|t| t.status == ProviderTurnStatus::Failed)
        .unwrap();
    assert!(snapshot.turn_items.iter().any(|item| {
        item.turn_id.as_ref() == Some(&failed.id)
            && item.status == TurnItemStatus::Completed
            && matches!(&item.kind, TurnItemKind::UserMessage { text, .. } if text == "crash")
    }));
    rt.close(&id).await.unwrap();
}

#[tokio::test]
async fn acp_provider_crash_holds_dependents_but_drains_independent_prompts() {
    let dir = tempfile::tempdir().unwrap();
    let (rt, host, id) = setup(dir.path().to_str().unwrap(), RuntimeProvider::Agy).await;
    rt.prompt(&id, "ask").await.unwrap();
    let first = permission(&host, 1).await;
    let prerequisite = rt
        .prompt_with(&id, &queued(PromptDelivery::Queue, "crash"))
        .await
        .unwrap()
        .queued_id
        .unwrap();
    let dependent = rt
        .prompt_with_options(
            &id,
            &queued(PromptDelivery::Queue, "verify"),
            vec![prerequisite.clone()],
            None,
        )
        .await
        .unwrap()
        .queued_id
        .unwrap();
    rt.prompt_with(&id, &queued(PromptDelivery::Queue, "C"))
        .await
        .unwrap();
    rt.respond(&id, &first, ApprovalDecision::Accept)
        .await
        .unwrap();
    assert_eq!(
        terminal(&host.wait_n(is_terminal, 2).await),
        Some(TurnTerminalStatus::Failed)
    );
    assert_eq!(
        terminal(&host.wait_n(is_terminal, 3).await),
        Some(TurnTerminalStatus::Completed)
    );
    assert_eq!(user_texts(&host), ["ask", "crash", "C"]);
    assert_eq!(last_assistant_text(&host), "echo: C");

    let RuntimeReplay::Snapshot { snapshot, .. } = rt.replay(&id, 0).await.unwrap() else {
        panic!("expected a snapshot");
    };
    let queue = &snapshot.queued_prompts;
    assert_eq!(queue.len(), 2);
    assert_eq!(queue[0].id, prerequisite);
    assert!(queue[0].error.is_some());
    assert_eq!(queue[1].id, dependent);
    assert!(queue[1].error.is_none());

    // Only an explicit change to the dependency may let verification proceed.
    rt.set_queue_dependencies(&id, &dependent, vec![])
        .await
        .unwrap();
    host.wait_n(is_terminal, 4).await;
    assert_eq!(user_texts(&host), ["ask", "crash", "C", "verify"]);
    assert_eq!(last_assistant_text(&host), "echo: verify");
    assert_eq!(queue_texts(&host, &id).unwrap(), ["crash"]);
    rt.close(&id).await.unwrap();
}

#[tokio::test]
async fn a_deferred_steer_keeps_the_same_queue_id_and_position() {
    let dir = tempfile::tempdir().unwrap();
    let (rt, host, id) = setup(dir.path().to_str().unwrap(), RuntimeProvider::Agy).await;
    rt.prompt(&id, "ask").await.unwrap();
    let first = permission(&host, 1).await;
    let b = rt
        .prompt_with(&id, &queued(PromptDelivery::Queue, "B"))
        .await
        .unwrap()
        .queued_id
        .unwrap();
    rt.prompt_with(&id, &queued(PromptDelivery::Queue, "C"))
        .await
        .unwrap();
    let result = rt
        .deliver_queued(&id, &b, PromptDelivery::Steer)
        .await
        .unwrap();
    assert_eq!(result.queued_id, Some(b));
    assert_eq!(queue_texts(&host, &id).unwrap(), ["B", "C"]);
    rt.respond(&id, &first, ApprovalDecision::Accept)
        .await
        .unwrap();
    host.wait_n(is_terminal, 3).await;
    assert_eq!(user_texts(&host), ["ask", "B", "C"]);
    assert_eq!(last_assistant_text(&host), "echo: C");
    rt.close(&id).await.unwrap();
}

#[tokio::test]
async fn acp_stall_watchdog_releases_the_queue_after_cancel() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let host = TestHost::new(cwd, false);
    let rt = runtime(
        &pool().await,
        &host,
        RuntimeConfig {
            stall_after: Duration::from_millis(1200),
            ..RuntimeConfig::default()
        },
    );
    let id = create_as(&rt, cwd, RuntimeProvider::Gemini).await.id;
    rt.prompt(&id, "hang").await.unwrap();
    for text in ["B", "C"] {
        rt.prompt_with(&id, &queued(PromptDelivery::Queue, text))
            .await
            .unwrap();
    }
    let end = host.wait(is_terminal).await;
    assert_eq!(terminal(&end), Some(TurnTerminalStatus::Interrupted));
    assert!(
        matches!(&end.body, RuntimeEventBody::TurnTerminal { reason: Some(r), .. } if r == "stalled")
    );
    host.wait_n(is_terminal, 3).await;
    assert_eq!(user_texts(&host), ["hang", "B", "C"]);
    assert_eq!(last_assistant_text(&host), "echo: C");
    assert!(queue_texts(&host, &id).unwrap().is_empty());
    rt.close(&id).await.unwrap();
}

#[tokio::test]
async fn grok_interjections_resolve_their_own_user_items_and_keep_attachments() {
    let dir = tempfile::tempdir().unwrap();
    let (rt, host, id) = setup(dir.path().to_str().unwrap(), RuntimeProvider::Grok).await;
    rt.prompt(&id, "hang").await.unwrap();
    host.wait(|e| matches!(&e.body, RuntimeEventBody::TurnItemUpdated { turn_item }
        if matches!(&turn_item.kind, TurnItemKind::AssistantMessage { text, .. } if text == "working"))).await;
    let first = rt
        .prompt_with(&id, &queued(PromptDelivery::Steer, "hold-interjection"))
        .await
        .unwrap();
    assert!(!first.steered);
    let first_id = first.pending_steer_id.unwrap();
    assert!(host
        .items()
        .iter()
        .any(|i| i.id == first_id && i.status == TurnItemStatus::Pending));
    let mut second = queued(PromptDelivery::Steer, "reject-interjection");
    second.images.push(otto_core::agent_runtime::PromptImage {
        mime: "image/png".into(),
        data_base64: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==".into(),
        name: Some("test.png".into()),
    });
    let second_id = rt
        .prompt_with(&id, &second)
        .await
        .unwrap()
        .pending_steer_id
        .unwrap();
    host.wait(|e| {
        matches!(&e.body, RuntimeEventBody::TurnItemUpdated { turn_item }
        if turn_item.id == first_id && turn_item.status == TurnItemStatus::Completed)
    })
    .await;
    assert!(host.items().iter().any(|i| i.id == second_id && i.status == TurnItemStatus::Failed &&
        matches!(&i.kind, TurnItemKind::UserMessage { text, attachments } if text == "reject-interjection" && attachments.len() == 1 && attachments[0].name.as_deref() == Some("test.png"))));
    assert!(!rt.get(&id).await.unwrap().capabilities.steer);
    rt.interrupt(&id).await.unwrap();
    host.wait(is_terminal).await;
    rt.close(&id).await.unwrap();
}

#[tokio::test]
async fn acp_effort_refusal_preserves_confirmed_session_and_turn() {
    let dir = tempfile::tempdir().unwrap();
    let (rt, host, id) = setup(dir.path().to_str().unwrap(), RuntimeProvider::Grok).await;
    for (n, (text, requested, expected)) in [
        ("reject-next-effort", "medium", "medium"),
        ("effort", "high", "medium"),
        ("effort", "high", "high"),
    ]
    .into_iter()
    .enumerate()
    {
        rt.prompt_with(
            &id,
            &RuntimePromptReq {
                effort: Some(requested.into()),
                ..RuntimePromptReq::of(text)
            },
        )
        .await
        .unwrap();
        host.wait_n(is_terminal, n + 1).await;
        rt.flush_result(&id).await.unwrap();
        assert_eq!(last_assistant_text(&host), format!("effort: {expected}"));
        assert_eq!(
            turns(&host).last().unwrap().effort.as_deref(),
            Some(expected)
        );
        assert_eq!(rt.get(&id).await.unwrap().effort.as_deref(), Some(expected));
        assert_eq!(
            rt.repo().get(&id).await.unwrap().session.effort.as_deref(),
            Some(expected)
        );
    }
    rt.close(&id).await.unwrap();
}
