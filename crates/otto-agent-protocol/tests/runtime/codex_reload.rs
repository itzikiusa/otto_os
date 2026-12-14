//! Manual recovery on the running fake app-server. The method trace catches
//! an extra prompt, a second spawn or a forbidden request even if it failed.
use super::*;
use otto_core::agent_runtime::{McpServerSource, McpServerState as State, McpServerStatus};

const START: &str = "thread/start";
const RELOAD: &str = "config/mcpServer/reload";
const STATUS: &str = "mcpServerStatus/list";

struct Thread {
    dir: tempfile::TempDir,
    pool: DbPool,
    host: Arc<TestHost>,
    rt: AgentRuntime,
    session: RuntimeSession,
}

impl Thread {
    async fn open(mode: &'static str, state: State) -> Self {
        Self::with_server(
            mode,
            Some(McpServerStatus::new("otto", McpServerSource::Otto, state)),
        )
        .await
    }

    async fn with_server(mode: &'static str, server: Option<McpServerStatus>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut host = TestHost::new(dir.path().to_str().unwrap(), false);
        let settings = Arc::get_mut(&mut host).unwrap();
        settings.codex_reload = Some(mode);
        settings.mcp_servers.extend(server);
        let pool = pool().await;
        let rt = runtime(&pool, &host, RuntimeConfig::default());
        let created = create_as(&rt, &host.root, RuntimeProvider::Codex).await;
        host.wait(is_ready).await;
        let session = rt.get(&created.id).await.unwrap();
        assert!(session.native_thread_id.is_some());
        Self {
            dir,
            pool,
            host,
            rt,
            session,
        }
    }

    async fn reload(&self) -> Result<usize> {
        tokio::time::timeout(WAIT, self.rt.reload_mcp(&self.session.id))
            .await
            .expect("manual reload must settle")
    }

    fn assert_trace(&self, expected: &[&str]) {
        let log = std::fs::read_to_string(self.dir.path().join("codex-reload.jsonl")).unwrap();
        let methods: Vec<String> = log
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(methods, expected);
        assert_eq!(self.host.prepared.lock().unwrap().len(), 1);
    }

    async fn assert_same_idle_thread(&self) {
        let current = self.rt.get(&self.session.id).await.unwrap();
        assert_eq!(current.id, self.session.id);
        assert_eq!(current.native_thread_id, self.session.native_thread_id);
        assert_eq!(current.status, self.session.status);
        assert!(turns(&self.host).is_empty());
        assert!(self.host.items().is_empty());
    }

    async fn wait_status(&self, state: State) -> McpServerStatus {
        let event = self
            .host
            .wait(|e| {
                matches!(&e.body,
                    RuntimeEventBody::McpServersUpdated { mcp_servers }
                        if mcp_servers.iter().any(|s| s.name == "otto" && s.state == state)
                )
            })
            .await;
        let RuntimeEventBody::McpServersUpdated { mut mcp_servers } = event.body else {
            unreachable!()
        };
        assert_eq!(mcp_servers.len(), 1);
        let server = mcp_servers.pop().unwrap();
        assert_eq!(server.source, McpServerSource::Otto);
        server
    }

    async fn close(&self) {
        self.rt.close(&self.session.id).await.unwrap();
    }
}

#[tokio::test]
async fn reload_mcp_keeps_the_live_codex_thread_without_starting_a_turn() {
    let t = Thread::open("connected", State::Failed).await;
    t.assert_trace(&[START]);
    assert_eq!(t.reload().await.unwrap(), 2);
    assert_eq!(t.wait_status(State::Connected).await.reason, None);
    t.assert_same_idle_thread().await;
    t.assert_trace(&[START, RELOAD, STATUS]);
    // A real prompt afterwards still reaches this process, exactly once.
    t.rt.prompt(&t.session.id, "after").await.unwrap();
    assert_eq!(
        terminal(&t.host.wait(is_terminal).await),
        Some(TurnTerminalStatus::Completed)
    );
    assert_eq!(user_texts(&t.host), ["after"]);
    t.assert_trace(&[START, RELOAD, STATUS, "turn/start"]);
    t.close().await;
}

#[tokio::test]
async fn reload_mcp_does_not_spawn_a_stopped_thread_after_daemon_restart() {
    let t = Thread::open("connected", State::Added).await;
    t.rt.flush(&t.session.id).await;
    t.rt.shutdown().await;
    let host = TestHost::new(&t.host.root, false);
    let recovered = runtime(&t.pool, &host, RuntimeConfig::default());
    recovered.recover().await.unwrap();
    assert_eq!(
        recovered.get(&t.session.id).await.unwrap().native_thread_id,
        t.session.native_thread_id
    );
    recovered.reload_mcp(&t.session.id).await.unwrap_err();
    assert!(host.prepared.lock().unwrap().is_empty());
    assert!(turns(&host).is_empty());
    t.assert_trace(&[START]);
    recovered.close(&t.session.id).await.unwrap();
}

