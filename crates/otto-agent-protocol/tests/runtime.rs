//! End to end: the real `AgentRuntime` + the real drivers over stdio — the
//! ACP driver against `otto-fake-agent`, the Codex driver against
//! `otto-fake-codex` (a fake `codex app-server`) — with a real (in-memory)
//! SQLite store.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Utc;
use otto_agent_protocol::acp::AcpDriver;
use otto_agent_protocol::claude::ClaudeDriver;
use otto_agent_protocol::codex::CodexDriver;
use otto_agent_protocol::ring::RingLimits;
use otto_agent_protocol::{
    AgentRuntime, DriverFactory, LaunchSpec, McpDelivery, McpServerDef, RuntimeConfig, RuntimeHost,
    StructuredDriver,
};
use otto_core::agent_runtime::{
    ApprovalDecision, Attachment, AttachmentKind, CancelReason, CreateRuntimeSessionReq,
    PromptFile, PromptImage, ProviderSessionStatus, ProviderTurnStatus, RuntimeAccessMode,
    RuntimeEvent, RuntimeEventBody, RuntimePromptReq, RuntimeProvider, RuntimeReplay,
    RuntimeRequestStatus, RuntimeSession, RuntimeSessionStatus, TurnItem, TurnItemKind,
    TurnItemStatus, TurnTerminalStatus,
};
use otto_core::domain::Workspace;
use otto_core::{Error, Id, Result};
use otto_state::{AgentRuntimeRepo, DbPool};

/// A fake binary's path. `CARGO_BIN_EXE_*` is the BUILD machine's path, frozen
/// at compile time; a nextest archive run (CI shards) unpacks the binaries
/// elsewhere and exports the real location as `NEXTEST_BIN_EXE_*`.
macro_rules! fake_bin {
    ($name:literal) => {
        std::env::var(concat!("NEXTEST_BIN_EXE_", $name))
            .unwrap_or_else(|_| env!(concat!("CARGO_BIN_EXE_", $name)).to_string())
    };
}
const WAIT: Duration = Duration::from_secs(15);

struct TestHost {
    root: String,
    settings: serde_json::Value,
    refuse: bool,
    linked_cap: std::sync::atomic::AtomicUsize,
    fake_acp: bool,
    /// Only the manual reload cases give the fake Codex process a catalog.
    codex_reload: Option<&'static str>,
    mcp_servers: Vec<otto_core::agent_runtime::McpServerStatus>,
    /// Refuse only this provider's spawns (a council seat that cannot start).
    refuse_provider: Mutex<Option<RuntimeProvider>>,
    prepared: Mutex<Vec<LaunchSpec>>,
    events: Mutex<Vec<Arc<RuntimeEvent>>>,
    notify: tokio::sync::Notify,
    /// Teach delegation (the daemon host does; most tests keep prompts plain).
    teaches: std::sync::atomic::AtomicBool,
}

#[async_trait::async_trait]
impl RuntimeHost for TestHost {
    async fn max_linked_open(&self) -> usize {
        self.linked_cap.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn teaches_delegation(&self) -> bool {
        self.teaches.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn builtin_context_target(&self, slug: &str) -> bool {
        self.settings.get("context").is_some() && slug == "muse"
    }

    async fn workspace(&self, id: &Id) -> Result<Workspace> {
        Ok(Workspace {
            id: id.clone(),
            name: "W".into(),
            root_path: self.root.clone(),
            settings: self.settings.clone(),
            archived: false,
            created_at: Utc::now(),
        })
    }
    async fn sandboxed(&self, _s: &RuntimeSession) -> bool {
        false
    }
    async fn prepare_spawn(
        &self,
        _ws: &Workspace,
        s: &RuntimeSession,
        spec: &mut LaunchSpec,
        _mcp: McpDelivery,
    ) -> Result<Vec<McpServerDef>> {
        if self.refuse || *self.refuse_provider.lock().unwrap() == Some(s.provider) {
            return Err(Error::Invalid(
                "refusing to start an agent session here".into(),
            ));
        }
        // Prove the runtime spawns the PREPARED spec (the safety pipeline's).
        spec.env.push(("OTTO_PREPARED".into(), "1".into()));
        if let Some(mode) = self.codex_reload {
            spec.env
                .push(("OTTO_FAKE_CODEX_RELOAD".into(), mode.into()));
        }
        // Exercise the production ACP adapters (including their launch flags)
        // over an isolated stdio agent, never an installed CLI.
        if self.fake_acp {
            spec.program = fake_bin!("otto-fake-agent");
            spec.env.push((
                "OTTO_ACP_SIDEBAND_FILE".into(),
                format!("{}/sideband.jsonl", self.root),
            ));
        }
        // otto-context's agy bundle (env, not `--add-dir`).
        if s.provider == RuntimeProvider::Agy {
            spec.env.push((
                "OTTO_AGY_CONTEXT_DIR".into(),
                format!("{}/bundle", self.root),
            ));
        }
        self.prepared.lock().unwrap().push(spec.clone());
        Ok(Vec::new())
    }
    fn mcp_status(&self, _s: &RuntimeSession) -> Vec<otto_core::agent_runtime::McpServerStatus> {
        self.mcp_servers.clone()
    }
    fn publish(&self, _s: &RuntimeSession, event: Arc<RuntimeEvent>) {
        self.events.lock().unwrap().push(event);
        self.notify.notify_waiters();
    }
}

impl TestHost {
    fn new(root: &str, refuse: bool) -> Arc<Self> {
        Arc::new(Self {
            root: root.into(),
            settings: serde_json::json!({}),
            refuse,
            linked_cap: std::sync::atomic::AtomicUsize::new(
                otto_agent_protocol::runtime::MAX_LINKED_OPEN,
            ),
            fake_acp: false,
            codex_reload: None,
            mcp_servers: Vec::new(),
            refuse_provider: Mutex::default(),
            prepared: Mutex::default(),
            events: Mutex::default(),
            notify: tokio::sync::Notify::new(),
            teaches: std::sync::atomic::AtomicBool::new(false),
        })
    }

    fn all(&self) -> Vec<RuntimeEvent> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .map(|e| (**e).clone())
            .collect()
    }

    async fn wait_n(&self, pred: impl Fn(&RuntimeEvent) -> bool, n: usize) -> RuntimeEvent {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable(); // registered before the check
            let hits: Vec<RuntimeEvent> = self.all().into_iter().filter(|e| pred(e)).collect();
            if hits.len() >= n {
                return hits[n - 1].clone();
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                panic!("timed out waiting for {n}; events: {:#?}", self.all());
            }
        }
    }

    async fn wait(&self, pred: impl Fn(&RuntimeEvent) -> bool) -> RuntimeEvent {
        self.wait_n(pred, 1).await
    }

    /// The latest state of every turn item, by ordinal.
    fn items(&self) -> Vec<TurnItem> {
        let mut by_id = std::collections::BTreeMap::new();
        for e in self.all() {
            if let RuntimeEventBody::TurnItemUpdated { turn_item } = e.body {
                by_id.insert(turn_item.id.clone(), turn_item);
            }
        }
        let mut v: Vec<TurnItem> = by_id.into_values().collect();
        v.sort_by_key(|i| i.ordinal);
        v
    }
}

fn drivers() -> Arc<dyn DriverFactory> {
    Arc::new(|p: RuntimeProvider| -> Option<Box<dyn StructuredDriver>> {
        Some(match p {
            RuntimeProvider::Codex => {
                Box::new(CodexDriver::with_program(fake_bin!("otto-fake-codex")))
            }
            RuntimeProvider::Agy => Box::new(AcpDriver::agy(&fake_bin!("otto-fake-agent"))),
            // A signed-out ACP agent.
            RuntimeProvider::Grok => Box::new(AcpDriver::new(
                p,
                fake_bin!("otto-fake-agent"),
                vec!["--refuse-session".into()],
            )),
            RuntimeProvider::Claude => {
                Box::new(ClaudeDriver::with_program(fake_bin!("otto-fake-claude")))
            }
            RuntimeProvider::Muse => Box::new(AcpDriver::muse(&fake_bin!("otto-fake-agent"))),
            _ => Box::new(AcpDriver::new(p, fake_bin!("otto-fake-agent"), Vec::new())),
        })
    })
}

async fn pool() -> DbPool {
    let opts = sqlx::sqlite::SqliteConnectOptions::new()
        .in_memory(true)
        .foreign_keys(true);
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(opts)
        .await
        .unwrap();
    otto_state::migrator().run(&pool).await.unwrap();
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, display_name, is_root, created_at) \
         VALUES ('u1', 'u', 'x', 'U', 0, ?)",
    )
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO workspaces (id, name, root_path, created_at) VALUES ('w1', 'W', '/tmp', ?)",
    )
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    pool.into()
}

fn runtime(pool: &DbPool, host: &Arc<TestHost>, config: RuntimeConfig) -> AgentRuntime {
    let config = RuntimeConfig {
        attachments_dir: std::path::Path::new(&host.root).join("attachments"),
        ..config
    };
    AgentRuntime::new(
        AgentRuntimeRepo::new(pool.clone()),
        Arc::clone(host) as Arc<dyn RuntimeHost>,
        drivers(),
        config,
    )
}

async fn create(rt: &AgentRuntime, cwd: &str) -> RuntimeSession {
    create_as(rt, cwd, RuntimeProvider::Muse).await
}

async fn create_as(rt: &AgentRuntime, cwd: &str, provider: RuntimeProvider) -> RuntimeSession {
    rt.create(
        &"u1".into(),
        &"w1".into(),
        CreateRuntimeSessionReq {
            title_auto: false,
            provider: Some(provider),
            cwd: Some(cwd.into()),
            title: None,
            model: None,
            access_mode: None,
            meta: None,
        },
    )
    .await
    .unwrap()
}

fn terminal(e: &RuntimeEvent) -> Option<TurnTerminalStatus> {
    match &e.body {
        RuntimeEventBody::TurnTerminal { status, .. } => Some(*status),
        _ => None,
    }
}

fn is_terminal(e: &RuntimeEvent) -> bool {
    terminal(e).is_some()
}

fn is_ready(e: &RuntimeEvent) -> bool {
    matches!(&e.body, RuntimeEventBody::ProviderSessionUpdated { provider_session }
        if provider_session.status == ProviderSessionStatus::Ready)
}

fn is_type(t: &'static str) -> impl Fn(&RuntimeEvent) -> bool {
    move |e| e.body.type_name() == t
}

