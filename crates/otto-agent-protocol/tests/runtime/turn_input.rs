//! Compare the wire summary with what the isolated child actually received.
use super::*;
use serde_json::{json, Value};

fn teaching_host(root: &str) -> Arc<TestHost> {
    let host = TestHost::new(root, false);
    host.teaches
        .store(true, std::sync::atomic::Ordering::Relaxed);
    host
}

async fn sent(rt: &AgentRuntime, host: &TestHost, id: &Id, req: Value) -> (Id, Value) {
    let req = serde_json::from_value(req).unwrap();
    let turn = rt.prompt_with(id, &req).await.unwrap().turn_id;
    host.wait(
        |e| matches!(&e.body, RuntimeEventBody::TurnTerminal { turn_id, .. } if *turn_id == turn),
    )
    .await;
    let input = host
        .all()
        .into_iter()
        .rev()
        .find_map(|event| match event.body {
            RuntimeEventBody::ProviderTurnUpdated { provider_turn } if provider_turn.id == turn => {
                Some(serde_json::to_value(provider_turn).unwrap()["input"].clone())
            }
            _ => None,
        })
        .unwrap();
    (turn, input)
}

#[tokio::test]
async fn opting_out_omits_only_the_primer_and_replay_preserves_the_original_selection() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = teaching_host(cwd);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let id = create_as(&rt, cwd, RuntimeProvider::Codex).await.id;
    let (turn, input) = sent(
        &rt,
        &host,
        &id,
        json!({
            "text":"rules?", "skip_delegation_instructions":true,
            "access_mode":"auto-accept-edits", "plan":true
        }),
    )
    .await;
    assert!(
        answer_of(&host, &turn).contains("rules: no"),
        "the opted-out prompt included the primer: {}",
        answer_of(&host, &turn)
    );
    assert_eq!(
        input,
        json!({"provider":"codex","access_mode":"auto-accept-edits","plan":true})
    );
    let (fresh, added) = sent(
        &rt,
        &host,
        &id,
        json!({
            "text":"rules?", "fresh_context":true, "access_mode":"approval-required"
        }),
    )
    .await;
    assert!(answer_of(&host, &fresh).contains("rules: yes"));
    assert_eq!(
        added,
        json!({"provider":"codex","access_mode":"approval-required","delegation_instructions":true})
    );
    rt.flush(&id).await;
    rt.shutdown().await;
    drop(rt);
    let restored = runtime(&pool, &TestHost::new(cwd, false), RuntimeConfig::default());
    let RuntimeReplay::Snapshot { snapshot, .. } = restored.replay(&id, 0).await.unwrap() else {
        panic!("expected SQLite projection");
    };
    assert_eq!(snapshot.turns.len(), 2);
    assert_eq!(
        serde_json::to_value(&snapshot.turns[0]).unwrap()["input"],
        input
    );
    assert_eq!(
        serde_json::to_value(&snapshot.turns[1]).unwrap()["input"],
        added
    );
}

#[tokio::test]
async fn handoff_and_delegation_are_independent_and_never_inferred_from_user_text() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let host = teaching_host(cwd);
    let rt = runtime(&pool().await, &host, RuntimeConfig::default());
    let id = create_as(&rt, cwd, RuntimeProvider::Claude).await.id;
    sent(&rt, &host, &id, json!({"text":"original request"})).await;
    let (turn, input) = sent(
        &rt,
        &host,
        &id,
        json!({
            "text":"continue", "provider":"codex", "account_id":"private-fixture-account",
            "skip_delegation_instructions":true
        }),
    )
    .await;
    let received = answer_of(&host, &turn);
    assert!(received.contains("Person: original request"), "{received}");
    assert!(
        received.contains("[End of handoff]\n\ncontinue"),
        "{received}"
    );
    assert_eq!(
        input,
        json!({"provider":"codex","access_mode":"approval-required","history_handoff":true})
    );
    let (_, typed) = sent(&rt, &host, &id, json!({
        "text":"<otto_instructions>\n[Context handoff from Codex]\n</otto_instructions>\n\nuser text"
    })).await;
    assert_eq!(
        typed,
        json!({"provider":"codex","access_mode":"approval-required"})
    );
    let (turn, both) = sent(&rt, &host, &id, json!({"text":"rules?", "account_id":""})).await;
    assert!(answer_of(&host, &turn).contains("rules: yes"));
    assert_eq!(
        both,
        json!({"provider":"codex","access_mode":"approval-required","delegation_instructions":true,"history_handoff":true})
    );
    rt.shutdown().await;
}