#[tokio::test]
async fn reload_mcp_does_not_count_stale_tools_and_allows_an_explicit_retry() {
    let t = Thread::open("stale-once", State::Added).await;
    t.reload().await.unwrap_err();
    let failed = t.wait_status(State::Failed).await;
    assert_eq!(
        failed.reason.as_deref(),
        Some("Otto is not connected to this Codex thread.")
    );
    t.assert_trace(&[START, RELOAD, STATUS]);
    assert_eq!(t.reload().await.unwrap(), 2);
    assert_eq!(t.wait_status(State::Connected).await.reason, None);
    t.assert_same_idle_thread().await;
    t.assert_trace(&[START, RELOAD, STATUS, RELOAD, STATUS]);
    t.close().await;
}

#[tokio::test]
async fn reload_mcp_rejects_failed_reload_or_unreadable_tools() {
    for (mode, expected) in [
        ("reject", "Codex could not reload MCP settings."),
        ("tools-error", "Codex could not read the Otto tool list."),
    ] {
        let t = Thread::open(mode, State::Added).await;
        let err = t.reload().await.unwrap_err();
        assert!(!err.to_string().contains("fixture"));
        assert_eq!(
            t.wait_status(State::Failed).await.reason.as_deref(),
            Some(expected)
        );
        t.assert_same_idle_thread().await;
        if mode == "reject" {
            t.assert_trace(&[START, RELOAD]);
        } else {
            t.assert_trace(&[START, RELOAD, STATUS]);
        }
        t.close().await;
    }
}

#[tokio::test]
async fn reload_mcp_requires_an_enabled_otto_registration_without_sending() {
    use McpServerSource::{Cli, Otto};
    for server in [
        None,
        Some(McpServerStatus::new("otto", Otto, State::Disabled)),
        Some(McpServerStatus::new("otto", Otto, State::Unsupported)),
        Some(McpServerStatus::new("otto", Cli, State::Connected)),
        Some(McpServerStatus::new("other", Otto, State::Connected)),
    ] {
        let t = Thread::with_server("connected", server).await;
        t.reload().await.unwrap_err();
        t.assert_same_idle_thread().await;
        t.close().await;
        t.assert_trace(&[START]);
    }
}

#[tokio::test]
async fn reload_mcp_blocks_a_second_reload_and_prompt_until_cancelled() {
    let t = Thread::open("hold-status", State::Failed).await;
    let mut pending = Box::pin(t.reload());
    tokio::select! {
        result = &mut pending => panic!("the status reply must still be held: {result:?}"),
        _ = t.host.wait(|e| matches!(&e.body,
            RuntimeEventBody::McpServersUpdated { mcp_servers }
                if mcp_servers.iter().any(|s| s.name == "fixture-barrier")
        )) => {}
    }
    assert!(matches!(t.reload().await, Err(Error::Conflict(_))));
    assert!(matches!(
        t.rt.prompt(&t.session.id, "blocked").await,
        Err(Error::Conflict(_))
    ));
    t.assert_same_idle_thread().await;
    t.assert_trace(&[START, RELOAD, STATUS]);

    // Dropping the caller closes the reply channel. The fake delivers the
    // abandoned status before answering the next turn, in the same process.
    drop(pending);
    t.rt.prompt(&t.session.id, "after cancellation")
        .await
        .unwrap();
    assert_eq!(
        terminal(&t.host.wait(is_terminal).await),
        Some(TurnTerminalStatus::Completed)
    );
    assert_eq!(user_texts(&t.host), ["after cancellation"]);
    assert_eq!(
        t.rt.get(&t.session.id).await.unwrap().native_thread_id,
        t.session.native_thread_id
    );
    assert!(!t.host.all().iter().any(|e| matches!(&e.body,
        RuntimeEventBody::McpServersUpdated { mcp_servers }
            if mcp_servers.iter().any(|s| s.name == "otto" && s.state != State::Failed)
    )));
    t.assert_trace(&[START, RELOAD, STATUS, "turn/start"]);
    t.close().await;
}

#[tokio::test]
async fn reload_mcp_neither_interrupts_a_busy_turn_nor_reopens_a_closed_thread() {
    let t = Thread::open("connected", State::Added).await;
    t.rt.prompt(&t.session.id, "hang").await.unwrap();
    t.host.wait_n(is_type("turn_item.updated"), 2).await;
    t.reload().await.unwrap_err();
    assert!(t.rt.interrupt(&t.session.id).await.unwrap());
    assert_eq!(
        terminal(&t.host.wait(is_terminal).await),
        Some(TurnTerminalStatus::Interrupted)
    );
    t.close().await;
    t.reload().await.unwrap_err();
    assert_eq!(
        t.rt.get(&t.session.id).await.unwrap().status,
        RuntimeSessionStatus::Closed
    );
    t.assert_trace(&[START, "turn/start"]);
}