#[tokio::test]
async fn echo_turn_streams_entity_upserts_in_sequence_order() {
    let dir = tempfile::tempdir().unwrap();
    let pool = pool().await;
    let host = TestHost::new(dir.path().to_str().unwrap(), false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create(&rt, dir.path().to_str().unwrap()).await;
    host.wait(is_ready).await;
    let s = rt.get(&s.id).await.unwrap();
    assert_eq!(s.status, RuntimeSessionStatus::Idle);
    assert!(s.native_thread_id.as_deref().unwrap().starts_with("fake-"));
    assert_eq!(
        host.prepared.lock().unwrap()[0].env.last().unwrap().0,
        "OTTO_PREPARED"
    );

    let r = rt.prompt(&s.id, "hello").await.unwrap();
    assert!(
        matches!(rt.prompt(&s.id, "again").await, Err(Error::Conflict(_))),
        "one turn at a time"
    );
    let fin = host.wait(is_terminal).await;
    assert_eq!(terminal(&fin), Some(TurnTerminalStatus::Completed));

    let evs = host.all();
    assert!(
        evs.windows(2).all(|w| w[1].sequence == w[0].sequence + 1),
        "dense, increasing"
    );
    // Streaming: the assistant item is re-emitted whole with growing text,
    // `streaming: true`, then settled. The first chunk goes out at once; the
    // second lands inside the 50 ms coalescing window and is superseded by
    // the settled item (T3 Code coalesces the same way).
    let texts: Vec<(String, bool)> = evs
        .iter()
        .filter_map(|e| match &e.body {
            RuntimeEventBody::TurnItemUpdated { turn_item } => match &turn_item.kind {
                TurnItemKind::AssistantMessage {
                    text, streaming, ..
                } => Some((text.clone(), *streaming)),
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(
        texts,
        vec![("echo: ".into(), true), ("echo: hello".into(), false)]
    );
    let items = host.items();
    let kinds: Vec<&str> = items
        .iter()
        .map(|i| match i.kind {
            TurnItemKind::UserMessage { .. } => "user",
            TurnItemKind::Reasoning { .. } => "reasoning",
            TurnItemKind::AssistantMessage { .. } => "assistant",
            _ => "other",
        })
        .collect();
    assert_eq!(kinds, vec!["user", "reasoning", "assistant"]);
    assert!(items
        .iter()
        .all(|i| i.turn_id.as_deref() == Some(r.turn_id.as_str())));
    assert!(items
        .iter()
        .all(|i| i.status == TurnItemStatus::Completed && !i.is_streaming()));

    // Replay: exact events after any sequence…
    let RuntimeReplay::Events {
        events,
        last_sequence,
    } = rt.replay(&s.id, evs[3].sequence).await.unwrap()
    else {
        panic!("expected events")
    };
    assert_eq!(events, evs[4..].to_vec());
    assert_eq!(last_sequence, evs.last().unwrap().sequence);
    // …or nothing when up to date.
    assert!(
        matches!(rt.replay(&s.id, last_sequence).await.unwrap(), RuntimeReplay::Events { events, .. } if events.is_empty())
    );
    assert_eq!(
        rt.get(&s.id).await.unwrap().status,
        RuntimeSessionStatus::Idle
    );
    rt.close(&s.id).await.unwrap();
}

#[tokio::test]
async fn approval_round_trip_validates_decisions_and_resolves_the_request() {
    let dir = tempfile::tempdir().unwrap();
    let pool = pool().await;
    let host = TestHost::new(dir.path().to_str().unwrap(), false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create(&rt, dir.path().to_str().unwrap()).await;
    rt.prompt(&s.id, "ask").await.unwrap();
    let req = host.wait(is_type("runtime_request.updated")).await;
    let RuntimeEventBody::RuntimeRequestUpdated { runtime_request } = req.body else {
        unreachable!()
    };
    assert_eq!(runtime_request.status, RuntimeRequestStatus::Pending);
    assert_eq!(
        rt.get(&s.id).await.unwrap().status,
        RuntimeSessionStatus::AwaitingPermission
    );
    assert!(matches!(
        rt.respond(&s.id, "nope", ApprovalDecision::Accept).await,
        Err(Error::NotFound(_))
    ));
    assert!(
        matches!(
            rt.respond(&s.id, &runtime_request.id, ApprovalDecision::AcceptAlways)
                .await,
            Err(Error::Invalid(_))
        ),
        "not offered"
    );
    rt.respond(
        &s.id,
        &runtime_request.id,
        ApprovalDecision::AcceptForSession,
    )
    .await
    .unwrap();
    let fin = host.wait(is_terminal).await;
    assert_eq!(terminal(&fin), Some(TurnTerminalStatus::Completed));
    let resolved = host
        .all()
        .into_iter()
        .rev()
        .find_map(|e| match e.body {
            RuntimeEventBody::RuntimeRequestUpdated { runtime_request } => Some(runtime_request),
            _ => None,
        })
        .unwrap();
    assert_eq!(resolved.status, RuntimeRequestStatus::Resolved);
    assert_eq!(resolved.decision, Some(ApprovalDecision::AcceptForSession));
    let items = host.items();
    assert!(items.iter().any(
        |i| matches!(&i.kind, TurnItemKind::CommandExecution { input, output: Some(o), .. }
        if input == "ls" && o == "a.txt\n")
            && i.status == TurnItemStatus::Completed
    ));
    assert!(items
        .iter()
        .any(|i| matches!(i.kind, TurnItemKind::ApprovalRequest { .. })
            && i.status == TurnItemStatus::Completed));
    assert!(rt
        .respond(&s.id, &runtime_request.id, ApprovalDecision::Accept)
        .await
        .is_err());
    rt.close(&s.id).await.unwrap();
}

#[tokio::test]
async fn interrupt_ends_the_turn_and_cancels_pending_requests() {
    let dir = tempfile::tempdir().unwrap();
    let pool = pool().await;
    let host = TestHost::new(dir.path().to_str().unwrap(), false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create(&rt, dir.path().to_str().unwrap()).await;

    assert!(!rt.any_turn_running(), "idle before the prompt");
    rt.prompt(&s.id, "hang").await.unwrap();
    host.wait(is_type("turn_item.updated")).await;
    host.wait_n(is_type("turn_item.updated"), 2).await; // user + streaming chunk
    assert!(rt.any_turn_running(), "the keep-awake hold sees the turn");
    assert!(rt.interrupt(&s.id).await.unwrap());
    let fin = host.wait(is_terminal).await;
    assert_eq!(terminal(&fin), Some(TurnTerminalStatus::Interrupted));
    assert!(!rt.any_turn_running(), "released once the turn ends");
    assert!(
        !rt.interrupt(&s.id).await.unwrap(),
        "nothing left to interrupt"
    );
    assert!(
        host.items()
            .iter()
            .all(|i| !i.status.is_open() && !i.is_streaming()),
        "open items settled"
    );

    rt.prompt(&s.id, "ask").await.unwrap();
    host.wait(is_type("runtime_request.updated")).await;
    rt.interrupt(&s.id).await.unwrap();
    let fin = host.wait_n(is_terminal, 2).await;
    assert_eq!(terminal(&fin), Some(TurnTerminalStatus::Interrupted));
    assert!(host.all().iter().any(|e| matches!(&e.body,
        RuntimeEventBody::RuntimeRequestUpdated { runtime_request } if runtime_request.status == RuntimeRequestStatus::Cancelled)));
    rt.close(&s.id).await.unwrap();
}

#[tokio::test]
async fn ignored_interrupt_kills_the_group_and_the_next_prompt_resumes_via_load() {
    let dir = tempfile::tempdir().unwrap();
    let pool = pool().await;
    let host = TestHost::new(dir.path().to_str().unwrap(), false);
    let rt = runtime(
        &pool,
        &host,
        RuntimeConfig {
            interrupt_grace: Duration::from_millis(300),
            ..RuntimeConfig::default()
        },
    );
    let s = create(&rt, dir.path().to_str().unwrap()).await;
    host.wait(is_ready).await;
    let native = rt.get(&s.id).await.unwrap().native_thread_id.unwrap();

    rt.prompt(&s.id, "hang-hard").await.unwrap();
    host.wait_n(is_type("turn_item.updated"), 2).await;
    rt.interrupt(&s.id).await.unwrap();
    let fin = host.wait(is_terminal).await;
    assert_eq!(terminal(&fin), Some(TurnTerminalStatus::Interrupted));
    host.wait(|e| {
        matches!(&e.body, RuntimeEventBody::ProviderSessionUpdated { provider_session }
        if provider_session.status == ProviderSessionStatus::Stopped)
    })
    .await;
    assert_eq!(
        rt.get(&s.id).await.unwrap().status,
        RuntimeSessionStatus::Dormant
    );

    // Respawn on demand: session/load of the same ACP session; its replayed
    // history ("(history)") never reaches the timeline.
    rt.prompt(&s.id, "back").await.unwrap();
    host.wait_n(is_terminal, 2).await;
    assert_eq!(
        rt.get(&s.id).await.unwrap().native_thread_id.unwrap(),
        native
    );
    assert!(host.items().iter().all(|i| !matches!(&i.kind, TurnItemKind::AssistantMessage { text, .. } if text.contains("history"))));
    assert_eq!(
        host.prepared.lock().unwrap().len(),
        2,
        "safety prep per spawn"
    );
    rt.close(&s.id).await.unwrap();
}

#[tokio::test]
async fn crash_mid_turn_fails_it_as_transport_error_with_stderr() {
    let dir = tempfile::tempdir().unwrap();
    let pool = pool().await;
    let host = TestHost::new(dir.path().to_str().unwrap(), false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create(&rt, dir.path().to_str().unwrap()).await;
    rt.prompt(&s.id, "garbage").await.unwrap();
    host.wait(is_terminal).await;
    assert!(host.items().iter().any(|i| matches!(&i.kind, TurnItemKind::Error { failure } if failure.message.contains("not json"))));

    rt.prompt(&s.id, "crash").await.unwrap();
    let fin = host.wait_n(is_terminal, 2).await;
    let RuntimeEventBody::TurnTerminal {
        status,
        failure: Some(f),
        ..
    } = &fin.body
    else {
        panic!("{fin:?}")
    };
    assert_eq!(*status, TurnTerminalStatus::Failed);
    assert_eq!(f.class, "transport_error");
    assert!(
        f.message.contains("code 3") && f.message.contains("crashing on purpose"),
        "{}",
        f.message
    );
    assert!(host.items().iter().any(
        |i| matches!(&i.kind, TurnItemKind::Error { failure } if failure.class == "transport_error")
    ));
    host.wait(|e| {
        matches!(&e.body, RuntimeEventBody::ProviderSessionUpdated { provider_session }
        if provider_session.status == ProviderSessionStatus::Stopped)
    })
    .await;
    assert_eq!(
        rt.get(&s.id).await.unwrap().status,
        RuntimeSessionStatus::Dormant
    );
    rt.close(&s.id).await.unwrap();
}

#[tokio::test]
async fn plans_and_refused_client_methods() {
    let dir = tempfile::tempdir().unwrap();
    let pool = pool().await;
    let host = TestHost::new(dir.path().to_str().unwrap(), false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create(&rt, dir.path().to_str().unwrap()).await;
    rt.prompt(&s.id, "plan").await.unwrap();
    let plan = host.wait(is_type("plan.updated")).await;
    let RuntimeEventBody::PlanUpdated { plan } = plan.body else {
        unreachable!()
    };
    assert_eq!(plan.steps.len(), 2);
    host.wait(is_terminal).await;
    rt.prompt(&s.id, "fs").await.unwrap();
    host.wait_n(is_terminal, 2).await;
    assert!(host.items().iter().any(|i| matches!(&i.kind, TurnItemKind::AssistantMessage { text, .. } if text == "fs refused -32601")));
    rt.close(&s.id).await.unwrap();
}

#[tokio::test]
async fn refused_spawn_fails_the_create_and_leaves_no_row() {
    let dir = tempfile::tempdir().unwrap();
    let pool = pool().await;
    let host = TestHost::new(dir.path().to_str().unwrap(), true);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let err = rt
        .create(
            &"u1".into(),
            &"w1".into(),
            CreateRuntimeSessionReq {
                provider: Some(RuntimeProvider::Muse),
                ..CreateRuntimeSessionReq::default()
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Invalid(m) if m.contains("refusing")));
    assert!(rt.list(&"w1".into(), None).await.unwrap().is_empty());
    assert!(host.all().is_empty(), "nothing spawned");
}

#[tokio::test]
async fn snapshot_past_replay_limits_and_recovery_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let pool = pool().await;
    let host = TestHost::new(dir.path().to_str().unwrap(), false);
    let small = RuntimeConfig {
        ring: RingLimits {
            max_events: 8,
            max_bytes: usize::MAX,
        },
        // Every chunk its own event, to overflow the ring.
        stream_coalesce: Duration::ZERO,
        ..RuntimeConfig::default()
    };
    let rt = runtime(&pool, &host, small.clone());
    let s = create(&rt, dir.path().to_str().unwrap()).await;
    let first = rt.prompt(&s.id, "big:20").await.unwrap();
    host.wait(is_terminal).await;

    // Out of the ring → a snapshot of every entity instead.
    let RuntimeReplay::Snapshot {
        snapshot_sequence,
        snapshot,
    } = rt.replay(&s.id, first.sequence).await.unwrap()
    else {
        panic!("expected a snapshot")
    };
    assert_eq!(snapshot_sequence, host.all().last().unwrap().sequence);
    assert_eq!(snapshot.turns.len(), 1);
    assert_eq!(snapshot.turns[0].status, ProviderTurnStatus::Completed);
    assert!(snapshot.turn_items.iter().any(|i| matches!(&i.kind, TurnItemKind::AssistantMessage { text, streaming: false, .. } if text == &"x".repeat(20))));

    // Leave a turn waiting on a request, then "restart": a fresh runtime on the same DB.
    rt.prompt(&s.id, "ask").await.unwrap();
    host.wait(is_type("runtime_request.updated")).await;
    rt.flush(&s.id).await;
    rt.shutdown().await;
    let seen = host.all().last().unwrap().sequence;

    let host2 = TestHost::new(dir.path().to_str().unwrap(), false);
    let rt2 = runtime(&pool, &host2, small);
    assert_eq!(rt2.recover().await.unwrap(), 1);
    let RuntimeReplay::Snapshot {
        snapshot_sequence,
        snapshot,
    } = rt2.replay(&s.id, 0).await.unwrap()
    else {
        panic!("a fresh daemon has no ring: snapshot")
    };
    assert!(
        snapshot_sequence > seen,
        "recovery writes above anything a client saw"
    );
    let statuses: Vec<ProviderTurnStatus> = snapshot.turns.iter().map(|t| t.status).collect();
    assert_eq!(
        statuses,
        vec![
            ProviderTurnStatus::Completed,
            ProviderTurnStatus::Interrupted
        ]
    );
    assert!(snapshot
        .runtime_requests
        .iter()
        .all(|r| r.status == RuntimeRequestStatus::Expired));
    assert!(snapshot.turn_items.iter().all(|i| !i.status.is_open()));
    assert_eq!(
        snapshot.provider_session.unwrap().status,
        ProviderSessionStatus::Stopped
    );
    assert_eq!(
        rt2.get(&s.id).await.unwrap().status,
        RuntimeSessionStatus::Dormant
    );

    // The next life resumes the ACP session and sequences above the floor.
    rt2.prompt(&s.id, "hi").await.unwrap();
    host2.wait(is_terminal).await;
    assert!(host2.all()[0].sequence > snapshot_sequence);
    rt2.close(&s.id).await.unwrap();
}

/// Boot recovery settles every other thread when one names a provider this
/// build doesn't have (`gemini` was one).
#[tokio::test]
async fn a_thread_on_a_removed_provider_does_not_stop_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let mut threads = Vec::new();
    for n in 1..=3 {
        let s = create_as(&rt, cwd, RuntimeProvider::Muse).await;
        rt.prompt(&s.id, "ask").await.unwrap();
        host.wait_n(is_type("runtime_request.updated"), n).await;
        rt.flush(&s.id).await;
        threads.push(s.id);
    }
    rt.shutdown().await;
    // The middle one, so a stop at it would leave a later thread open.
    threads.sort();
    let gone = threads.remove(1);
    sqlx::query("UPDATE agent_runtime_sessions SET provider = 'gemini' WHERE id = ?")
        .bind(&gone)
        .execute(&pool)
        .await
        .unwrap();

    let rt2 = runtime(&pool, &TestHost::new(cwd, false), RuntimeConfig::default());
    assert_eq!(rt2.recover().await.unwrap(), 2);
    for id in &threads {
        let RuntimeReplay::Snapshot { snapshot, .. } = rt2.replay(id, 0).await.unwrap() else {
            panic!("a fresh daemon has no ring: snapshot")
        };
        assert_eq!(snapshot.turns[0].status, ProviderTurnStatus::Interrupted);
    }
    assert!(rt2.get(&gone).await.is_err());
}

// ---- per-turn model / effort / images ----------------------------------

fn last_assistant_text(host: &TestHost) -> String {
    host.items()
        .iter()
        .rev()
        .find_map(|i| match &i.kind {
            TurnItemKind::AssistantMessage { text, .. } => Some(text.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn codex_takes_model_effort_and_images_per_turn_without_a_respawn() {
    let dir = tempfile::tempdir().unwrap();
    let pool = pool().await;
    let host = TestHost::new(dir.path().to_str().unwrap(), false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create_as(&rt, dir.path().to_str().unwrap(), RuntimeProvider::Codex).await;
    let req = RuntimePromptReq {
        text: "look".into(),
        model: Some("m2".into()),
        effort: Some("high".into()),
        images: vec![PromptImage {
            mime: "image/png".into(),
            data_base64: "iVBORw0KGgo=".into(),
            name: None,
        }],
        ..RuntimePromptReq::default()
    };
    rt.prompt_with(&s.id, &req).await.unwrap();
    let fin = host.wait(is_terminal).await;
    assert_eq!(terminal(&fin), Some(TurnTerminalStatus::Completed));
    assert_eq!(last_assistant_text(&host), "echo: look [m2 high 1]");
    assert_eq!(host.prepared.lock().unwrap().len(), 1, "switched live");
    assert_eq!(rt.get(&s.id).await.unwrap().model.as_deref(), Some("m2"));
    let bad = RuntimePromptReq {
        images: vec![PromptImage {
            mime: "text/plain".into(),
            data_base64: "eA==".into(),
            name: None,
        }],
        ..RuntimePromptReq::of("x")
    };
    assert!(matches!(
        rt.prompt_with(&s.id, &bad).await,
        Err(Error::Invalid(_))
    ));
    rt.close(&s.id).await.unwrap();
}

/// A prompt takes at most 20 attachments, each named in at most 1 KiB (the
/// saved draft's caps).
#[tokio::test]
async fn prompt_attachments_are_capped_in_count_and_name_length() {
    let dir = tempfile::tempdir().unwrap();
    let pool = pool().await;
    let host = TestHost::new(dir.path().to_str().unwrap(), false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create_as(&rt, dir.path().to_str().unwrap(), RuntimeProvider::Codex).await;
    let image = |name: Option<String>| PromptImage {
        mime: "image/png".into(),
        data_base64: "iVBORw0KGgo=".into(),
        name,
    };
    let with_images = |n: usize| RuntimePromptReq {
        images: (0..n).map(|_| image(None)).collect(),
        ..RuntimePromptReq::of("look")
    };
    assert!(matches!(
        rt.prompt_with(&s.id, &with_images(21)).await,
        Err(Error::PayloadTooLarge(_))
    ));
    let long = "a".repeat(1025);
    let named_image = RuntimePromptReq {
        images: vec![image(Some(long.clone()))],
        ..RuntimePromptReq::of("look")
    };
    assert!(matches!(
        rt.prompt_with(&s.id, &named_image).await,
        Err(Error::Invalid(_))
    ));
    let named_pdf = RuntimePromptReq {
        files: vec![PromptFile {
            mime: "application/pdf".into(),
            name: long,
            data_base64: "JVBERi0xLjQ=".into(),
            path: None,
        }],
        ..RuntimePromptReq::of("look")
    };
    assert!(matches!(
        rt.prompt_with(&s.id, &named_pdf).await,
        Err(Error::Invalid(_))
    ));
    rt.prompt_with(&s.id, &with_images(20)).await.unwrap();
    let fin = host.wait(is_terminal).await;
    assert_eq!(terminal(&fin), Some(TurnTerminalStatus::Completed));
    assert_eq!(last_assistant_text(&host), "echo: look [- - 20]");
    rt.close(&s.id).await.unwrap();
}

#[tokio::test]
async fn acp_model_switch_respawns_and_resumes_and_unsupported_input_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let pool = pool().await;
    let host = TestHost::new(dir.path().to_str().unwrap(), false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    // No model or effort config option (the plain ACP flavour).
    let s = create_as(&rt, dir.path().to_str().unwrap(), RuntimeProvider::Opencode).await;
    rt.prompt(&s.id, "hi").await.unwrap();
    host.wait(is_terminal).await;
    let native = rt.get(&s.id).await.unwrap().native_thread_id;
    let switch = RuntimePromptReq {
        model: Some("m2".into()),
        ..RuntimePromptReq::of("again")
    };
    rt.prompt_with(&s.id, &switch).await.unwrap();
    let fin = host.wait_n(is_terminal, 2).await;
    assert_eq!(terminal(&fin), Some(TurnTerminalStatus::Completed));
    let spawns = host.prepared.lock().unwrap().clone();
    assert_eq!(spawns.len(), 2, "no live switch: a respawn");
    assert!(spawns[1].args.windows(2).any(|w| w == ["--model", "m2"]));
    let now = rt.get(&s.id).await.unwrap();
    assert_eq!(now.model.as_deref(), Some("m2"));
    assert_eq!(
        now.native_thread_id, native,
        "the session was loaded, not replaced"
    );
    // the same model again: no respawn
    rt.prompt_with(&s.id, &switch).await.unwrap();
    host.wait_n(is_terminal, 3).await;
    assert_eq!(host.prepared.lock().unwrap().len(), 2);
    let image = RuntimePromptReq {
        images: vec![PromptImage {
            mime: "image/png".into(),
            data_base64: "iVBORw0KGgo=".into(),
            name: None,
        }],
        ..RuntimePromptReq::of("look")
    };
    let effort = RuntimePromptReq {
        effort: Some("high".into()),
        ..RuntimePromptReq::of("think")
    };
    match rt.prompt_with(&s.id, &image).await {
        Err(Error::Invalid(m)) => assert!(m.starts_with("opencode does not"), "{m}"),
        other => panic!("{other:?}"),
    }
    // An effort the agent cannot take runs the turn at its default (a notice
    // says so) and is not stored as the thread's effort.
    rt.prompt_with(&s.id, &effort).await.unwrap();
    host.wait_n(is_terminal, 4).await;
    assert_eq!(rt.get(&s.id).await.unwrap().effort, None);
    rt.close(&s.id).await.unwrap();
}

// ---- Muse Code (`muse acp`) -------------------------------------------

/// The Muse flavor through the real runtime (fake ACP agent): its launch
/// argv and env reach the safety pipeline, a turn round-trips, an approval
/// resolves, and effort goes as `thought_level` once the agent lists it.
#[tokio::test]
async fn muse_runs_on_acp_through_the_runtime_with_approvals() {
    let dir = tempfile::tempdir().unwrap();
    let pool = pool().await;
    let host = TestHost::new(dir.path().to_str().unwrap(), false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create_as(&rt, dir.path().to_str().unwrap(), RuntimeProvider::Muse).await;
    host.wait(is_ready).await;
    let spec = host.prepared.lock().unwrap()[0].clone();
    assert_eq!(spec.args[..2], ["acp", "--trust-workspace"]);
    assert!(spec
        .env
        .contains(&("MUSE_NO_AUTO_UPDATE".into(), "1".into())));
    rt.prompt(&s.id, "hello").await.unwrap();
    host.wait(is_terminal).await;
    assert_eq!(last_assistant_text(&host), "echo: hello");
    rt.prompt(&s.id, "ask").await.unwrap();
    let req = host.wait(is_type("runtime_request.updated")).await;
    let RuntimeEventBody::RuntimeRequestUpdated { runtime_request } = req.body else {
        unreachable!()
    };
    rt.respond(&s.id, &runtime_request.id, ApprovalDecision::Accept)
        .await
        .unwrap();
    let fin = host.wait_n(is_terminal, 2).await;
    assert_eq!(terminal(&fin), Some(TurnTerminalStatus::Completed));
    rt.close(&s.id).await.unwrap();
}

/// LIVE: the installed `muse` (`muse acp` with its offline `echo` provider,
/// no login) through the real runtime and Muse flavor — a prompt round-trip
/// and an image prompt. `cargo test -p otto-agent-protocol --test runtime
/// muse_live -- --ignored` with `muse` on `PATH`.
#[tokio::test]
#[ignore = "needs the real muse CLI"]
async fn muse_live_echo_round_trip_and_image() {
    let dir = tempfile::tempdir().unwrap();
    let wrapper = dir.path().join("muse-echo");
    std::fs::write(&wrapper, "#!/bin/sh\nexec muse \"$@\" --provider echo\n").unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let program = wrapper.display().to_string();
    let pool = pool().await;
    let host = TestHost::new(dir.path().to_str().unwrap(), false);
    let drivers: Arc<dyn DriverFactory> = Arc::new(
        move |_p: RuntimeProvider| -> Option<Box<dyn StructuredDriver>> {
            Some(Box::new(AcpDriver::muse(&program)))
        },
    );
    let rt = AgentRuntime::new(
        AgentRuntimeRepo::new(pool.clone()),
        Arc::clone(&host) as Arc<dyn RuntimeHost>,
        drivers,
        RuntimeConfig {
            attachments_dir: dir.path().join("attachments"),
            ..RuntimeConfig::default()
        },
    );
    let s = create_as(&rt, dir.path().to_str().unwrap(), RuntimeProvider::Muse).await;
    host.wait(is_ready).await;
    let s = rt.get(&s.id).await.unwrap();
    assert!(s.native_thread_id.is_some(), "Muse named its session");
    rt.prompt(&s.id, "hello there").await.unwrap();
    let fin = host.wait(is_terminal).await;
    assert_eq!(terminal(&fin), Some(TurnTerminalStatus::Completed));
    assert_eq!(last_assistant_text(&host), "echo: hello there");
    let image = RuntimePromptReq {
        images: vec![PromptImage {
            mime: "image/png".into(),
            data_base64: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==".into(),
            name: None,
        }],
        ..RuntimePromptReq::of("look")
    };
    rt.prompt_with(&s.id, &image).await.unwrap();
    let fin = host.wait_n(is_terminal, 2).await;
    assert_eq!(terminal(&fin), Some(TurnTerminalStatus::Completed));
    assert!(
        last_assistant_text(&host).starts_with("echo: "),
        "{}",
        last_assistant_text(&host)
    );
    rt.close(&s.id).await.unwrap();
}

// ---- Antigravity (`agy acp`, fake ACP agent) -------------------------

#[tokio::test]
async fn agy_runs_on_acp_with_its_modes_model_and_context_bundle() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_str().unwrap();
    let skill = dir.path().join("bundle/.agents/skills/triage");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(dir.path().join("bundle/AGENTS.md"), "Be terse.\n").unwrap();
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: triage\ndescription: Sort bugs\n---\nbody",
    )
    .unwrap();
    let pool = pool().await;
    let host = TestHost::new(root, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = rt
        .create(
            &"u1".into(),
            &"w1".into(),
            CreateRuntimeSessionReq {
                provider: Some(RuntimeProvider::Agy),
                cwd: Some(root.into()),
                model: Some("gemini-4-argon-high".into()),
                access_mode: Some(RuntimeAccessMode::AutoAcceptEdits),
                ..CreateRuntimeSessionReq::default()
            },
        )
        .await
        .unwrap();
    let say = |text: &str, n: usize| {
        let (rt, host, id, text) = (&rt, &host, s.id.clone(), text.to_string());
        async move {
            rt.prompt(&id, &text).await.unwrap();
            host.wait_n(is_terminal, n).await;
            last_assistant_text(host)
        }
    };
    // `agy acp`, no mode / model flag: both go over the protocol.
    assert_eq!(say("mode", 1).await, "mode: accept-edits");
    let spawn = host.prepared.lock().unwrap()[0].clone();
    assert_eq!(spawn.args, ["acp"]);
    assert_eq!(say("model", 2).await, "model: gemini-4-argon-high");
    assert!(host.all().iter().any(|e| matches!(&e.body,
        RuntimeEventBody::ProviderTurnUpdated { provider_turn }
            if provider_turn.turn_token_usage.as_ref().is_some_and(|u| u.input_tokens == 7
                && u.output_tokens == 3))));
    // The bundle rides the system-prompt append, not a workspace root.
    let system = say("system", 3).await;
    assert!(system.contains("Be terse."), "{system}");
    assert!(
        system.contains(&format!(
            "- triage: Sort bugs ({}/SKILL.md)",
            skill.display()
        )),
        "{system}"
    );

    // Full access is a launch flag: entering and leaving it respawns and
    // loads the session (which re-sends the bundle).
    let full = RuntimePromptReq {
        access_mode: Some(RuntimeAccessMode::FullAccess),
        ..RuntimePromptReq::of("system")
    };
    rt.prompt_with(&s.id, &full).await.unwrap();
    host.wait_n(is_terminal, 4).await;
    assert!(last_assistant_text(&host).contains("Be terse."));
    let spawns = host.prepared.lock().unwrap().clone();
    assert_eq!(spawns.len(), 2);
    assert_eq!(spawns[1].args, ["acp", "--dangerously-skip-permissions"]);
    let back = RuntimePromptReq {
        access_mode: Some(RuntimeAccessMode::ApprovalRequired),
        ..RuntimePromptReq::of("mode")
    };
    rt.prompt_with(&s.id, &back).await.unwrap();
    host.wait_n(is_terminal, 5).await;
    assert_eq!(last_assistant_text(&host), "mode: default");
    let spawns = host.prepared.lock().unwrap().clone();
    assert_eq!(spawns.len(), 3);
    assert_eq!(spawns[2].args, ["acp"]);

    // A tool that needs approval asks (agy acp can), and cancel interrupts.
    rt.prompt(&s.id, "ask").await.unwrap();
    host.wait(is_type("runtime_request.updated")).await;
    assert!(rt.interrupt(&s.id).await.unwrap());
    let fin = host.wait_n(is_terminal, 6).await;
    assert_eq!(terminal(&fin), Some(TurnTerminalStatus::Interrupted));
    rt.close(&s.id).await.unwrap();
}

// ---- Codex app-server (fake) ------------------------------------------

#[path = "runtime/codex_reload.rs"]
mod codex_reload;

#[tokio::test]
async fn codex_streams_deltas_runs_an_approved_command_and_ends_the_turn() {
    let dir = tempfile::tempdir().unwrap();
    let pool = pool().await;
    let host = TestHost::new(dir.path().to_str().unwrap(), false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create_as(&rt, dir.path().to_str().unwrap(), RuntimeProvider::Codex).await;
    host.wait(is_ready).await;
    let s = rt.get(&s.id).await.unwrap();
    assert!(s
        .native_thread_id
        .as_deref()
        .unwrap()
        .starts_with("fake-th-"));
    assert_eq!(s.model.as_deref(), Some("fake-model"));
    let spec = host.prepared.lock().unwrap()[0].clone();
    assert_eq!(spec.tail_args, ["app-server"], "context flags go before it");

    // prompt → streamed deltas → turn end
    rt.prompt(&s.id, "hello").await.unwrap();
    let fin = host.wait(is_terminal).await;
    assert_eq!(terminal(&fin), Some(TurnTerminalStatus::Completed));
    let texts: Vec<(String, bool)> = host
        .all()
        .iter()
        .filter_map(|e| match &e.body {
            RuntimeEventBody::TurnItemUpdated { turn_item } => match &turn_item.kind {
                TurnItemKind::AssistantMessage {
                    text, streaming, ..
                } => Some((text.clone(), *streaming)),
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(
        texts.last().unwrap(),
        &("echo: hello".to_string(), false),
        "{texts:?}"
    );
    assert!(texts.contains(&("echo: ".to_string(), true)), "{texts:?}");
    assert!(host.all().iter().any(|e| matches!(&e.body,
        RuntimeEventBody::ProviderTurnUpdated { provider_turn }
            if provider_turn.turn_token_usage.as_ref().is_some_and(|u| u.input_tokens == 5))));

    // tool call → permission round-trip → command output → turn end
    rt.prompt(&s.id, "ask").await.unwrap();
    let req = host.wait(is_type("runtime_request.updated")).await;
    let RuntimeEventBody::RuntimeRequestUpdated { runtime_request } = req.body else {
        unreachable!()
    };
    assert_eq!(
        rt.get(&s.id).await.unwrap().status,
        RuntimeSessionStatus::AwaitingPermission
    );
    rt.respond(&s.id, &runtime_request.id, ApprovalDecision::Accept)
        .await
        .unwrap();
    let fin = host.wait_n(is_terminal, 2).await;
    assert_eq!(terminal(&fin), Some(TurnTerminalStatus::Completed));
    assert!(host.all().iter().any(|e| matches!(&e.body,
        RuntimeEventBody::CommandOutputDelta { chunk, .. } if chunk == "cleaned\n")));
    let items = host.items();
    assert!(items.iter().any(|i| matches!(&i.kind,
        TurnItemKind::CommandExecution { input, exit_code: Some(0), .. } if input == "make clean")
        && i.status == TurnItemStatus::Completed));
    assert!(items.iter().any(|i| matches!(&i.kind,
        TurnItemKind::ApprovalRequest { reason: Some(r), .. } if r == "clean the build")
        && i.status == TurnItemStatus::Completed));
    rt.close(&s.id).await.unwrap();
}

#[tokio::test]
async fn codex_interrupt_cancels_the_pending_approval_and_ends_interrupted() {
    let dir = tempfile::tempdir().unwrap();
    let pool = pool().await;
    let host = TestHost::new(dir.path().to_str().unwrap(), false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create_as(&rt, dir.path().to_str().unwrap(), RuntimeProvider::Codex).await;

    rt.prompt(&s.id, "hang").await.unwrap();
    host.wait_n(is_type("turn_item.updated"), 2).await; // user + delta
    assert!(rt.interrupt(&s.id).await.unwrap());
    let fin = host.wait(is_terminal).await;
    assert_eq!(terminal(&fin), Some(TurnTerminalStatus::Interrupted));
    assert!(host
        .items()
        .iter()
        .all(|i| !i.status.is_open() && !i.is_streaming()));

    rt.prompt(&s.id, "ask").await.unwrap();
    host.wait(is_type("runtime_request.updated")).await;
    rt.interrupt(&s.id).await.unwrap();
    let fin = host.wait_n(is_terminal, 2).await;
    assert_eq!(terminal(&fin), Some(TurnTerminalStatus::Interrupted));
    assert!(host.all().iter().any(|e| matches!(&e.body,
        RuntimeEventBody::RuntimeRequestUpdated { runtime_request }
            if runtime_request.status == RuntimeRequestStatus::Cancelled)));
    rt.close(&s.id).await.unwrap();
}

#[tokio::test]
async fn codex_resumes_its_thread_after_a_daemon_restart() {
    let dir = tempfile::tempdir().unwrap();
    let pool = pool().await;
    let host = TestHost::new(dir.path().to_str().unwrap(), false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create_as(&rt, dir.path().to_str().unwrap(), RuntimeProvider::Codex).await;
    host.wait(is_ready).await;
    let native = rt.get(&s.id).await.unwrap().native_thread_id.unwrap();
    // A turn in flight when the daemon goes away.
    rt.prompt(&s.id, "hang").await.unwrap();
    host.wait_n(is_type("turn_item.updated"), 2).await;
    rt.flush(&s.id).await;
    rt.shutdown().await;

    let host2 = TestHost::new(dir.path().to_str().unwrap(), false);
    let rt2 = runtime(&pool, &host2, RuntimeConfig::default());
    assert_eq!(rt2.recover().await.unwrap(), 1);
    let RuntimeReplay::Snapshot { snapshot, .. } = rt2.replay(&s.id, 0).await.unwrap() else {
        panic!("snapshot")
    };
    assert_eq!(
        snapshot.turns.iter().map(|t| t.status).collect::<Vec<_>>(),
        vec![ProviderTurnStatus::Interrupted],
        "the in-flight turn ends interrupted"
    );
    // The next prompt respawns `codex app-server` and resumes the same thread.
    rt2.prompt(&s.id, "again").await.unwrap();
    let fin = host2.wait(is_terminal).await;
    assert_eq!(terminal(&fin), Some(TurnTerminalStatus::Completed));
    assert_eq!(
        rt2.get(&s.id).await.unwrap().native_thread_id.unwrap(),
        native
    );
    rt2.close(&s.id).await.unwrap();
}

#[tokio::test]
async fn streaming_chunks_coalesce_inside_the_window_and_flush_after_it() {
    let dir = tempfile::tempdir().unwrap();
    let pool = pool().await;
    let host = TestHost::new(dir.path().to_str().unwrap(), false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create(&rt, dir.path().to_str().unwrap()).await;
    rt.prompt(&s.id, "big:200").await.unwrap();
    host.wait(is_terminal).await;
    let streamed: Vec<String> = host
        .all()
        .iter()
        .filter_map(|e| match &e.body {
            RuntimeEventBody::TurnItemUpdated { turn_item } => match &turn_item.kind {
                TurnItemKind::AssistantMessage { text, .. } => Some(text.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert!(
        streamed.len() < 200,
        "coalesced: {} upserts",
        streamed.len()
    );
    assert_eq!(streamed.last().unwrap(), &"x".repeat(200));
    // Text only grows: no held update is lost or reordered.
    assert!(streamed.windows(2).all(|w| w[1].starts_with(w[0].as_str())));
    rt.close(&s.id).await.unwrap();
}

#[tokio::test]
async fn refused_handshake_fails_the_turn_stops_the_child_and_retries_on_the_next_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let pool = pool().await;
    let host = TestHost::new(dir.path().to_str().unwrap(), false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create_as(&rt, dir.path().to_str().unwrap(), RuntimeProvider::Grok).await;
    // The refusal lands either before the prompt (400 with the reason) or
    // after it (the turn fails with it); never a prompt queued forever.
    let mut turns = 0;
    for n in 1..=2 {
        match rt.prompt(&s.id, "hi").await {
            Ok(_) => {
                turns += 1;
                let fin = host.wait_n(is_terminal, turns).await;
                assert_eq!(terminal(&fin), Some(TurnTerminalStatus::Failed));
            }
            Err(Error::Invalid(m)) => assert!(m.contains("Authentication required"), "{m}"),
            Err(e) => panic!("{e:?}"),
        }
        host.wait_n(
            |e| {
                matches!(&e.body, RuntimeEventBody::ProviderSessionUpdated { provider_session }
                if provider_session.last_error.as_deref() == Some("Authentication required"))
            },
            n,
        )
        .await;
        assert_eq!(
            rt.get(&s.id).await.unwrap().status,
            RuntimeSessionStatus::Dormant
        );
    }
    assert!(
        host.prepared.lock().unwrap().len() >= 2,
        "each prompt respawns"
    );
    rt.close(&s.id).await.unwrap();
}

#[tokio::test]
async fn rename_updates_the_live_entry_and_the_row_also_when_closed() {
    let dir = tempfile::tempdir().unwrap();
    let pool = pool().await;
    let host = TestHost::new(dir.path().to_str().unwrap(), false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create(&rt, dir.path().to_str().unwrap()).await;
    assert!(matches!(
        rt.rename(&s.id, "  ").await,
        Err(Error::Invalid(_))
    ));
    assert_eq!(
        rt.rename(&s.id, " Fix the build ").await.unwrap().title,
        "Fix the build"
    );
    rt.close(&s.id).await.unwrap();
    rt.rename(&s.id, "Closed one").await.unwrap();
    let listed = rt.list(&"w1".into(), None).await.unwrap();
    assert_eq!(listed[0].title, "Closed one");
    // A fresh daemon life reads it from the row.
    let rt2 = runtime(
        &pool,
        &TestHost::new(dir.path().to_str().unwrap(), false),
        RuntimeConfig::default(),
    );
    assert_eq!(rt2.get(&s.id).await.unwrap().title, "Closed one");
}

// ---- access modes, parallel approvals, cancel reasons, attachments ------

fn requests(host: &TestHost) -> Vec<otto_core::agent_runtime::RuntimeRequest> {
    let mut by_id = std::collections::BTreeMap::new();
    for e in host.all() {
        if let RuntimeEventBody::RuntimeRequestUpdated { runtime_request } = e.body {
            by_id.insert(runtime_request.id.clone(), runtime_request);
        }
    }
    by_id.into_values().collect()
}

fn is_pending_request(e: &RuntimeEvent) -> bool {
    matches!(&e.body, RuntimeEventBody::RuntimeRequestUpdated { runtime_request }
        if runtime_request.status == RuntimeRequestStatus::Pending)
}

#[tokio::test]
async fn parallel_approvals_are_live_together_and_answer_out_of_order() {
    let dir = tempfile::tempdir().unwrap();
    let pool = pool().await;
    let host = TestHost::new(dir.path().to_str().unwrap(), false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create(&rt, dir.path().to_str().unwrap()).await;
    let turn = rt.prompt(&s.id, "ask2").await.unwrap().turn_id;
    host.wait_n(is_pending_request, 2).await;
    let pending: Vec<_> = requests(&host)
        .into_iter()
        .filter(|r| r.status == RuntimeRequestStatus::Pending)
        .map(|r| r.id)
        .collect();
    assert_eq!(pending.len(), 2, "both live at once");
    let request = |native: &str| {
        pending
            .iter()
            .find(|id| id.ends_with(&format!(":{native}")))
            .unwrap()
            .clone()
    };
    for c in ["c1", "c2"] {
        let want = format!("{turn}:tool:{c}");
        assert!(host.items().iter().any(|i| matches!(&i.kind,
            TurnItemKind::ApprovalRequest { tool_item_id: Some(t), .. } if *t == want)));
    }
    // The second first: nothing serializes them.
    rt.respond(&s.id, &request("acp-p-c2"), ApprovalDecision::Accept)
        .await
        .unwrap();
    assert_eq!(
        rt.get(&s.id).await.unwrap().status,
        RuntimeSessionStatus::AwaitingPermission,
        "c1 still waits"
    );
    rt.respond(&s.id, &request("acp-p-c1"), ApprovalDecision::Decline)
        .await
        .unwrap();
    let fin = host.wait(is_terminal).await;
    assert_eq!(terminal(&fin), Some(TurnTerminalStatus::Completed));
    let items = host.items();
    let tool = |c: &str| {
        let id = format!("{turn}:tool:{c}");
        items.iter().find(|i| i.id == id).unwrap().clone()
    };
    assert_eq!(
        (tool("c2").status, tool("c2").error),
        (TurnItemStatus::Completed, None)
    );
    assert_eq!(
        (tool("c1").status, tool("c1").error.as_deref()),
        (TurnItemStatus::Failed, Some("denied by the user"))
    );
    rt.close(&s.id).await.unwrap();
}

#[tokio::test]
async fn cancelled_requests_say_why() {
    let dir = tempfile::tempdir().unwrap();
    let pool = pool().await;
    let host = TestHost::new(dir.path().to_str().unwrap(), false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create(&rt, dir.path().to_str().unwrap()).await;
    for (n, reason) in [(1, CancelReason::Interrupt), (2, CancelReason::Closed)] {
        rt.prompt(&s.id, "ask").await.unwrap();
        host.wait_n(is_pending_request, n).await;
        if reason == CancelReason::Interrupt {
            rt.interrupt(&s.id).await.unwrap();
            host.wait(is_terminal).await;
        } else {
            rt.close(&s.id).await.unwrap();
        }
        let suffix = format!(":acp-perm-{n}");
        let req = requests(&host)
            .into_iter()
            .find(|r| r.id.ends_with(&suffix))
            .unwrap();
        let id = req.id.clone();
        assert_eq!(
            (req.status, req.cancel_reason),
            (RuntimeRequestStatus::Cancelled, Some(reason))
        );
        assert!(host.items().iter().any(|i| matches!(&i.kind,
            TurnItemKind::ApprovalRequest { request_id, cancel_reason: Some(r), .. }
                if *request_id == id && *r == reason)
            && i.status == TurnItemStatus::Cancelled));
    }
}

#[tokio::test]
async fn access_mode_sticks_and_switches_live_or_by_respawn() {
    let dir = tempfile::tempdir().unwrap();
    let pool = pool().await;
    let host = TestHost::new(dir.path().to_str().unwrap(), false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create_as(&rt, dir.path().to_str().unwrap(), RuntimeProvider::Agy).await;
    assert_eq!(s.access_mode, RuntimeAccessMode::ApprovalRequired);
    let mode = |m| RuntimePromptReq {
        access_mode: m,
        ..RuntimePromptReq::of("mode")
    };
    // Advertised by the agent: `session/set_mode` on the live process.
    host.wait(is_ready).await;
    rt.prompt_with(&s.id, &mode(Some(RuntimeAccessMode::AutoAcceptEdits)))
        .await
        .unwrap();
    host.wait(is_terminal).await;
    assert_eq!(last_assistant_text(&host), "mode: accept-edits");
    assert_eq!(host.prepared.lock().unwrap().len(), 1, "switched live");
    // It sticks.
    rt.prompt_with(&s.id, &mode(None)).await.unwrap();
    host.wait_n(is_terminal, 2).await;
    assert_eq!(last_assistant_text(&host), "mode: accept-edits");
    // A launch flag: a respawn in the new mode that loads the session.
    let native = rt.get(&s.id).await.unwrap().native_thread_id;
    rt.prompt_with(&s.id, &mode(Some(RuntimeAccessMode::FullAccess)))
        .await
        .unwrap();
    host.wait_n(is_terminal, 3).await;
    assert_eq!(rt.get(&s.id).await.unwrap().native_thread_id, native);
    let spawns = host.prepared.lock().unwrap().clone();
    assert_eq!(spawns.len(), 2);
    assert!(spawns[1]
        .args
        .iter()
        .any(|a| a == "--dangerously-skip-permissions"));
    assert_eq!(
        rt.get(&s.id).await.unwrap().access_mode,
        RuntimeAccessMode::FullAccess
    );
    rt.flush(&s.id).await;
    let row = AgentRuntimeRepo::new(pool.clone())
        .get(&s.id)
        .await
        .unwrap();
    assert_eq!(row.session.access_mode, RuntimeAccessMode::FullAccess);
    rt.close(&s.id).await.unwrap();
}

#[tokio::test]
async fn attachments_are_stored_served_and_refused_where_unsupported() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("attachments");
    let pool = pool().await;
    let host = TestHost::new(dir.path().to_str().unwrap(), false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let png = PromptImage {
        mime: "image/png".into(),
        data_base64: "iVBORw0KGgo=".into(),
        name: None,
    };
    let pdf = PromptFile {
        path: None,
        mime: "application/pdf".into(),
        name: "spec.pdf".into(),
        data_base64: "JVBERi0=".into(),
    };
    let user_attachments = |host: &TestHost| -> Vec<Attachment> {
        host.items()
            .iter()
            .rev()
            .find_map(|i| match &i.kind {
                TurnItemKind::UserMessage { attachments, .. } => Some(attachments.clone()),
                _ => None,
            })
            .unwrap()
    };
    // The fake ACP agent takes embedded PDFs but no images.
    let g = create_as(&rt, dir.path().to_str().unwrap(), RuntimeProvider::Opencode).await;
    let with_pdf = RuntimePromptReq {
        files: vec![pdf.clone()],
        ..RuntimePromptReq::of("read")
    };
    rt.prompt_with(&g.id, &with_pdf).await.unwrap();
    host.wait(is_terminal).await;
    let a = user_attachments(&host);
    assert_eq!(a.len(), 1);
    assert_eq!(
        (a[0].kind, a[0].name.as_deref()),
        (AttachmentKind::File, Some("spec.pdf"))
    );
    let (mime, bytes) = rt.attachment(&g.id, &a[0].id).await.unwrap();
    assert_eq!(
        (mime.as_str(), bytes.as_slice()),
        ("application/pdf", &b"%PDF-"[..])
    );
    let refused = RuntimePromptReq {
        images: vec![png.clone()],
        ..RuntimePromptReq::of("look")
    };
    assert!(matches!(
        rt.prompt_with(&g.id, &refused).await,
        Err(Error::Invalid(_))
    ));
    let mut stored = tokio::fs::read_dir(store.join(&g.id)).await.unwrap();
    assert!(stored.next_entry().await.unwrap().is_some());
    assert!(
        stored.next_entry().await.unwrap().is_none(),
        "a refused prompt leaves no file"
    );
    for bad in ["nope", "../../etc/hosts"] {
        assert!(matches!(
            rt.attachment(&g.id, bad).await,
            Err(Error::NotFound(_))
        ));
    }
    let not_b64 = RuntimePromptReq {
        files: vec![PromptFile {
            data_base64: "!!".into(),
            ..pdf.clone()
        }],
        ..RuntimePromptReq::of("x")
    };
    assert!(matches!(
        rt.prompt_with(&g.id, &not_b64).await,
        Err(Error::Invalid(_))
    ));
    let not_pdf = RuntimePromptReq {
        files: vec![PromptFile {
            mime: "text/plain".into(),
            ..pdf.clone()
        }],
        ..RuntimePromptReq::of("x")
    };
    assert!(matches!(
        rt.prompt_with(&g.id, &not_pdf).await,
        Err(Error::Invalid(_))
    ));
    rt.close(&g.id).await.unwrap();

    // Codex: an image is served back for its thumbnail; a PDF goes as a path;
    // a failed command carries its output as the error.
    let c = create_as(&rt, dir.path().to_str().unwrap(), RuntimeProvider::Codex).await;
    rt.prompt_with(&c.id, &refused).await.unwrap();
    host.wait_n(is_terminal, 2).await;
    let a = user_attachments(&host);
    assert_eq!(a[0].kind, AttachmentKind::Image);
    let (mime, bytes) = rt.attachment(&c.id, &a[0].id).await.unwrap();
    assert_eq!((mime.as_str(), &bytes[..4]), ("image/png", &b"\x89PNG"[..]));
    // A PDF goes as the path it was saved at (Codex has no document input),
    // stored with its extension so the agent sees what it reads.
    rt.prompt_with(&c.id, &with_pdf).await.unwrap();
    host.wait_n(is_terminal, 3).await;
    let a = user_attachments(&host);
    assert!(a[0].id.ends_with(".pdf"), "{}", a[0].id);
    assert!(store.join(&c.id).join(&a[0].id).is_file());
    rt.prompt(&c.id, "fail").await.unwrap();
    host.wait_n(is_terminal, 4).await;
    assert!(host
        .items()
        .iter()
        .any(|i| i.status == TurnItemStatus::Failed
            && i.error.as_deref() == Some("boom")
            && matches!(
                &i.kind,
                TurnItemKind::CommandExecution {
                    exit_code: Some(1),
                    ..
                }
            )));
    rt.close(&c.id).await.unwrap();

    // Boot recovery drops the folders of sessions that no longer exist.
    std::fs::create_dir_all(store.join("ghost")).unwrap();
    rt.recover().await.unwrap();
    assert!(!store.join("ghost").exists());
    assert!(store.join(&g.id).exists());
}

/// A daemon-driven thread (a personal agent's): its server-owned meta is
/// stored, survives a reload and reaches the spawn; a thread it opens may get
/// its own folder and meta but stays read-only when the opener is; the run's
/// result is the latest turn's assistant text.
#[tokio::test]
async fn daemon_threads_carry_meta_and_report_their_latest_reply() {
    use otto_core::agent_runtime::OpenPeerReq;
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let own = dir.path().join("specialist");
    std::fs::create_dir_all(&own).unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let lead = rt
        .create(
            &"u1".into(),
            &"w1".into(),
            CreateRuntimeSessionReq {
                provider: Some(RuntimeProvider::Muse),
                cwd: Some(cwd.into()),
                meta: Some(serde_json::json!({"personal_agent": "main", "read_only": true})),
                ..CreateRuntimeSessionReq::default()
            },
        )
        .await
        .unwrap();
    assert!(lead.meta_flag("read_only"));
    let stored = AgentRuntimeRepo::new(pool.clone())
        .get(&lead.id)
        .await
        .unwrap();
    assert_eq!(stored.session.meta, lead.meta);

    rt.prompt(&lead.id, "status please").await.unwrap();
    let reply = rt.latest_reply(&lead.id, WAIT).await.unwrap();
    assert!(!reply.busy);
    assert_eq!(reply.turn_status.as_deref(), Some("completed"));
    assert!(reply.text.contains("status please"), "{}", reply.text);

    let peer = rt
        .open_peer(
            &lead.id,
            OpenPeerReq {
                provider: RuntimeProvider::Muse,
                prompt: None,
                title: Some("Agent: Specialist".into()),
                model: None,
                effort: None,
                cwd: Some(own.to_string_lossy().into_owned()),
                meta: Some(serde_json::json!({"personal_agent": "spec"})),
            },
        )
        .await
        .unwrap();
    assert_eq!(peer.cwd, own.to_string_lossy());
    assert_eq!(peer.parent_id.as_ref(), Some(&lead.id));
    let meta = peer.meta.clone().unwrap();
    assert_eq!(meta["personal_agent"], "spec");
    assert_eq!(meta["read_only"], true, "never wider than the opener");
    // A request body can never carry meta (daemon-only).
    let parsed: CreateRuntimeSessionReq = serde_json::from_value(
        serde_json::json!({"provider": "muse", "meta": {"read_only": false}}),
    )
    .unwrap();
    assert!(parsed.meta.is_none());
}

/// One Stop for the family: the thread's subagent's hanging turn ends, and
/// its "stopped" reply does not wake the thread again.
#[tokio::test]
async fn family_stop_ends_a_subagents_turn_without_waking_the_parent() {
    use otto_core::agent_runtime::OpenPeerReq;
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let lead = create(&rt, cwd).await;
    let kid = rt
        .open_peer(
            &lead.id,
            OpenPeerReq {
                provider: RuntimeProvider::Muse,
                prompt: Some("hang".into()),
                title: Some("worker".into()),
                model: None,
                effort: None,
                cwd: None,
                meta: None,
            },
        )
        .await
        .unwrap();
    let busy = rt
        .peer_reply(&lead.id, &kid.id, Duration::from_millis(300))
        .await
        .unwrap();
    assert!(busy.busy, "the subagent's turn hangs");
    let r = rt.stop_family(&lead.id, false).await.unwrap();
    assert_eq!(r.subagents, 1);
    assert_eq!(r.turns, 1, "{r:?}");
    let after = rt.peer_reply(&lead.id, &kid.id, WAIT).await.unwrap();
    assert!(!after.busy);
    tokio::time::sleep(Duration::from_millis(500)).await;
    let lead_reply = rt.latest_reply(&lead.id, WAIT).await.unwrap();
    assert!(
        lead_reply.text.is_empty(),
        "the lead was not woken: {}",
        lead_reply.text
    );
    assert!(lead_reply.turn_status.is_none());
}

/// Linked threads: a thread opens another (same owner/workspace/cwd/access,
/// grouped under the root), messages it with a framed prompt, and reads its
/// reply; an unrelated thread is not reachable.
#[tokio::test]
async fn linked_threads_open_message_and_read_within_their_group() {
    use otto_core::agent_runtime::OpenPeerReq;
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let lead = create(&rt, cwd).await;
    let other = create(&rt, cwd).await;
    let worker = rt
        .open_peer(
            &lead.id,
            OpenPeerReq {
                provider: RuntimeProvider::Muse,
                prompt: Some("you are my worker".into()),
                title: Some("worker".into()),
                model: None,
                effort: None,
                cwd: None,
                meta: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(worker.parent_id.as_ref(), Some(&lead.id));
    assert_eq!(worker.access_mode, lead.access_mode);
    // The opening prompt ran, framed with the opener.
    let first = rt.peer_reply(&lead.id, &worker.id, WAIT).await.unwrap();
    assert!(!first.busy);
    assert!(first.text.contains("you are my worker"), "{}", first.text);

    let ids = |v: Vec<otto_core::agent_runtime::PeerInfo>| {
        let mut v: Vec<String> = v.into_iter().map(|p| p.id.to_string()).collect();
        v.sort();
        v
    };
    let mut want = vec![lead.id.to_string(), worker.id.to_string()];
    want.sort();
    assert_eq!(ids(rt.peers(&lead.id).await.unwrap()), want);
    assert_eq!(
        ids(rt.peers(&worker.id).await.unwrap()),
        want,
        "same group from either side"
    );

    // The worker's answer to what the lead asked comes back to the lead's
    // agent as its next turn ("Completion wakes this thread"), and the lead's
    // timeline notes it.
    host.wait(|e| {
        e.session_id == lead.id
            && matches!(&e.body, RuntimeEventBody::TurnItemUpdated { turn_item }
                if matches!(&turn_item.kind, TurnItemKind::UserMessage { text, .. }
                    if text.starts_with("[Reply from subagent \"worker\"")))
    })
    .await;
    let woke = rt.latest_reply(&lead.id, WAIT).await.unwrap();
    assert!(woke.text.contains("you are my worker"), "{}", woke.text);
    let marker = format!("[otto-thread:{}:finished]", worker.id);
    host.wait(|e| {
        e.session_id == lead.id
            && matches!(
                &e.body,
                RuntimeEventBody::TurnItemUpdated { turn_item }
                    if matches!(
                        &turn_item.kind,
                        TurnItemKind::SystemNotice { message, .. } if message.ends_with(&marker)
                    )
            )
    })
    .await;
    assert_eq!(
        worker.meta.as_ref().unwrap()["child_of"],
        serde_json::json!({"id": lead.id, "by": "agent"})
    );

    // The worker answers the lead.
    rt.message_peer(&worker.id, &lead.id, "done").await.unwrap();
    let back = rt.peer_reply(&worker.id, &lead.id, WAIT).await.unwrap();
    assert!(back.text.contains("Message from thread"), "{}", back.text);
    assert!(back.text.contains("done"), "{}", back.text);

    assert!(matches!(
        rt.message_peer(&lead.id, &other.id, "x").await,
        Err(Error::NotFound(_))
    ));
    assert!(matches!(
        rt.message_peer(&lead.id, &lead.id, "x").await,
        Err(Error::Invalid(_))
    ));

    // Closing: never the lead (a person's), never outside the group; the
    // lead closes its worker, which then reads as closed.
    assert!(matches!(
        rt.close_peer(&worker.id, &lead.id, false).await,
        Err(Error::Forbidden(_))
    ));
    assert!(matches!(
        rt.close_peer(&lead.id, &other.id, false).await,
        Err(Error::NotFound(_))
    ));
    let closed = rt.close_peer(&lead.id, &worker.id, false).await.unwrap();
    assert_eq!(
        closed.status,
        otto_core::agent_runtime::RuntimeSessionStatus::Closed
    );
}

/// A person asks other agents from a thread: the children are linked to it,
/// get the message as typed (no "Opened by" frame), the parent's timeline
/// names them and notes each finished turn — and with "answer to me only"
/// the parent's AGENT is not woken (a person asked, a person reads).
/// A subagent's QUESTION wakes the agent that delegated it, which answers it
/// with `otto.thread_answer`; its APPROVAL never wakes that agent (the person
/// answers it in the parent's dock).
#[tokio::test]
async fn a_subagents_question_goes_to_the_parent_agent_and_its_approval_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let lead = create(&rt, cwd).await;
    let mut asks = worker_req("asks", Some("question form"));
    asks.provider = RuntimeProvider::Codex;
    let kid = rt.open_peer(&lead.id, asks).await.unwrap();
    let woke = host
        .wait(|e| {
            e.session_id == lead.id
                && matches!(&e.body, RuntimeEventBody::TurnItemUpdated { turn_item }
                    if matches!(&turn_item.kind, TurnItemKind::UserMessage { text, .. }
                        if text.starts_with("[Question from subagent \"asks\"")))
        })
        .await;
    let RuntimeEventBody::TurnItemUpdated { turn_item } = &woke.body else {
        unreachable!()
    };
    let TurnItemKind::UserMessage { text, .. } = &turn_item.kind else {
        unreachable!()
    };
    assert!(text.contains("Which approach should I use?"), "{text}");
    let request = text
        .split("request_id ")
        .nth(1)
        .and_then(|s| s.split(')').next())
        .unwrap()
        .to_string();
    // Only the thread that delegated it answers.
    let other = create(&rt, cwd).await;
    assert!(rt
        .answer_child(&other.id, &kid.id, &request, Vec::new())
        .await
        .is_err());
    use otto_core::agent_runtime::QuestionAnswer;
    rt.answer_child(
        &lead.id,
        &kid.id,
        &request,
        vec![
            QuestionAnswer::Single {
                question_id: "strategy_native".into(),
                value: "Careful".into(),
            },
            QuestionAnswer::Text {
                question_id: "note_native".into(),
                text: "keep it small".into(),
            },
        ],
    )
    .await
    .unwrap();
    let answered = rt.latest_reply(&kid.id, WAIT).await.unwrap();
    assert!(
        answered.text.contains("question answers"),
        "{}",
        answered.text
    );

    // An approval is the person's: the lead's agent hears nothing of it.
    let mut needs = worker_req("needs approval", Some("ask"));
    needs.provider = RuntimeProvider::Muse;
    let gated = rt.open_peer(&lead.id, needs).await.unwrap();
    host.wait(|e| {
        e.session_id == gated.id
            && matches!(&e.body, RuntimeEventBody::RuntimeRequestUpdated { .. })
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(user_texts(&host)
        .iter()
        .all(|t| !t.starts_with("[Question from subagent \"needs approval\"")));
}

/// "Delegate to…" by default: the subagent gets the task under its header
/// with the conversation so far, and its answer wakes the thread's agent.
#[tokio::test]
async fn a_person_delegates_and_the_answer_returns_to_the_threads_agent() {
    use otto_core::agent_runtime::{AskChildReq, AskChildTarget};
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let lead = create(&rt, cwd).await;
    rt.prompt(&lead.id, "we use postgres 16").await.unwrap();
    host.wait(is_terminal).await;
    let kids = rt
        .ask_children(
            &lead.id,
            AskChildReq {
                prompt: "Which index helps?".into(),
                targets: vec![AskChildTarget {
                    provider: RuntimeProvider::Muse,
                    provider_slug: None,
                    model: None,
                    effort: None,
                }],
                ..AskChildReq::default()
            },
        )
        .await
        .unwrap();
    let kid = &kids[0];
    assert_eq!(
        kid.meta.as_ref().unwrap()["child_of"],
        serde_json::json!({"id": lead.id, "by": "agent"})
    );
    let reply = rt.latest_reply(&kid.id, WAIT).await.unwrap();
    assert!(reply.text.contains("Which index helps?"), "{}", reply.text);
    assert!(
        reply.text.contains("Person: we use postgres 16"),
        "{}",
        reply.text
    );
    host.wait(|e| {
        e.session_id == lead.id
            && matches!(&e.body, RuntimeEventBody::TurnItemUpdated { turn_item }
                if matches!(&turn_item.kind, TurnItemKind::UserMessage { text, .. }
                    if text.starts_with("[Reply from subagent")))
    })
    .await;
}

#[tokio::test]
async fn a_person_asks_other_agents_from_a_thread() {
    use otto_core::agent_runtime::{AskChildReq, AskChildTarget};
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let lead = create(&rt, cwd).await;
    let target = |p| AskChildTarget {
        provider: p,
        provider_slug: None,
        model: None,
        effort: None,
    };
    // Never more access than the parent's.
    let wider = rt
        .ask_children(
            &lead.id,
            AskChildReq {
                to_me_only: true,
                prompt: "check it".into(),
                targets: vec![target(RuntimeProvider::Muse)],
                access_mode: Some(RuntimeAccessMode::FullAccess),
                ..AskChildReq::default()
            },
        )
        .await
        .expect_err("wider than the parent");
    assert!(matches!(wider, Error::Invalid(_)), "{wider:?}");

    let kids = rt
        .ask_children(
            &lead.id,
            AskChildReq {
                to_me_only: true,
                prompt: "Why does CI fail?".into(),
                targets: vec![
                    target(RuntimeProvider::Muse),
                    target(RuntimeProvider::Opencode),
                ],
                ..AskChildReq::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(kids.len(), 2);
    for k in &kids {
        assert_eq!(k.parent_id.as_ref(), Some(&lead.id));
        assert_eq!(k.cwd, lead.cwd);
        assert_eq!(k.access_mode, lead.access_mode);
        assert_eq!(
            k.meta.as_ref().unwrap()["child_of"],
            serde_json::json!({"id": lead.id, "by": "person"})
        );
        let reply = rt.latest_reply(&k.id, WAIT).await.unwrap();
        assert!(reply.text.contains("Why does CI fail?"), "{}", reply.text);
        assert!(!reply.text.contains("Opened by"), "{}", reply.text);
    }
    let started = format!("[otto-thread:{},{}:started]", kids[0].id, kids[1].id);
    for k in &kids {
        let done = format!("[otto-thread:{}:finished]", k.id);
        host.wait(|e| {
            e.session_id == lead.id
                && matches!(
                    &e.body,
                    RuntimeEventBody::TurnItemUpdated { turn_item }
                        if matches!(
                            &turn_item.kind,
                            TurnItemKind::SystemNotice { message, .. } if message.ends_with(&done)
                        )
                )
        })
        .await;
    }
    assert!(
        notices(&host).iter().any(|n| n.ends_with(&started)),
        "{:?}",
        notices(&host)
    );
    // No wake for the lead's agent.
    assert!(user_texts(&host)
        .iter()
        .all(|t| !t.starts_with("[Reply from subagent")));

    // Nothing to ask, or too many at once, is refused before anything starts.
    let none = rt
        .ask_children(
            &lead.id,
            AskChildReq {
                to_me_only: true,
                prompt: " ".into(),
                targets: vec![target(RuntimeProvider::Muse)],
                ..AskChildReq::default()
            },
        )
        .await
        .expect_err("empty");
    assert!(matches!(none, Error::Invalid(_)), "{none:?}");
    let five = rt
        .ask_children(
            &lead.id,
            AskChildReq {
                to_me_only: true,
                prompt: "x".into(),
                targets: (0..5).map(|_| target(RuntimeProvider::Muse)).collect(),
                ..AskChildReq::default()
            },
        )
        .await
        .expect_err("five");
    assert!(matches!(five, Error::Invalid(_)), "{five:?}");
}

// ---- Claude (otto-fake-claude): background work, own turns, queue, reopen ----

fn turns(host: &TestHost) -> Vec<otto_core::agent_runtime::ProviderTurn> {
    let mut by_id = std::collections::BTreeMap::new();
    for e in host.all() {
        if let RuntimeEventBody::ProviderTurnUpdated { provider_turn } = e.body {
            by_id.insert(provider_turn.id.clone(), provider_turn);
        }
    }
    let mut v: Vec<_> = by_id.into_values().collect();
    v.sort_by_key(|t| t.ordinal);
    v
}

fn is_agent_turn_running(e: &RuntimeEvent) -> bool {
    matches!(&e.body, RuntimeEventBody::ProviderTurnUpdated { provider_turn }
        if provider_turn.origin == otto_core::agent_runtime::TurnOrigin::Agent
            && provider_turn.status == ProviderTurnStatus::Running)
}

fn user_texts(host: &TestHost) -> Vec<String> {
    host.items()
        .into_iter()
        .filter_map(|i| match i.kind {
            TurnItemKind::UserMessage { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

fn notices(host: &TestHost) -> Vec<String> {
    host.items()
        .into_iter()
        .filter_map(|i| match i.kind {
            TurnItemKind::SystemNotice { message, .. } => Some(message),
            _ => None,
        })
        .collect()
}

#[path = "runtime/acp_queue.rs"]
mod acp_queue;

#[cfg(target_os = "macos")]
#[path = "runtime/installed_offline.rs"]
mod installed_offline;
#[path = "runtime/long_threads.rs"]
mod long_threads;
#[path = "runtime/turn_input.rs"]
mod turn_input;

fn queued(mode: otto_core::agent_runtime::PromptDelivery, text: &str) -> RuntimePromptReq {
    RuntimePromptReq {
        delivery: Some(mode),
        ..RuntimePromptReq::of(text)
    }
}

#[tokio::test]
async fn claude_background_work_keeps_the_thread_busy_until_its_own_turn_ends() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create_as(&rt, cwd, RuntimeProvider::Claude).await;
    rt.prompt(&s.id, "bg 1").await.unwrap();
    host.wait(is_terminal).await;
    // The person's turn ended, the background command did not.
    let r = rt.latest_reply(&s.id, Duration::ZERO).await.unwrap();
    assert!(r.busy, "pending background work is busy");
    assert_eq!(r.background_tasks, 1);
    assert_eq!(r.text, "Waiting for it.");
    let live = rt.get(&s.id).await.unwrap();
    assert_eq!(live.background_tasks.len(), 1);
    assert_eq!(live.background_tasks[0].kind, "command");
    // It finishes; the agent continues on its own, and the reply waits for that.
    let r = rt.latest_reply(&s.id, WAIT).await.unwrap();
    assert!(!r.busy && r.background_tasks == 0);
    assert_eq!(r.text, "Background done: ok");
    assert_eq!(r.turn_status.as_deref(), Some("completed"));
    let t = turns(&host);
    assert_eq!(t.len(), 2);
    assert_eq!(t[1].origin, otto_core::agent_runtime::TurnOrigin::Agent);
    assert_eq!(t[1].status, ProviderTurnStatus::Completed);
    assert_eq!(
        user_texts(&host),
        vec!["bg 1".to_string()],
        "no user message"
    );
    assert!(notices(&host).contains(&"Background command finished: sleep 300".to_string()));
    // The session event carried the list, then cleared it.
    let lists: Vec<usize> = host
        .all()
        .into_iter()
        .filter_map(|e| match e.body {
            RuntimeEventBody::ProviderSessionUpdated { provider_session } => {
                Some(provider_session.background_tasks.len())
            }
            _ => None,
        })
        .collect();
    assert!(lists.contains(&1) && lists.last() == Some(&0), "{lists:?}");
    assert!(rt.get(&s.id).await.unwrap().background_tasks.is_empty());
}

#[tokio::test]
async fn claude_background_subagent_card_outlives_its_turn() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create_as(&rt, cwd, RuntimeProvider::Claude).await;
    rt.prompt(&s.id, "agent 1").await.unwrap();
    host.wait(is_terminal).await;
    let card = |host: &TestHost| {
        host.items()
            .into_iter()
            .find(|i| matches!(i.kind, TurnItemKind::Subagent { .. }))
            .unwrap()
    };
    let c = card(&host);
    assert_eq!(
        c.status,
        TurnItemStatus::Running,
        "the turn end left it running"
    );
    let children: Vec<TurnItem> = host
        .items()
        .into_iter()
        .filter(|i| i.parent_item_id.as_ref() == Some(&c.id))
        .collect();
    assert_eq!(children.len(), 2, "its text and its Read");
    let r = rt.latest_reply(&s.id, WAIT).await.unwrap();
    assert_eq!(
        r.text, "Agent reported",
        "the subagent's own text is not the answer"
    );
    let c = card(&host);
    assert_eq!(c.status, TurnItemStatus::Completed);
    assert!(
        matches!(&c.kind, TurnItemKind::Subagent { output: Some(o), .. } if o == "Found 2 open PRs")
    );
}

#[tokio::test]
async fn a_message_sent_during_the_agents_own_turn_waits_in_the_queue() {
    claude_own_turn_delivery(otto_core::agent_runtime::PromptDelivery::Queue).await;
}

#[tokio::test]
async fn claude_steer_during_its_own_turn_waits_in_the_queue() {
    claude_own_turn_delivery(otto_core::agent_runtime::PromptDelivery::Steer).await;
}

async fn claude_own_turn_delivery(delivery: otto_core::agent_runtime::PromptDelivery) {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create_as(&rt, cwd, RuntimeProvider::Claude).await;
    rt.prompt(&s.id, "bg 0.2").await.unwrap();
    host.wait(is_agent_turn_running).await;
    // Never interleaved: a plain prompt is refused, a queued one waits.
    assert!(matches!(
        rt.prompt(&s.id, "now").await,
        Err(Error::Conflict(_))
    ));
    let r = rt
        .prompt_with(&s.id, &queued(delivery, "after"))
        .await
        .unwrap();
    assert!(r.queued_id.is_some() && r.turn_id.is_empty() && !r.steered);
    let q = host
        .wait(|e| matches!(&e.body, RuntimeEventBody::QueueUpdated { queued_prompts } if queued_prompts.len() == 1))
        .await;
    let RuntimeEventBody::QueueUpdated { queued_prompts } = q.body else {
        unreachable!()
    };
    assert_eq!(queued_prompts[0].text, "after");
    host.wait_n(is_terminal, 3).await;
    assert_eq!(
        user_texts(&host),
        vec!["bg 0.2".to_string(), "after".into()]
    );
    assert_eq!(last_assistant_text(&host), "echo: after");
    host.wait(|e| matches!(&e.body, RuntimeEventBody::QueueUpdated { queued_prompts } if queued_prompts.is_empty()))
        .await;
    let t = turns(&host);
    assert_eq!(t.len(), 3);
    assert_eq!(t[2].origin, otto_core::agent_runtime::TurnOrigin::User);
}

#[tokio::test]
async fn steer_lands_in_the_running_turn_and_interrupt_sends_next() {
    use otto_core::agent_runtime::PromptDelivery;
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create_as(&rt, cwd, RuntimeProvider::Claude).await;
    let first = rt.prompt(&s.id, "slow 3").await.unwrap();
    host.wait(|e| matches!(&e.body, RuntimeEventBody::TurnItemUpdated { turn_item }
        if matches!(&turn_item.kind, TurnItemKind::AssistantMessage { text, streaming: false, .. } if text == "Working…")))
        .await;
    let r = rt
        .prompt_with(&s.id, &queued(PromptDelivery::Steer, "more"))
        .await
        .unwrap();
    assert!(r.steered);
    assert_eq!(r.turn_id, first.turn_id);
    host.wait(|e| matches!(&e.body, RuntimeEventBody::TurnItemUpdated { turn_item }
        if matches!(&turn_item.kind, TurnItemKind::AssistantMessage { text, .. } if text == "steered: more")))
        .await;
    // Stop & send now: the turn stops, the message goes next.
    let r = rt
        .prompt_with(&s.id, &queued(PromptDelivery::Interrupt, "next"))
        .await
        .unwrap();
    assert!(r.queued_id.is_some());
    let stopped = host.wait(is_terminal).await;
    assert_eq!(terminal(&stopped), Some(TurnTerminalStatus::Interrupted));
    let done = host.wait_n(is_terminal, 2).await;
    assert_eq!(terminal(&done), Some(TurnTerminalStatus::Completed));
    assert_eq!(last_assistant_text(&host), "echo: next");
    assert_eq!(turns(&host).len(), 2, "the steer did not start a turn");
    let steered = host
        .items()
        .into_iter()
        .find(|i| matches!(&i.kind, TurnItemKind::UserMessage { text, .. } if text == "more"))
        .unwrap();
    assert_eq!(steered.turn_id.as_ref(), Some(&first.turn_id));
}

#[tokio::test]
async fn a_queued_message_survives_a_daemon_restart() {
    use otto_core::agent_runtime::PromptDelivery;
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create_as(&rt, cwd, RuntimeProvider::Claude).await;
    rt.prompt(&s.id, "slow 30").await.unwrap();
    // The CLI is up (its resume key is known) and working.
    host.wait(|e| {
        matches!(&e.body, RuntimeEventBody::TurnItemUpdated { turn_item }
        if matches!(turn_item.kind, TurnItemKind::AssistantMessage { .. }))
    })
    .await;
    rt.prompt_with(&s.id, &queued(PromptDelivery::Queue, "later"))
        .await
        .unwrap();
    rt.shutdown().await;
    drop(rt);
    let host2 = TestHost::new(cwd, false);
    let rt2 = runtime(&pool, &host2, RuntimeConfig::default());
    rt2.recover().await.unwrap();
    // The queue drains after the restart: the interrupted turn, then "later".
    host2.wait(is_terminal).await;
    assert_eq!(user_texts(&host2), vec!["later".to_string()]);
    assert_eq!(last_assistant_text(&host2), "echo: later");
    let prepared = host2.prepared.lock().unwrap().clone();
    assert!(
        prepared[0].args.iter().any(|a| a == "--resume"),
        "resumed: {:?}",
        prepared.iter().map(|p| p.args.clone()).collect::<Vec<_>>()
    );
}

// ---- threads inside a thread across a daemon restart -----------------------

fn worker_req(title: &str, prompt: Option<&str>) -> otto_core::agent_runtime::OpenPeerReq {
    otto_core::agent_runtime::OpenPeerReq {
        provider: RuntimeProvider::Muse,
        prompt: prompt.map(str::to_string),
        title: Some(title.into()),
        model: None,
        effort: None,
        cwd: None,
        meta: None,
    }
}

/// `id`'s queue as the latest `queue.updated` of `host` shows it.
fn queue_texts(host: &TestHost, id: &Id) -> Option<Vec<String>> {
    host.all().into_iter().rev().find_map(|e| match e.body {
        RuntimeEventBody::QueueUpdated { queued_prompts } if &e.session_id == id => {
            Some(queued_prompts.into_iter().map(|q| q.text).collect())
        }
        _ => None,
    })
}

/// A Claude lead busy with a long turn while each worker its agent opened
/// answers: the replies wait in the lead's queue, oldest first. Then the
/// daemon stops.
async fn lead_with_queued_replies(
    pool: &DbPool,
    cwd: &str,
    workers: &[&str],
    person_queues: Option<&str>,
) -> RuntimeSession {
    use otto_core::agent_runtime::PromptDelivery;
    let host = TestHost::new(cwd, false);
    let rt = runtime(pool, &host, RuntimeConfig::default());
    let lead = create_as(&rt, cwd, RuntimeProvider::Claude).await;
    rt.prompt(&lead.id, "slow 30").await.unwrap();
    host.wait(|e| {
        e.session_id == lead.id
            && matches!(&e.body, RuntimeEventBody::TurnItemUpdated { turn_item }
                if matches!(&turn_item.kind, TurnItemKind::AssistantMessage { text, streaming: false, .. } if text == "Working…"))
    })
    .await;
    for (n, title) in workers.iter().enumerate() {
        rt.open_peer(&lead.id, worker_req(title, Some("check the tests")))
            .await
            .unwrap();
        let lead_id = lead.id.clone();
        host.wait(move |e| {
            e.session_id == lead_id
                && matches!(&e.body, RuntimeEventBody::QueueUpdated { queued_prompts }
                    if queued_prompts.len() == n + 1)
        })
        .await;
    }
    if let Some(text) = person_queues {
        rt.prompt_with(&lead.id, &queued(PromptDelivery::Queue, text))
            .await
            .unwrap();
    }
    let q = queue_texts(&host, &lead.id).unwrap();
    for (title, text) in workers.iter().zip(&q) {
        assert!(
            text.starts_with(&format!("[Reply from subagent \"{title}\"")),
            "{q:?}"
        );
    }
    rt.flush(&lead.id).await;
    rt.shutdown().await;
    lead
}

/// A queue holding only child threads' replies does not respawn its (now
/// dormant) parent at boot: an agent with access must not start on its own.
#[tokio::test]
async fn restart_does_not_respawn_a_parent_for_a_queued_child_reply() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let lead = lead_with_queued_replies(&pool, cwd, &["worker"], None).await;

    let host2 = TestHost::new(cwd, false);
    let rt2 = runtime(&pool, &host2, RuntimeConfig::default());
    rt2.recover().await.unwrap();
    // Proves an absence (no spawn follows the recovery).
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(
        host2.prepared.lock().unwrap().is_empty(),
        "no agent was started"
    );
    assert_eq!(
        rt2.get(&lead.id).await.unwrap().status,
        RuntimeSessionStatus::Dormant
    );
    let RuntimeReplay::Snapshot { snapshot, .. } = rt2.replay(&lead.id, 0).await.unwrap() else {
        panic!("a fresh daemon has no ring: snapshot")
    };
    assert_eq!(snapshot.queued_prompts.len(), 1, "the reply still waits");
    assert!(snapshot.queued_prompts[0]
        .text
        .starts_with("[Reply from subagent \"worker\""));
    assert!(user_texts(&host2).is_empty(), "nothing was sent");
}

/// A message the PERSON queued still goes out after a restart, and a child's
/// reply queued before it goes first, each once.
#[tokio::test]
async fn a_person_queued_message_still_resumes_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let lead = lead_with_queued_replies(&pool, cwd, &["worker"], Some("later")).await;

    let host2 = TestHost::new(cwd, false);
    let rt2 = runtime(&pool, &host2, RuntimeConfig::default());
    rt2.recover().await.unwrap();
    host2.wait_n(is_terminal, 2).await;
    let sent = user_texts(&host2);
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert!(
        sent[0].starts_with("[Reply from subagent \"worker\""),
        "{sent:?}"
    );
    assert_eq!(sent[1], "later");
    assert_eq!(last_assistant_text(&host2), "echo: later");
    host2
        .wait(|e| {
            e.session_id == lead.id
                && matches!(&e.body, RuntimeEventBody::QueueUpdated { queued_prompts } if queued_prompts.is_empty())
        })
        .await;
    let prepared = host2.prepared.lock().unwrap().clone();
    assert_eq!(prepared.len(), 1, "one respawn");
    assert!(prepared[0].args.iter().any(|a| a == "--resume"));
    rt2.shutdown().await;
}

/// Revive sends what waited for the person: every child's reply, in the
/// order they arrived, one turn each.
#[tokio::test]
async fn queued_child_replies_are_delivered_when_the_parent_is_revived() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let lead = lead_with_queued_replies(&pool, cwd, &["worker 1", "worker 2"], None).await;

    let host2 = TestHost::new(cwd, false);
    let rt2 = runtime(&pool, &host2, RuntimeConfig::default());
    rt2.recover().await.unwrap();
    assert!(host2.prepared.lock().unwrap().is_empty());
    rt2.reopen(&lead.id).await.unwrap();
    host2.wait_n(is_terminal, 1).await;
    // Both replies wake the agent once (batched).
    let sent = user_texts(&host2);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].starts_with("2 subagents finished."), "{sent:?}");
    assert!(
        sent[0].contains("[Reply from subagent \"worker 1\"")
            && sent[0].contains("[Reply from subagent \"worker 2\""),
        "{sent:?}"
    );
    host2
        .wait(|e| {
            e.session_id == lead.id
                && matches!(&e.body, RuntimeEventBody::QueueUpdated { queued_prompts } if queued_prompts.is_empty())
        })
        .await;
    assert_eq!(host2.prepared.lock().unwrap().len(), 1, "revived once");
    rt2.shutdown().await;
}

/// A child whose turn the restart cut off tells its parent — the card's
/// `stopped` marker and, as its agent asked, one queued reply saying so —
/// without respawning the parent, and only once.
#[tokio::test]
async fn a_child_interrupted_by_restart_reports_to_its_parent() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let lead = create_as(&rt, cwd, RuntimeProvider::Claude).await;
    let worker = rt
        .open_peer(&lead.id, worker_req("worker", None))
        .await
        .unwrap();
    rt.flush(&lead.id).await;
    rt.flush(&worker.id).await;
    rt.shutdown().await;
    drop(rt);

    // What the dead daemon left behind: the worker mid-turn on what the
    // lead's agent asked, with part of an answer.
    let repo = AgentRuntimeRepo::new(pool.clone());
    let rec = repo.get(&worker.id).await.unwrap();
    let base = rec.seq_reserved.max(rec.session.last_sequence);
    let now = Utc::now();
    let turn = otto_core::agent_runtime::ProviderTurn {
        id: "t-cut".into(),
        ordinal: 1,
        status: ProviderTurnStatus::Running,
        started_at: Some(now),
        completed_at: None,
        turn_token_usage: None,
        origin: otto_core::agent_runtime::TurnOrigin::User,
        model: None,
        effort: None,
        input: None,
    };
    let in_turn = |id: &str, ordinal: u32, status: TurnItemStatus, kind: TurnItemKind| {
        let mut i = otto_agent_protocol::driver::item(id.into(), status, None, kind);
        i.turn_id = Some("t-cut".into());
        i.ordinal = ordinal;
        i
    };
    let asked = format!(
        "[Opened by thread \"{}\" (claude, id {}). Answer it with the otto_thread_message tool \
         (session_id {}); see every linked thread with otto_thread_list.]\n\nlook into it",
        lead.title, lead.id, lead.id
    );
    let user = in_turn(
        "t-cut:user",
        1,
        TurnItemStatus::Completed,
        TurnItemKind::UserMessage {
            text: asked,
            attachments: Vec::new(),
        },
    );
    let partial = in_turn(
        "t-cut:a",
        2,
        TurnItemStatus::Running,
        TurnItemKind::AssistantMessage {
            message_id: "m1".into(),
            text: "Half way there".into(),
            streaming: false,
        },
    );
    let row = |kind: &str, id: &str, seq: u64, v: serde_json::Value| otto_state::RuntimeEntityRow {
        kind: kind.into(),
        entity_id: id.into(),
        sequence: seq,
        payload: v,
    };
    repo.upsert_entities(
        &worker.id,
        &[
            row(
                "turn",
                "t-cut",
                base + 1,
                serde_json::to_value(&turn).unwrap(),
            ),
            row(
                "turn_item",
                "t-cut:user",
                base + 2,
                serde_json::to_value(&user).unwrap(),
            ),
            row(
                "turn_item",
                "t-cut:a",
                base + 3,
                serde_json::to_value(&partial).unwrap(),
            ),
        ],
    )
    .await
    .unwrap();

    let host2 = TestHost::new(cwd, false);
    let rt2 = runtime(&pool, &host2, RuntimeConfig::default());
    rt2.recover().await.unwrap();
    let marker = format!("[otto-thread:{}:stopped]", worker.id);
    let lead_notices = |host: &TestHost| -> Vec<String> {
        host.all()
            .into_iter()
            .filter(|e| e.session_id == lead.id)
            .filter_map(|e| match e.body {
                RuntimeEventBody::TurnItemUpdated { turn_item } => match turn_item.kind {
                    TurnItemKind::SystemNotice { message, .. } => Some(message),
                    _ => None,
                },
                _ => None,
            })
            .collect()
    };
    let got = lead_notices(&host2);
    assert_eq!(
        got,
        vec![format!(
            "Muse was interrupted when Otto restarted: Half way there {marker}"
        )]
    );
    let q = queue_texts(&host2, &lead.id).expect("a reply was queued");
    assert_eq!(q.len(), 1, "{q:?}");
    assert!(q[0].starts_with("[Reply from subagent \"worker\""), "{q:?}");
    assert!(
        q[0].contains("was interrupted when Otto restarted"),
        "{q:?}"
    );
    assert!(q[0].ends_with("Half way there"), "{q:?}");
    // The worker's own card reads its turn as interrupted, not working.
    let w = rt2.latest_reply(&worker.id, Duration::ZERO).await.unwrap();
    assert!(!w.busy);
    assert_eq!(w.turn_status.as_deref(), Some("interrupted"));
    // Proves an absence (no spawn follows the report).
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(
        host2.prepared.lock().unwrap().is_empty(),
        "nobody respawned"
    );
    rt2.flush(&lead.id).await;
    rt2.shutdown().await;
    drop(rt2);

    // The next restart has nothing new to say.
    let host3 = TestHost::new(cwd, false);
    let rt3 = runtime(&pool, &host3, RuntimeConfig::default());
    rt3.recover().await.unwrap();
    assert!(
        lead_notices(&host3).is_empty(),
        "{:?}",
        lead_notices(&host3)
    );
    let RuntimeReplay::Snapshot { snapshot, .. } = rt3.replay(&lead.id, 0).await.unwrap() else {
        panic!("a fresh daemon has no ring: snapshot")
    };
    assert_eq!(snapshot.queued_prompts.len(), 1, "queued once");
}

/// Closing a parent does not stop its children (Threads keeps them, marked
/// detached, with their answers); what they finish afterwards is not written
/// into the closed parent.
#[tokio::test]
async fn closing_a_parent_leaves_its_children_running_and_tells_it_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let lead = create(&rt, cwd).await;
    let mut req = worker_req("worker", None);
    req.provider = RuntimeProvider::Claude;
    let worker = rt.open_peer(&lead.id, req).await.unwrap();
    rt.prompt(&worker.id, "slow 1").await.unwrap();
    rt.close(&lead.id).await.unwrap();
    let w = rt.latest_reply(&worker.id, WAIT).await.unwrap();
    assert_eq!(
        w.turn_status.as_deref(),
        Some("completed"),
        "it ran to its end"
    );
    // Proves an absence (the turn-end hook runs spawned).
    tokio::time::sleep(Duration::from_millis(300)).await;
    let finished = format!("[otto-thread:{}:finished]", worker.id);
    assert!(
        !host.all().iter().any(|e| {
            e.session_id == lead.id
                && matches!(
                    &e.body,
                    RuntimeEventBody::TurnItemUpdated { turn_item }
                        if matches!(
                            &turn_item.kind,
                            TurnItemKind::SystemNotice { message, .. }
                                if message.ends_with(&finished)
                        )
                )
        }),
        "nothing lands in a closed parent"
    );
    assert!(queue_texts(&host, &lead.id).unwrap_or_default().is_empty());
    rt.close(&worker.id).await.unwrap();
}

/// An agent removes a subagent it opened once it answered (runtime.md §5.1):
/// its reply still waits for the lead, a compact record (its usage summed)
/// stays on the lead, the lead's timeline says "removed", the row is gone
/// and no "was stopped" wake follows. Another thread may not remove it.
#[tokio::test]
async fn an_agent_removes_a_subagent_it_opened_once_it_answered() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let lead = create_as(&rt, cwd, RuntimeProvider::Claude).await;
    rt.prompt(&lead.id, "slow 30").await.unwrap();
    let worker = rt
        // `model`: the fake reports usage (5 in + 2 cached, 3 out).
        .open_peer(&lead.id, worker_req("worker", Some("model")))
        .await
        .unwrap();
    let sibling = rt
        .open_peer(&lead.id, worker_req("sibling", None))
        .await
        .unwrap();
    let lead_id = lead.id.clone();
    host.wait(move |e| {
        e.session_id == lead_id
            && matches!(&e.body, RuntimeEventBody::QueueUpdated { queued_prompts }
                if queued_prompts.len() == 1)
    })
    .await;

    let other = create(&rt, cwd).await;
    for not_opener in [&sibling.id, &other.id] {
        assert!(matches!(
            rt.close_peer(not_opener, &worker.id, true).await,
            Err(Error::Forbidden(_))
        ));
    }
    let closed = rt.close_peer(&lead.id, &worker.id, true).await.unwrap();
    assert_eq!(closed.status, RuntimeSessionStatus::Closed);
    assert!(matches!(rt.get(&worker.id).await, Err(Error::NotFound(_))));

    let meta = rt.get(&lead.id).await.unwrap().meta.unwrap();
    let kept = &meta["removed_children"][0];
    assert_eq!(kept["id"], worker.id.as_str());
    assert_eq!(kept["title"], "worker");
    assert_eq!(kept["provider"], "muse");
    assert_eq!(kept["status"], "completed");
    assert_eq!(kept["usage"]["input_tokens"], 7);
    assert_eq!(kept["usage"]["output_tokens"], 3);
    let removed = format!("Claude removed worker [otto-thread:{}:removed]", worker.id);
    assert!(notices(&host).contains(&removed), "{:?}", notices(&host));

    // Proves an absence (a stopped child's wake would be queued spawned).
    tokio::time::sleep(Duration::from_millis(300)).await;
    let q = queue_texts(&host, &lead.id).unwrap();
    assert_eq!(q.len(), 1, "{q:?}");
    assert!(
        q[0].starts_with("[Reply from subagent \"worker\"") && q[0].contains("its turn finished"),
        "{q:?}"
    );
    rt.shutdown().await;
}

/// Removing waits for the subagent: refused while it works or while it has
/// open subagents of its own; once closed it can still be removed.
#[tokio::test]
async fn removing_a_busy_subagent_is_refused_and_a_closed_one_is_found() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let lead = create(&rt, cwd).await;
    let mut req = worker_req("worker", None);
    req.provider = RuntimeProvider::Codex;
    let worker = rt.open_peer(&lead.id, req).await.unwrap();
    let grandkid = rt
        .open_peer(&worker.id, worker_req("grandkid", None))
        .await
        .unwrap();
    assert!(matches!(
        rt.close_peer(&lead.id, &worker.id, true).await,
        Err(Error::Conflict(m)) if m.contains("subagents")
    ));
    rt.close_peer(&worker.id, &grandkid.id, false)
        .await
        .unwrap();

    rt.prompt(&worker.id, "slow 30").await.unwrap();
    assert!(matches!(
        rt.close_peer(&lead.id, &worker.id, true).await,
        Err(Error::Conflict(m)) if m.contains("still working")
    ));
    assert!(rt.get(&worker.id).await.is_ok(), "still there");

    rt.close_peer(&lead.id, &worker.id, false).await.unwrap();
    rt.close_peer(&lead.id, &worker.id, true).await.unwrap();
    assert!(matches!(rt.get(&worker.id).await, Err(Error::NotFound(_))));
    rt.shutdown().await;
}

#[tokio::test]
async fn reopen_resumes_the_thread_or_starts_fresh_with_a_notice() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create_as(&rt, cwd, RuntimeProvider::Claude).await;
    rt.prompt(&s.id, "hi").await.unwrap();
    host.wait(is_terminal).await;
    let native = rt.get(&s.id).await.unwrap().native_thread_id.unwrap();
    rt.close(&s.id).await.unwrap();
    assert!(matches!(
        rt.prompt(&s.id, "x").await,
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        rt.notice(&s.id, "x").await,
        Err(Error::Conflict(_))
    ));
    let spawns = || host.prepared.lock().unwrap().len();
    let before = spawns();
    // Two reopens at once: one agent process.
    let (a, b) = tokio::join!(rt.reopen(&s.id), rt.reopen(&s.id));
    assert_ne!(a.unwrap().status, RuntimeSessionStatus::Closed);
    assert_ne!(b.unwrap().status, RuntimeSessionStatus::Closed);
    assert_eq!(spawns(), before + 1, "a single runner");
    let last = host.prepared.lock().unwrap().last().cloned().unwrap();
    let r = last.args.iter().position(|a| a == "--resume").unwrap();
    assert_eq!(last.args[r + 1], native);
    let stored = AgentRuntimeRepo::new(pool.clone())
        .get(&s.id)
        .await
        .unwrap();
    assert!(!stored.closed, "persisted open");
    rt.prompt(&s.id, "again").await.unwrap();
    host.wait_n(is_terminal, 2).await;
    assert_eq!(last_assistant_text(&host), "echo: again");
    // The provider lost the conversation: a fresh thread, and the timeline says so.
    rt.close(&s.id).await.unwrap();
    tokio::fs::remove_dir_all(dir.path().join(".fake-claude"))
        .await
        .unwrap();
    let reopened = rt.reopen(&s.id).await.unwrap();
    assert_ne!(reopened.status, RuntimeSessionStatus::Closed);
    assert!(
        notices(&host)
            .iter()
            .any(|n| n.contains("could not be resumed")),
        "{:?}",
        notices(&host)
    );
    let last = host.prepared.lock().unwrap().last().cloned().unwrap();
    assert!(last.args.iter().any(|a| a == "--session-id"));
    let fresh = rt.get(&s.id).await.unwrap().native_thread_id.unwrap();
    assert_ne!(fresh, native);
    rt.flush(&s.id).await;
    let stored = AgentRuntimeRepo::new(pool.clone())
        .get(&s.id)
        .await
        .unwrap();
    assert_eq!(
        stored.session.native_thread_id.as_deref(),
        Some(fresh.as_str())
    );
    rt.prompt(&s.id, "fresh").await.unwrap();
    host.wait_n(is_terminal, 3).await;
    let answer = last_assistant_text(&host);
    assert!(answer.contains("Person: hi\nAgent: echo: hi"), "{answer}");
    assert!(
        answer.contains("Person: again\nAgent: echo: again"),
        "{answer}"
    );
    assert!(answer.ends_with("[End of handoff]\n\nfresh"), "{answer}");
    rt.prompt(&s.id, "next").await.unwrap();
    host.wait_n(is_terminal, 4).await;
    assert_eq!(last_assistant_text(&host), "echo: next");
}

/// T3 Code #34912: a Stop that lands while a prompt is still starting (its
/// agent spawning) stops that turn once it runs, instead of finding nothing
/// to stop and leaving the turn running.
#[tokio::test]
async fn a_stop_landing_while_a_prompt_starts_stops_its_turn() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create_as(&rt, cwd, RuntimeProvider::Claude).await;
    let is_starting = |e: &RuntimeEvent| {
        matches!(&e.body, RuntimeEventBody::ProviderSessionUpdated { provider_session }
            if provider_session.status == ProviderSessionStatus::Starting)
    };
    // `silent` never ends on its own: only a Stop ends this turn.
    let (sent, stopped) = tokio::join!(rt.prompt(&s.id, "silent"), async {
        host.wait(is_starting).await;
        rt.interrupt(&s.id).await
    });
    let turn_id = sent.unwrap().turn_id;
    assert!(stopped.unwrap(), "the Stop was taken");
    let end = host.wait(is_terminal).await;
    assert_eq!(terminal(&end), Some(TurnTerminalStatus::Interrupted));
    assert!(
        matches!(&end.body, RuntimeEventBody::TurnTerminal { turn_id: t, .. } if *t == turn_id)
    );
    // The Stop is spent: the next prompt runs normally.
    rt.prompt(&s.id, "after").await.unwrap();
    host.wait_n(is_terminal, 2).await;
    assert_eq!(last_assistant_text(&host), "echo: after");
}

/// T3 Code #34505: a job the Claude CLI started in a process group of its
/// own outlives the group kill; closing the session stops it too.
#[tokio::test]
async fn closing_a_claude_session_stops_jobs_it_moved_out_of_its_group() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create_as(&rt, cwd, RuntimeProvider::Claude).await;
    rt.prompt(&s.id, "escape").await.unwrap();
    host.wait(is_terminal).await;
    let pid: i32 = std::fs::read_to_string(dir.path().join(".fake-claude/escaped.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    // SAFETY: signal 0 only checks that the pid exists; on Linux a killed but
    // not-yet-reaped child lingers as zombie (`State: Z`) where kill(pid, 0)
    // still returns 0, so treat zombies as dead.
    let alive = || {
        if unsafe { libc::kill(pid, 0) } != 0 {
            return false;
        }
        #[cfg(target_os = "linux")]
        if let Ok(status) = std::fs::read_to_string(format!("/proc/{pid}/status")) {
            if status
                .lines()
                .any(|l| l.starts_with("State:") && l.contains("\tZ"))
            {
                return false;
            }
        }
        true
    };
    assert!(alive(), "the job runs");
    // Give `descendants::watch` (`POLL = 2500ms`) plus a Linux `ps` subprocess
    // comfortable headroom to record the escaped job before closing.
    tokio::time::sleep(Duration::from_millis(3500)).await;
    rt.close(&s.id).await.unwrap();
    let deadline = std::time::Instant::now() + WAIT;
    while alive() {
        assert!(
            std::time::Instant::now() < deadline,
            "the escaped job {pid} still runs"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// T3 Code #34762: a resume refused for a passing reason keeps the
/// provider's conversation — Otto resumes once more instead of starting a
/// fresh thread the agent remembers nothing of.
#[tokio::test]
async fn a_resume_refused_for_a_passing_reason_keeps_the_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create_as(&rt, cwd, RuntimeProvider::Claude).await;
    rt.prompt(&s.id, "hi").await.unwrap();
    host.wait(is_terminal).await;
    let native = rt.get(&s.id).await.unwrap().native_thread_id.unwrap();
    rt.close(&s.id).await.unwrap();
    // The next resume fails once with a connection error.
    std::fs::write(
        dir.path()
            .join(".fake-claude")
            .join(format!("{native}.flaky")),
        b"",
    )
    .unwrap();
    let before = host.prepared.lock().unwrap().len();
    let reopened = rt.reopen(&s.id).await.unwrap();
    assert_ne!(reopened.status, RuntimeSessionStatus::Closed);
    let prepared = host.prepared.lock().unwrap().clone();
    assert_eq!(prepared.len(), before + 2, "resumed twice");
    for p in &prepared[before..] {
        let r = p.args.iter().position(|a| a == "--resume").unwrap();
        assert_eq!(p.args[r + 1], native);
    }
    assert!(
        !notices(&host)
            .iter()
            .any(|n| n.contains("could not be resumed")),
        "{:?}",
        notices(&host)
    );
    assert_eq!(
        rt.get(&s.id).await.unwrap().native_thread_id.as_deref(),
        Some(native.as_str())
    );
    rt.prompt(&s.id, "still there").await.unwrap();
    host.wait_n(is_terminal, 2).await;
    assert_eq!(last_assistant_text(&host), "echo: still there");
}

#[tokio::test]
async fn revive_dormant_thread_resumes_without_sending_and_keeps_live_runner() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create_as(&rt, cwd, RuntimeProvider::Claude).await;
    rt.prompt(&s.id, "keep this history").await.unwrap();
    host.wait(is_terminal).await;
    rt.flush(&s.id).await;
    let native = rt.get(&s.id).await.unwrap().native_thread_id.unwrap();
    let before = AgentRuntimeRepo::new(pool.clone())
        .entities(&s.id)
        .await
        .unwrap();
    rt.shutdown().await;

    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    assert_eq!(
        rt.get(&s.id).await.unwrap().status,
        RuntimeSessionStatus::Dormant
    );
    let (a, b) = tokio::join!(rt.reopen(&s.id), rt.reopen(&s.id));
    assert_eq!(a.unwrap().id, s.id);
    assert_eq!(b.unwrap().id, s.id);
    assert_eq!(
        host.prepared.lock().unwrap().len(),
        1,
        "revival starts one runner"
    );
    host.wait(is_ready).await;
    assert_eq!(
        rt.get(&s.id).await.unwrap().native_thread_id.as_deref(),
        Some(native.as_str())
    );
    assert!(
        !host.all().iter().any(is_terminal),
        "revival sends no prompt"
    );
    rt.reopen(&s.id).await.unwrap();
    assert_eq!(
        host.prepared.lock().unwrap().len(),
        1,
        "a live runner is preserved"
    );
    rt.flush(&s.id).await;
    let after = AgentRuntimeRepo::new(pool.clone())
        .entities(&s.id)
        .await
        .unwrap();
    assert!(before.iter().any(|row| row.kind == "turn_item"));
    for item in before.iter().filter(|row| row.kind == "turn_item") {
        assert!(
            after
                .iter()
                .any(|row| row.entity_id == item.entity_id && row.payload == item.payload),
            "history item is preserved"
        );
    }
    rt.prompt(&s.id, "continue").await.unwrap();
    host.wait(is_terminal).await;
    assert_eq!(last_assistant_text(&host), "echo: continue");
    rt.shutdown().await;
}

/// After a restart the chat is dormant; a prompt respawns the agent with
/// `--resume`. If the provider lost (or never saved) that conversation, the
/// prompt still gets an answer on a fresh thread instead of failing forever.
#[tokio::test]
async fn a_prompt_to_a_dormant_thread_the_provider_lost_starts_fresh() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let s = {
        let rt = runtime(&pool, &host, RuntimeConfig::default());
        let s = create_as(&rt, cwd, RuntimeProvider::Claude).await;
        rt.prompt(&s.id, "hi").await.unwrap();
        host.wait(is_terminal).await;
        rt.flush(&s.id).await;
        rt.shutdown().await;
        s
    };
    let native = AgentRuntimeRepo::new(pool.clone())
        .get(&s.id)
        .await
        .unwrap()
        .session
        .native_thread_id
        .unwrap();
    tokio::fs::remove_dir_all(dir.path().join(".fake-claude"))
        .await
        .unwrap();
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    rt.prompt(&s.id, "still there?").await.unwrap();
    host.wait(is_terminal).await;
    let answer = last_assistant_text(&host);
    assert!(answer.contains("Person: hi\nAgent: echo: hi"), "{answer}");
    assert!(
        answer.ends_with("[End of handoff]\n\nstill there?"),
        "{answer}"
    );
    assert!(host.items().iter().any(|i| matches!(
        &i.kind, TurnItemKind::UserMessage { text, .. } if text == "still there?"
    )));
    assert!(notices(&host)
        .iter()
        .any(|n| n.contains("could not be resumed")));
    let fresh = rt.get(&s.id).await.unwrap().native_thread_id.unwrap();
    assert_ne!(fresh, native);
}

async fn busy_codex_writer(pool: &DbPool, cwd: &str) -> Id {
    let id = {
        let host = TestHost::new(cwd, false);
        let rt = runtime(pool, &host, RuntimeConfig::default());
        let s = create_as(&rt, cwd, RuntimeProvider::Codex).await;
        rt.prompt(&s.id, "start here").await.unwrap();
        host.wait(is_terminal).await;
        rt.shutdown().await;
        s.id
    };
    let repo = AgentRuntimeRepo::new(pool.clone());
    repo.set_native_thread_id(&id, "busy-writer").await.unwrap();
    id
}

#[tokio::test]
async fn fast_reopen_counts_the_initial_handshake_against_the_retry_limit() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let id = busy_codex_writer(&pool, cwd).await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    rt.reopen_fast(&id).await.unwrap();
    host.wait(|event| {
        matches!(&event.body, RuntimeEventBody::ProviderSessionUpdated { provider_session }
            if provider_session.last_error.as_deref().is_some_and(|e| e.contains("Could not resume the conversation.")))
    }).await;
    assert_eq!(host.prepared.lock().unwrap().len(), 2);
    assert_eq!(
        rt.get(&id).await.unwrap().native_thread_id.as_deref(),
        Some("busy-writer")
    );
    assert!(!host.all().iter().any(is_ready));
    rt.shutdown().await;
}

#[tokio::test]
async fn a_busy_codex_writer_never_forks_the_thread_or_sends_the_message() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let id = busy_codex_writer(&pool, cwd).await;
    let repo = AgentRuntimeRepo::new(pool.clone());
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let err = rt.prompt(&id, "do not send").await.unwrap_err();
    assert_eq!(host.prepared.lock().unwrap().len(), 2);
    assert!(
        err.to_string().contains("open in another Codex client"),
        "{err}"
    );
    assert_eq!(
        rt.get(&id).await.unwrap().native_thread_id.as_deref(),
        Some("busy-writer")
    );
    rt.flush(&id).await;
    assert_eq!(
        repo.get(&id)
            .await
            .unwrap()
            .session
            .native_thread_id
            .as_deref(),
        Some("busy-writer")
    );
    assert!(!host.all().iter().any(is_ready));
    assert!(host
        .items()
        .iter()
        .all(|i| !matches!(i.kind, TurnItemKind::UserMessage { .. })));
    rt.shutdown().await;
}

#[tokio::test]
async fn missing_codex_history_survives_a_restart_before_the_first_recovery_message() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let id = {
        let host = TestHost::new(cwd, false);
        let rt = runtime(&pool, &host, RuntimeConfig::default());
        let s = create_as(&rt, cwd, RuntimeProvider::Codex).await;
        rt.prompt(&s.id, "old secret context").await.unwrap();
        host.wait(is_terminal).await;
        rt.prompt_with(
            &s.id,
            &RuntimePromptReq {
                fresh_context: true,
                ..RuntimePromptReq::of("active context")
            },
        )
        .await
        .unwrap();
        host.wait_n(is_terminal, 2).await;
        rt.shutdown().await;
        s.id
    };
    AgentRuntimeRepo::new(pool.clone())
        .set_native_thread_id(&id, "no-longer-on-disk")
        .await
        .unwrap();
    {
        let host = TestHost::new(cwd, false);
        let rt = runtime(&pool, &host, RuntimeConfig::default());
        rt.reopen(&id).await.unwrap();
        assert!(notices(&host)
            .iter()
            .any(|n| n.contains("could not be resumed")));
        assert!(
            !host.all().iter().any(is_terminal),
            "revive sends no prompt"
        );
        rt.shutdown().await;
    }
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    rt.prompt(&id, "/cmd").await.unwrap();
    host.wait(is_terminal).await;
    assert!(
        !last_assistant_text(&host).contains("active context"),
        "slash commands stay first"
    );
    rt.prompt(&id, "/Users/me/file.rs needs review")
        .await
        .unwrap();
    host.wait_n(is_terminal, 2).await;
    let answer = last_assistant_text(&host);
    assert!(answer.contains("Person: active context"), "{answer}");
    assert!(!answer.contains("old secret context"), "{answer}");
    assert!(
        answer.contains("[End of handoff]\n\n/Users/me/file.rs needs review"),
        "{answer}"
    );
    rt.shutdown().await;
}

#[tokio::test]
async fn delete_removes_the_thread_and_its_history() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create_as(&rt, cwd, RuntimeProvider::Claude).await;
    rt.prompt(&s.id, "hi").await.unwrap();
    host.wait(is_terminal).await;
    rt.delete(&s.id).await.unwrap();
    assert!(matches!(rt.get(&s.id).await, Err(Error::NotFound(_))));
    let repo = AgentRuntimeRepo::new(pool.clone());
    assert!(matches!(repo.get(&s.id).await, Err(Error::NotFound(_))));
    assert!(repo.entities(&s.id).await.unwrap().is_empty());
    assert!(rt.list(&"w1".into(), None).await.unwrap().is_empty());
}

const LOST: &str = "Stopped: the agent sent nothing";

#[tokio::test]
async fn a_silent_turn_is_stopped_as_stalled_but_background_work_is_no_stall() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(
        &pool,
        &host,
        RuntimeConfig {
            stall_after: Duration::from_millis(1200),
            stall_tool_after: Duration::from_millis(1200),
            interrupt_grace: Duration::from_secs(5),
            ..RuntimeConfig::default()
        },
    );
    let s = create_as(&rt, cwd, RuntimeProvider::Claude).await;
    host.wait(is_ready).await;
    // Let the child pump park between turns. No later provider output may be
    // needed to arm the watchdog when the next prompt is completely silent.
    tokio::time::sleep(Duration::from_millis(100)).await;
    rt.prompt(&s.id, "silent").await.unwrap();
    let t = host.wait(is_terminal).await;
    assert_eq!(terminal(&t), Some(TurnTerminalStatus::Interrupted));
    assert!(
        matches!(&t.body, RuntimeEventBody::TurnTerminal { reason: Some(r), .. } if r == "stalled")
    );
    assert!(notices(&host)
        .iter()
        .any(|n| n.starts_with(LOST) && n.contains("connection to its model")));
    // Two seconds of background work between turns: nothing is stopped.
    rt.prompt(&s.id, "bg 2").await.unwrap();
    let r = rt.latest_reply(&s.id, WAIT).await.unwrap();
    assert!(!r.busy);
    assert_eq!(r.text, "Background done: ok");
    let ends: Vec<TurnTerminalStatus> = host.all().iter().filter_map(terminal).collect();
    assert_eq!(
        ends,
        vec![
            TurnTerminalStatus::Interrupted,
            TurnTerminalStatus::Completed,
            TurnTerminalStatus::Completed
        ]
    );
    // Nor is a flow's worker: the run's lead decides about it.
    let (user, workspace) = ("u1".into(), "w1".into());
    let flow = rt.create(
        &user,
        &workspace,
        CreateRuntimeSessionReq {
            title_auto: false,
            provider: Some(RuntimeProvider::Claude),
            cwd: Some(cwd.into()),
            title: None,
            model: None,
            access_mode: None,
            meta: Some(serde_json::json!({"source": "thread_flow"})),
        },
    );
    let flow = flow.await.unwrap();
    rt.prompt(&flow.id, "silent").await.unwrap();
    tokio::time::sleep(Duration::from_millis(2500)).await;
    let stops = notices(&host);
    let stops = (stops.iter()).filter(|n| n.starts_with(LOST));
    assert_eq!(stops.count(), 1);
}

fn quiet_notices(host: &TestHost) -> std::collections::BTreeMap<Id, Vec<TurnItemStatus>> {
    let mut seen = std::collections::BTreeMap::<Id, Vec<TurnItemStatus>>::new();
    for e in host.all() {
        if let RuntimeEventBody::TurnItemUpdated { turn_item: i } = e.body {
            if i.id.contains(":quiet:") {
                seen.entry(i.id).or_default().push(i.status);
            }
        }
    }
    seen
}

#[tokio::test]
async fn a_silent_tool_is_never_stopped_and_the_thread_says_so_once() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let host = TestHost::new(cwd, false);
    let config = RuntimeConfig {
        stall_after: Duration::from_millis(900),
        stall_tool_after: Duration::from_millis(500),
        ..RuntimeConfig::default()
    };
    let rt = runtime(&pool().await, &host, config);
    let s = create_as(&rt, cwd, RuntimeProvider::Claude).await;
    host.wait(is_ready).await;
    // Silent for longer than both, then the turn goes on for a moment.
    rt.prompt(&s.id, "quiet-tool 2 0.5").await.unwrap();
    let end = host.wait(is_terminal).await;
    assert_eq!(terminal(&end), Some(TurnTerminalStatus::Completed));
    let seen: Vec<_> = quiet_notices(&host).into_values().collect();
    let once = vec![TurnItemStatus::Running, TurnItemStatus::Completed];
    assert_eq!(seen, [once], "one notice, closed when the tool ended");

    // The person's Stop ends it.
    rt.prompt(&s.id, "quiet-tool 60").await.unwrap();
    let asked = |e: &RuntimeEvent| {
        matches!(&e.body, RuntimeEventBody::TurnItemUpdated { turn_item }
            if turn_item.id.contains(":quiet:") && turn_item.status.is_open())
    };
    host.wait_n(asked, 2).await;
    rt.interrupt(&s.id).await.unwrap();
    let end = host.wait_n(is_terminal, 2).await;
    assert_eq!(terminal(&end), Some(TurnTerminalStatus::Interrupted));
    assert!(
        matches!(&end.body, RuntimeEventBody::TurnTerminal { reason, .. } if reason.as_deref() != Some("stalled"))
    );
    let last = quiet_notices(&host)
        .into_values()
        .map(|n| *n.last().unwrap());
    assert!(last.into_iter().all(|status| !status.is_open()));

    // The tool ended and nothing follows: that is a lost connection.
    let began = std::time::Instant::now();
    rt.prompt(&s.id, "quiet-tool 1.5 60").await.unwrap();
    let end = host.wait_n(is_terminal, 3).await;
    assert!(
        matches!(&end.body, RuntimeEventBody::TurnTerminal { reason: Some(r), .. } if r == "stalled")
    );
    assert!(
        began.elapsed() >= Duration::from_millis(2300),
        "counted from its end"
    );
    rt.close(&s.id).await.unwrap();
}

/// A scheduled agent or a review waits the same way: its own "no progress"
/// allowance does not run while a tool does.
#[tokio::test]
async fn an_unattended_turn_waits_for_its_silent_tool() {
    use otto_agent_protocol::{Ended, TurnOpts};
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool().await, &host, RuntimeConfig::default());
    let s = create_as(&rt, cwd, RuntimeProvider::Claude).await;
    let run = |text: &str| {
        let mut opts = TurnOpts::new(otto_core::cancel_signal::CancelSignal::new());
        opts.no_progress = Some(Duration::from_millis(900));
        let req = RuntimePromptReq::of(text);
        let (rt, id) = (&rt, &s.id);
        async move { rt.run_turn(id, &req, opts, |_| {}).await.unwrap().ended }
    };
    assert_eq!(run("quiet-tool 2 0.1").await, Ended::Settled);
    assert_eq!(run("quiet-tool 0.2 60").await, Ended::NoProgress);
    rt.close(&s.id).await.unwrap();
}

// Explicit fresh context never creates a second Otto thread or rewrites its history.
#[tokio::test]
async fn fresh_context_keeps_history_and_changes_native_session_only_on_send() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create_as(&rt, cwd, RuntimeProvider::Claude).await;
    rt.prompt(&s.id, "before").await.unwrap();
    host.wait(is_terminal).await;
    let old = rt.get(&s.id).await.unwrap().native_thread_id;
    // A closed thread starts fresh directly, without first resuming the old agent.
    rt.close(&s.id).await.unwrap();
    let sent = rt
        .prompt_with(
            &s.id,
            &RuntimePromptReq {
                text: "after".into(),
                fresh_context: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    host.wait_n(is_terminal, 2).await;
    let current = rt.get(&s.id).await.unwrap();
    assert_eq!(current.id, s.id);
    assert_eq!(current.cwd, s.cwd);
    assert_eq!(current.workspace_id, s.workspace_id);
    assert_ne!(current.native_thread_id, old);
    let spawns = host.prepared.lock().unwrap().clone();
    assert_eq!(spawns.len(), 2);
    assert!(!spawns[1].args.iter().any(|a| a == "--resume"));
    let items = host.items();
    let boundaries: Vec<_> = items
        .iter()
        .filter(|i| matches!(i.kind, TurnItemKind::SessionBoundary { .. }))
        .collect();
    assert_eq!(boundaries.len(), 1);
    assert_eq!(boundaries[0].turn_id.as_ref(), Some(&sent.turn_id));
    for text in ["before", "after"] {
        assert!(items
            .iter()
            .any(|i| matches!(&i.kind, TurnItemKind::UserMessage { text: t, .. } if t == text)));
    }
    rt.flush(&s.id).await;
    let stored = AgentRuntimeRepo::new(pool.clone())
        .get(&s.id)
        .await
        .unwrap();
    assert_eq!(stored.session.native_thread_id, current.native_thread_id);
    assert!(!stored.closed);
    rt.close(&s.id).await.unwrap();
}

#[tokio::test]
async fn fresh_context_refuses_pending_and_queued_work_and_scopes_reused_request_ids() {
    use otto_core::agent_runtime::PromptDelivery;
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create(&rt, cwd).await;
    rt.prompt(&s.id, "ask").await.unwrap();
    let event = host.wait(is_pending_request).await;
    let RuntimeEventBody::RuntimeRequestUpdated {
        runtime_request: first,
    } = event.body
    else {
        panic!()
    };
    let queued = rt
        .prompt_with(&s.id, &queued(PromptDelivery::Queue, "queued"))
        .await
        .unwrap();
    let fresh = RuntimePromptReq {
        text: "ask".into(),
        fresh_context: true,
        ..Default::default()
    };
    assert!(matches!(
        rt.prompt_with(&s.id, &fresh).await,
        Err(Error::Conflict(_))
    ));
    assert_eq!(host.prepared.lock().unwrap().len(), 1);
    assert!(!host
        .items()
        .iter()
        .any(|i| matches!(i.kind, TurnItemKind::SessionBoundary { .. })));
    rt.unqueue(&s.id, queued.queued_id.as_ref().unwrap())
        .await
        .unwrap();
    rt.respond(&s.id, &first.id, ApprovalDecision::Accept)
        .await
        .unwrap();
    host.wait(is_terminal).await;
    rt.prompt_with(&s.id, &fresh).await.unwrap();
    let event = host.wait_n(is_pending_request, 2).await;
    let RuntimeEventBody::RuntimeRequestUpdated {
        runtime_request: second,
    } = event.body
    else {
        panic!()
    };
    assert_ne!(
        first.id, second.id,
        "both providers use native perm-1, UI IDs must differ"
    );
    assert!(rt
        .respond(&s.id, &first.id, ApprovalDecision::Accept)
        .await
        .is_err());
    let all = requests(&host);
    assert!(all
        .iter()
        .any(|r| r.id == first.id && r.status == RuntimeRequestStatus::Resolved));
    assert!(all
        .iter()
        .any(|r| r.id == second.id && r.status == RuntimeRequestStatus::Pending));
    rt.respond(&s.id, &second.id, ApprovalDecision::Decline)
        .await
        .unwrap();
    host.wait_n(is_terminal, 2).await;
    rt.close(&s.id).await.unwrap();
}

#[tokio::test]
async fn rejected_fresh_prompt_preserves_old_native_identity_without_a_boundary() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create_as(&rt, cwd, RuntimeProvider::Opencode).await;
    rt.prompt(&s.id, "before").await.unwrap();
    host.wait(is_terminal).await;
    let old = rt.get(&s.id).await.unwrap().native_thread_id;
    let rejected = RuntimePromptReq {
        text: "unsupported image".into(),
        fresh_context: true,
        // The fake ACP agent takes no images.
        images: vec![PromptImage {
            name: None,
            mime: "image/png".into(),
            data_base64: "iVBORw0KGgo=".into(),
        }],
        ..Default::default()
    };
    assert!(rt.prompt_with(&s.id, &rejected).await.is_err());
    assert_eq!(rt.get(&s.id).await.unwrap().native_thread_id, old);
    assert!(!host
        .items()
        .iter()
        .any(|i| matches!(i.kind, TurnItemKind::SessionBoundary { .. })));
    rt.flush(&s.id).await;
    assert_eq!(
        AgentRuntimeRepo::new(pool.clone())
            .get(&s.id)
            .await
            .unwrap()
            .session
            .native_thread_id,
        old
    );
    rt.close(&s.id).await.unwrap();
}

#[tokio::test]
async fn fresh_context_refuses_background_work_after_the_foreground_turn_ends() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create_as(&rt, cwd, RuntimeProvider::Claude).await;
    rt.prompt(&s.id, "bg 10").await.unwrap();
    host.wait(is_terminal).await;
    assert!(!rt.get(&s.id).await.unwrap().background_tasks.is_empty());
    let fresh = RuntimePromptReq {
        fresh_context: true,
        ..RuntimePromptReq::of("after")
    };
    assert!(matches!(
        rt.prompt_with(&s.id, &fresh).await,
        Err(Error::Conflict(_))
    ));
    assert_eq!(host.prepared.lock().unwrap().len(), 1);
    assert!(!rt.get(&s.id).await.unwrap().background_tasks.is_empty());
    rt.close(&s.id).await.unwrap();
}

/// A person stops one background task: the turn's interrupt leaves it
/// alone, the per-task stop uses Claude Code's `stop_task`, the task is
/// marked stopping and leaves the list only when the CLI settles it.
#[tokio::test]
async fn a_background_task_stops_natively_and_leaves_the_list_on_its_settlement() {
    use otto_agent_protocol::runtime::TaskStopOutcome;
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create_as(&rt, cwd, RuntimeProvider::Claude).await;
    rt.prompt(&s.id, "bg 30").await.unwrap();
    host.wait(is_terminal).await;
    // No turn runs: the turn's Stop stops nothing and says work remains.
    assert!(!rt.interrupt(&s.id).await.unwrap());
    assert_eq!(rt.background_count(&s.id).await.unwrap(), 1);
    let task_id = rt.get(&s.id).await.unwrap().background_tasks[0].id.clone();
    assert!(matches!(
        rt.stop_task(&s.id, "no-such-task").await,
        Err(Error::NotFound(_))
    ));
    let r = rt.stop_task(&s.id, &task_id).await.unwrap();
    assert_eq!(r.outcome, TaskStopOutcome::Native);
    for _ in 0..100 {
        if rt.get(&s.id).await.unwrap().background_tasks.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(rt.get(&s.id).await.unwrap().background_tasks.is_empty());
    assert!(host.items().iter().any(|i| matches!(
        &i.kind,
        TurnItemKind::SystemNotice { task_settlement: Some(t), .. }
            if t.task_id == task_id && t.status == "stopped"
    )));
    // Ended: a second stop is a conflict, not a hang.
    assert!(matches!(
        rt.stop_task(&s.id, &task_id).await,
        Err(Error::Conflict(_))
    ));
    rt.close(&s.id).await.unwrap();
}

#[tokio::test]
async fn fresh_context_refuses_closed_threads_with_queued_prompts() {
    use otto_core::agent_runtime::PromptDelivery;
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create(&rt, cwd).await;
    rt.prompt(&s.id, "ask").await.unwrap();
    host.wait(is_pending_request).await;
    let q = rt
        .prompt_with(&s.id, &queued(PromptDelivery::Queue, "later"))
        .await
        .unwrap();
    rt.close(&s.id).await.unwrap();
    let fresh = RuntimePromptReq {
        fresh_context: true,
        ..RuntimePromptReq::of("after")
    };
    assert!(matches!(
        rt.prompt_with(&s.id, &fresh).await,
        Err(Error::Conflict(_))
    ));
    assert_eq!(
        rt.get(&s.id).await.unwrap().status,
        RuntimeSessionStatus::Closed
    );
    assert_eq!(host.prepared.lock().unwrap().len(), 1);
    assert!(rt
        .unqueue(&s.id, q.queued_id.as_ref().unwrap())
        .await
        .unwrap());
}

#[tokio::test]
async fn fresh_context_failed_spawn_preserves_closed_history_and_resume_identity() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create_as(&rt, cwd, RuntimeProvider::Claude).await;
    rt.prompt(&s.id, "before").await.unwrap();
    host.wait(is_terminal).await;
    rt.close(&s.id).await.unwrap();
    rt.flush(&s.id).await;
    let old = rt.get(&s.id).await.unwrap().native_thread_id;
    // A new daemon whose spawn safety pipeline rejects the launch.
    let refusing = TestHost::new(cwd, true);
    let rt = runtime(&pool, &refusing, RuntimeConfig::default());
    rt.recover().await.unwrap();
    let fresh = RuntimePromptReq {
        fresh_context: true,
        ..RuntimePromptReq::of("after")
    };
    assert!(rt.prompt_with(&s.id, &fresh).await.is_err());
    let current = rt.get(&s.id).await.unwrap();
    assert_eq!(current.status, RuntimeSessionStatus::Closed);
    assert_eq!(current.native_thread_id, old);
    assert!(!refusing
        .items()
        .iter()
        .any(|i| matches!(i.kind, TurnItemKind::SessionBoundary { .. })));
    rt.flush(&s.id).await;
    let stored = AgentRuntimeRepo::new(pool.clone())
        .get(&s.id)
        .await
        .unwrap();
    assert_eq!(stored.session.native_thread_id, old);
    assert!(stored.closed);
}

#[tokio::test]
async fn codex_questions_validate_answers_and_replay_without_tool_rows() {
    use otto_core::agent_runtime::{QuestionAnswer, RequestKind};
    let dir = tempfile::tempdir().unwrap();
    let pool = pool().await;
    let host = TestHost::new(dir.path().to_str().unwrap(), false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create_as(&rt, dir.path().to_str().unwrap(), RuntimeProvider::Codex).await;
    host.wait(is_ready).await;
    rt.prompt(&s.id, "question form").await.unwrap();
    let event = host.wait(is_type("runtime_request.updated")).await;
    let RuntimeEventBody::RuntimeRequestUpdated {
        runtime_request: request,
    } = event.body
    else {
        panic!("missing request")
    };
    assert_eq!(request.kind, RequestKind::Question);
    assert_eq!(request.questions.len(), 2);
    assert!(rt
        .respond(&s.id, &request.id, ApprovalDecision::Accept)
        .await
        .is_err());
    assert!(rt
        .respond_question(&s.id, &request.id, vec![])
        .await
        .is_err());
    assert_eq!(
        requests(&host).last().unwrap().status,
        RuntimeRequestStatus::Pending
    );
    let answers = vec![
        QuestionAnswer::Single {
            question_id: "strategy_native".into(),
            value: "Careful".into(),
        },
        QuestionAnswer::Text {
            question_id: "note_native".into(),
            text: "Keep the API stable".into(),
        },
    ];
    rt.respond_question(&s.id, &request.id, answers.clone())
        .await
        .unwrap();
    host.wait(is_terminal).await;
    let resolved = requests(&host)
        .into_iter()
        .find(|r| r.status == RuntimeRequestStatus::Resolved)
        .unwrap();
    assert_eq!(resolved.answers, Some(answers.clone()));
    assert!(rt
        .respond_question(&s.id, &request.id, answers)
        .await
        .is_err());
    assert!(host
        .items()
        .iter()
        .all(|i| !matches!(i.kind, TurnItemKind::ApprovalRequest { .. })));
    assert!(host.items().iter().any(|i| matches!(&i.kind, TurnItemKind::AssistantMessage { text, .. } if text.contains("strategy_native") && text.contains("Keep the API stable"))));
    // Skip settles only the question; it does not create an approval decision.
    rt.prompt(&s.id, "question form").await.unwrap();
    let event = host.wait_n(is_pending_request, 2).await;
    let RuntimeEventBody::RuntimeRequestUpdated {
        runtime_request: next,
    } = event.body
    else {
        panic!("missing second question")
    };
    rt.dismiss_question(
        &s.id,
        &next.id,
        otto_core::agent_runtime::QuestionDismissAction::Decline,
    )
    .await
    .unwrap();
    host.wait_n(is_terminal, 2).await;
    let dismissed = requests(&host)
        .into_iter()
        .find(|r| r.id == next.id)
        .unwrap();
    assert_eq!(dismissed.status, RuntimeRequestStatus::Cancelled);
    assert!(dismissed.decision.is_none());
    // Full request data survives replay and restart; the live answer authority does not.
    rt.prompt(&s.id, "question form").await.unwrap();
    let pending = host.wait_n(is_pending_request, 3).await;
    let RuntimeEventBody::RuntimeRequestUpdated {
        runtime_request: pending,
    } = pending.body
    else {
        panic!("missing pending question")
    };
    rt.flush(&s.id).await;
    rt.shutdown().await;
    let host2 = TestHost::new(dir.path().to_str().unwrap(), false);
    let rt2 = runtime(&pool, &host2, RuntimeConfig::default());
    rt2.recover().await.unwrap();
    let RuntimeReplay::Snapshot { snapshot, .. } = rt2.replay(&s.id, 0).await.unwrap() else {
        panic!("restart must replay a snapshot")
    };
    let expired = snapshot
        .runtime_requests
        .iter()
        .find(|r| r.id == pending.id)
        .unwrap();
    assert_eq!(expired.questions, pending.questions);
    assert_eq!(expired.status, RuntimeRequestStatus::Expired);
    assert!(matches!(
        expired.response_capability,
        otto_core::agent_runtime::ResponseCapability::NotResumable { .. }
    ));
    assert!(snapshot
        .runtime_requests
        .iter()
        .any(|r| r.id == request.id && r.answers == resolved.answers));
    assert!(rt2
        .respond_question(&s.id, &pending.id, vec![])
        .await
        .is_err());
    rt2.close(&s.id).await.unwrap();
}

#[tokio::test]
async fn fresh_context_waits_for_questions_and_old_cards_cannot_answer_new_process() {
    use otto_core::agent_runtime::{QuestionAnswer, QuestionDismissAction};
    let dir = tempfile::tempdir().unwrap();
    let pool = pool().await;
    let host = TestHost::new(dir.path().to_str().unwrap(), false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create_as(&rt, dir.path().to_str().unwrap(), RuntimeProvider::Codex).await;
    host.wait(is_ready).await;
    rt.prompt(&s.id, "question form").await.unwrap();
    let event = host.wait(is_pending_request).await;
    let RuntimeEventBody::RuntimeRequestUpdated {
        runtime_request: first,
    } = event.body
    else {
        panic!("question missing")
    };
    let fresh = RuntimePromptReq {
        fresh_context: true,
        ..RuntimePromptReq::of("question form")
    };
    assert!(rt.prompt_with(&s.id, &fresh).await.is_err());
    let answers = vec![
        QuestionAnswer::Single {
            question_id: "strategy_native".into(),
            value: "Careful".into(),
        },
        QuestionAnswer::Text {
            question_id: "note_native".into(),
            text: "Keep the public API".into(),
        },
    ];
    rt.respond_question(&s.id, &first.id, answers.clone())
        .await
        .unwrap();
    host.wait(is_terminal).await;
    rt.prompt_with(&s.id, &fresh).await.unwrap();
    let event = host.wait_n(is_pending_request, 2).await;
    let RuntimeEventBody::RuntimeRequestUpdated {
        runtime_request: second,
    } = event.body
    else {
        panic!("replacement question missing")
    };
    assert_ne!(
        first.id, second.id,
        "new process reuses its native RPC ID but not its public request ID"
    );
    assert!(rt
        .respond_question(&s.id, &first.id, answers.clone())
        .await
        .is_err());
    assert!(rt
        .dismiss_question(&s.id, &first.id, QuestionDismissAction::Decline)
        .await
        .is_err());
    rt.dismiss_question(&s.id, &second.id, QuestionDismissAction::Decline)
        .await
        .unwrap();
    host.wait_n(is_terminal, 2).await;
    assert_eq!(
        host.items()
            .iter()
            .filter(|i| matches!(i.kind, TurnItemKind::SessionBoundary { .. }))
            .count(),
        1
    );
    rt.flush(&s.id).await;
    rt.shutdown().await;
    let host2 = TestHost::new(dir.path().to_str().unwrap(), false);
    let recovered = runtime(&pool, &host2, RuntimeConfig::default());
    recovered.recover().await.unwrap();
    let RuntimeReplay::Snapshot { snapshot, .. } = recovered.replay(&s.id, 0).await.unwrap() else {
        panic!("snapshot missing")
    };
    let old = snapshot
        .runtime_requests
        .iter()
        .find(|r| r.id == first.id)
        .unwrap();
    assert_eq!(old.answers, Some(answers));
    assert_eq!(old.status, RuntimeRequestStatus::Resolved);
    assert_eq!(
        snapshot
            .runtime_requests
            .iter()
            .find(|r| r.id == second.id)
            .unwrap()
            .status,
        RuntimeRequestStatus::Cancelled
    );
    recovered.close(&s.id).await.unwrap();
}

/// Embedded threads (a PR's Ask / Explain / Fix, a connection's diagnosis):
/// the create body's `source` / `origin` land in the server-owned meta, the
/// page finds the thread again by them (closed ones too), a thread it opens
/// stays grouped with it, and the auto-close pass closes only the idle ones —
/// never one with a running turn or a pending approval, never a plain thread.
#[tokio::test]
async fn embedded_threads_are_found_by_origin_and_auto_close_only_when_idle() {
    use chrono::TimeDelta;
    use otto_core::agent_runtime::{CreateRuntimeSessionBody, OpenPeerReq};
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let embedded = |origin_id: &str| {
        serde_json::from_value::<CreateRuntimeSessionBody>(serde_json::json!({
            "provider": "muse",
            "cwd": cwd,
            "source": "pr-agent",
            "origin": {"kind": "pr", "id": origin_id, "label": "Fix the parser"},
            "meta": {"read_only": true},
        }))
        .unwrap()
        .into_req()
        .unwrap()
    };
    let (u, w): (Id, Id) = ("u1".into(), "w1".into());
    let idle = rt.create(&u, &w, embedded("repo#7")).await.unwrap();
    let asking = rt.create(&u, &w, embedded("repo#7")).await.unwrap();
    let working = rt.create(&u, &w, embedded("repo#7")).await.unwrap();
    let other_pr = rt.create(&u, &w, embedded("repo#8")).await.unwrap();
    let plain = create(&rt, cwd).await;
    let meta = idle.meta.clone().unwrap();
    assert_eq!(meta["source"], "pr-agent");
    assert_eq!(meta["origin"]["id"], "repo#7");
    assert_eq!(meta["origin"]["label"], "Fix the parser");
    assert!(meta.get("read_only").is_none(), "a body's meta never lands");
    assert_eq!(rt.get(&idle.id).await.unwrap().meta, idle.meta);

    let found = rt
        .list_filtered(&w, Some(&u), Some("pr-agent"), Some("repo#7"))
        .await
        .unwrap();
    let mut found_ids: Vec<Id> = found.iter().map(|s| s.id.clone()).collect();
    found_ids.sort();
    let mut want = vec![idle.id.clone(), asking.id.clone(), working.id.clone()];
    want.sort();
    assert_eq!(found_ids, want);
    assert!(found.iter().all(|s| s.meta.as_ref() == Some(&meta)));

    rt.prompt(&asking.id, "ask").await.unwrap();
    host.wait(|e| e.session_id == asking.id && e.body.type_name() == "runtime_request.updated")
        .await;
    rt.prompt(&working.id, "hang").await.unwrap();

    // Not idle long enough yet, or switched off: nothing closes.
    assert!(rt
        .auto_close_idle_embedded(12, Utc::now())
        .await
        .unwrap()
        .is_empty());
    let later = Utc::now() + TimeDelta::hours(13);
    assert!(rt
        .auto_close_idle_embedded(0, later)
        .await
        .unwrap()
        .is_empty());
    let mut closed = rt.auto_close_idle_embedded(12, later).await.unwrap();
    closed.sort();
    let mut want = vec![idle.id.clone(), other_pr.id.clone()];
    want.sort();
    assert_eq!(closed, want, "only the idle embedded threads");
    rt.flush(&idle.id).await;
    assert_eq!(
        rt.get(&idle.id).await.unwrap().status,
        RuntimeSessionStatus::Closed
    );
    assert_eq!(
        rt.get(&asking.id).await.unwrap().status,
        RuntimeSessionStatus::AwaitingPermission,
        "the person's pending answer is kept"
    );
    for s in [&working, &plain] {
        assert_ne!(
            rt.get(&s.id).await.unwrap().status,
            RuntimeSessionStatus::Closed
        );
    }
    // Closed, not deleted: still found by the page.
    let found = rt
        .list_filtered(&w, Some(&u), Some("pr-agent"), Some("repo#7"))
        .await
        .unwrap();
    assert_eq!(found.len(), 3);
    assert!(found
        .iter()
        .any(|s| s.id == idle.id && s.status == RuntimeSessionStatus::Closed));

    // A thread opened from an embedded one stays grouped with it.
    let peer = rt
        .open_peer(
            &asking.id,
            OpenPeerReq {
                provider: RuntimeProvider::Muse,
                prompt: None,
                title: None,
                model: None,
                effort: None,
                cwd: None,
                meta: None,
            },
        )
        .await
        .unwrap();
    let peer_meta = peer.meta.clone().unwrap();
    assert_eq!(peer_meta["source"], meta["source"]);
    assert_eq!(peer_meta["origin"], meta["origin"]);
    assert_eq!(
        rt.list_filtered(&w, Some(&u), None, Some("repo#7"))
            .await
            .unwrap()
            .len(),
        4
    );

    for s in [&idle, &asking, &working, &plain] {
        rt.close(&s.id).await.unwrap();
    }
    rt.close(&peer.id).await.unwrap();
}

// ---- council: one prompt to several agents, then a judge ----

fn seat(
    provider: RuntimeProvider,
    effort: Option<&str>,
) -> otto_core::agent_runtime::CouncilSeatReq {
    otto_core::agent_runtime::CouncilSeatReq {
        account_id: None,
        provider,
        provider_slug: None,
        model: None,
        effort: effort.map(str::to_string),
    }
}

fn council_req(
    prompt: &str,
    seats: Vec<otto_core::agent_runtime::CouncilSeatReq>,
) -> otto_core::agent_runtime::CreateCouncilReq {
    otto_core::agent_runtime::CreateCouncilReq {
        prompt: prompt.into(),
        usage_surface: None,
        title: None,
        cwd: None,
        seats,
        images: Vec::new(),
    }
}

#[tokio::test]
async fn council_seats_form_one_read_only_group_and_the_judge_reads_every_answer() {
    use otto_core::agent_runtime::CouncilRole;
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let seats = rt
        .create_council(
            &"u1".into(),
            &"w1".into(),
            council_req(
                "which cache?",
                vec![
                    seat(RuntimeProvider::Muse, None),
                    seat(RuntimeProvider::Muse, None),
                    seat(RuntimeProvider::Codex, Some("low")),
                ],
            ),
        )
        .await
        .unwrap();
    assert_eq!(seats.len(), 3);
    let root = &seats[0];
    assert!(root.parent_id.is_none());
    let council = root.council().unwrap();
    for (i, s) in seats.iter().enumerate() {
        let c = s.council().unwrap();
        assert_eq!(
            (c.id.as_str(), c.seat, c.role),
            (council.id.as_str(), i as u32 + 1, CouncilRole::Seat)
        );
        assert!(s.meta_flag("read_only"), "seat {} must only read", i + 1);
        assert_eq!(s.access_mode, RuntimeAccessMode::ApprovalRequired);
        if i > 0 {
            assert_eq!(s.parent_id.as_ref(), Some(&root.id));
        }
    }
    // Two seats of one provider differ by number; model / effort when picked.
    assert_eq!(seats[1].title, "which cache? · 2 · Muse");
    assert_eq!(seats[2].title, "which cache? · 3 · Codex Low");
    let c3 = seats[2].council().unwrap();
    assert_eq!(
        (c3.provider.as_deref(), c3.model, c3.effort.as_deref()),
        (Some("codex"), None, Some("low"))
    );
    for s in &seats[..2] {
        let r = rt.latest_reply(&s.id, WAIT).await.unwrap();
        assert!(!r.busy);
        assert!(r.text.contains("which cache?"), "{}", r.text);
    }
    let codex = rt.latest_reply(&seats[2].id, WAIT).await.unwrap();
    assert!(
        codex.text.contains(" low 0]"),
        "the seat's effort rode its turn: {}",
        codex.text
    );

    let judge = rt
        .synthesize_council(&seats[2].id, muse_judge())
        .await
        .unwrap();
    assert_eq!(judge.parent_id.as_ref(), Some(&root.id));
    let jc = judge.council().unwrap();
    assert_eq!(
        (jc.id, jc.seat, jc.role),
        (council.id.clone(), 0, CouncilRole::Synthesis)
    );
    assert!(judge.meta_flag("read_only"));
    assert_eq!(judge.title, "which cache? · compared");
    let verdict = rt.latest_reply(&judge.id, WAIT).await.unwrap();
    assert!(
        !verdict.text.contains("Subagent task from thread"),
        "{}",
        verdict.text
    );
    for want in [
        "## The question",
        "which cache?",
        "## Answer 1 — muse",
        "## Answer 3 — codex",
        "disagree",
    ] {
        assert!(verdict.text.contains(want), "{want}: {}", verdict.text);
    }
    // A thread outside any council has nothing to synthesize.
    let plain = create(&rt, cwd).await;
    assert!(matches!(
        rt.synthesize_council(&plain.id, muse_judge()).await,
        Err(Error::Invalid(_))
    ));
}

/// Each fake ACP process blocks on a real protocol approval. Nobody gets
/// an answer until all ten requests are pending on ten distinct sessions.
#[tokio::test]
async fn council_ten_live_workers_then_one_separate_judge() {
    use otto_core::agent_runtime::CouncilRole;
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let db = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&db, &host, RuntimeConfig::default());
    let u = "u1".into();
    let w = "w1".into();
    let req = serde_json::from_value(serde_json::json!({
        "prompt": "ask",
        "seats": (0..10).map(|i| serde_json::json!({
            "provider":"muse", "account_id": format!("login-{i}"),
        })).collect::<Vec<_>>(),
    }))
    .unwrap();
    let seats = rt.create_council(&u, &w, req).await.unwrap();
    assert_eq!(seats.len(), 10);
    let mut requests = Vec::new();
    for seat in &seats {
        let e = host
            .wait(|e| e.session_id == seat.id && is_pending_request(e))
            .await;
        let RuntimeEventBody::RuntimeRequestUpdated { runtime_request } = e.body else {
            unreachable!()
        };
        requests.push((seat.id.clone(), runtime_request.id));
    }
    assert_eq!(host.prepared.lock().unwrap().len(), 10);
    for (id, _) in &requests {
        assert_eq!(
            rt.get(id).await.unwrap().status,
            RuntimeSessionStatus::AwaitingPermission
        );
    }
    assert!(!host.all().iter().any(is_terminal));
    assert!(matches!(
        rt.synthesize_council(&seats[0].id, muse_judge()).await,
        Err(Error::Conflict(_))
    ));
    // One worker is interrupted and another refused. Neither can erase
    // successful answers or cause any other worker to run twice.
    assert!(rt.interrupt(&seats[9].id).await.unwrap());
    for (i, (id, key)) in requests[..9].iter().enumerate() {
        let decision = if i == 8 {
            ApprovalDecision::Decline
        } else {
            ApprovalDecision::Accept
        };
        rt.respond(id, key, decision).await.unwrap();
    }
    for seat in &seats {
        host.wait(|e| e.session_id == seat.id && is_terminal(e))
            .await;
    }
    assert_eq!(host.all().iter().filter(|e| is_terminal(e)).count(), 10);
    rt.shutdown().await;
    // A new daemon synthesizes from the persisted replies, including
    // explicit missing answers. It must not reopen the original ten.
    let next_host = TestHost::new(cwd, false);
    let next = runtime(&db, &next_host, RuntimeConfig::default());
    next.recover().await.unwrap();
    for (i, seat) in seats.iter().enumerate() {
        assert_eq!(
            next.get(&seat.id).await.unwrap().meta.unwrap()["account_id"],
            format!("login-{i}"),
        );
    }
    let (a, b) = tokio::join!(
        next.synthesize_council(&seats[4].id, muse_judge()),
        next.synthesize_council(&seats[7].id, muse_judge())
    );
    assert!(matches!(
        (&a, &b),
        (Ok(_), Err(Error::Conflict(_))) | (Err(Error::Conflict(_)), Ok(_))
    ));
    let judge = a.or(b).unwrap();
    assert_eq!(judge.council().unwrap().role, CouncilRole::Synthesis);
    assert_eq!(judge.meta.as_ref().unwrap()["account_id"], "login-0");
    let verdict = next.latest_reply(&judge.id, WAIT).await.unwrap();
    assert_eq!(
        verdict.text.matches("## Answer ").count(),
        10,
        "{}",
        verdict.text
    );
    assert_eq!(
        verdict.text.matches("allowed").count(),
        8,
        "{}",
        verdict.text
    );
    assert!(verdict.text.contains("No answer from: seat 9") && verdict.text.contains("seat 10"));
    assert_eq!(next_host.prepared.lock().unwrap().len(), 1);
    next.shutdown().await;
}

#[tokio::test]
async fn council_obeys_the_configured_linked_cap_before_spawning() {
    let dir = tempfile::tempdir().unwrap();
    let db = pool().await;
    let host = TestHost::new(dir.path().to_str().unwrap(), false);
    host.linked_cap
        .store(1, std::sync::atomic::Ordering::Relaxed);
    let rt = runtime(&db, &host, RuntimeConfig::default());
    let (u, w): (Id, Id) = ("u1".into(), "w1".into());
    let req = |n| council_req("q", vec![seat(RuntimeProvider::Muse, None); n]);
    assert!(
        matches!(rt.create_council(&u, &w, req(3)).await, Err(Error::Conflict(reason)) if reason.contains("Settings"))
    );
    assert!(host.prepared.lock().unwrap().is_empty());
    assert!(rt.list(&w, None).await.unwrap().is_empty());
    let seats = rt.create_council(&u, &w, req(2)).await.unwrap();
    for s in &seats {
        assert!(!rt.latest_reply(&s.id, WAIT).await.unwrap().busy);
    }
    assert!(
        matches!(rt.synthesize_council(&seats[0].id, muse_judge()).await, Err(Error::Conflict(reason)) if reason.contains("linked threads"))
    );
    rt.shutdown().await;
}

#[tokio::test]
async fn concurrent_peers_cannot_both_take_the_last_linked_slot() {
    use otto_core::agent_runtime::OpenPeerReq;
    let dir = tempfile::tempdir().unwrap();
    let db = pool().await;
    let host = TestHost::new(dir.path().to_str().unwrap(), false);
    host.linked_cap
        .store(1, std::sync::atomic::Ordering::Relaxed);
    let rt = runtime(&db, &host, RuntimeConfig::default());
    let parent = create(&rt, dir.path().to_str().unwrap()).await;
    let req = OpenPeerReq {
        provider: RuntimeProvider::Muse,
        prompt: None,
        title: None,
        model: None,
        effort: None,
        cwd: None,
        meta: None,
    };
    let (a, b) = tokio::join!(
        rt.open_peer(&parent.id, req.clone()),
        rt.open_peer(&parent.id, req.clone())
    );
    assert!(matches!(
        (&a, &b),
        (Ok(_), Err(Error::Conflict(_))) | (Err(Error::Conflict(_)), Ok(_))
    ));
    assert_eq!(
        host.prepared.lock().unwrap().len(),
        2,
        "one parent and only one child"
    );
    let first = a.or(b).unwrap();
    rt.close(&first.id).await.unwrap();
    let second = rt.open_peer(&parent.id, req).await.unwrap();
    let fresh = RuntimePromptReq {
        fresh_context: true,
        ..RuntimePromptReq::of("start again")
    };
    assert!(matches!(
        rt.prompt_with(&first.id, &fresh).await,
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        rt.reopen_fast(&first.id).await,
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        rt.reopen_dormant(&first.id).await,
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        rt.reopen(&first.id).await,
        Err(Error::Conflict(_))
    ));
    assert_eq!(
        rt.get(&first.id).await.unwrap().status,
        RuntimeSessionStatus::Closed
    );
    assert_eq!(host.prepared.lock().unwrap().len(), 3);
    rt.close(&second.id).await.unwrap();
    let (a, b) = tokio::join!(rt.reopen_dormant(&first.id), rt.reopen_dormant(&second.id));
    assert!(matches!(
        (a, b),
        (Ok(_), Err(Error::Conflict(_))) | (Err(Error::Conflict(_)), Ok(_))
    ));
    rt.shutdown().await;
}

/// 2–10 seats and a prompt, else 400; a seat that cannot start removes the
/// seats already made (all or none) and the error names it.
#[tokio::test]
async fn council_is_created_all_or_none() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let (u, w): (Id, Id) = ("u1".into(), "w1".into());
    let g = || seat(RuntimeProvider::Muse, None);
    for bad in [
        council_req("q", vec![g()]),
        council_req("q", vec![g(); 11]),
        council_req("   ", vec![g(), g()]),
    ] {
        assert!(matches!(
            rt.create_council(&u, &w, bad).await,
            Err(Error::Invalid(_))
        ));
    }
    assert!(
        rt.list(&w, None).await.unwrap().is_empty(),
        "nothing spawned"
    );

    *host.refuse_provider.lock().unwrap() = Some(RuntimeProvider::Codex);
    let err = rt
        .create_council(
            &u,
            &w,
            council_req("q", vec![g(), g(), seat(RuntimeProvider::Codex, None)]),
        )
        .await
        .expect_err("seat 3 cannot start");
    assert!(
        matches!(&err, Error::Invalid(m) if m.starts_with("seat 3 (codex)")),
        "{err:?}"
    );
    assert!(
        rt.list(&w, None).await.unwrap().is_empty(),
        "the two seats already made are gone"
    );
}

#[tokio::test]
async fn synthesis_waits_for_every_seat_and_respects_the_group_cap() {
    use otto_core::agent_runtime::OpenPeerReq;
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let g = || seat(RuntimeProvider::Muse, None);
    let seats = rt
        .create_council(
            &"u1".into(),
            &"w1".into(),
            council_req("hang", vec![g(), g()]),
        )
        .await
        .unwrap();
    let busy = rt
        .synthesize_council(&seats[0].id, muse_judge())
        .await
        .expect_err("seats are still in their turn");
    assert!(
        matches!(&busy, Error::Conflict(m) if m.contains("is still working")),
        "{busy:?}"
    );
    for s in &seats {
        host.wait(|e| {
            e.session_id == s.id
                && matches!(&e.body, RuntimeEventBody::TurnItemUpdated { turn_item }
                    if matches!(&turn_item.kind, TurnItemKind::AssistantMessage { text, .. } if text == "working"))
        })
        .await;
    }
    for s in &seats {
        assert!(rt.interrupt(&s.id).await.unwrap());
        assert!(!rt.latest_reply(&s.id, WAIT).await.unwrap().busy);
    }
    let mut extra = Vec::new();
    for i in 0..(otto_agent_protocol::runtime::MAX_LINKED_OPEN - 1) {
        extra.push(
            rt.open_peer(
                &seats[0].id,
                OpenPeerReq {
                    provider: RuntimeProvider::Muse,
                    prompt: None,
                    title: Some(format!("extra {i}")),
                    model: None,
                    effort: None,
                    cwd: None,
                    meta: None,
                },
            )
            .await
            .unwrap(),
        );
    }
    let full = rt
        .synthesize_council(&seats[1].id, muse_judge())
        .await
        .expect_err("the group is full");
    assert!(
        matches!(&full, Error::Conflict(m) if m.contains("open linked threads")),
        "{full:?}"
    );
    rt.close(&extra[0].id).await.unwrap();
    let j = rt
        .synthesize_council(&seats[1].id, muse_judge())
        .await
        .unwrap();
    let verdict = rt.latest_reply(&j.id, WAIT).await.unwrap();
    assert!(verdict.text.contains("working"), "{}", verdict.text);
}

fn muse_judge() -> otto_core::agent_runtime::SynthesizeCouncilReq {
    otto_core::agent_runtime::SynthesizeCouncilReq {
        provider: RuntimeProvider::Muse,
        provider_slug: None,
        model: None,
        effort: None,
        stop_background: false,
    }
}

/// A follow-up typed in one seat's own thread is that seat's latest
/// exchange: the judge reads each seat's last question with its answer.
#[tokio::test]
async fn the_judge_reads_each_seat_s_latest_exchange() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let g = || seat(RuntimeProvider::Muse, None);
    let seats = rt
        .create_council(
            &"u1".into(),
            &"w1".into(),
            council_req("which cache?", vec![g(), g()]),
        )
        .await
        .unwrap();
    for s in &seats {
        assert!(!rt.latest_reply(&s.id, WAIT).await.unwrap().busy);
    }
    rt.prompt(&seats[1].id, "only you").await.unwrap();
    assert!(rt
        .latest_reply(&seats[1].id, WAIT)
        .await
        .unwrap()
        .text
        .contains("only you"));
    let judge = rt
        .synthesize_council(&seats[0].id, muse_judge())
        .await
        .unwrap();
    assert_eq!(judge.title, "which cache? · compared");
    let verdict = rt.latest_reply(&judge.id, WAIT).await.unwrap();
    for want in [
        "## Answer 1 — muse\n\nAsked: which cache?",
        "## Answer 2 — muse\n\nAsked: only you",
    ] {
        assert!(verdict.text.contains(want), "{want}: {}", verdict.text);
    }
}

#[tokio::test]
async fn agy_autonomous_wakeups_open_agent_turns_settle_and_persist_to_sqlite() {
    use otto_core::agent_runtime::TurnOrigin;

    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(
        &pool,
        &host,
        RuntimeConfig {
            autonomous_settle: Duration::from_millis(90),
            ..RuntimeConfig::default()
        },
    );
    let s = create_as(&rt, cwd, RuntimeProvider::Agy).await;
    host.wait(is_ready).await;

    // Turn 1 schedules a background timer and ends (`end_turn`).
    rt.prompt(&s.id, "schedule").await.unwrap();
    host.wait_n(is_terminal, 1).await;
    let after_t1 = rt.get(&s.id).await.unwrap();
    assert_eq!(after_t1.background_tasks.len(), 1);
    assert!(after_t1.background_tasks[0].label.contains("check status"));

    // Autonomous wakeup #1 arrives (~40ms later) and idle-settles (~90ms after that),
    // then autonomous wakeup #2 arrives (~180ms later) and idle-settles too.
    host.wait_n(is_terminal, 2).await;
    host.wait_n(is_terminal, 3).await;
    rt.flush(&s.id).await;

    let now = rt.get(&s.id).await.unwrap();
    assert_eq!(now.status, RuntimeSessionStatus::Idle);
    assert!(now.background_tasks.is_empty());

    // User can still send a normal follow-up turn after autonomous turns settled.
    rt.prompt(&s.id, "afterwards").await.unwrap();
    host.wait_n(is_terminal, 4).await;
    rt.flush(&s.id).await;

    // Verify SQLite persistence via a fresh runtime replay(0) snapshot!
    rt.shutdown().await;
    let host2 = TestHost::new(cwd, false);
    let rt2 = runtime(&pool, &host2, RuntimeConfig::default());
    let RuntimeReplay::Snapshot { snapshot, .. } = rt2.replay(&s.id, 0).await.unwrap() else {
        panic!("expected persisted snapshot from SQLite");
    };
    let origins: Vec<TurnOrigin> = snapshot.turns.iter().map(|t| t.origin).collect();
    assert_eq!(
        origins,
        vec![
            TurnOrigin::User,
            TurnOrigin::Agent,
            TurnOrigin::Agent,
            TurnOrigin::User,
        ]
    );
    assert!(snapshot
        .turns
        .iter()
        .all(|t| t.status == ProviderTurnStatus::Completed));
    for expected in [
        "scheduled",
        "autonomous report 1",
        "autonomous report 2",
        "echo: afterwards",
    ] {
        assert!(
            snapshot.turn_items.iter().any(|i| matches!(
                &i.kind,
                TurnItemKind::AssistantMessage {
                    text,
                    streaming: false,
                    ..
                } if text == expected
            )),
            "missing settled persisted message {expected:?} in {:#?}",
            snapshot.turn_items
        );
    }
}

#[tokio::test]
async fn replay_flushes_held_coalesced_chunks_immediately() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(
        &pool,
        &host,
        RuntimeConfig {
            // Very long coalesce window so the 2nd rapid chunk stays in `st.held`.
            stream_coalesce: Duration::from_secs(30),
            ..RuntimeConfig::default()
        },
    );
    let s = create_as(&rt, cwd, RuntimeProvider::Agy).await;
    host.wait(is_ready).await;

    rt.prompt(&s.id, "hold-chunk").await.unwrap();
    let first_chunk = host
        .wait(|e| {
            matches!(&e.body, RuntimeEventBody::TurnItemUpdated { turn_item }
                if matches!(&turn_item.kind, TurnItemKind::AssistantMessage { text, .. } if text == "part1"))
        })
        .await;
    // Poll replay until the stdout pump ingests the immediately-following "part2" into `st.held`
    // and `replay` flushes it into the ring.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    let mut last_events = Vec::new();
    let flushed = loop {
        let RuntimeReplay::Events { events, .. } =
            rt.replay(&s.id, first_chunk.sequence).await.unwrap()
        else {
            panic!("expected replay events");
        };
        let found = events.iter().any(|e| {
            matches!(
                &e.body,
                RuntimeEventBody::TurnItemUpdated { turn_item }
                    if matches!(&turn_item.kind, TurnItemKind::AssistantMessage { text, .. } if text == "part1part2")
            )
        });
        if found {
            break true;
        }
        last_events = events;
        if tokio::time::Instant::now() >= deadline {
            break false;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    assert!(
        flushed,
        "expected held chunk to be flushed on replay within 2s, got {last_events:#?}"
    );

    rt.interrupt(&s.id).await.unwrap();
    host.wait(is_terminal).await;
    rt.close(&s.id).await.unwrap();
}

#[tokio::test]
async fn codex_steer_lands_in_the_running_turn_without_cancelling_it() {
    use otto_core::agent_runtime::PromptDelivery;

    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create_as(&rt, cwd, RuntimeProvider::Codex).await;
    let first = rt.prompt(&s.id, "slow 4").await.unwrap();
    host.wait(|e| {
        matches!(&e.body, RuntimeEventBody::TurnItemUpdated { turn_item }
            if matches!(&turn_item.kind, TurnItemKind::AssistantMessage { text, streaming: false, .. } if text == "Working…"))
    })
    .await;

    let steer_req = RuntimePromptReq {
        text: "more".into(),
        delivery: Some(PromptDelivery::Steer),
        images: vec![PromptImage {
            mime: "image/png".into(),
            data_base64: "iVBORw0KGgo=".into(),
            name: None,
        }],
        ..Default::default()
    };
    let r = rt.prompt_with(&s.id, &steer_req).await.unwrap();
    let pending = r.pending_steer_id.expect("Codex acknowledges the RPC");
    assert_eq!(r.turn_id, first.turn_id);
    host.wait(|e| {
        matches!(&e.body, RuntimeEventBody::TurnItemUpdated { turn_item }
            if matches!(&turn_item.kind, TurnItemKind::AssistantMessage { text, .. } if text == "steered: more [1]"))
    })
    .await;

    host.wait(|e| matches!(&e.body, RuntimeEventBody::TurnItemUpdated { turn_item } if turn_item.id == pending && turn_item.status == TurnItemStatus::Completed)).await;
    let steered_user = host
        .items()
        .into_iter()
        .find(|i| matches!(&i.kind, TurnItemKind::UserMessage { text, .. } if text == "more"))
        .unwrap();
    assert_eq!(steered_user.turn_id.as_ref(), Some(&first.turn_id));
    if let TurnItemKind::UserMessage { attachments, .. } = &steered_user.kind {
        assert_eq!(attachments.len(), 1);
        let (mime, bytes) = rt.attachment(&s.id, &attachments[0].id).await.unwrap();
        assert_eq!((mime.as_str(), &bytes[..4]), ("image/png", &b"\x89PNG"[..]));
    } else {
        unreachable!();
    }

    // Send now cancels the running turn and runs next.
    let next = rt
        .prompt_with(&s.id, &queued(PromptDelivery::Interrupt, "next"))
        .await
        .unwrap();
    assert!(next.queued_id.is_some());
    let stopped = host.wait(is_terminal).await;
    assert_eq!(terminal(&stopped), Some(TurnTerminalStatus::Interrupted));
    let done = host.wait_n(is_terminal, 2).await;
    assert_eq!(terminal(&done), Some(TurnTerminalStatus::Completed));
    assert_eq!(last_assistant_text(&host), "echo: next");
    assert_eq!(turns(&host).len(), 2, "steer stayed inside the first turn");
    rt.close(&s.id).await.unwrap();
}

#[tokio::test]
async fn pi_steer_lands_in_the_running_turn_and_settles_same_turn() {
    use otto_agent_protocol::pi::PiDriver;
    use otto_core::agent_runtime::PromptDelivery;
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let fake_pi = dir.path().join("fake-pi.py");
    std::fs::write(
        &fake_pi,
        r#"#!/usr/bin/env python3
import json, sys

def emit(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

thinking = "default"
for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    cmd = json.loads(raw)
    cid = cmd.get("id")
    ty = cmd.get("type")
    if ty == "get_state":
        emit({
            "id": cid,
            "type": "response",
            "command": "get_state",
            "success": True,
            "data": {"sessionId": "pi-sess-1", "model": {"provider": "anthropic", "id": "claude-sonnet"}},
        })
    elif ty == "set_thinking_level":
        thinking = cmd.get("level", "default")
        emit({"id": cid, "type": "response", "command": "set_thinking_level", "success": True})
    elif ty == "prompt":
        emit({"id": cid, "type": "response", "command": "prompt", "success": True, "data": {"disposition": "started"}})
        emit({"type": "agent_start"})
        emit({"type": "message_start"})
        emit({"type": "message_update", "assistantMessageEvent": {"type": "text_delta", "delta": "Working…"}})
        emit({"type": "message_end", "message": {"role": "assistant", "stopReason": "toolUse"}})
    elif ty == "steer":
        emit({"id": cid, "type": "response", "command": "steer", "success": True})
        imgs = len(cmd.get("images") or [])
        emit({"type": "message_start"})
        emit({
            "type": "message_update",
            "assistantMessageEvent": {
                "type": "text_delta",
                "delta": f"steered: {cmd.get('message', '')} ({thinking}, imgs={imgs})",
            },
        })
        emit({"type": "message_end", "message": {"role": "assistant", "stopReason": "stop"}})
        emit({"type": "agent_end", "messages": [{"role": "assistant", "stopReason": "stop"}], "willRetry": False})
        emit({"type": "agent_settled", "aborted": False})
    elif ty == "abort":
        emit({"id": cid, "type": "response", "command": "abort", "success": True})
        emit({"type": "agent_end", "messages": [{"role": "assistant", "stopReason": "aborted"}], "willRetry": False})
        emit({"type": "agent_settled", "aborted": True})
"#,
    )
    .unwrap();
    std::fs::set_permissions(&fake_pi, std::fs::Permissions::from_mode(0o755)).unwrap();

    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let pi_prog = fake_pi.to_str().unwrap().to_string();
    let factory: Arc<dyn DriverFactory> = Arc::new(
        move |p: RuntimeProvider| -> Option<Box<dyn StructuredDriver>> {
            match p {
                RuntimeProvider::Pi => Some(Box::new(PiDriver::with_program(&pi_prog))),
                _ => drivers().create(p),
            }
        },
    );
    let rt = AgentRuntime::new(
        AgentRuntimeRepo::new(pool.clone()),
        Arc::clone(&host) as Arc<dyn RuntimeHost>,
        factory,
        RuntimeConfig {
            attachments_dir: dir.path().join("attachments"),
            ..RuntimeConfig::default()
        },
    );

    let s = create_as(&rt, cwd, RuntimeProvider::Pi).await;
    let first = rt.prompt(&s.id, "slow").await.unwrap();
    host.wait(|e| {
        matches!(&e.body, RuntimeEventBody::TurnItemUpdated { turn_item }
            if matches!(&turn_item.kind, TurnItemKind::AssistantMessage { text, streaming: false, .. } if text == "Working…"))
    })
    .await;

    let steer_req = RuntimePromptReq {
        text: "check null".into(),
        effort: Some("high".into()),
        delivery: Some(PromptDelivery::Steer),
        images: vec![PromptImage {
            mime: "image/png".into(),
            data_base64: "iVBORw0KGgo=".into(),
            name: None,
        }],
        ..Default::default()
    };
    let r = rt.prompt_with(&s.id, &steer_req).await.unwrap();
    let pending = r.pending_steer_id.expect("pi acknowledges the RPC");
    assert_eq!(r.turn_id, first.turn_id);
    host.wait(|e| matches!(&e.body, RuntimeEventBody::TurnItemUpdated { turn_item } if turn_item.id == pending && turn_item.status == TurnItemStatus::Completed)).await;
    let done = host.wait(is_terminal).await;
    assert_eq!(terminal(&done), Some(TurnTerminalStatus::Completed));
    assert_eq!(
        last_assistant_text(&host),
        "steered: check null (high, imgs=1)"
    );
    assert_eq!(turns(&host).len(), 1, "steer settled inside the same turn");
    rt.close(&s.id).await.unwrap();
}

#[tokio::test]
async fn agy_switches_model_and_effort_live_and_steers_mid_turn() {
    use otto_core::agent_runtime::PromptDelivery;

    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = rt
        .create(
            &"u1".into(),
            &"w1".into(),
            CreateRuntimeSessionReq {
                provider: Some(RuntimeProvider::Agy),
                cwd: Some(cwd.into()),
                model: Some("gemini-4-argon-medium".into()),
                ..CreateRuntimeSessionReq::default()
            },
        )
        .await
        .unwrap();

    rt.prompt(&s.id, "model").await.unwrap();
    host.wait(is_terminal).await;
    assert_eq!(last_assistant_text(&host), "model: gemini-4-argon-medium");
    assert_eq!(host.prepared.lock().unwrap().len(), 1);

    let switched = RuntimePromptReq {
        model: Some("gemini-4-argon-high".into()),
        effort: Some("high".into()),
        ..RuntimePromptReq::of("model")
    };
    rt.prompt_with(&s.id, &switched).await.unwrap();
    host.wait_n(is_terminal, 2).await;
    assert_eq!(last_assistant_text(&host), "model: gemini-4-argon-high");
    assert_eq!(
        host.prepared.lock().unwrap().len(),
        1,
        "agy model switch uses session/set_model without respawning"
    );

    rt.prompt(&s.id, "effort").await.unwrap();
    host.wait_n(is_terminal, 3).await;
    assert_eq!(last_assistant_text(&host), "effort: high");

    // `agy acp` accepts a mid-turn `session/prompt` to steer the running turn
    // in place instead of falling back to the queue.
    let first = rt.prompt(&s.id, "hang").await.unwrap();
    host.wait(|e| {
        matches!(&e.body, RuntimeEventBody::TurnItemUpdated { turn_item }
            if matches!(&turn_item.kind, TurnItemKind::AssistantMessage { text, .. } if text == "working"))
    })
    .await;
    let r = rt
        .prompt_with(&s.id, &queued(PromptDelivery::Steer, "after hang"))
        .await
        .unwrap();
    assert!(r.steered);
    assert!(r.queued_id.is_none());
    assert_eq!(r.turn_id, first.turn_id);
    let done = host.wait_n(is_terminal, 4).await;
    assert_eq!(terminal(&done), Some(TurnTerminalStatus::Completed));
    assert_eq!(last_assistant_text(&host), "steered: after hang");
    let items = host.items();
    let before = items.iter().find(|i| {
        i.turn_id.as_ref() == Some(&first.turn_id)
            && matches!(&i.kind, TurnItemKind::AssistantMessage { text, .. } if text == "working")
    }).unwrap();
    let user = items
        .iter()
        .find(|i| matches!(&i.kind, TurnItemKind::UserMessage { text, .. } if text == "after hang"))
        .unwrap();
    let after = items.iter().find(|i| {
        matches!(&i.kind, TurnItemKind::AssistantMessage { text, .. } if text == "steered: after hang")
    }).unwrap();
    assert_eq!(user.turn_id.as_ref(), Some(&first.turn_id));
    assert!(before.ordinal < user.ordinal && user.ordinal < after.ordinal);
    rt.flush_result(&s.id).await.unwrap();
    let row = AgentRuntimeRepo::new(pool.clone())
        .raw_entities(&s.id)
        .await
        .unwrap()
        .into_iter()
        .find(|row| row.entity_id == user.id)
        .expect("persisted steer message");
    let persisted: TurnItem = serde_json::from_str(&row.payload_json).unwrap();
    assert_eq!(persisted, *user);
    rt.close(&s.id).await.unwrap();
}

#[tokio::test]
async fn agy_rejected_steer_leaves_the_original_turn_running() {
    use otto_core::agent_runtime::PromptDelivery;

    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool().await, &host, RuntimeConfig::default());
    let s = create_as(&rt, cwd, RuntimeProvider::Agy).await;
    let p1 = rt.prompt(&s.id, "steer-reject").await.unwrap();
    host.wait_n(is_type("turn_item.updated"), 2).await;
    let p2 = rt
        .prompt_with(&s.id, &queued(PromptDelivery::Steer, "rejected"))
        .await
        .unwrap();
    assert!(p2.steered);
    assert_eq!(p2.turn_id, p1.turn_id);
    let done = host.wait(is_terminal).await;
    assert_eq!(terminal(&done), Some(TurnTerminalStatus::Completed));
    assert_eq!(last_assistant_text(&host), "original finished");
    assert_eq!(turns(&host).len(), 1);
    let items = host.items();
    assert!(items
        .iter()
        .any(|i| matches!(&i.kind, TurnItemKind::Error { failure }
        if failure.message.contains("steer rejected"))));
    let tool_id = format!("{}:tool:original", p1.turn_id);
    assert!(items
        .iter()
        .any(|i| i.id == tool_id && i.status == TurnItemStatus::Completed));
    rt.close(&s.id).await.unwrap();
}

#[tokio::test]
async fn agy_rejected_steer_preserves_a_completed_turn_and_its_usage() {
    use otto_core::agent_runtime::PromptDelivery;

    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool().await, &host, RuntimeConfig::default());
    let s = create_as(&rt, cwd, RuntimeProvider::Agy).await;
    rt.prompt(&s.id, "steer-reject-after-original")
        .await
        .unwrap();
    host.wait_n(is_type("turn_item.updated"), 2).await;
    let steer = rt
        .prompt_with(&s.id, &queued(PromptDelivery::Steer, "rejected"))
        .await
        .unwrap();
    assert!(steer.steered);
    assert_eq!(
        terminal(&host.wait(is_terminal).await),
        Some(TurnTerminalStatus::Completed)
    );
    let turns = turns(&host);
    assert_eq!(turns.len(), 1);
    let usage = turns[0].turn_token_usage.as_ref().unwrap();
    assert_eq!((usage.input_tokens, usage.output_tokens), (11, 3));
    assert_eq!(last_assistant_text(&host), "working");
    assert!(host
        .items()
        .iter()
        .any(|i| matches!(&i.kind, TurnItemKind::Error { failure }
        if failure.message.contains("steer rejected"))));
    rt.close(&s.id).await.unwrap();
}

#[tokio::test]
async fn agy_cancels_on_the_original_prompt_during_chained_steers() {
    use otto_core::agent_runtime::PromptDelivery;

    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let host = TestHost::new(cwd, false);
    let grace = Duration::from_secs(60);
    let rt = runtime(
        &pool().await,
        &host,
        RuntimeConfig {
            interrupt_grace: grace,
            ..RuntimeConfig::default()
        },
    );
    let s = create_as(&rt, cwd, RuntimeProvider::Agy).await;
    let p1 = rt.prompt(&s.id, "steer-cancel").await.unwrap();
    host.wait_n(is_type("turn_item.updated"), 2).await;
    for text in ["first steer", "second steer"] {
        let res = rt
            .prompt_with(&s.id, &queued(PromptDelivery::Steer, text))
            .await
            .unwrap();
        assert!(res.steered);
        assert_eq!(res.turn_id, p1.turn_id);
    }
    assert!(rt.interrupt(&s.id).await.unwrap());
    assert_eq!(
        terminal(&host.wait(is_terminal).await),
        Some(TurnTerminalStatus::Interrupted)
    );
    rt.prompt(&s.id, "model").await.unwrap();
    assert_eq!(
        terminal(&host.wait_n(is_terminal, 2).await),
        Some(TurnTerminalStatus::Completed)
    );
    assert_eq!(host.prepared.lock().unwrap().len(), 1);
    rt.close(&s.id).await.unwrap();
}

#[tokio::test]
async fn agy_queues_steering_while_an_approval_is_pending_or_settings_change() {
    use otto_core::agent_runtime::PromptDelivery;

    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool().await, &host, RuntimeConfig::default());
    let s = create_as(&rt, cwd, RuntimeProvider::Agy).await;
    rt.prompt(&s.id, "ask").await.unwrap();
    let req = host.wait(is_type("runtime_request.updated")).await;
    let RuntimeEventBody::RuntimeRequestUpdated { runtime_request } = req.body else {
        panic!("expected permission request");
    };
    let queued_reply = rt
        .prompt_with(
            &s.id,
            &queued(PromptDelivery::Steer, "queued behind permission"),
        )
        .await
        .unwrap();
    assert!(!queued_reply.steered && queued_reply.queued_id.is_some());
    rt.respond(&s.id, &runtime_request.id, ApprovalDecision::Accept)
        .await
        .unwrap();
    host.wait_n(is_terminal, 2).await;
    assert_eq!(last_assistant_text(&host), "echo: queued behind permission");

    rt.prompt(&s.id, "hang").await.unwrap();
    host.wait(|e| matches!(&e.body, RuntimeEventBody::TurnItemUpdated { turn_item }
        if matches!(&turn_item.kind, TurnItemKind::AssistantMessage { text, .. } if text == "working"))).await;
    for req in [
        RuntimePromptReq {
            plan: true,
            ..queued(PromptDelivery::Steer, "mode")
        },
        RuntimePromptReq {
            effort: Some("high".into()),
            ..queued(PromptDelivery::Steer, "effort")
        },
    ] {
        let res = rt.prompt_with(&s.id, &req).await.unwrap();
        assert!(!res.steered && res.queued_id.is_some());
    }
    assert!(rt.get(&s.id).await.unwrap().effort.is_none());
    assert!(rt.interrupt(&s.id).await.unwrap());
    host.wait_n(is_terminal, 5).await;
    let items = host.items();
    for expected in ["mode: plan", "effort: high"] {
        assert!(items.iter().any(|item| matches!(&item.kind, TurnItemKind::AssistantMessage { text, .. } if text == expected)));
    }
    rt.close(&s.id).await.unwrap();
}

#[tokio::test]
async fn agy_queues_steers_while_its_governed_mcp_approval_is_pending() {
    use otto_core::agent_runtime::PromptDelivery;
    use otto_state::{McpApprovalRepo, NewApproval};

    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let host = TestHost::new(cwd, false);
    let pool = pool().await;
    let repo = McpApprovalRepo::new(pool.clone());
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    rt.set_mcp_approval_repo(repo.clone());
    let s = create_as(&rt, cwd, RuntimeProvider::Agy).await;
    rt.prompt(&s.id, "hang").await.unwrap();
    host.wait_n(is_type("turn_item.updated"), 2).await;
    let approval = repo
        .create(NewApproval {
            workspace_id: Some("w1".into()),
            kind: "tool_call".into(),
            server_id: None,
            server_name: None,
            tool: Some("otto.test".into()),
            title: "Approve tool call".into(),
            detail: None,
            args_redacted_json: "{}".into(),
            args_hash: None,
            risk_label: None,
            requested_by: Some("u1".into()),
            requested_by_kind: Some("agent".into()),
            requested_by_session_id: Some(s.id.clone()),
            expires_at: None,
        })
        .await
        .unwrap();
    let queued_steer = rt
        .prompt_with(&s.id, &queued(PromptDelivery::Steer, "wait"))
        .await
        .unwrap();
    assert!(queued_steer.queued_id.is_some());
    assert!(!queued_steer.steered);
    assert_eq!(user_texts(&host), ["hang"]);

    repo.decide(&approval.id, true, "u1", None).await.unwrap();
    let delivered = rt
        .prompt_with(&s.id, &queued(PromptDelivery::Steer, "now"))
        .await
        .unwrap();
    assert!(delivered.steered);
    host.wait_n(is_terminal, 2).await;
    assert_eq!(last_assistant_text(&host), "echo: wait");
    rt.close(&s.id).await.unwrap();
}

#[tokio::test]
async fn agy_steers_an_image_only_prompt_and_projects_its_attachment() {
    use otto_core::agent_runtime::PromptDelivery;

    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool().await, &host, RuntimeConfig::default());
    let s = create_as(&rt, cwd, RuntimeProvider::Agy).await;
    let p1 = rt.prompt(&s.id, "hang").await.unwrap();
    host.wait_n(is_type("turn_item.updated"), 2).await;
    let req = RuntimePromptReq {
        images: vec![PromptImage {
            mime: "image/png".into(),
            data_base64: "iVBORw0KGgo=".into(),
            name: None,
        }],
        ..queued(PromptDelivery::Steer, "")
    };
    let res = rt.prompt_with(&s.id, &req).await.unwrap();
    assert!(res.steered);
    host.wait(is_terminal).await;
    assert_eq!(last_assistant_text(&host), "steered images: 1");
    let image = host.items().into_iter().find(|i| matches!(&i.kind,
        TurnItemKind::UserMessage { text, attachments } if text.is_empty() && attachments.len() == 1)).unwrap();
    assert_eq!(image.turn_id, Some(p1.turn_id));
    assert!(rt.get_item(&s.id, &image.id).await.is_ok());
    rt.close(&s.id).await.unwrap();
}

#[tokio::test]
async fn a_closed_agent_stdin_rejects_steering_before_recording_a_message() {
    use otto_agent_protocol::process::{ChildCommand, ChildHandle, ChildMsg, ChildTransport};
    use otto_core::agent_runtime::PromptDelivery;
    use serde_json::{json, Value};
    use tokio::sync::mpsc;

    struct ClosedInput(Arc<tokio::sync::Notify>);
    impl ChildTransport for ClosedInput {
        fn spawn(&self, _: &ChildCommand) -> std::io::Result<ChildHandle> {
            let (stdin, mut input) = mpsc::unbounded_channel::<String>();
            let (control, mut stop) = mpsc::unbounded_channel();
            let (tx, messages) = mpsc::channel(16);
            let finish = Arc::clone(&self.0);
            tokio::spawn(async move {
                while let Some(line) = input.recv().await {
                    let msg: Value = serde_json::from_str(&line).unwrap();
                    let result = match msg["method"].as_str() {
                        Some("initialize") => json!({"protocolVersion":1}),
                        Some("session/new") => json!({"sessionId":"s1"}),
                        Some("session/prompt") => {
                            drop(input);
                            let chunk = json!({"jsonrpc":"2.0","method":"session/update",
                            "params":{"sessionId":"s1","update":{
                                "sessionUpdate":"agent_message_chunk",
                                "content":{"type":"text","text":"working"}
                            }}});
                            let _ = tx.send(ChildMsg::Line(chunk.to_string())).await;
                            tokio::select! {
                                _ = finish.notified() => {
                                    let chunk = json!({"jsonrpc":"2.0","method":"session/update",
                                        "params":{"sessionId":"s1","update":{
                                            "sessionUpdate":"agent_message_chunk",
                                            "content":{"type":"text","text":" done"}
                                        }}});
                                    let _ = tx.send(ChildMsg::Line(chunk.to_string())).await;
                                    let reply = json!({"jsonrpc":"2.0","id":msg["id"],
                                        "result":{"stopReason":"end_turn"}});
                                    let _ = tx.send(ChildMsg::Line(reply.to_string())).await;
                                    let _ = stop.recv().await;
                                }
                                _ = stop.recv() => {}
                            }
                            return;
                        }
                        _ => json!({}),
                    };
                    let reply = json!({"jsonrpc":"2.0","id":msg["id"],"result":result});
                    if tx.send(ChildMsg::Line(reply.to_string())).await.is_err() {
                        return;
                    }
                }
            });
            Ok(ChildHandle {
                pid: 0,
                stdin,
                control,
                messages,
            })
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let host = TestHost::new(cwd, false);
    let finish = Arc::new(tokio::sync::Notify::new());
    let rt = runtime(
        &pool().await,
        &host,
        RuntimeConfig {
            transport: Some(Arc::new(ClosedInput(Arc::clone(&finish)))),
            ..RuntimeConfig::default()
        },
    );
    let s = create_as(&rt, cwd, RuntimeProvider::Agy).await;
    rt.prompt(&s.id, "original").await.unwrap();
    host.wait_n(is_type("turn_item.updated"), 2).await;
    let err = rt
        .prompt_with(&s.id, &queued(PromptDelivery::Steer, "unwritten"))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Conflict(m) if m.contains("stopped accepting input")));
    assert_eq!(user_texts(&host), ["original"]);
    finish.notify_one();
    let ended = host.wait(is_terminal).await;
    assert!(matches!(
        ended.body,
        RuntimeEventBody::TurnTerminal {
            status: TurnTerminalStatus::Completed,
            ..
        }
    ));
    assert_eq!(last_assistant_text(&host), "working done");
    rt.close(&s.id).await.unwrap();
}

#[tokio::test]
async fn agy_failed_pipe_write_keeps_the_original_turn_and_usage() {
    use otto_agent_protocol::{
        acp::AcpFlavor,
        holder::{socket_path_for, HolderLauncher},
    };
    use otto_core::agent_runtime::PromptDelivery;

    // The original prompt can still finish on stdout after stdin closes.
    const AGENT: &str = r#"
IFS= read -r initialize
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
IFS= read -r create
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1"}}'
IFS= read -r prompt
exec 0<&-
printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"working"}}}}'
while [ ! -f finish ]; do sleep 0.02; done
printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn","usage":{"inputTokens":7,"outputTokens":4}}}'
"#;

    for held in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().to_str().unwrap();
        let host = TestHost::new(cwd, false);
        let config = RuntimeConfig {
            holders_dir: held.then(|| dir.path().join("holders")),
            holder_launcher: held
                .then(|| HolderLauncher::for_bin(fake_bin!("otto-runtime-holder"))),
            attachments_dir: dir.path().join("attachments"),
            ..RuntimeConfig::default()
        };
        let rt = AgentRuntime::new(
            AgentRuntimeRepo::new(pool().await),
            Arc::clone(&host) as Arc<dyn RuntimeHost>,
            Arc::new(|p| -> Option<Box<dyn StructuredDriver>> {
                Some(Box::new(AcpDriver::with_flavor(
                    p,
                    AcpFlavor {
                        program: "/bin/sh".into(),
                        head_args: vec!["-c".into(), AGENT.into()],
                        steer_via_prompt: true,
                        ..AcpFlavor::default()
                    },
                )))
            }),
            config,
        );
        let s = create_as(&rt, cwd, RuntimeProvider::Agy).await;
        rt.prompt(&s.id, "original").await.unwrap();
        // Counting item updates doesn't establish that the agent closed stdin.
        // Wait for the marker it emits after closing the pipe on both transports.
        host.wait(|e| matches!(&e.body, RuntimeEventBody::TurnItemUpdated { turn_item }
            if matches!(&turn_item.kind, TurnItemKind::AssistantMessage { text, .. } if text == "working")))
            .await;
        if held {
            let socket = socket_path_for(&dir.path().join("holders"), &s.id).unwrap();
            assert!(socket.exists(), "the held case must use a holder");
        }
        let result = tokio::time::timeout(
            WAIT,
            rt.prompt_with(&s.id, &queued(PromptDelivery::Steer, "unwritten")),
        )
        .await;
        std::fs::write(dir.path().join("finish"), "").unwrap();
        let result = result.unwrap();
        assert!(
            matches!(&result, Err(Error::Conflict(m)) if m.contains("stopped accepting input")),
            "held={held}, steer result: {result:?}"
        );
        assert_eq!(user_texts(&host), ["original"]);
        assert_eq!(
            terminal(&host.wait(is_terminal).await),
            Some(TurnTerminalStatus::Completed)
        );
        let turns = turns(&host);
        let usage = turns[0].turn_token_usage.as_ref().unwrap();
        assert_eq!((usage.input_tokens, usage.output_tokens), (7, 4));
        rt.close(&s.id).await.unwrap();
    }
}

#[tokio::test]
async fn unattended_activity_reports_streaming_without_subagents() {
    use otto_agent_protocol::TurnOpts;
    use otto_agent_run::step::StepEvent;
    use otto_core::cancel_signal::CancelSignal;

    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool().await, &host, RuntimeConfig::default());
    let s = create_as(&rt, cwd, RuntimeProvider::Agy).await;
    rt.prompt(&s.id, "hold-chunk").await.unwrap();
    host.wait_n(is_type("turn_item.updated"), 2).await;
    assert!(rt.turn_has_active_work(&s.id).await.unwrap());

    let cancel = CancelSignal::new();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let wait = rt.await_settled(&s.id, 0, TurnOpts::new(cancel.clone()), |event| {
        if let StepEvent::Activity(activity) = event {
            let _ = tx.send(activity);
        }
    });
    tokio::pin!(wait);
    let activity = tokio::select! {
        activity = tokio::time::timeout(WAIT, rx.recv()) => activity.unwrap().unwrap(),
        result = &mut wait => panic!("stream settled early: {result:?}"),
    };
    assert!(activity.subagents.is_empty());
    assert!(activity.last_progress_at.is_some());
    // The live line rides the heartbeat (an ACP agent streaming its reply).
    let live = activity.live.as_ref().expect("a live line");
    assert_eq!(live.activity, "Writing a reply", "{live:?}");
    assert!(live.last_activity_at.is_some());
    cancel.cancel();
    assert_eq!(
        wait.await.unwrap().ended,
        otto_agent_protocol::Ended::Cancelled
    );
    rt.close(&s.id).await.unwrap();
}

#[tokio::test]
async fn watchdog_notices_do_not_extend_the_unattended_progress_deadline() {
    use otto_agent_protocol::{Ended, TurnOpts};
    use otto_core::cancel_signal::CancelSignal;

    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool().await, &host, RuntimeConfig::default());
    let s = create_as(&rt, cwd, RuntimeProvider::Agy).await;
    rt.prompt(&s.id, "hang").await.unwrap();
    host.wait_n(is_type("turn_item.updated"), 2).await;
    let mut opts = TurnOpts::new(CancelSignal::new());
    opts.no_progress = Some(Duration::from_millis(400));
    opts.deadline = Some(Duration::from_secs(2));
    let wait = rt.await_settled(&s.id, 0, opts, |_| {});
    tokio::pin!(wait);
    let mut notices = tokio::time::interval(Duration::from_millis(25));
    let settled = loop {
        tokio::select! {
            out = &mut wait => break out.unwrap(),
            _ = notices.tick() => rt.notice(&s.id, "Checking step progress").await.unwrap(),
        }
    };
    assert_eq!(settled.ended, Ended::NoProgress);
    assert!(host.items().iter().any(
        |i| matches!(&i.kind, TurnItemKind::SystemNotice { message, .. }
        if message == "Checking step progress")
    ));
    rt.close(&s.id).await.unwrap();
}

#[tokio::test]
async fn active_swarm_members_keep_an_unattended_turn_open_until_killed() {
    use otto_agent_protocol::TurnOpts;
    use otto_core::cancel_signal::CancelSignal;

    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool().await, &host, RuntimeConfig::default());
    let s = create_as(&rt, cwd, RuntimeProvider::Agy).await;
    rt.prompt(&s.id, "swarm-start").await.unwrap();
    host.wait(is_terminal).await;
    assert!(rt.turn_has_active_work(&s.id).await.unwrap());
    let mut opts = TurnOpts::new(CancelSignal::new());
    opts.background_ask = None;
    assert!(tokio::time::timeout(
        Duration::from_millis(100),
        rt.await_settled(&s.id, 0, opts, |_| {})
    )
    .await
    .is_err());
    rt.prompt(&s.id, "swarm-stop").await.unwrap();
    host.wait_n(is_terminal, 2).await;
    assert!(!rt.turn_has_active_work(&s.id).await.unwrap());
    assert!(rt.get(&s.id).await.unwrap().background_tasks.is_empty());
    rt.close(&s.id).await.unwrap();
}

#[tokio::test]
async fn thread_flow_worker_keeps_its_parent_and_counts_as_active_descendant() {
    use otto_core::agent_runtime::ChildOpener;

    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool().await, &host, RuntimeConfig::default());
    let root = create_as(&rt, cwd, RuntimeProvider::Agy).await;
    let mut req = worker_req("worker", None);
    req.meta = Some(serde_json::json!({"source":"thread_flow","run_id":"test-run"}));
    let worker = rt.open_peer(&root.id, req).await.unwrap();
    let child = worker.child_of().expect("worker opener");
    assert_eq!(child.id, root.id);
    assert_eq!(child.by, ChildOpener::Person);
    assert_eq!(worker.parent_id.as_ref(), Some(&root.id));
    assert_eq!(worker.meta.as_ref().unwrap()["source"], "thread_flow");

    let mut req = worker_req("explicit child", None);
    req.meta = Some(serde_json::json!({
        "source":"thread_flow","child_of":{"id":worker.id,"by":"agent"}
    }));
    let grandchild = rt.open_peer(&worker.id, req).await.unwrap();
    assert_eq!(grandchild.child_of().unwrap().id, worker.id);
    assert_eq!(grandchild.child_of().unwrap().by, ChildOpener::Agent);

    rt.prompt(&grandchild.id, "hold-chunk").await.unwrap();
    host.wait(|e| {
        e.session_id == grandchild.id
            && matches!(&e.body,
        RuntimeEventBody::TurnItemUpdated { turn_item } if turn_item.is_streaming())
    })
    .await;
    assert!(rt.turn_has_active_work(&root.id).await.unwrap());
    rt.close(&grandchild.id).await.unwrap();
    rt.close(&worker.id).await.unwrap();
    rt.close(&root.id).await.unwrap();
}

#[tokio::test]
async fn multi_chunk_reasoning_and_message_preserve_started_at_across_completion() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(
        &pool,
        &host,
        RuntimeConfig {
            stream_coalesce: Duration::from_secs(30),
            ..RuntimeConfig::default()
        },
    );
    let s = create(&rt, cwd).await;
    host.wait(is_ready).await;

    rt.prompt(&s.id, "timed-think").await.unwrap();
    host.wait(is_terminal).await;

    let items = host.items();
    let reasoning = items
        .iter()
        .find(|i| matches!(i.kind, TurnItemKind::Reasoning { .. }))
        .expect("reasoning item");
    assert_eq!(reasoning.status, TurnItemStatus::Completed);
    assert!(reasoning.completed_at.unwrap() > reasoning.started_at.unwrap());

    let message = items
        .iter()
        .find(|i| matches!(i.kind, TurnItemKind::AssistantMessage { .. }))
        .expect("assistant message item");
    assert_eq!(message.status, TurnItemStatus::Completed);
    assert!(message.completed_at.unwrap() > message.started_at.unwrap());
    assert!(message.started_at.unwrap() >= reasoning.completed_at.unwrap());

    rt.close(&s.id).await.unwrap();
}

#[tokio::test]
async fn replay_paged_returns_tail_and_older_pages_across_restarts() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create(&rt, cwd).await;
    host.wait(is_ready).await;

    for n in 1..=5 {
        rt.prompt(&s.id, &format!("turn {n}")).await.unwrap();
        host.wait_n(is_terminal, n).await;
    }

    let tail = match rt
        .replay_paged(&s.id, 0, Some(2), None, None)
        .await
        .unwrap()
    {
        RuntimeReplay::Snapshot { snapshot, .. } => *snapshot,
        other => panic!("expected paged snapshot, got {other:?}"),
    };
    assert!(tail.has_older);
    assert_eq!(tail.older_turns, 3);
    assert_eq!(tail.oldest_turn_ordinal, Some(4));
    assert_eq!(tail.turns.len(), 2);

    let older = match rt
        .replay_paged(&s.id, 0, None, tail.oldest_turn_ordinal, Some(2))
        .await
        .unwrap()
    {
        RuntimeReplay::Snapshot { snapshot, .. } => *snapshot,
        other => panic!("expected older page snapshot, got {other:?}"),
    };
    assert!(older.has_older);
    assert_eq!(older.older_turns, 1);
    assert_eq!(older.oldest_turn_ordinal, Some(2));
    assert_eq!(older.turns.len(), 2);

    let first = match rt
        .replay_paged(&s.id, 0, None, older.oldest_turn_ordinal, Some(2))
        .await
        .unwrap()
    {
        RuntimeReplay::Snapshot { snapshot, .. } => *snapshot,
        other => panic!("expected first page snapshot, got {other:?}"),
    };
    assert!(!first.has_older);
    assert_eq!(first.older_turns, 0);
    assert_eq!(first.turns.len(), 1);

    rt.close(&s.id).await.unwrap();
}

#[tokio::test]
async fn get_item_returns_uncompacted_detail_and_reopen_fast_skips_live_and_revives_closed() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create_as(&rt, cwd, RuntimeProvider::Codex).await;
    host.wait(is_ready).await;

    rt.prompt(&s.id, "fail").await.unwrap();
    host.wait(is_terminal).await;

    let snap = match rt
        .replay_paged_opts(&s.id, 0, Some(20), None, None, true, Some(10_000))
        .await
        .unwrap()
    {
        RuntimeReplay::Snapshot { snapshot, .. } => *snapshot,
        other => panic!("expected compact snapshot, got {other:?}"),
    };
    let compact_cmd = snap
        .turn_items
        .iter()
        .find(|i| matches!(i.kind, TurnItemKind::CommandExecution { .. }))
        .expect("settled command execution item");
    assert!(
        compact_cmd.detail_omitted,
        "compact snapshot omits settled command output"
    );
    if let TurnItemKind::CommandExecution { output, .. } = &compact_cmd.kind {
        assert!(output.is_none());
    }

    let full_cmd = rt.get_item(&s.id, &compact_cmd.id).await.unwrap();
    assert!(!full_cmd.detail_omitted);
    match &full_cmd.kind {
        TurnItemKind::CommandExecution { output, .. } => {
            assert_eq!(output.as_deref(), Some("boom\n"));
        }
        other => panic!("expected CommandExecution, got {other:?}"),
    }

    assert!(matches!(
        rt.get_item(&s.id, &"missing-item-id".into()).await,
        Err(Error::NotFound(_))
    ));

    // Live process: reopen_fast is an instant no-op (no duplicate spawn).
    assert_eq!(host.prepared.lock().unwrap().len(), 1);
    let live_reopened = rt.reopen_fast(&s.id).await.unwrap();
    assert_ne!(live_reopened.status, RuntimeSessionStatus::Closed);
    assert_eq!(host.prepared.lock().unwrap().len(), 1);

    // Closed session: reopen_fast transitions out of Closed and spawns a runner.
    rt.close(&s.id).await.unwrap();
    assert_eq!(
        rt.get(&s.id).await.unwrap().status,
        RuntimeSessionStatus::Closed
    );
    let reopened = rt.reopen_fast(&s.id).await.unwrap();
    assert_ne!(reopened.status, RuntimeSessionStatus::Closed);
    assert!(host.prepared.lock().unwrap().len() >= 2);
    rt.prompt(&s.id, "after reopen").await.unwrap();
    host.wait_n(is_terminal, 2).await;
    assert_eq!(last_assistant_text(&host), "echo: after reopen");

    rt.close(&s.id).await.unwrap();
}

// ---- provider parity: commands, titles, cost, plan mode, tool images ----

fn assistant_texts(host: &TestHost) -> Vec<String> {
    host.items()
        .into_iter()
        .filter_map(|i| match i.kind {
            TurnItemKind::AssistantMessage { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

async fn create_titled(rt: &AgentRuntime, cwd: &str, provider: RuntimeProvider) -> RuntimeSession {
    rt.create(
        &"u1".into(),
        &"w1".into(),
        CreateRuntimeSessionReq {
            title_auto: true,
            provider: Some(provider),
            cwd: Some(cwd.into()),
            title: Some("fix the login bug please".into()),
            model: None,
            access_mode: None,
            meta: None,
        },
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn the_agents_own_commands_title_and_cost_reach_the_thread() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let commands = |h: &TestHost| -> Vec<String> {
        h.all()
            .into_iter()
            .rev()
            .find_map(|e| match e.body {
                RuntimeEventBody::CommandsUpdated { commands } => {
                    Some(commands.into_iter().map(|c| c.name).collect())
                }
                _ => None,
            })
            .unwrap_or_default()
    };

    // ACP: `available_commands_update`, `usage_update` (context + cost) and
    // `session_info_update` (the title, adopted while it is a placeholder).
    let g = create_titled(&rt, cwd, RuntimeProvider::Muse).await;
    rt.prompt(&g.id, "usage").await.unwrap();
    host.wait(is_terminal).await;
    assert_eq!(commands(&host), ["compact", "review"]);
    let turn = host
        .all()
        .into_iter()
        .rev()
        .find_map(|e| match e.body {
            RuntimeEventBody::ProviderTurnUpdated { provider_turn } => Some(provider_turn),
            _ => None,
        })
        .unwrap();
    assert_eq!(turn.turn_token_usage.and_then(|u| u.cost_usd), Some(0.25));
    let ctx = host
        .all()
        .into_iter()
        .rev()
        .find_map(|e| match e.body {
            RuntimeEventBody::ProviderThreadUpdated { provider_thread } => {
                provider_thread.context_usage
            }
            _ => None,
        })
        .unwrap();
    assert_eq!((ctx.used_tokens, ctx.max_tokens), (1200, Some(1048576)));
    assert_eq!(rt.get(&g.id).await.unwrap().title, "Named by the agent");
    // The snapshot (a reconnecting client) carries the commands too.
    match rt.replay(&g.id, 0).await.unwrap() {
        RuntimeReplay::Snapshot { snapshot, .. } => assert_eq!(snapshot.commands.len(), 2),
        RuntimeReplay::Events { events, .. } => assert!(events
            .iter()
            .any(|e| matches!(&e.body, RuntimeEventBody::CommandsUpdated { commands } if commands.len() == 2))),
    }
    // A person's rename is never replaced.
    rt.rename(&g.id, "Mine").await.unwrap();
    rt.prompt(&g.id, "usage").await.unwrap();
    host.wait_n(is_terminal, 2).await;
    assert_eq!(rt.get(&g.id).await.unwrap().title, "Mine");
    rt.close(&g.id).await.unwrap();

    // Codex: its skills are its commands; `thread/name/updated` names it.
    let c = create_titled(&rt, cwd, RuntimeProvider::Codex).await;
    rt.prompt(&c.id, "name me").await.unwrap();
    host.wait_n(is_terminal, 3).await;
    assert_eq!(commands(&host), ["review"]);
    assert_eq!(rt.get(&c.id).await.unwrap().title, "Named by Codex");
    rt.prompt(&c.id, "/review the diff").await.unwrap();
    host.wait_n(is_terminal, 4).await;
    assert!(assistant_texts(&host)
        .iter()
        .any(|t| t.contains("echo: the diff (skill review)")));
    rt.close(&c.id).await.unwrap();

    // Claude: `initialize` lists its commands; each result's running
    // `total_cost_usd` gives the turn's own cost.
    let k = create_as(&rt, cwd, RuntimeProvider::Claude).await;
    rt.prompt(&k.id, "one").await.unwrap();
    host.wait_n(is_terminal, 5).await;
    rt.prompt(&k.id, "two").await.unwrap();
    host.wait_n(is_terminal, 6).await;
    assert_eq!(commands(&host), ["review", "compact"]);
    let costs: Vec<f64> = rt
        .replay(&k.id, 0)
        .await
        .map(|r| match r {
            RuntimeReplay::Snapshot { snapshot, .. } => snapshot
                .turns
                .into_iter()
                .filter_map(|t| t.turn_token_usage.and_then(|u| u.cost_usd))
                .collect(),
            RuntimeReplay::Events { events, .. } => {
                let mut by = std::collections::BTreeMap::new();
                for e in events {
                    if let RuntimeEventBody::ProviderTurnUpdated { provider_turn } = e.body {
                        by.insert(provider_turn.ordinal, provider_turn);
                    }
                }
                by.into_values()
                    .filter_map(|t| t.turn_token_usage.and_then(|u| u.cost_usd))
                    .collect()
            }
        })
        .unwrap();
    assert_eq!(costs.len(), 2);
    assert!(costs.iter().all(|c| (c - 0.0125).abs() < 1e-9), "{costs:?}");
    rt.close(&k.id).await.unwrap();
}

/// A resumed Claude goes on from the session's running total: the turn after
/// an app restart costs its own share, not everything so far.
#[tokio::test]
async fn a_turn_after_a_restart_does_not_cost_the_whole_session_again() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create_as(&rt, cwd, RuntimeProvider::Claude).await;
    rt.prompt(&s.id, "cost 0.5").await.unwrap();
    host.wait(is_terminal).await;
    rt.flush(&s.id).await;
    rt.shutdown().await;

    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    rt.recover().await.unwrap();
    rt.prompt(&s.id, "cost 0.75").await.unwrap();
    host.wait(is_terminal).await;
    let mut turns = host.all().into_iter().filter_map(|e| match e.body {
        RuntimeEventBody::ProviderTurnUpdated { provider_turn } => provider_turn.turn_token_usage,
        _ => None,
    });
    let last = turns.next_back().expect("the turn's usage");
    assert_eq!(
        (last.cost_usd, last.session_cost_usd),
        (Some(0.25), Some(0.75))
    );
    rt.close(&s.id).await.unwrap();
}

#[tokio::test]
async fn plan_mode_rides_each_provider_and_leaving_it_restores_the_access_mode() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let plan = |t: &str| RuntimePromptReq {
        plan: true,
        ..RuntimePromptReq::of(t)
    };

    // Claude: permission mode `plan`, then back to the access mode's own.
    let k = create_as(&rt, cwd, RuntimeProvider::Claude).await;
    assert!(k.capabilities.plan);
    rt.prompt_with(&k.id, &plan("mode")).await.unwrap();
    host.wait_n(is_terminal, 1).await;
    rt.prompt(&k.id, "mode").await.unwrap();
    host.wait_n(is_terminal, 2).await;
    let texts = assistant_texts(&host);
    assert!(texts.contains(&"mode: plan".to_string()), "{texts:?}");
    assert!(
        texts
            .iter()
            .any(|t| t.starts_with("mode: ") && t != "mode: plan"),
        "{texts:?}"
    );
    rt.close(&k.id).await.unwrap();

    // ACP (the fake advertises a `plan` mode): `session/set_mode plan`.
    let g = create(&rt, cwd).await;
    rt.prompt_with(&g.id, &plan("mode")).await.unwrap();
    host.wait_n(is_terminal, 3).await;
    rt.prompt(&g.id, "mode").await.unwrap();
    host.wait_n(is_terminal, 4).await;
    assert!(rt.get(&g.id).await.unwrap().capabilities.plan);
    let texts = assistant_texts(&host);
    assert!(texts.contains(&"mode: plan".to_string()), "{texts:?}");
    assert!(texts.contains(&"mode: default".to_string()), "{texts:?}");
    rt.close(&g.id).await.unwrap();

    // Codex: the turn's collaboration mode.
    let c = create_as(&rt, cwd, RuntimeProvider::Codex).await;
    rt.prompt_with(&c.id, &plan("think")).await.unwrap();
    host.wait_n(is_terminal, 5).await;
    assert!(assistant_texts(&host)
        .iter()
        .any(|t| t.contains("echo: think (mode plan)")));
    rt.close(&c.id).await.unwrap();
}

#[tokio::test]
async fn a_codex_generated_image_is_served_from_disk_and_nothing_else_is() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let c = create_as(&rt, cwd, RuntimeProvider::Codex).await;
    rt.prompt(&c.id, "make image").await.unwrap();
    host.wait(is_terminal).await;
    let item = host
        .items()
        .into_iter()
        .find(|i| matches!(&i.kind, TurnItemKind::DynamicTool { image_files, .. } if !image_files.is_empty()))
        .expect("an image item");
    let (mime, bytes) = rt.tool_image(&c.id, &item.id, 0).await.unwrap();
    assert_eq!((mime.as_str(), &bytes[..4]), ("image/png", &b"\x89PNG"[..]));
    assert!(matches!(
        rt.tool_image(&c.id, &item.id, 1).await,
        Err(Error::NotFound(_))
    ));
    assert!(matches!(
        rt.tool_image(&c.id, "nope", 0).await,
        Err(Error::NotFound(_))
    ));
    rt.close(&c.id).await.unwrap();
}

/// T3 Code #32325 / #34934: an idle thread's agent process is released
/// (the thread stays open, dormant) and its next message resumes it; a
/// finished child thread is released sooner.
#[tokio::test]
async fn idle_agent_processes_are_released_and_the_next_prompt_resumes() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create(&rt, cwd).await;
    let child = rt
        .create(
            &"u1".into(),
            &"w1".into(),
            CreateRuntimeSessionReq {
                title_auto: false,
                provider: Some(RuntimeProvider::Muse),
                cwd: Some(cwd.into()),
                title: None,
                model: None,
                access_mode: None,
                meta: Some(serde_json::json!({"child_of": {"id": s.id, "by": "agent"}})),
            },
        )
        .await
        .unwrap();
    host.wait_n(is_ready, 2).await;
    rt.prompt(&s.id, "hello").await.unwrap();
    host.wait(is_terminal).await;

    let now = Utc::now();
    assert!(
        rt.release_idle_processes(30, now).await.is_empty(),
        "nothing is idle yet"
    );
    assert!(
        rt.release_idle_processes(0, now + chrono::TimeDelta::days(9))
            .await
            .is_empty(),
        "0 = never"
    );
    let soon = now + chrono::TimeDelta::minutes(6);
    assert_eq!(
        rt.release_idle_processes(30, soon).await,
        vec![child.id.clone()],
        "a finished child goes after 5 minutes"
    );
    let later = now + chrono::TimeDelta::minutes(31);
    assert_eq!(
        rt.release_idle_processes(30, later).await,
        vec![s.id.clone()]
    );
    let got = rt.get(&s.id).await.unwrap();
    assert_eq!(
        got.status,
        RuntimeSessionStatus::Dormant,
        "open, not closed"
    );

    rt.prompt(&s.id, "after release").await.unwrap();
    let fin = host.wait_n(is_terminal, 2).await;
    assert_eq!(terminal(&fin), Some(TurnTerminalStatus::Completed));
    assert!(last_assistant_text(&host).contains("after release"));
    assert_eq!(
        host.prepared.lock().unwrap().len(),
        3,
        "the message respawned it"
    );
    let resumed = rt.get(&s.id).await.unwrap();
    assert_eq!(
        resumed.native_thread_id, got.native_thread_id,
        "same conversation"
    );
    rt.close(&s.id).await.unwrap();
    rt.close(&child.id).await.unwrap();
}

/// Review R1-040: a thread closed again while reopen_fast's background
/// watch waits for the agent stays closed; it is not turned into an error.
#[tokio::test]
async fn closing_right_after_reopen_fast_leaves_no_error() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create(&rt, cwd).await;
    host.wait(is_ready).await;
    rt.prompt(&s.id, "hello").await.unwrap();
    host.wait(is_terminal).await;
    assert!(rt.get(&s.id).await.unwrap().native_thread_id.is_some());
    rt.close(&s.id).await.unwrap();
    let seen = host.all().len();
    rt.reopen_fast(&s.id).await.unwrap();
    rt.close(&s.id).await.unwrap();
    tokio::time::sleep(Duration::from_millis(600)).await;
    let errors = host.all()[seen..]
        .iter()
        .filter(|e| {
            matches!(&e.body, RuntimeEventBody::ProviderSessionUpdated { provider_session }
            if provider_session.status == ProviderSessionStatus::Error)
        })
        .count();
    assert_eq!(errors, 0, "{:#?}", &host.all()[seen..]);
    assert_eq!(
        rt.get(&s.id).await.unwrap().status,
        RuntimeSessionStatus::Closed
    );
}

/// A revive is activity: the idle release (every 60 s) must not stop a
/// thread just reopened because its last message is old.
#[tokio::test]
async fn reopen_counts_as_activity_for_the_idle_release() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create(&rt, cwd).await;
    host.wait(is_ready).await;
    rt.prompt(&s.id, "hello").await.unwrap();
    host.wait(is_terminal).await;
    for fast in [false, true] {
        let t0 = rt.get(&s.id).await.unwrap().last_active_at;
        let past_idle = |by_ms: i64| {
            t0 + chrono::TimeDelta::minutes(30) + chrono::TimeDelta::milliseconds(by_ms)
        };
        assert_eq!(
            rt.release_idle_processes(30, past_idle(60_000)).await,
            vec![s.id.clone()]
        );
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        if fast {
            rt.reopen_fast(&s.id).await.unwrap();
        } else {
            rt.reopen(&s.id).await.unwrap();
        }
        assert!(
            rt.release_idle_processes(30, past_idle(50))
                .await
                .is_empty(),
            "reopen_fast={fast}: the revive is not released as idle"
        );
    }
    rt.close(&s.id).await.unwrap();
}