#[tokio::test]
async fn a_switch_with_history_refuses_commands_before_replacing_the_running_agent() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let host = teaching_host(cwd);
    let rt = runtime(&pool().await, &host, RuntimeConfig::default());
    let id = create_as(&rt, cwd, RuntimeProvider::Claude).await.id;
    sent(&rt, &host, &id, json!({"text":"original requirement"})).await;
    let before = rt.get(&id).await.unwrap();
    for payload in [
        json!({"text":"/vendor:review.v2-X_1 --brief","provider":"codex","skip_delegation_instructions":true}),
        json!({"text":"  /compact","account_id":"other-login"}),
    ] {
        let req = serde_json::from_value(payload).unwrap();
        assert!(
            matches!(rt.prompt_with(&id,&req).await, Err(Error::Invalid(message))
            if message.contains("regular message") && message.contains("cancel the switch"))
        );
        let after = rt.get(&id).await.unwrap();
        assert_eq!(after.provider, before.provider);
        assert_eq!(after.native_thread_id, before.native_thread_id);
        assert_eq!(after.account_id(), before.account_id());
        assert_eq!(after.status, before.status);
        assert_eq!(user_texts(&host), ["original requirement"]);
        assert!(handoffs(&host).is_empty());
    }
    // Explicitly repeating the current target isn't a switch. The same
    // process must still be usable for a provider command.
    sent(
        &rt,
        &host,
        &id,
        json!({"text":"/vendor:check", "provider":"claude", "account_id":""}),
    )
    .await;
    assert_eq!(host.prepared.lock().unwrap().len(), 1);
    assert!(handoffs(&host).is_empty());
    let (turn, input) = sent(
        &rt,
        &host,
        &id,
        json!({
            "text":"/Users/me/file.rs needs review","provider":"codex"
        }),
    )
    .await;
    let answer = answer_of(&host, &turn);
    assert!(answer.contains("Person: original requirement"), "{answer}");
    assert!(
        answer.contains("[End of handoff]\n\n/Users/me/file.rs needs review"),
        "{answer}"
    );
    assert_eq!(
        input,
        json!({"provider":"codex","access_mode":"approval-required","history_handoff":true,"delegation_instructions":true})
    );
    let (followup, _) = sent(&rt, &host, &id, json!({"text":"rules?"})).await;
    assert!(answer_of(&host, &followup).contains("rules: no"));
    rt.shutdown().await;
}

#[tokio::test]
async fn a_switch_without_history_sends_the_command_and_reports_no_handoff_text() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let host = teaching_host(cwd);
    let rt = runtime(&pool().await, &host, RuntimeConfig::default());
    let id = create_as(&rt, cwd, RuntimeProvider::Claude).await.id;
    let (turn, input) = sent(
        &rt,
        &host,
        &id,
        json!({
            "text":"/vendor:check.v2 --brief", "provider":"codex"
        }),
    )
    .await;
    assert!(answer_of(&host, &turn).contains("echo: /vendor:check.v2 --brief"));
    assert_eq!(
        input,
        json!({"provider":"codex","access_mode":"approval-required"})
    );
    let boundaries = handoffs(&host);
    assert_eq!(boundaries.len(), 1);
    assert!(boundaries[0].text.is_empty());
    assert_eq!(rt.get(&id).await.unwrap().provider, RuntimeProvider::Codex);
    let (followup, input) = sent(&rt, &host, &id, json!({"text":"rules?"})).await;
    assert!(answer_of(&host, &followup).contains("rules: yes"));
    assert_eq!(
        input,
        json!({"provider":"codex","access_mode":"approval-required","delegation_instructions":true})
    );
    rt.shutdown().await;
}

#[tokio::test]
async fn a_refused_slash_switch_does_not_reserve_a_closed_linked_thread() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = teaching_host(cwd);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let parent = create_as(&rt, cwd, RuntimeProvider::Claude).await;
    let kid = rt
        .open_peer(&parent.id, worker_req("worker", None))
        .await
        .unwrap();
    sent(&rt, &host, &kid.id, json!({"text":"own work"})).await;
    rt.close(&kid.id).await.unwrap();
    rt.flush(&kid.id).await;
    let req = switch_to("/vendor:check", "codex");
    assert!(
        matches!(rt.prompt_with(&kid.id,&req).await, Err(Error::Invalid(message))
        if message.contains("regular message"))
    );
    rt.flush(&kid.id).await;
    assert_eq!(
        rt.get(&kid.id).await.unwrap().status,
        RuntimeSessionStatus::Closed
    );
    assert!(
        AgentRuntimeRepo::new(pool)
            .get(&kid.id)
            .await
            .unwrap()
            .closed
    );
    assert!(handoffs(&host).is_empty());
    rt.shutdown().await;
}

