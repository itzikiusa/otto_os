//! A flow's request images reach its agents: a real `AgentRuntime` on the
//! scripted fake Claude, the daemon's `RuntimeFlowExecutor`.

use std::sync::Arc;
use std::time::Duration;

use otto_agent_protocol::{AgentRuntime, RuntimeConfig, SessionManagerHost, scripted};
use otto_core::Error;
use otto_core::agent_runtime::{PromptImage, RuntimeEventBody, RuntimeReplay, TurnItemKind};
use otto_flows::types::{RunStatus, StartThreadFlowReq};
use otto_flows::{FlowsService, RuntimeFlowExecutor};
use serde_json::json;

/// A 1×1 PNG.
const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

/// Attachment counts of a thread's user messages, in order.
async fn sent(runtime: &AgentRuntime, id: &str) -> Vec<usize> {
    let mut items = match runtime.replay(&id.to_string(), 0).await.unwrap() {
        RuntimeReplay::Snapshot { snapshot, .. } => snapshot.turn_items,
        RuntimeReplay::Events { events, .. } => {
            let mut map = std::collections::BTreeMap::new();
            for e in events {
                if let RuntimeEventBody::TurnItemUpdated { turn_item } = e.body {
                    map.insert(turn_item.id.clone(), turn_item);
                }
            }
            map.into_values().collect()
        }
    };
    items.sort_by_key(|i| i.ordinal);
    items
        .into_iter()
        .filter_map(|i| match i.kind {
            TurnItemKind::UserMessage { attachments, .. } => Some(attachments.len()),
            _ => None,
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_flow_started_with_an_image_hands_it_to_a_fresh_thread_once() {
    let temp = tempfile::tempdir().unwrap();
    let pool = otto_state::open(&temp.path().join("flows.db"))
        .await
        .unwrap();
    let user = otto_state::UsersRepo::new(pool.clone())
        .create("flow-images", "unused", "Images", true)
        .await
        .unwrap();
    let workspaces = otto_state::WorkspacesRepo::new(pool.clone());
    let ws = workspaces
        .create("Flow images", temp.path().to_str().unwrap(), &user.id)
        .await
        .unwrap();
    let (events, _) = tokio::sync::broadcast::channel(1024);
    let manager = Arc::new(otto_sessions::SessionManager::new(
        otto_state::SessionsRepo::new(pool.clone()),
        events.clone(),
        otto_sessions::ProviderRegistry::new(None),
    ));
    let host = SessionManagerHost {
        manager: manager.clone(),
        workspaces,
        publish: Box::new(|_| {}),
        notices: otto_agent_protocol::attention::AttentionNotices::new(
            otto_state::NotificationsRepo::new(pool.clone()),
            Arc::new(|_| {}),
        ),
    };
    let runtime = AgentRuntime::new(
        otto_state::AgentRuntimeRepo::new(pool.clone()),
        Arc::new(host),
        scripted::drivers(),
        RuntimeConfig {
            attachments_dir: temp.path().join("attachments"),
            transport: Some(scripted::transport(vec![(
                "OTTO_FAKE_STATE_DIR".into(),
                temp.path()
                    .join("native-state")
                    .to_string_lossy()
                    .into_owned(),
            )])),
            ..RuntimeConfig::default()
        },
    );
    let svc = FlowsService::with_executor(
        pool.clone(),
        events.clone(),
        Arc::new(RuntimeFlowExecutor::new(
            runtime.clone(),
            manager,
            pool,
            events,
        )),
        temp.path().join("flow-worktrees"),
    );
    let roles: serde_json::Map<_, _> = [
        "planner",
        "plan_reviewer",
        "implementer",
        "task_reviewer",
        "lens_reviewer",
        "skeptic",
        "fixer",
        "summarizer",
    ]
    .into_iter()
    .map(|role| (role.to_string(), json!({"provider": "claude"})))
    .collect();
    let step = |key: &str| {
        json!({"key": key, "title": key, "kind": "plan", "enabled": true, "skippable": true,
            "delegate_to_ai": false, "multi_model": false, "budget_secs": 20,
            // The reused thread is not sent the request again, only its step.
            "description": "\nOTTO_FAKE: reply {\"summary\":\"seen\"}\n"})
    };
    let req = |mime: &str| StartThreadFlowReq {
        preset_id: "/feat".into(),
        root_session_id: None,
        title: Some("Flow images".into()),
        prompt: "Look at the screenshot".into(),
        cwd: ws.root_path.clone(),
        skills: vec![],
        external_links: vec![],
        instructions: String::new(),
        // One reused thread for both steps: its first turn carries the image,
        // the second step's turn on it does not.
        config_override: Some(json!({
            "roles": roles, "session_mode": "reuse", "min_free_disk_gb": 0,
            "max_ram_percent": 100, "steps": [step("first"), step("second")],
        })),
        attachments: vec![PromptImage {
            mime: mime.into(),
            data_base64: PNG.into(),
            name: Some("shot.png".into()),
        }],
        branch: None,
        base: None,
    };

    // A type the agents cannot take is refused before anything starts (415).
    let refused = svc
        .start(ws.id.clone(), user.id.clone(), req("image/svg+xml"))
        .await;
    assert!(
        matches!(refused, Err(Error::UnsupportedMedia(_))),
        "{refused:?}"
    );

    let run = svc
        .start(ws.id.clone(), user.id.clone(), req("image/png"))
        .await
        .unwrap();
    let id = run.run.id.clone();
    assert_eq!(run.run.attachments.len(), 1);
    assert_eq!(run.run.attachments[0].name, "shot.png");
    assert_eq!(run.run.attachments[0].mime, "image/png");
    let (bytes, mime) = svc.attachment(&id, 0).await.unwrap();
    assert_eq!(
        (bytes.len() as u64, mime.as_str()),
        (run.run.attachments[0].bytes, "image/png")
    );
    let snap = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let snap = svc.snapshot(&id).await.unwrap();
            assert_ne!(
                snap.run.status,
                RunStatus::Failed,
                "{:?}",
                snap.run.error_message
            );
            if snap.run.status == RunStatus::Completed {
                return snap;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the flow completes");
    let thread = snap.agents[0].session_id.clone().unwrap();
    assert_eq!(snap.agents[1].session_id.as_ref(), Some(&thread), "reused");
    assert_eq!(
        sent(&runtime, &thread).await,
        vec![1, 0],
        "the planner's first prompt carries the image; the reused thread never gets it twice"
    );
    runtime.shutdown().await;
}