/// T3 Code #29208: provider retries show as one row but are not progress,
/// so a turn stuck retrying is still stopped as stalled.
#[tokio::test]
async fn provider_retries_do_not_reset_the_stall_watchdog() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(
        &pool,
        &host,
        RuntimeConfig {
            stall_after: Duration::from_millis(1200),
            stall_tool_after: Duration::from_millis(1200),
            ..RuntimeConfig::default()
        },
    );
    let s = create_as(&rt, cwd, RuntimeProvider::Claude).await;
    host.wait(is_ready).await;
    let started = std::time::Instant::now();
    rt.prompt(&s.id, "retrying 6").await.unwrap();
    let t = host.wait(is_terminal).await;
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "stopped while the retries still came ({:?})",
        started.elapsed()
    );
    assert!(
        matches!(&t.body, RuntimeEventBody::TurnTerminal { reason: Some(r), .. } if r == "stalled")
    );
    let retry_rows: Vec<TurnItem> = host
        .items()
        .into_iter()
        .filter(|i| i.id.ends_with(":provider-retry"))
        .collect();
    assert!(!retry_rows.is_empty(), "the retries were shown");
    assert!(
        retry_rows.iter().all(|i| i.id == retry_rows[0].id),
        "as one row"
    );
    rt.close(&s.id).await.unwrap();
}