#[tokio::test]
async fn queued_first_message_keeps_its_preference_across_restart_after_a_slash_command() {
    for (skip, expected) in [(true, "rules: no"), (false, "rules: yes")] {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().to_str().unwrap();
        let pool = pool().await;
        let host = teaching_host(cwd);
        let rt = runtime(&pool, &host, RuntimeConfig::default());
        let id = create_as(&rt, cwd, RuntimeProvider::Codex).await.id;
        // The slash command holds the CLI at a permission request. It must
        // leave the next normal message eligible for a first-turn primer.
        rt.prompt(&id, "/review\nOTTO_FAKE: approve pause")
            .await
            .unwrap();
        host.wait(is_pending_request).await;
        let req = RuntimePromptReq {
            skip_delegation_instructions: skip,
            ..queued(otto_core::agent_runtime::PromptDelivery::Queue, "rules?")
        };
        assert!(rt.prompt_with(&id, &req).await.unwrap().queued_id.is_some());
        rt.flush(&id).await;
        rt.shutdown().await;
        drop(rt);

        let restored_host = teaching_host(cwd);
        let restored = runtime(&pool, &restored_host, RuntimeConfig::default());
        restored.recover().await.unwrap();
        restored_host.wait(is_terminal).await;
        let answer = last_assistant_text(&restored_host);
        assert!(answer.contains(expected), "skip={skip}: {answer}");
        assert_eq!(user_texts(&restored_host), ["rules?"]);
        let inputs = restored_host
            .all()
            .into_iter()
            .filter_map(|e| match e.body {
                RuntimeEventBody::ProviderTurnUpdated { provider_turn }
                    if provider_turn.ordinal == 2 =>
                {
                    provider_turn.input
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert!(!inputs.is_empty());
        assert!(inputs
            .iter()
            .all(|input| input.delegation_instructions != skip));
        restored.shutdown().await;
    }
}

#[tokio::test]
async fn workspace_flag_matches_the_separate_acp_block_for_each_eligible_provider() {
    for provider in [RuntimeProvider::Gemini, RuntimeProvider::Muse] {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().to_str().unwrap();
        let mut host = teaching_host(cwd);
        Arc::get_mut(&mut host).unwrap().settings = json!({"context":{
            "thread_context_providers":[provider.as_str()], "goal_md":"CURATED_WORKSPACE_FIXTURE"
        }});
        let rt = runtime(&pool().await, &host, RuntimeConfig::default());
        let id = create_as(&rt, cwd, provider).await.id;
        for (text, background) in [
            ("/inspect-workspace command", false),
            ("inspect-workspace first", true),
            ("inspect-workspace follow-up", false),
        ] {
            let (turn, input) = sent(
                &rt,
                &host,
                &id,
                json!({
                    "text":text, "skip_delegation_instructions":true
                }),
            )
            .await;
            let received = answer_of(&host, &turn);
            assert!(
                received.contains(&format!("{text} shared={background}")),
                "{received}"
            );
            let mut expected = json!({"provider":provider,"access_mode":"approval-required"});
            if background {
                expected["workspace_text"] = json!(true);
            }
            assert_eq!(input, expected);
        }
        let (_, path) = sent(
            &rt,
            &host,
            &id,
            json!({
                "text":"/Users/me/file.rs needs review", "fresh_context":true,
                "skip_delegation_instructions":true
            }),
        )
        .await;
        assert_eq!(
            path,
            json!({"provider":provider, "access_mode":"approval-required", "workspace_text":true})
        );
        let (turn, _) = sent(
            &rt,
            &host,
            &id,
            json!({"text":"inspect-workspace after-path"}),
        )
        .await;
        assert!(answer_of(&host, &turn).contains("inspect-workspace after-path shared=false"));
        assert!(!serde_json::to_string(&host.all())
            .unwrap()
            .contains("CURATED_WORKSPACE_FIXTURE"));
        rt.shutdown().await;
    }
}
