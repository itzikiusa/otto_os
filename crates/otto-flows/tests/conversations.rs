//! What the daemon's `RuntimeFlowExecutor` answers when a turn's conversation
//! is gone: a real `AgentRuntime` on the scripted fake Claude and Codex.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use otto_agent_protocol::{AgentRuntime, RuntimeConfig, SessionManagerHost, scripted};
use otto_core::cancel_signal::CancelSignal;
use otto_flows::executor::{AgentOutput, FlowTurn};
use otto_flows::types::{AgentRole, RunStatus, StartThreadFlowReq, ThreadFlowRun};
use otto_flows::{FlowAgentExecutor, FlowsService, RuntimeFlowExecutor};
use serde_json::json;

const PROVIDERS: [&str; 2] = ["claude", "codex"];

struct Rig {
    runtime: AgentRuntime,
    executor: Arc<RuntimeFlowExecutor>,
    /// The daemon after a restart: a runtime and executor on the same database.
    start: Box<dyn Fn() -> (AgentRuntime, Arc<RuntimeFlowExecutor>) + Send + Sync>,
    pool: otto_state::DbPool,
    run: ThreadFlowRun,
    /// The conversation of the run's only step.
    thread: String,
    root: PathBuf,
    _dir: tempfile::TempDir,
}

impl Rig {
    async fn new(provider: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let pool = otto_state::open(&root.join("flows.db")).await.unwrap();
        let user = otto_state::UsersRepo::new(pool.clone())
            .create("flow-talks", "unused", "Talks", true)
            .await
            .unwrap();
        let workspaces = otto_state::WorkspacesRepo::new(pool.clone());
        let ws = workspaces
            .create("Flow talks", root.to_str().unwrap(), &user.id)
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
        let host = Arc::new(host);
        let start = {
            let (pool, events, attachments) =
                (pool.clone(), events.clone(), root.join("attachments"));
            move || {
                let runtime = AgentRuntime::new(
                    otto_state::AgentRuntimeRepo::new(pool.clone()),
                    host.clone(),
                    scripted::drivers(),
                    RuntimeConfig {
                        attachments_dir: attachments.clone(),
                        transport: Some(scripted::transport(Vec::new())),
                        ..RuntimeConfig::default()
                    },
                );
                let executor = RuntimeFlowExecutor::new(
                    runtime.clone(),
                    manager.clone(),
                    pool.clone(),
                    events.clone(),
                );
                (runtime, Arc::new(executor))
            }
        };
        let (runtime, executor) = start();
        let svc =
            FlowsService::with_executor(pool.clone(), events, executor.clone(), root.join("trees"));
        let req = StartThreadFlowReq {
            preset_id: "/feat".into(),
            prompt: "Look".into(),
            cwd: root.display().to_string(),
            config_override: Some(json!({
                "roles": {"planner": {"provider": provider}}, "min_free_disk_gb": 0, "max_ram_percent": 100,
                "steps": [{"key": "one", "title": "one", "kind": "plan", "enabled": true, "skippable": true,
                    "delegate_to_ai": false, "multi_model": false, "budget_secs": 20,
                    "description": "\nOTTO_FAKE: reply {\"summary\":\"seen\"}\n"}],
            })),
            ..StartThreadFlowReq::default()
        };
        let id = svc.start(ws.id, user.id, req).await.unwrap().run.id;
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
        Self {
            runtime,
            executor,
            start: Box::new(start),
            pool,
            thread: snap.agents[0].session_id.clone().unwrap(),
            run: snap.run,
            root,
            _dir: dir,
        }
    }

    async fn turn(&self, thread: Option<&str>, copy_of: Option<&str>) -> AgentOutput {
        let turn = FlowTurn {
            run: self.run.clone(),
            role: AgentRole::Planner,
            label: "again".into(),
            assignment: self.run.config.roles.planner.clone(),
            cwd: self.root.clone(),
            thread: thread.map(Into::into),
            copy_of: copy_of.map(Into::into),
            context_limit: 200_000,
            task_id: None,
            lens: None,
            prompt: "Go on\nOTTO_FAKE: reply {\"summary\":\"went on\"}\n".into(),
            shared_len: 0,
            read_only: true,
            detached: false,
            collect_commands: false,
            otto_tools: false,
            collects: false,
            git_dirs: Vec::new(),
        };
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let run = self.executor.execute(turn, tx, CancelSignal::new());
        tokio::time::timeout(Duration::from_secs(30), run)
            .await
            .expect("the turn ends")
            .unwrap()
    }

    /// Otto restarts, and the CLI knows the conversation no longer.
    async fn forget(&mut self) {
        self.runtime.shutdown().await;
        sqlx::query("UPDATE agent_runtime_sessions SET native_thread_id = 'gone' WHERE id = ?")
            .bind(&self.thread)
            .execute(&self.pool)
            .await
            .unwrap();
        (self.runtime, self.executor) = (self.start)();
    }
}

/// `spawn` is what makes the engine start a fresh agent with the whole prompt.
fn needs_a_fresh_start(out: &AgentOutput) {
    assert_eq!(out.error_class.as_deref(), Some("spawn"), "{out:?}");
    assert!(!out.reply.contains("went on"), "{out:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_conversation_that_cannot_be_resumed_asks_for_a_fresh_start() {
    for provider in PROVIDERS {
        let mut rig = Rig::new(provider).await;
        let out = rig.turn(Some(&rig.thread), None).await;
        assert!(
            out.error.is_none() && out.reply.contains("went on"),
            "{out:?}"
        );
        rig.forget().await;
        let out = rig.turn(Some(&rig.thread), None).await;
        needs_a_fresh_start(&out);
        // The provider confirms the loss: the runtime starts no new one by itself.
        let said = out.error.unwrap();
        assert!(said.contains("could not resume the conversation"), "{said}");
        rig.runtime.shutdown().await;
    }
}

/// The copy never got the request, so it is not asked to go on either.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_copy_that_was_refused_is_never_asked_to_go_on() {
    for provider in PROVIDERS {
        let mut rig = Rig::new(provider).await;
        rig.forget().await;
        let refused = rig.turn(None, Some(&rig.thread)).await;
        needs_a_fresh_start(&refused);
        let empty = refused.session_id.expect("the copy's thread");
        needs_a_fresh_start(&rig.turn(Some(&empty), None).await);
        rig.runtime.shutdown().await;
    }
}

/// A copy on Codex costs more than reading the code again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn agents_start_as_copies_only_on_claude() {
    for provider in PROVIDERS {
        let rig = Rig::new(provider).await;
        let who = &rig.run.config.roles.planner;
        assert_eq!(rig.executor.copies(who).await, provider == "claude");
        rig.runtime.shutdown().await;
    }
}

/// A deleted thread: a fresh one started quietly would not know that it is new.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_thread_that_is_gone_asks_for_a_fresh_start() {
    let rig = Rig::new("claude").await;
    rig.runtime.delete(&rig.thread).await.unwrap();
    needs_a_fresh_start(&rig.turn(Some(&rig.thread), None).await);
    rig.runtime.shutdown().await;
}