/// T3 Code #15907: a secret the person gave privately never reaches the
/// timeline, the event stream or the persisted projection.
#[tokio::test]
async fn a_privately_given_secret_is_masked_everywhere() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create(&rt, cwd).await;
    host.wait(is_ready).await;
    rt.redact_value(&s.id, "hunter2-token").await.unwrap();
    rt.redact_value(&s.id, "abc").await.unwrap(); // too short to mask
    rt.prompt(&s.id, "use hunter2-token abc").await.unwrap();
    host.wait(is_terminal).await;
    rt.flush(&s.id).await;
    let published =
        serde_json::to_string(&host.all().iter().map(|e| &e.body).collect::<Vec<_>>()).unwrap();
    assert!(!published.contains("hunter2-token"), "published events");
    assert!(published.contains("use •••••• abc"));
    let replay = serde_json::to_string(&rt.replay(&s.id, 0).await.unwrap()).unwrap();
    assert!(!replay.contains("hunter2-token"), "replay / snapshot");
    let rows: Vec<String> = sqlx::query_scalar("SELECT payload_json FROM agent_runtime_entities")
        .fetch_all(pool.writer())
        .await
        .unwrap();
    assert!(
        rows.iter().all(|r| !r.contains("hunter2-token")),
        "persisted rows"
    );
    assert!(rows.iter().any(|r| r.contains("••••••")));
    rt.close(&s.id).await.unwrap();
}

// ---- usage: settled turns reach the Usage store (review I-03) -------------

/// The usage journal's undelivered rows: `(event_id, event)`. ClickHouse is
/// missing in tests, so every recorded row stays here.
async fn usage_outbox(data_dir: &std::path::Path) -> Vec<(String, otto_usage::UsageEvent)> {
    let path = data_dir.join("usage-ingestion.sqlite3");
    if !path.exists() {
        return Vec::new();
    }
    let journal = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(
            sqlx::sqlite::SqliteConnectOptions::new()
                .filename(&path)
                .read_only(true),
        )
        .await
        .unwrap();
    let rows: Vec<String> = sqlx::query_scalar("SELECT payload FROM outbox ORDER BY sequence")
        .fetch_all(&journal)
        .await
        .unwrap_or_default();
    journal.close().await;
    rows.iter()
        .map(|r| {
            let v: serde_json::Value = serde_json::from_str(r).unwrap();
            let id = v["event_id"].as_str().unwrap().to_string();
            (id, serde_json::from_value(v).unwrap())
        })
        .collect()
}

async fn wait_usage_rows(
    data_dir: &std::path::Path,
    n: usize,
) -> Vec<(String, otto_usage::UsageEvent)> {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let rows = usage_outbox(data_dir).await;
        if rows.len() >= n || tokio::time::Instant::now() > deadline {
            return rows;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn usage_of_a_settled_acp_turn_is_recorded_once_and_claude_turns_are_left_to_the_tailer() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let usage_dir = dir.path().join("usage");
    let usage = otto_usage::UsageEngine::start(
        otto_usage::UsageConfig {
            enabled: true,
            clickhouse_path: Some(
                dir.path()
                    .join("missing-clickhouse")
                    .to_string_lossy()
                    .into_owned(),
            ),
            ..Default::default()
        },
        usage_dir.clone(),
    )
    .await;
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    rt.set_usage_engine(usage.clone());

    // An ACP (opencode) turn whose prompt response carries a draft `usage`:
    // 5 fresh + 2 cached in, 3 out + 1 thinking.
    let g = create_as(&rt, cwd, RuntimeProvider::Opencode).await;
    rt.prompt(&g.id, "model").await.unwrap();
    host.wait(is_terminal).await;
    let turn = host
        .all()
        .into_iter()
        .rev()
        .find_map(|e| match e.body {
            RuntimeEventBody::ProviderTurnUpdated { provider_turn } => Some(provider_turn),
            _ => None,
        })
        .unwrap();
    let rows = wait_usage_rows(&usage_dir, 1).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    let (id, ev) = &rows[0];
    assert_eq!(id, &format!("runtime-turn:{}:{}", g.id, turn.id));
    assert_eq!(
        (
            ev.session_id.as_str(),
            ev.workspace_id.as_str(),
            ev.provider.as_str(),
            ev.origin.as_str()
        ),
        (
            g.id.as_str(),
            "w1",
            "opencode",
            otto_usage::RUNTIME_TURN_ORIGIN
        )
    );
    let session = rt.get(&g.id).await.unwrap();
    assert_eq!(
        ev.model,
        turn.model.clone().or(session.model).unwrap_or_default()
    );
    assert_eq!(
        (ev.input_tokens, ev.cache_read_tokens, ev.output_tokens),
        (5, 2, 4)
    );
    assert!(ev.ts.is_some());

    // A Claude turn reports usage too, but its transcript is the tailer's:
    // the runtime records nothing for it.
    let c = create_as(&rt, cwd, RuntimeProvider::Claude).await;
    rt.prompt(&c.id, "hello").await.unwrap();
    host.wait_n(is_terminal, 2).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(usage_outbox(&usage_dir).await.len(), 1);

    // A replay of the same turn (a repeated hand-over) adds nothing…
    assert!(!usage
        .enqueue_runtime_turn(id.clone(), ev.clone())
        .await
        .unwrap());
    // …and neither does a restart: recovery never re-settles a finished turn.
    rt.flush(&g.id).await;
    rt.shutdown().await;
    let host2 = TestHost::new(cwd, false);
    let rt2 = runtime(&pool, &host2, RuntimeConfig::default());
    rt2.set_usage_engine(usage.clone());
    rt2.recover().await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(usage_outbox(&usage_dir).await.len(), 1);
    usage.shutdown().await;
}

/// otto-fake-agent's `tool` and `edit <path>` (for UI e2e on ACP threads):
/// a tool that completes with no request, and a file change with its diff.
#[tokio::test]
async fn fake_acp_tool_without_a_request_and_a_file_edit() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(root, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create(&rt, root).await;
    rt.prompt(&s.id, "tool").await.unwrap();
    host.wait(is_terminal).await;
    assert!(!host
        .all()
        .iter()
        .any(|e| e.body.type_name() == "runtime_request.updated"));
    assert!(host
        .items()
        .iter()
        .any(|i| i.status == TurnItemStatus::Completed
            && i.title.as_deref() == Some("Read README.md")));
    rt.prompt(&s.id, "edit src/a.rs").await.unwrap();
    host.wait_n(is_terminal, 2).await;
    let edit = host
        .items()
        .into_iter()
        .find_map(|i| match i.kind {
            TurnItemKind::FileChange {
                file_name,
                old_str,
                new_str,
                diff_str,
            } => Some((file_name, old_str, new_str, diff_str)),
            _ => None,
        })
        .expect("a file change");
    assert!(edit.0.ends_with("src/a.rs"), "{edit:?}");
    assert!(
        edit.3.as_deref().is_some_and(|d| d.contains("+new line"))
            || edit.2.as_deref() == Some("new line\n"),
        "{edit:?}"
    );
    assert_eq!(last_assistant_text(&host), "edited");
    rt.close(&s.id).await.unwrap();
}

/// Gap 5: the agent moves to another access mode itself
/// (`current_mode_update`); the thread's access follows, noted once.
#[tokio::test]
async fn an_agent_initiated_mode_change_moves_the_threads_access() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(root, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create_as(&rt, root, RuntimeProvider::Agy).await;
    // Wider than the thread's access: Otto keeps it, sets the agent back
    // and says so.
    rt.prompt(&s.id, "agent-mode accept-edits").await.unwrap();
    host.wait(is_terminal).await;
    assert_eq!(
        rt.get(&s.id).await.unwrap().access_mode,
        RuntimeAccessMode::ApprovalRequired
    );
    assert!(host.items().iter().any(|i| matches!(&i.kind,
        TurnItemKind::SystemNotice { message, .. } if message.contains("switched itself to accept-edits"))));
    rt.prompt(&s.id, "mode").await.unwrap();
    host.wait_n(is_terminal, 2).await;
    assert_eq!(
        last_assistant_text(&host),
        "mode: default",
        "the agent was set back"
    );
    rt.close(&s.id).await.unwrap();
}

/// Slice 4: `fs/*` and `terminal/*` served by Otto for a flavour that
/// asks for them (grok's flags) — confined to the session folder, a write is
/// a file-change row, a terminal streams into its tool row, and under
/// approval-required each write / command waits for the person.
#[tokio::test]
async fn acp_client_fs_and_terminal_are_served_confined_and_asked_for() {
    use otto_agent_protocol::acp::AcpFlavor;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap().display().to_string();
    std::fs::write(dir.path().join("README.md"), "hello\n").unwrap();
    let host = TestHost::new(&root, false);
    let host2 = TestHost::new(&root, false);
    let drivers: Arc<dyn DriverFactory> =
        Arc::new(|p: RuntimeProvider| -> Option<Box<dyn StructuredDriver>> {
            Some(Box::new(AcpDriver::with_flavor(
                p,
                AcpFlavor {
                    program: fake_bin!("otto-fake-agent"),
                    client_fs: true,
                    client_terminal: true,
                    ..AcpFlavor::default()
                },
            )))
        });
    let build = |host: &Arc<TestHost>, pool: DbPool| {
        AgentRuntime::new(
            AgentRuntimeRepo::new(pool),
            Arc::clone(host) as Arc<dyn RuntimeHost>,
            Arc::clone(&drivers),
            RuntimeConfig {
                attachments_dir: dir.path().join("a"),
                ..RuntimeConfig::default()
            },
        )
    };
    let rt = build(&host, pool().await);
    let rt2 = build(&host2, pool().await);
    let make = |access| CreateRuntimeSessionReq {
        provider: Some(RuntimeProvider::Grok),
        cwd: Some(root.clone()),
        access_mode: Some(access),
        ..CreateRuntimeSessionReq::default()
    };
    let s = rt
        .create(
            &"u1".into(),
            &"w1".into(),
            make(RuntimeAccessMode::FullAccess),
        )
        .await
        .unwrap();
    let mut n = 0;
    let mut say = |text: &'static str| {
        n += 1;
        let (rt, host, id, n) = (&rt, &host, s.id.clone(), n);
        async move {
            rt.prompt(&id, text).await.unwrap();
            host.wait_n(is_terminal, n).await;
            last_assistant_text(host)
        }
    };
    assert_eq!(say("fs-read README.md").await, "read: hello\n");
    assert_eq!(say("fs-write out.txt").await, "wrote");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("out.txt")).unwrap(),
        "written\n"
    );
    assert!(host.items().iter().any(|i| matches!(&i.kind,
        TurnItemKind::FileChange { file_name, .. } if file_name.ends_with("out.txt"))));
    assert_eq!(
        say("fs-read ../../../../../../etc/hosts").await,
        "refused -32000"
    );
    assert_eq!(say("term echo otto-term").await, "term: otto-term");
    let streamed: String = host
        .all()
        .iter()
        .filter_map(|e| match &e.body {
            RuntimeEventBody::CommandOutputDelta { chunk, .. } => Some(chunk.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        streamed, "otto-term\n",
        "the output streamed into the tool row"
    );
    let row = host.items().into_iter().find_map(|i| match i.kind {
        TurnItemKind::CommandExecution { output, .. } => output,
        _ => None,
    });
    assert_eq!(row.as_deref(), Some("otto-term\n"));
    rt.close(&s.id).await.unwrap();

    // Supervised: the person decides each write and command.
    let (rt, host) = (rt2, host2);
    let s2 = rt
        .create(
            &"u1".into(),
            &"w1".into(),
            make(RuntimeAccessMode::ApprovalRequired),
        )
        .await
        .unwrap();
    let ask = |text: &'static str, decision| {
        let (rt, host, id) = (&rt, &host, s2.id.clone());
        async move {
            let before = host
                .all()
                .iter()
                .filter(|e| e.body.type_name() == "runtime_request.updated")
                .count();
            rt.prompt(&id, text).await.unwrap();
            let req = host
                .wait_n(is_type("runtime_request.updated"), before + 1)
                .await;
            let RuntimeEventBody::RuntimeRequestUpdated { runtime_request } = req.body else {
                unreachable!()
            };
            rt.respond(&id, &runtime_request.id, decision)
                .await
                .unwrap();
        }
    };
    let ends = |n| host.wait_n(is_terminal, n);
    ask("fs-write denied.txt", ApprovalDecision::Decline).await;
    ends(1).await;
    assert_eq!(last_assistant_text(&host), "refused -32000");
    assert!(!dir.path().join("denied.txt").exists());
    ask("term echo approved", ApprovalDecision::Accept).await;
    ends(2).await;
    assert_eq!(last_assistant_text(&host), "term: approved");
    rt.close(&s2.id).await.unwrap();
}

// ---- provider switch (continue the thread on another provider) -------------

fn switch_to(text: &str, provider: &str) -> RuntimePromptReq {
    RuntimePromptReq {
        text: text.into(),
        provider: Some(provider.into()),
        ..Default::default()
    }
}

/// The agent's answer in `turn` (the fakes echo the prompt they read).
fn answer_of(host: &TestHost, turn: &Id) -> String {
    host.items()
        .into_iter()
        .filter(|i| i.turn_id.as_ref() == Some(turn))
        .filter_map(|i| match i.kind {
            TurnItemKind::AssistantMessage { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

fn handoffs(host: &TestHost) -> Vec<otto_core::agent_runtime::ContextHandoff> {
    host.items()
        .into_iter()
        .filter_map(|i| match i.kind {
            TurnItemKind::SessionBoundary { handoff } => handoff,
            _ => None,
        })
        .collect()
}

/// A provider switch keeps the thread's subagents linked, and the new
/// provider's first turn carries the delegation rules again.
#[tokio::test]
async fn after_a_provider_switch_subagents_stay_linked_and_the_rules_are_sent_again() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    host.teaches
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create_as(&rt, cwd, RuntimeProvider::Muse).await;
    let kid = rt
        .open_peer(&s.id, worker_req("worker", Some("look")))
        .await
        .unwrap();
    rt.latest_reply(&kid.id, WAIT).await.unwrap();
    // The subagent's reply wakes this thread: let that turn end.
    tokio::time::sleep(Duration::from_millis(500)).await;
    rt.latest_reply(&s.id, WAIT).await.unwrap();
    // Muse → Codex: the first Codex turn carries the rules…
    let t = rt
        .prompt_with(&s.id, &switch_to("rules?", "codex"))
        .await
        .unwrap();
    host.wait(|e| e.session_id == s.id && terminal(e).is_some() && matches!(&e.body, RuntimeEventBody::TurnTerminal { turn_id, .. } if turn_id == &t.turn_id)).await;
    assert!(
        answer_of(&host, &t.turn_id).contains("rules: yes"),
        "{}",
        answer_of(&host, &t.turn_id)
    );
    // …a later one does not.
    let t2 = rt.prompt(&s.id, "rules?").await.unwrap();
    host.wait(|e| matches!(&e.body, RuntimeEventBody::TurnTerminal { turn_id, .. } if turn_id == &t2.turn_id)).await;
    assert!(answer_of(&host, &t2.turn_id).contains("rules: no"));
    // The subagent is still this thread's.
    let after = rt.get(&kid.id).await.unwrap();
    assert_eq!(after.child_of().map(|o| o.id), Some(s.id.clone()));
    assert!(rt
        .peers(&s.id)
        .await
        .unwrap()
        .iter()
        .any(|p| p.id == kid.id));
}

#[tokio::test]
async fn an_account_switch_hands_the_history_over_same_and_cross_provider() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create_as(&rt, cwd, RuntimeProvider::Codex).await;
    rt.prompt(&s.id, "first").await.unwrap();
    host.wait_n(is_terminal, 1).await;

    // Same-provider account switch: Codex Default login → Codex named account.
    let mut req = RuntimePromptReq {
        text: "second".into(),
        account_id: Some("acct-work".into()),
        ..Default::default()
    };
    let t2 = rt.prompt_with(&s.id, &req).await.unwrap();
    host.wait_n(is_terminal, 2).await;
    let after = rt.get(&s.id).await.unwrap();
    assert_eq!(after.provider, RuntimeProvider::Codex);
    assert_eq!(after.account_id(), Some("acct-work"));
    let a2 = answer_of(&host, &t2.turn_id);
    assert!(a2.contains("[Context handoff from Codex]"), "{a2}");
    assert!(a2.contains("Person: first"), "{a2}");

    // Same-provider account switch back to Default login ("").
    req = RuntimePromptReq {
        text: "third".into(),
        account_id: Some(String::new()),
        ..Default::default()
    };
    rt.prompt_with(&s.id, &req).await.unwrap();
    host.wait_n(is_terminal, 3).await;
    let back = rt.get(&s.id).await.unwrap();
    assert_eq!(back.provider, RuntimeProvider::Codex);
    assert_eq!(back.account_id(), None);

    // Cross-provider switch directly into a named Claude account.
    req = RuntimePromptReq {
        text: "fourth".into(),
        provider: Some("claude".into()),
        account_id: Some("claude-work-id".into()),
        ..Default::default()
    };
    rt.prompt_with(&s.id, &req).await.unwrap();
    host.wait_n(is_terminal, 4).await;
    let moved = rt.get(&s.id).await.unwrap();
    assert_eq!(moved.provider, RuntimeProvider::Claude);
    assert_eq!(moved.account_id(), Some("claude-work-id"));

    // Unsupported provider rejects a non-empty account_id.
    let bad = RuntimePromptReq {
        text: "nope".into(),
        provider: Some("muse".into()),
        account_id: Some("acct-x".into()),
        ..Default::default()
    };
    assert!(rt.prompt_with(&s.id, &bad).await.is_err());

    let h = handoffs(&host);
    assert_eq!(h.len(), 3);
    assert_eq!(h[0].from_account_id, None);
    assert_eq!(h[0].to_account_id.as_deref(), Some("acct-work"));
    assert_eq!(h[1].from_account_id.as_deref(), Some("acct-work"));
    assert_eq!(h[1].to_account_id, None);
    assert_eq!(h[2].from_provider, "codex");
    assert_eq!(h[2].to_provider, "claude");
    assert_eq!(h[2].to_account_id.as_deref(), Some("claude-work-id"));
}

#[tokio::test]
async fn a_provider_switch_hands_the_history_over_in_both_directions() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create_as(&rt, cwd, RuntimeProvider::Claude).await;
    rt.prompt(&s.id, "first").await.unwrap();
    host.wait_n(is_terminal, 1).await;
    let claude_native = rt.get(&s.id).await.unwrap().native_thread_id;
    // A pin set from another device survives the switch's meta write.
    let pin = serde_json::json!({"thread_pinned": true});
    rt.update_thread_meta(&s.id, pin.as_object().unwrap().clone())
        .await
        .unwrap();

    // Claude → Codex: same thread, the answer shows Codex read the handoff.
    let t2 = rt
        .prompt_with(&s.id, &switch_to("second", "codex"))
        .await
        .unwrap();
    host.wait_n(is_terminal, 2).await;
    let now = rt.get(&s.id).await.unwrap();
    assert_eq!(
        (now.id.clone(), now.provider),
        (s.id.clone(), RuntimeProvider::Codex)
    );
    assert_eq!(now.cwd, s.cwd);
    let a2 = answer_of(&host, &t2.turn_id);
    assert!(a2.contains("[Context handoff from Claude Code]"), "{a2}");
    assert!(
        a2.contains("Person: first") && a2.contains("Agent: echo: first"),
        "{a2}"
    );
    assert!(
        a2.ends_with("second"),
        "the message follows the block whole: {a2}"
    );
    // The timeline keeps the person's own words.
    assert!(host
        .items()
        .iter()
        .any(|i| i.turn_id.as_ref() == Some(&t2.turn_id)
            && matches!(&i.kind, TurnItemKind::UserMessage { text, .. } if text == "second")));

    // Codex → Muse (ACP), then back to Claude: each a fresh conversation.
    let t3 = rt
        .prompt_with(&s.id, &switch_to("third", "muse"))
        .await
        .unwrap();
    host.wait_n(is_terminal, 3).await;
    let a3 = answer_of(&host, &t3.turn_id);
    assert!(
        a3.contains("[Context handoff from Codex]") && a3.contains("Person: second"),
        "{a3}"
    );
    assert_eq!(rt.get(&s.id).await.unwrap().provider, RuntimeProvider::Muse);
    let t4 = rt
        .prompt_with(&s.id, &switch_to("fourth", "claude"))
        .await
        .unwrap();
    host.wait_n(is_terminal, 4).await;
    let a4 = answer_of(&host, &t4.turn_id);
    assert!(
        a4.contains("[Context handoff from Muse]") && a4.contains("Person: first"),
        "{a4}"
    );
    let back = rt.get(&s.id).await.unwrap();
    assert_eq!(back.provider, RuntimeProvider::Claude);
    assert_ne!(
        back.native_thread_id, claude_native,
        "switching back starts fresh"
    );
    let spawns = host.prepared.lock().unwrap().clone();
    assert_eq!(spawns.len(), 4);
    assert!(!spawns[3].args.iter().any(|a| a == "--resume"));

    let h = handoffs(&host);
    let pairs: Vec<_> = h
        .iter()
        .map(|h| (h.from_provider.as_str(), h.to_provider.as_str(), h.turns))
        .collect();
    assert_eq!(
        pairs,
        [
            ("claude", "codex", 1),
            ("codex", "muse", 2),
            ("muse", "claude", 3)
        ]
    );
    // Persisted: a restart runs the thread on the provider it switched to.
    rt.flush(&s.id).await;
    let stored = AgentRuntimeRepo::new(pool.clone())
        .get(&s.id)
        .await
        .unwrap();
    assert_eq!(stored.session.provider, RuntimeProvider::Claude);
    assert_eq!(stored.session.native_thread_id, back.native_thread_id);
    assert_eq!(
        stored
            .session
            .meta
            .as_ref()
            .and_then(|m| m.get("thread_pinned")),
        Some(&serde_json::json!(true))
    );
    rt.close(&s.id).await.unwrap();
}

#[tokio::test]
async fn a_switch_that_cannot_start_stays_on_the_provider_it_ran() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create_as(&rt, cwd, RuntimeProvider::Codex).await;
    rt.prompt(&s.id, "first").await.unwrap();
    host.wait_n(is_terminal, 1).await;
    let before = rt.get(&s.id).await.unwrap();

    // Grok's fake is signed out (its handshake fails): the refusal says why.
    match rt.prompt_with(&s.id, &switch_to("hi", "grok")).await {
        Err(Error::Invalid(m)) => {
            assert!(m.starts_with("the fresh agent could not start: "), "{m}")
        }
        other => panic!("{other:?}"),
    }
    // Claude's spawn is refused by the safety pipeline.
    *host.refuse_provider.lock().unwrap() = Some(RuntimeProvider::Claude);
    assert!(rt
        .prompt_with(&s.id, &switch_to("hi", "claude"))
        .await
        .is_err());
    // An unknown provider is refused before anything stops.
    assert!(matches!(
        rt.prompt_with(&s.id, &switch_to("hi", "nope")).await,
        Err(Error::Invalid(_))
    ));
    let after = rt.get(&s.id).await.unwrap();
    assert_eq!(after.provider, RuntimeProvider::Codex);
    assert_eq!(after.native_thread_id, before.native_thread_id);
    assert!(handoffs(&host).is_empty());
    assert!(!host
        .items()
        .iter()
        .any(|i| matches!(i.kind, TurnItemKind::SessionBoundary { .. })));
    rt.flush(&s.id).await;
    let stored = AgentRuntimeRepo::new(pool.clone())
        .get(&s.id)
        .await
        .unwrap();
    assert_eq!(stored.session.provider, RuntimeProvider::Codex);
    // The next plain message resumes the Codex conversation.
    *host.refuse_provider.lock().unwrap() = None;
    rt.prompt(&s.id, "again").await.unwrap();
    host.wait_n(is_terminal, 2).await;
    assert_eq!(
        rt.get(&s.id).await.unwrap().native_thread_id,
        before.native_thread_id
    );
    rt.close(&s.id).await.unwrap();
}

#[tokio::test]
async fn a_switch_waits_for_pending_work_and_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create(&rt, cwd).await;
    rt.prompt(&s.id, "ask").await.unwrap();
    host.wait(is_pending_request).await;
    match rt.prompt_with(&s.id, &switch_to("hi", "codex")).await {
        Err(Error::Conflict(m)) => assert!(m.contains("switching provider"), "{m}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(rt.get(&s.id).await.unwrap().provider, RuntimeProvider::Muse);
    rt.close(&s.id).await.unwrap();
}

#[tokio::test]
async fn every_structured_provider_takes_and_gives_a_handoff() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let s = create_as(&rt, cwd, RuntimeProvider::Claude).await;
    rt.prompt(&s.id, "start").await.unwrap();
    host.wait_n(is_terminal, 1).await;
    let mut prev = "Claude Code";
    let chain = [
        ("codex", "Codex"),
        ("agy", "Antigravity"),
        ("muse", "Muse"),
        ("opencode", "OpenCode"),
        ("claude", "Claude Code"),
    ];
    for (n, (slug, name)) in chain.into_iter().enumerate() {
        let req = RuntimePromptReq {
            model: Some(format!("m-{slug}")),
            ..switch_to(&format!("step {n}"), slug)
        };
        let t = rt.prompt_with(&s.id, &req).await.unwrap();
        host.wait_n(is_terminal, n + 2).await;
        let a = answer_of(&host, &t.turn_id);
        assert!(
            a.contains(&format!("[Context handoff from {prev}]")),
            "{slug}: {a}"
        );
        assert!(a.contains("Person: start"), "{slug}: {a}");
        let now = rt.get(&s.id).await.unwrap();
        assert_eq!(now.provider_slug(), slug);
        assert_eq!(now.model.as_deref(), Some(format!("m-{slug}").as_str()));
        // Every client hears the provider change on the session entity.
        let last = host
            .all()
            .into_iter()
            .rev()
            .find_map(|e| match e.body {
                RuntimeEventBody::ProviderSessionUpdated { provider_session } => {
                    Some(provider_session)
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(last.provider_slug.as_deref(), Some(slug));
        assert_eq!(last.provider, Some(now.provider));
        prev = name;
    }
    assert_eq!(handoffs(&host).len(), chain.len());
    rt.close(&s.id).await.unwrap();
}

/// Security 2 / review R3 + R4: a client terminal's commands die with the
/// thread (close) and with its agent process (exit), its whole process group
/// included; `wait_for_exit` answers when the shell exits even though a
/// background child still holds the pipes.
#[tokio::test]
async fn client_terminals_die_with_the_thread_and_wait_ignores_background_pipes() {
    use otto_agent_protocol::acp::AcpFlavor;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap().display().to_string();
    let host = TestHost::new(&root, false);
    let drivers: Arc<dyn DriverFactory> =
        Arc::new(|p: RuntimeProvider| -> Option<Box<dyn StructuredDriver>> {
            Some(Box::new(AcpDriver::with_flavor(
                p,
                AcpFlavor {
                    program: fake_bin!("otto-fake-agent"),
                    client_fs: true,
                    client_terminal: true,
                    ..AcpFlavor::default()
                },
            )))
        });
    let rt = AgentRuntime::new(
        AgentRuntimeRepo::new(pool().await),
        Arc::clone(&host) as Arc<dyn RuntimeHost>,
        drivers,
        RuntimeConfig {
            attachments_dir: dir.path().join("a"),
            ..RuntimeConfig::default()
        },
    );
    let create = || async {
        rt.create(
            &"u1".into(),
            &"w1".into(),
            CreateRuntimeSessionReq {
                provider: Some(RuntimeProvider::Grok),
                cwd: Some(root.clone()),
                access_mode: Some(RuntimeAccessMode::FullAccess),
                ..CreateRuntimeSessionReq::default()
            },
        )
        .await
        .unwrap()
    };
    // A ticker in a subshell (a grandchild of the terminal's shell).
    let ticker =
        |name: &str| format!("term-keep (while true; do echo x >> {name}; sleep 0.1; done) & wait");
    let alive = |name: &'static str| {
        let path = dir.path().join(name);
        async move {
            let a = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            tokio::time::sleep(Duration::from_millis(700)).await;
            let b = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            b > a
        }
    };
    let s = create().await;
    rt.prompt(&s.id, &ticker("close.txt")).await.unwrap();
    host.wait(is_terminal).await;
    assert!(alive("close.txt").await, "the command runs");
    // Review R2-015: another runtime's shutdown (a test beside this one)
    // leaves this runtime's terminals alone.
    let other = AgentRuntime::new(
        AgentRuntimeRepo::new(pool().await),
        Arc::clone(&host) as Arc<dyn RuntimeHost>,
        Arc::new(|_: RuntimeProvider| -> Option<Box<dyn StructuredDriver>> { None }),
        RuntimeConfig::default(),
    );
    other.shutdown().await;
    assert!(
        alive("close.txt").await,
        "another runtime's shutdown killed it"
    );
    rt.close(&s.id).await.unwrap();
    assert!(!alive("close.txt").await, "closing the thread killed it");

    let s2 = create().await;
    rt.prompt(&s2.id, &ticker("exit.txt")).await.unwrap();
    host.wait_n(is_terminal, 2).await;
    assert!(alive("exit.txt").await);
    rt.prompt(&s2.id, "crash").await.unwrap();
    host.wait_n(is_terminal, 3).await;
    assert!(!alive("exit.txt").await, "the agent's exit killed it");

    // `sleep 30 &`: the shell exits at once; the turn must not wait 30 s.
    let s3 = create().await;
    let t0 = std::time::Instant::now();
    rt.prompt(&s3.id, "term sleep 30 & echo bg-started")
        .await
        .unwrap();
    host.wait_n(is_terminal, 4).await;
    assert!(t0.elapsed() < Duration::from_secs(10), "{:?}", t0.elapsed());
    assert_eq!(last_assistant_text(&host), "term: bg-started");
    rt.close(&s3.id).await.unwrap();
}

/// Review R1-037: a terminal the person allowed is still starting when the
/// thread closes; the close must not leave its command running.
#[tokio::test]
async fn a_terminal_starting_while_the_thread_closes_is_killed() {
    use otto_agent_protocol::acp::AcpFlavor;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap().display().to_string();
    let host = TestHost::new(&root, false);
    let drivers: Arc<dyn DriverFactory> =
        Arc::new(|p: RuntimeProvider| -> Option<Box<dyn StructuredDriver>> {
            Some(Box::new(AcpDriver::with_flavor(
                p,
                AcpFlavor {
                    program: fake_bin!("otto-fake-agent"),
                    client_terminal: true,
                    ..AcpFlavor::default()
                },
            )))
        });
    let rt = AgentRuntime::new(
        AgentRuntimeRepo::new(pool().await),
        Arc::clone(&host) as Arc<dyn RuntimeHost>,
        drivers,
        RuntimeConfig {
            attachments_dir: dir.path().join("a"),
            ..RuntimeConfig::default()
        },
    );
    let s = rt
        .create(
            &"u1".into(),
            &"w1".into(),
            CreateRuntimeSessionReq {
                provider: Some(RuntimeProvider::Grok),
                cwd: Some(root.clone()),
                access_mode: Some(RuntimeAccessMode::ApprovalRequired),
                ..CreateRuntimeSessionReq::default()
            },
        )
        .await
        .unwrap();
    let tick = dir.path().join("tick.txt");
    rt.prompt(
        &s.id,
        &format!(
            "term-keep (while true; do echo x >> {}; sleep 0.1; done) & wait",
            tick.display()
        ),
    )
    .await
    .unwrap();
    let req = host
        .wait(|e| {
            matches!(&e.body, RuntimeEventBody::RuntimeRequestUpdated { runtime_request }
            if runtime_request.status == RuntimeRequestStatus::Pending)
        })
        .await;
    let RuntimeEventBody::RuntimeRequestUpdated { runtime_request } = req.body else {
        unreachable!()
    };
    rt.respond(&s.id, &runtime_request.id, ApprovalDecision::Accept)
        .await
        .unwrap();
    rt.close(&s.id).await.unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    let a = std::fs::metadata(&tick).map(|m| m.len()).unwrap_or(0);
    tokio::time::sleep(Duration::from_millis(700)).await;
    let b = std::fs::metadata(&tick).map(|m| m.len()).unwrap_or(0);
    assert_eq!(a, b, "the command outlived the closed thread");
}

/// Security 3: an elicitation (MCP server / ACP agent asking the person)
/// inside a subagent never goes to the delegating agent, and
/// `otto.thread_answer` refuses it; the person still answers it.
#[tokio::test]
async fn a_subagents_elicitation_is_for_the_person_not_the_parent_agent() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let pool = pool().await;
    let host = TestHost::new(cwd, false);
    let rt = runtime(&pool, &host, RuntimeConfig::default());
    let lead = create(&rt, cwd).await;
    let mut asks = worker_req("signs in", Some("elicit-url https://example.com/login"));
    asks.provider = RuntimeProvider::Muse;
    let kid = rt.open_peer(&lead.id, asks).await.unwrap();
    let req = host
        .wait(|e| {
            e.session_id == kid.id
                && matches!(&e.body, RuntimeEventBody::RuntimeRequestUpdated { runtime_request }
                    if runtime_request.status == RuntimeRequestStatus::Pending)
        })
        .await;
    let RuntimeEventBody::RuntimeRequestUpdated { runtime_request } = req.body else {
        unreachable!()
    };
    assert!(runtime_request.for_person);
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(
        !host.all().iter().any(|e| e.session_id == lead.id
            && matches!(&e.body, RuntimeEventBody::TurnItemUpdated { turn_item }
                if matches!(&turn_item.kind, TurnItemKind::UserMessage { text, .. }
                    if text.starts_with("[Question from subagent")))),
        "the lead's agent never hears of it"
    );
    use otto_core::agent_runtime::QuestionAnswer;
    let open = vec![QuestionAnswer::Single {
        question_id: "acp_url".into(),
        value: "open".into(),
    }];
    assert!(matches!(
        rt.answer_child(&lead.id, &kid.id, &runtime_request.id, open.clone())
            .await,
        Err(Error::Forbidden(_))
    ));
    rt.respond_question(&kid.id, &runtime_request.id, open)
        .await
        .unwrap();
    let back = rt.latest_reply(&kid.id, WAIT).await.unwrap();
    assert!(back.text.contains("url: accept"), "{}", back.text);
}
