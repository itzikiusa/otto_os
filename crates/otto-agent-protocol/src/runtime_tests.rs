use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Utc;
use otto_core::agent_runtime::{
    CreateRuntimeSessionReq, ProviderTurnStatus, RuntimeAccessMode, RuntimeEvent, RuntimeEventBody,
    RuntimePromptReq, RuntimeProvider, RuntimeSession, TurnItemKind, TurnItemStatus,
    TurnTerminalStatus,
};
use otto_core::domain::Workspace;
use otto_core::{Id, Result};
use otto_state::{AgentRuntimeRepo, DbPool};

use super::{AgentRuntime, RuntimeConfig};
use crate::acp::AcpDriver;
use crate::claude::ClaudeDriver;
use crate::codex::CodexDriver;
use crate::driver::{
    item, DriverError, DriverEvent, DriverFactory, DriverStep, LaunchContext, LaunchSpec,
    McpDelivery, McpServerDef, StructuredDriver,
};
use crate::host::RuntimeHost;
use crate::pi::PiDriver;

struct LibTestHost {
    root: String,
    events: Mutex<Vec<Arc<RuntimeEvent>>>,
    notify: tokio::sync::Notify,
}

#[async_trait::async_trait]
impl RuntimeHost for LibTestHost {
    async fn workspace(&self, id: &Id) -> Result<Workspace> {
        Ok(Workspace {
            id: id.clone(),
            name: "W".into(),
            root_path: self.root.clone(),
            settings: serde_json::json!({}),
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
        _s: &RuntimeSession,
        _spec: &mut LaunchSpec,
        _mcp: McpDelivery,
    ) -> Result<Vec<McpServerDef>> {
        Ok(Vec::new())
    }

    fn publish(&self, _s: &RuntimeSession, event: Arc<RuntimeEvent>) {
        self.events.lock().unwrap().push(event);
        self.notify.notify_waiters();
    }

    async fn retire(&self, _s: &RuntimeSession) {}
}

struct TimedShellDriver {
    turn_id: Option<String>,
    thought_text: String,
    msg_text: String,
}

impl StructuredDriver for TimedShellDriver {
    fn provider(&self) -> RuntimeProvider {
        RuntimeProvider::Claude
    }

    fn launch(&self, _ctx: &LaunchContext) -> LaunchSpec {
        // `/bin/sh` echoes ready, then reads each prompt line and emits timed
        // reasoning and message chunks separated by real elapsed time.
        let script = r#"
echo "READY"
while IFS= read -r _line; do
  case "$_line" in *bye*) exit 0;; esac
  echo "THINK:first "
  sleep 0.03
  echo "THINK:second "
  sleep 0.03
  echo "THINK:third"
  sleep 0.03
  echo "THINK_DONE"
  sleep 0.02
  echo "MSG:hello "
  sleep 0.03
  echo "MSG:world"
  sleep 0.03
  echo "MSG_DONE"
  echo "TURN_DONE"
done
"#;
        LaunchSpec {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
            ..LaunchSpec::default()
        }
    }

    fn start(&mut self, _ctx: &LaunchContext) -> DriverStep {
        DriverStep::default()
    }

    fn prompt(
        &mut self,
        turn_id: &str,
        req: &RuntimePromptReq,
    ) -> std::result::Result<DriverStep, DriverError> {
        self.turn_id = Some(turn_id.to_string());
        self.thought_text.clear();
        self.msg_text.clear();
        let mut step = DriverStep::default();
        step.write(req.text.clone());
        Ok(step)
    }

    fn interrupt(&mut self) -> DriverStep {
        DriverStep::default()
    }

    fn respond(
        &mut self,
        request_id: &str,
        _decision: otto_core::agent_runtime::ApprovalDecision,
    ) -> std::result::Result<DriverStep, DriverError> {
        Err(DriverError(format!("unknown request {request_id}")))
    }

    fn on_line(&mut self, line: &str) -> DriverStep {
        let mut step = DriverStep::default();
        let tid = self.turn_id.clone().unwrap_or_default();
        if line == "READY" {
            step.push(DriverEvent::Ready {
                native_thread_id: Some("native-1".into()),
                model: Some("test-model".into()),
            });
        } else if let Some(chunk) = line.strip_prefix("THINK:") {
            self.thought_text.push_str(chunk);
            // Intentionally construct via `driver::item` with a fresh `Utc::now()`
            // on every chunk, mirroring real drivers before `upsert_item` normalizes.
            step.push(DriverEvent::TurnItem(item(
                format!("{tid}:think"),
                TurnItemStatus::Running,
                None,
                TurnItemKind::Reasoning {
                    text: self.thought_text.clone(),
                    streaming: true,
                },
            )));
        } else if line == "THINK_DONE" {
            step.push(DriverEvent::TurnItem(item(
                format!("{tid}:think"),
                TurnItemStatus::Completed,
                None,
                TurnItemKind::Reasoning {
                    text: self.thought_text.clone(),
                    streaming: false,
                },
            )));
        } else if let Some(chunk) = line.strip_prefix("MSG:") {
            self.msg_text.push_str(chunk);
            step.push(DriverEvent::TurnItem(item(
                format!("{tid}:msg"),
                TurnItemStatus::Running,
                None,
                TurnItemKind::AssistantMessage {
                    message_id: format!("{tid}:msg"),
                    text: self.msg_text.clone(),
                    streaming: true,
                },
            )));
        } else if line == "MSG_DONE" {
            step.push(DriverEvent::TurnItem(item(
                format!("{tid}:msg"),
                TurnItemStatus::Completed,
                None,
                TurnItemKind::AssistantMessage {
                    message_id: format!("{tid}:msg"),
                    text: self.msg_text.clone(),
                    streaming: false,
                },
            )));
        } else if line == "TURN_DONE" {
            self.turn_id = None;
            step.push(DriverEvent::Terminal {
                status: TurnTerminalStatus::Completed,
                failure: None,
                reason: None,
            });
        }
        step
    }

    fn on_exit(&mut self, _code: Option<i32>) -> DriverStep {
        DriverStep::default()
    }
}

async fn test_pool() -> DbPool {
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

#[tokio::test]
async fn streaming_and_coalesced_upserts_preserve_initial_started_at_across_completion() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap().to_string();
    let pool = test_pool().await;
    let host = Arc::new(LibTestHost {
        root: cwd.clone(),
        events: Mutex::new(Vec::new()),
        notify: tokio::sync::Notify::new(),
    });
    let drivers: Arc<dyn DriverFactory> = Arc::new(|_| -> Option<Box<dyn StructuredDriver>> {
        Some(Box::new(TimedShellDriver {
            turn_id: None,
            thought_text: String::new(),
            msg_text: String::new(),
        }))
    });
    let rt = AgentRuntime::new(
        AgentRuntimeRepo::new(pool),
        Arc::clone(&host) as Arc<dyn RuntimeHost>,
        drivers,
        RuntimeConfig {
            // Long coalesce window so intermediate streaming chunks go through `st.held`.
            stream_coalesce: Duration::from_secs(30),
            attachments_dir: dir.path().join("att"),
            ..RuntimeConfig::default()
        },
    );

    let session = rt
        .create(
            &"u1".into(),
            &"w1".into(),
            CreateRuntimeSessionReq {
                title_auto: false,
                provider: Some(RuntimeProvider::Claude),
                cwd: Some(cwd),
                title: None,
                model: None,
                access_mode: Some(RuntimeAccessMode::FullAccess),
                meta: None,
            },
        )
        .await
        .unwrap();

    let resp = rt.prompt(&session.id, "run").await.unwrap();

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let done = host.events.lock().unwrap().iter().any(|e| {
                matches!(
                    &e.body,
                    RuntimeEventBody::TurnTerminal { turn_id, .. } if *turn_id == resp.turn_id
                )
            });
            if done {
                break;
            }
            host.notify.notified().await;
        }
    })
    .await
    .expect("timed out waiting for turn completion");

    let snap = rt.live(&session.id).await.unwrap().lock().proj.snapshot();
    let turn = snap
        .turns
        .iter()
        .find(|t| t.id == resp.turn_id)
        .expect("turn present");
    assert_eq!(turn.status, ProviderTurnStatus::Completed);

    let user = snap
        .turn_items
        .iter()
        .find(|i| matches!(i.kind, TurnItemKind::UserMessage { .. }))
        .expect("user message item present");
    assert_eq!(user.status, TurnItemStatus::Completed);
    assert_eq!(user.started_at, turn.started_at);
    assert_eq!(user.completed_at, user.started_at);

    let reasoning = snap
        .turn_items
        .iter()
        .find(|i| matches!(i.kind, TurnItemKind::Reasoning { .. }))
        .expect("reasoning item present");
    assert_eq!(reasoning.status, TurnItemStatus::Completed);
    let r_start = reasoning.started_at.expect("reasoning started_at");
    let r_end = reasoning.completed_at.expect("reasoning completed_at");
    assert!(
        r_end > r_start,
        "expected completed_at ({r_end}) > started_at ({r_start}) for multi-chunk reasoning"
    );
    assert!(
        (r_end - r_start).num_milliseconds() >= 40,
        "expected real elapsed thinking duration >= 40ms, got {}ms",
        (r_end - r_start).num_milliseconds()
    );

    let assistant = snap
        .turn_items
        .iter()
        .find(|i| matches!(i.kind, TurnItemKind::AssistantMessage { .. }))
        .expect("assistant message item present");
    assert_eq!(assistant.status, TurnItemStatus::Completed);
    let a_start = assistant.started_at.expect("assistant started_at");
    let a_end = assistant.completed_at.expect("assistant completed_at");
    assert!(
        a_end > a_start,
        "expected completed_at ({a_end}) > started_at ({a_start}) for multi-chunk assistant message"
    );
    assert!(
        a_start >= r_end,
        "assistant message started ({a_start}) after reasoning completed ({r_end})"
    );

    // Every emitted update for the reasoning item must carry the exact same `started_at`.
    let reasoning_starts: Vec<_> = host
        .events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match &e.body {
            RuntimeEventBody::TurnItemUpdated { turn_item } if turn_item.id == reasoning.id => {
                Some(turn_item.started_at)
            }
            _ => None,
        })
        .collect();
    assert!(reasoning_starts.len() >= 2);
    for seen in &reasoning_starts {
        assert_eq!(*seen, Some(r_start));
    }

    rt.close(&session.id).await.unwrap();
}

#[test]
fn drivers_preserve_block_and_item_start_timestamps_before_first_delta() {
    let ctx = LaunchContext {
        mcp_servers: Vec::new(),
        session_id: "s".into(),
        cwd: "/tmp".into(),
        model: None,
        resume: None,
        sandboxed: false,
        access_mode: RuntimeAccessMode::FullAccess,
    };

    // Codex summary-only reasoning (`item/started` with empty text, then `item/completed` with summary).
    let mut codex = CodexDriver::with_program("codex");
    let init = codex.start(&ctx);
    let init_id: serde_json::Value = serde_json::from_str(&init.writes[0]).unwrap();
    let thread = codex.on_line(&format!(
        r#"{{"jsonrpc":"2.0","id":{},"result":{{"userAgent":"codex"}}}}"#,
        init_id["id"]
    ));
    let thread_id: serde_json::Value = serde_json::from_str(&thread.writes[1]).unwrap();
    codex.on_line(&format!(
        r#"{{"jsonrpc":"2.0","id":{},"result":{{"thread":{{"id":"th1"}}}}}}"#,
        thread_id["id"]
    ));
    codex.prompt("t1", &RuntimePromptReq::of("hi")).unwrap();
    let started = codex.on_line(
        r#"{"jsonrpc":"2.0","method":"item/started","params":{"item":{"id":"r1","type":"reasoning"}}}"#,
    );
    assert!(started.events.is_empty());
    std::thread::sleep(Duration::from_millis(15));
    let finished = codex.on_line(
        r#"{"jsonrpc":"2.0","method":"item/completed","params":{"item":{"id":"r1","type":"reasoning","summary":["thought carefully"]}}}"#,
    );
    let Some(DriverEvent::TurnItem(codex_item)) = finished.events.first() else {
        panic!("expected reasoning TurnItem on item/completed");
    };
    assert!(codex_item.completed_at.unwrap() > codex_item.started_at.unwrap());

    // Claude `content_block_start` -> delay -> `thinking_delta` -> `content_block_stop`.
    let mut claude = ClaudeDriver::new();
    claude.prompt("t1", &RuntimePromptReq::of("hi")).unwrap();
    claude.on_line(
        r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"m1"}}}"#,
    );
    claude.on_line(
        r#"{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"thinking"}}}"#,
    );
    std::thread::sleep(Duration::from_millis(15));
    let delta = claude.on_line(
        r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"hmm"}}}"#,
    );
    std::thread::sleep(Duration::from_millis(15));
    let stop = claude
        .on_line(r#"{"type":"stream_event","event":{"type":"content_block_stop","index":0}}"#);
    let Some(DriverEvent::TurnItem(d_item)) = delta.events.first() else {
        panic!("expected delta TurnItem");
    };
    let Some(DriverEvent::TurnItem(s_item)) = stop.events.first() else {
        panic!("expected closed TurnItem");
    };
    assert_eq!(d_item.started_at, s_item.started_at);
    assert!(s_item.completed_at.unwrap() > s_item.started_at.unwrap());

    // ACP thought chunks -> message chunk closes thought preserving initial `started_at`.
    let mut acp = AcpDriver::gemini("gemini");
    let init = acp.start(&ctx);
    let init_id: serde_json::Value = serde_json::from_str(&init.writes[0]).unwrap();
    let new_sess = acp.on_line(&format!(
        r#"{{"jsonrpc":"2.0","id":{},"result":{{"protocolVersion":1}}}}"#,
        init_id["id"]
    ));
    let sess_id: serde_json::Value = serde_json::from_str(&new_sess.writes[0]).unwrap();
    acp.on_line(&format!(
        r#"{{"jsonrpc":"2.0","id":{},"result":{{"sessionId":"s1"}}}}"#,
        sess_id["id"]
    ));
    acp.prompt("t1", &RuntimePromptReq::of("hi")).unwrap();
    let c1 = acp.on_line(
        r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"a"}}}}"#,
    );
    std::thread::sleep(Duration::from_millis(15));
    let c2 = acp.on_line(
        r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"b"}}}}"#,
    );
    let Some(DriverEvent::TurnItem(acp_open)) = c1.events.first() else {
        panic!("expected open thought item");
    };
    let Some(DriverEvent::TurnItem(acp_closed)) = c2.events.first() else {
        panic!("expected closed thought item");
    };
    assert_eq!(acp_open.started_at, acp_closed.started_at);
    assert!(acp_closed.completed_at.unwrap() > acp_closed.started_at.unwrap());

    // Pi `thinking_start` -> delay -> `thinking_delta` -> `message_end`.
    let mut pi = PiDriver::with_program("pi");
    let st = pi.start(&ctx);
    let st_id: serde_json::Value = serde_json::from_str(&st.writes[0]).unwrap();
    pi.on_line(&format!(
        r#"{{"id":"{}","type":"response","command":"get_state","success":true,"data":{{"sessionId":"p1"}}}}"#,
        st_id["id"].as_str().unwrap()
    ));
    pi.prompt("t1", &RuntimePromptReq::of("hi")).unwrap();
    pi.on_line(r#"{"type":"message_update","assistantMessageEvent":{"type":"thinking_start"}}"#);
    std::thread::sleep(Duration::from_millis(15));
    let p_delta = pi.on_line(
        r#"{"type":"message_update","assistantMessageEvent":{"type":"thinking_delta","delta":"deep"}}"#,
    );
    let p_end = pi.on_line(r#"{"type":"message_end"}"#);
    let Some(DriverEvent::TurnItem(pi_open)) = p_delta.events.first() else {
        panic!("expected open pi thought");
    };
    let Some(DriverEvent::TurnItem(pi_closed)) = p_end.events.first() else {
        panic!("expected closed pi thought");
    };
    assert_eq!(pi_open.started_at, pi_closed.started_at);
    assert!(pi_closed.completed_at.unwrap() > pi_closed.started_at.unwrap());
}

#[test]
fn projection_streaming_ids_tracks_streaming_and_settled_items_in_o1() {
    let mut proj = super::Projection::default();
    for idx in 0..500u32 {
        let mut settled = item(
            format!("settled-{idx}"),
            TurnItemStatus::Completed,
            None,
            TurnItemKind::AssistantMessage {
                message_id: format!("m-{idx}"),
                text: "done".into(),
                streaming: false,
            },
        );
        settled.ordinal = idx + 1;
        proj.apply(
            &RuntimeEventBody::TurnItemUpdated { turn_item: settled },
            u64::from(idx + 1),
        );
    }
    assert!(proj.streaming_ids.is_empty());

    let mut live_a = item(
        "stream-a".into(),
        TurnItemStatus::Running,
        None,
        TurnItemKind::AssistantMessage {
            message_id: "ma".into(),
            text: "part 1".into(),
            streaming: true,
        },
    );
    live_a.ordinal = 501;
    let mut live_b = item(
        "stream-b".into(),
        TurnItemStatus::Running,
        None,
        TurnItemKind::Reasoning {
            text: "thinking".into(),
            streaming: true,
        },
    );
    live_b.ordinal = 502;
    proj.apply(
        &RuntimeEventBody::TurnItemUpdated {
            turn_item: live_a.clone(),
        },
        501,
    );
    proj.apply(
        &RuntimeEventBody::TurnItemUpdated { turn_item: live_b },
        502,
    );
    assert_eq!(proj.streaming_ids.len(), 2);
    assert!(proj.streaming_ids.contains("stream-a"));
    assert!(proj.streaming_ids.contains("stream-b"));

    // Settling `stream-a` removes it in O(1) while leaving `stream-b`.
    live_a.status = TurnItemStatus::Completed;
    if let TurnItemKind::AssistantMessage { streaming, .. } = &mut live_a.kind {
        *streaming = false;
    }
    proj.apply(
        &RuntimeEventBody::TurnItemUpdated { turn_item: live_a },
        503,
    );
    assert_eq!(proj.streaming_ids.len(), 1);
    assert!(proj.streaming_ids.contains("stream-b"));
}

#[tokio::test]
async fn holder_checkpoint_throttles_streaming_deltas_and_flushes_immediately_on_critical_events() {
    use crate::holder::{HolderClient, HolderEvent, LineStream, SequencedLine};

    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap().to_string();
    let pool = test_pool().await;
    let host = Arc::new(LibTestHost {
        root: cwd.clone(),
        events: Mutex::new(Vec::new()),
        notify: tokio::sync::Notify::new(),
    });
    let drivers: Arc<dyn DriverFactory> = Arc::new(|_| -> Option<Box<dyn StructuredDriver>> {
        Some(Box::new(TimedShellDriver {
            turn_id: Some("t-held".into()),
            thought_text: String::new(),
            msg_text: String::new(),
        }))
    });
    let rt = AgentRuntime::new(
        AgentRuntimeRepo::new(pool),
        Arc::clone(&host) as Arc<dyn RuntimeHost>,
        drivers,
        RuntimeConfig {
            stream_coalesce: Duration::ZERO,
            attachments_dir: dir.path().join("att"),
            ..RuntimeConfig::default()
        },
    );
    let sid: Id = "held-throttle-test".into();
    rt.inner
        .repo
        .create(otto_state::NewRuntimeSession {
            id: sid.clone(),
            workspace_id: "w1".into(),
            provider: RuntimeProvider::Claude,
            title: "Held".into(),
            cwd,
            model: None,
            access_mode: RuntimeAccessMode::FullAccess,
            created_by: "u1".into(),
            parent_id: None,
            meta: None,
        })
        .await
        .unwrap();

    let live = rt.live(&sid).await.unwrap();
    let (client, cp_rx) = HolderClient::for_test();
    let (ev_tx, ev_rx) = tokio::sync::mpsc::channel(64);
    let epoch = {
        let mut st = live.lock();
        st.epoch = 1;
        st.turn = Some(super::ActiveTurn {
            id: "t-held".into(),
            client_terminal_waits: 0,
            origin: otto_core::agent_runtime::TurnOrigin::User,
            interrupting: false,
            stalled_after: None,
            started_at: std::time::Instant::now(),
            first_useful_recorded: false,
        });
        st.proc = Some(super::Proc {
            epoch: 1,
            handshake_pending: false,
            recovering: false,
            request_ids: super::RequestIds::new(),
            pid: 99_999,
            transport: super::ProcTransport::Held {
                client,
                acked_seq: 0,
                claude_login: None,
                last_checkpoint_at: None,
                checkpoint_dirty: false,
                checkpoint_writes: 0,
            },
            driver: Box::new(TimedShellDriver {
                turn_id: Some("t-held".into()),
                thought_text: String::new(),
                msg_text: String::new(),
            }),
        });
        1
    };
    let pump_handle = tokio::spawn(super::held_proc::pump_held(
        Arc::clone(&rt.inner),
        Arc::clone(&live),
        sid.clone(),
        epoch,
        ev_rx,
        None,
    ));

    // Push 15 rapid streaming delta lines back-to-back (< 250ms window).
    for seq in 1..=15u64 {
        ev_tx
            .send(HolderEvent::Line(SequencedLine {
                seq,
                stream: LineStream::Out,
                line: format!("MSG:chunk-{seq} "),
                overlong_bytes: None,
            }))
            .await
            .unwrap();
    }
    tokio::time::sleep(Duration::from_millis(40)).await;
    {
        let st = live.lock();
        assert_eq!(st.proj.streaming_ids.len(), 1);
        let Some(super::Proc {
            transport:
                super::ProcTransport::Held {
                    acked_seq,
                    checkpoint_dirty,
                    checkpoint_writes,
                    ..
                },
            ..
        }) = st.proc.as_ref()
        else {
            panic!("expected Held proc");
        };
        assert_eq!(*acked_seq, 15);
        assert_eq!(
            *checkpoint_writes, 1,
            "first delta writes once; subsequent deltas within 250ms coalesce without duplicate writes"
        );
        assert!(*checkpoint_dirty, "trailing deltas mark checkpoint dirty");
    }

    // After the 250ms throttle window elapses, `pump_held`'s timer flushes the dirty checkpoint.
    tokio::time::sleep(Duration::from_millis(260)).await;
    let writes_after_timer = {
        let st = live.lock();
        let Some(super::Proc {
            transport:
                super::ProcTransport::Held {
                    checkpoint_dirty,
                    checkpoint_writes,
                    ..
                },
            ..
        }) = st.proc.as_ref()
        else {
            panic!("expected Held proc");
        };
        assert!(!*checkpoint_dirty, "timer flushed dirty checkpoint");
        assert_eq!(*checkpoint_writes, 2);
        assert_eq!(cp_rx.borrow().as_ref().unwrap().acked_seq, 15);
        assert_eq!(cp_rx.borrow().as_ref().unwrap().streaming_items.len(), 1);
        *checkpoint_writes
    };

    // Critical transition (`TURN_DONE` -> `DriverEvent::Terminal`) bypasses throttle immediately!
    ev_tx
        .send(HolderEvent::Line(SequencedLine {
            seq: 16,
            stream: LineStream::Out,
            line: "MSG_DONE".into(),
            overlong_bytes: None,
        }))
        .await
        .unwrap();
    ev_tx
        .send(HolderEvent::Line(SequencedLine {
            seq: 17,
            stream: LineStream::Out,
            line: "TURN_DONE".into(),
            overlong_bytes: None,
        }))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
    {
        let st = live.lock();
        assert!(st.proj.streaming_ids.is_empty());
        let Some(super::Proc {
            transport:
                super::ProcTransport::Held {
                    checkpoint_dirty,
                    checkpoint_writes,
                    ..
                },
            ..
        }) = st.proc.as_ref()
        else {
            panic!("expected Held proc");
        };
        assert!(
            *checkpoint_writes > writes_after_timer,
            "TurnTerminal flushes an immediate unthrottled checkpoint"
        );
        assert!(!*checkpoint_dirty);
        assert_eq!(cp_rx.borrow().as_ref().unwrap().acked_seq, 17);
        assert!(cp_rx.borrow().as_ref().unwrap().streaming_items.is_empty());
    }

    drop(ev_tx);
    let _ = pump_handle.await;
    rt.close(&sid).await.unwrap();
}

struct FailingExitDriver;

impl StructuredDriver for FailingExitDriver {
    fn provider(&self) -> RuntimeProvider {
        RuntimeProvider::Codex
    }

    fn launch(&self, _ctx: &LaunchContext) -> LaunchSpec {
        LaunchSpec {
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                "echo READY; read -r _l; echo boom >&2; exit 3".into(),
            ],
            ..LaunchSpec::default()
        }
    }

    fn start(&mut self, _ctx: &LaunchContext) -> DriverStep {
        DriverStep::default()
    }

    fn prompt(
        &mut self,
        _turn_id: &str,
        req: &RuntimePromptReq,
    ) -> std::result::Result<DriverStep, DriverError> {
        let mut step = DriverStep::default();
        step.write(req.text.clone());
        Ok(step)
    }

    fn interrupt(&mut self) -> DriverStep {
        DriverStep::default()
    }

    fn respond(
        &mut self,
        request_id: &str,
        _decision: otto_core::agent_runtime::ApprovalDecision,
    ) -> std::result::Result<DriverStep, DriverError> {
        Err(DriverError(format!("unknown request {request_id}")))
    }

    fn on_line(&mut self, line: &str) -> DriverStep {
        let mut step = DriverStep::default();
        if line == "READY" {
            step.push(DriverEvent::Ready {
                native_thread_id: Some("f-native".into()),
                model: None,
            });
        }
        step
    }

    fn on_exit(&mut self, _code: Option<i32>) -> DriverStep {
        DriverStep::default()
    }
}

#[tokio::test]
async fn closed_and_failed_sessions_evict_from_live_map_after_persistence() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap().to_string();
    let pool = test_pool().await;
    let host = Arc::new(LibTestHost {
        root: cwd.clone(),
        events: Mutex::new(Vec::new()),
        notify: tokio::sync::Notify::new(),
    });
    let drivers: Arc<dyn DriverFactory> = Arc::new(|p| -> Option<Box<dyn StructuredDriver>> {
        match p {
            RuntimeProvider::Codex => Some(Box::new(FailingExitDriver)),
            _ => Some(Box::new(TimedShellDriver {
                turn_id: None,
                thought_text: String::new(),
                msg_text: String::new(),
            })),
        }
    });
    let rt = AgentRuntime::new(
        AgentRuntimeRepo::new(pool),
        Arc::clone(&host) as Arc<dyn RuntimeHost>,
        drivers,
        RuntimeConfig {
            close_grace: Duration::from_millis(20),
            attachments_dir: dir.path().join("att"),
            ..RuntimeConfig::default()
        },
    );

    // 1. Closed session evicts from `rt.inner.live` and stays clean across history reads.
    let s_closed = rt
        .create(
            &"u1".into(),
            &"w1".into(),
            CreateRuntimeSessionReq {
                title_auto: false,
                provider: Some(RuntimeProvider::Claude),
                cwd: Some(cwd.clone()),
                title: None,
                model: None,
                access_mode: Some(RuntimeAccessMode::FullAccess),
                meta: None,
            },
        )
        .await
        .unwrap();
    assert!(rt.inner.live.contains_key(&s_closed.id));
    rt.close(&s_closed.id).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while rt.inner.live.contains_key(&s_closed.id) {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("closed session must be evicted from AgentRuntime::live");

    let _ = rt.replay(&s_closed.id, 0).await.unwrap();
    rt.evict_dead(Duration::from_secs(60)).await;
    assert!(
        !rt.inner.live.contains_key(&s_closed.id),
        "reading closed session history must not re-pin it past the sweep"
    );

    // 2. Failed session whose child exits non-zero evicts once persisted and tasks exit.
    let s_failed = rt
        .create(
            &"u1".into(),
            &"w1".into(),
            CreateRuntimeSessionReq {
                title_auto: false,
                provider: Some(RuntimeProvider::Codex),
                cwd: Some(cwd),
                title: None,
                model: None,
                access_mode: Some(RuntimeAccessMode::FullAccess),
                meta: None,
            },
        )
        .await
        .unwrap();
    rt.prompt(&s_failed.id, "crash-now").await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while rt.inner.live.contains_key(&s_failed.id) {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("failed session must be evicted from AgentRuntime::live after persistence");
    assert_eq!(
        rt.get(&s_failed.id).await.unwrap().status,
        otto_core::agent_runtime::RuntimeSessionStatus::Dormant
    );
}

/// T3 Code #39049: a released thread keeps nothing loaded once its agent
/// process is gone (projection, replay ring, persister); a read loads it again.
#[tokio::test]
async fn released_sessions_leave_the_live_map_once_their_process_exits() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap().to_string();
    let host = Arc::new(LibTestHost {
        root: cwd.clone(),
        events: Mutex::new(Vec::new()),
        notify: tokio::sync::Notify::new(),
    });
    let drivers: Arc<dyn DriverFactory> = Arc::new(|_| -> Option<Box<dyn StructuredDriver>> {
        Some(Box::new(TimedShellDriver {
            turn_id: None,
            thought_text: String::new(),
            msg_text: String::new(),
        }))
    });
    let rt = AgentRuntime::new(
        AgentRuntimeRepo::new(test_pool().await),
        Arc::clone(&host) as Arc<dyn RuntimeHost>,
        drivers,
        RuntimeConfig {
            close_grace: Duration::from_millis(20),
            attachments_dir: dir.path().join("att"),
            ..RuntimeConfig::default()
        },
    );
    let s = rt
        .create(
            &"u1".into(),
            &"w1".into(),
            CreateRuntimeSessionReq {
                title_auto: false,
                provider: Some(RuntimeProvider::Claude),
                cwd: Some(cwd),
                title: None,
                model: None,
                access_mode: Some(RuntimeAccessMode::FullAccess),
                meta: None,
            },
        )
        .await
        .unwrap();
    rt.prompt(&s.id, "hi").await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while !host
            .events
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e.body, RuntimeEventBody::TurnTerminal { .. }))
        {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("the turn ends");

    let later = Utc::now() + chrono::TimeDelta::minutes(31);
    assert_eq!(
        rt.release_idle_processes(30, later).await,
        vec![s.id.clone()]
    );
    tokio::time::timeout(Duration::from_secs(3), async {
        while rt.inner.live.contains_key(&s.id) {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("a released session must leave AgentRuntime::live once its process exits");
    assert_eq!(
        rt.get(&s.id).await.unwrap().status,
        otto_core::agent_runtime::RuntimeSessionStatus::Dormant,
        "released, not closed"
    );
}

/// A thread with a finished turn whose idle release stopped its process and
/// evicted it: what a restart leaves too (nothing of it loaded, no process).
async fn dormant_thread() -> (
    tempfile::TempDir,
    Arc<LibTestHost>,
    AgentRuntime,
    RuntimeSession,
) {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap().to_string();
    let host = Arc::new(LibTestHost {
        root: cwd.clone(),
        events: Mutex::new(Vec::new()),
        notify: tokio::sync::Notify::new(),
    });
    let drivers: Arc<dyn DriverFactory> = Arc::new(|_| -> Option<Box<dyn StructuredDriver>> {
        Some(Box::new(TimedShellDriver {
            turn_id: None,
            thought_text: String::new(),
            msg_text: String::new(),
        }))
    });
    let rt = AgentRuntime::new(
        AgentRuntimeRepo::new(test_pool().await),
        Arc::clone(&host) as Arc<dyn RuntimeHost>,
        drivers,
        RuntimeConfig {
            close_grace: Duration::from_millis(20),
            attachments_dir: dir.path().join("att"),
            ..RuntimeConfig::default()
        },
    );
    let s = rt
        .create(
            &"u1".into(),
            &"w1".into(),
            CreateRuntimeSessionReq {
                title_auto: false,
                provider: Some(RuntimeProvider::Claude),
                cwd: Some(cwd),
                title: None,
                model: None,
                access_mode: Some(RuntimeAccessMode::FullAccess),
                meta: None,
            },
        )
        .await
        .unwrap();
    rt.prompt(&s.id, "hi").await.unwrap();
    wait_terminals(&host, 1).await;
    let later = Utc::now() + chrono::TimeDelta::minutes(31);
    assert_eq!(
        rt.release_idle_processes(30, later).await,
        vec![s.id.clone()]
    );
    tokio::time::timeout(Duration::from_secs(3), async {
        while rt.inner.live.contains_key(&s.id) {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("the released thread leaves the live map");
    (dir, host, rt, s)
}

/// A two-hour turn can pause for six minutes. A working tool gets longer
/// and only actual output restarts its inactivity allowance.
#[tokio::test]
async fn long_turn_watchdog_distinguishes_output_from_terminal_polling() {
    use super::{apply_step, stall_deadline};
    use crate::driver::ClientOp;
    use std::time::Instant;

    let (_dir, _host, rt, session) = dormant_thread().await;
    let live = rt.live(&session.id).await.unwrap();
    let mut st = live.lock();
    super::open_agent_turn(&rt.inner, &live, &mut st, "build".into());
    st.proj.turns.get_mut("build").unwrap().started_at =
        Some(Utc::now() - chrono::TimeDelta::hours(2));
    let cfg = &rt.inner.config;
    let six_minutes = Duration::from_secs(6 * 60);
    let ordinary = Duration::from_secs(15 * 60);
    let tool = Duration::from_secs(45 * 60);
    let start = Instant::now();
    st.last_activity = start;
    assert!(!super::mark_stalled(&mut st, cfg, start + six_minutes));
    assert!(stall_deadline(&st, cfg).unwrap() > start + six_minutes);
    assert_eq!(stall_deadline(&st, cfg), Some(start + ordinary));

    let mut step = DriverStep::default();
    step.push(DriverEvent::TurnItem(item(
        "command".into(),
        TurnItemStatus::Running,
        None,
        TurnItemKind::CommandExecution {
            input: "build".into(),
            output: None,
            exit_code: None,
        },
    )));
    apply_step(&rt.inner, &live, &mut st, step);
    // Exercise an unchanged terminal/output read without touching a real
    // provider. No process is attached to this synthetic turn.
    let last_chunk = Instant::now() - Duration::from_secs(10);
    st.last_activity = last_chunk;
    assert_eq!(stall_deadline(&st, cfg), Some(last_chunk + tool));
    let mut poll = DriverStep::default();
    poll.push(DriverEvent::ClientCall {
        id: "poll".into(),
        op: ClientOp::TerminalOutput {
            terminal_id: "t1".into(),
        },
    });
    apply_step(&rt.inner, &live, &mut st, poll);
    assert_eq!(stall_deadline(&st, cfg), Some(last_chunk + tool));

    let mut output = DriverStep::default();
    output.push(DriverEvent::CommandOutput {
        item_id: "command".into(),
        chunk: "compiled".into(),
    });
    apply_step(&rt.inner, &live, &mut st, output);
    assert!(st.last_activity > last_chunk);
    assert_eq!(stall_deadline(&st, cfg), Some(st.last_activity + tool));
    let last = st.last_activity;
    assert!(!super::mark_stalled(&mut st, cfg, last + ordinary));
    assert!(super::mark_stalled(&mut st, cfg, last + tool));
    super::finish_turn(
        &rt.inner,
        &live,
        &mut st,
        TurnTerminalStatus::Interrupted,
        None,
        None,
    );
    assert!(matches!(
        &st.proj.items["build:stalled"].kind,
        TurnItemKind::SystemNotice { message, .. } if message.contains("45 min")
    ));
}

async fn wait_terminals(host: &LibTestHost, n: usize) {
    tokio::time::timeout(Duration::from_secs(3), async {
        while host
            .events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| matches!(e.body, RuntimeEventBody::TurnTerminal { .. }))
            .count()
            < n
        {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("the turn ends");
}

/// A thread loaded with no agent process of this daemon life (the inbox's
/// or the pane's read after a restart, or after an idle release evicted it)
/// stays loaded for the reads that follow (a page, an item, an attachment)
/// and leaves on the minute's sweep, its writes (here an effort pick)
/// flushed first. Loaded again it reads the same, a client that missed
/// events gets the snapshot, and sequences carry on above it.
#[tokio::test]
async fn threads_loaded_without_a_process_do_not_stay_in_the_live_map() {
    use otto_core::agent_runtime::RuntimeReplay;
    let (_dir, host, rt, s) = dormant_thread().await;
    // The inbox's read: `?after_sequence=0&tail_turns=1&compact=1`.
    let read = |after| rt.replay_paged_opts(&s.id, after, Some(1), None, None, true, None);
    let first = read(0).await.unwrap();
    assert!(
        rt.inner.live.contains_key(&s.id),
        "a read does not drop it: the next one would load it all again"
    );
    rt.evict_dead(Duration::ZERO).await;
    assert!(
        !rt.inner.live.contains_key(&s.id),
        "the sweep lets go of a thread with no process"
    );
    assert_eq!(
        read(0).await.unwrap(),
        first,
        "loaded again, the same snapshot"
    );
    let RuntimeReplay::Snapshot {
        snapshot_sequence: last,
        ..
    } = first
    else {
        panic!("a cold read is a snapshot");
    };
    assert_eq!(
        read(last).await.unwrap(),
        RuntimeReplay::Events {
            events: Vec::new(),
            last_sequence: last
        },
        "a client up to date gets nothing"
    );
    assert!(
        matches!(read(last - 1).await.unwrap(),
            RuntimeReplay::Snapshot { snapshot_sequence, .. } if snapshot_sequence == last),
        "a client that missed an event resumes from the snapshot"
    );

    rt.set_effort(&s.id, Some("high")).await.unwrap();
    assert!(rt.inner.live.contains_key(&s.id));
    rt.evict_dead(Duration::from_secs(3600)).await;
    assert!(
        rt.inner.live.contains_key(&s.id),
        "not before it was quiet for the sweep's while"
    );
    rt.evict_dead(Duration::ZERO).await;
    assert!(!rt.inner.live.contains_key(&s.id));
    assert_eq!(
        rt.repo()
            .get(&s.id)
            .await
            .unwrap()
            .session
            .effort
            .as_deref(),
        Some("high"),
        "its write landed before it left"
    );

    let seen = host.events.lock().unwrap().len();
    rt.prompt(&s.id, "again").await.unwrap();
    wait_terminals(&host, 2).await;
    let events = host.events.lock().unwrap();
    assert!(events[seen..].iter().all(|e| e.sequence > last));
}

/// The sweep never drops a thread something still needs: a live process,
/// a holder of its entry (an in-flight request, a pump, a watcher), a
/// running or starting turn, held streaming upserts, a pending approval or
/// question, a queued message. WebSocket clients do not hold the entry (each
/// event goes out through `RuntimeHost::publish`), so they need no guard.
#[tokio::test]
async fn the_sweep_keeps_threads_still_in_use() {
    use otto_core::agent_runtime::{
        RequestKind, ResponseCapability, RuntimeRequest, RuntimeRequestStatus, TurnOrigin,
    };
    let (_dir, host, rt, s) = dormant_thread().await;
    let stays = |why: &str| assert!(rt.inner.live.contains_key(&s.id), "{why} keeps it");
    let with = |f: &dyn Fn(&mut super::State)| {
        let live = Arc::clone(rt.inner.live.get(&s.id).unwrap().value());
        f(&mut live.lock());
    };
    rt.prompt(&s.id, "again").await.unwrap();
    wait_terminals(&host, 2).await;
    rt.evict_dead(Duration::ZERO).await;
    stays("a live process");

    let later = Utc::now() + chrono::TimeDelta::minutes(31);
    assert_eq!(rt.release_idle_processes(30, later).await.len(), 1);
    tokio::time::timeout(Duration::from_secs(3), async {
        while rt.inner.live.contains_key(&s.id) {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .unwrap();

    rt.set_effort(&s.id, Some("high")).await.unwrap(); // loaded, no process
    let held = Arc::clone(rt.inner.live.get(&s.id).unwrap().value());
    rt.evict_dead(Duration::ZERO).await;
    stays("a holder of the entry");
    drop(held);

    type Set = fn(&mut super::State);
    let reasons: [(&str, Set); 5] = [
        ("a running turn", |st| {
            st.turn = Some(super::ActiveTurn {
                id: "t".into(),
                client_terminal_waits: 0,
                origin: TurnOrigin::User,
                interrupting: false,
                stalled_after: None,
                started_at: std::time::Instant::now(),
                first_useful_recorded: false,
            });
        }),
        ("a starting turn", |st| st.starting = 1),
        ("a held streaming upsert", |st| {
            st.held.push(item(
                "i".into(),
                TurnItemStatus::Running,
                None,
                TurnItemKind::Reasoning {
                    text: "…".into(),
                    streaming: true,
                },
            ));
        }),
        ("a pending request", |st| {
            st.proj.requests.insert(
                "r".into(),
                RuntimeRequest {
                    id: "r".into(),
                    turn_id: None,
                    kind: RequestKind::Command,
                    status: RuntimeRequestStatus::Pending,
                    response_capability: ResponseCapability::Live,
                    created_at: Utc::now(),
                    resolved_at: None,
                    decision: None,
                    cancel_reason: None,
                    questions: Vec::new(),
                    question_title: None,
                    answers: None,
                    for_person: false,
                    resolved_by: None,
                },
            );
        }),
        ("a queued message", |st| {
            st.proj.queue.push(super::QueuedRecord {
                id: "q".into(),
                created_at: Utc::now(),
                req: Arc::new(RuntimePromptReq::of("later")),
                wake: None,
                error: None,
                depends_on: Vec::new(),
                submission_id: None,
            });
        }),
    ];
    for (why, set) in reasons {
        with(&set);
        rt.evict_dead(Duration::ZERO).await;
        stays(why);
        with(&|st| {
            st.turn = None;
            st.starting = 0;
            st.held.clear();
            st.proj.requests.remove("r");
            st.proj.queue.clear();
        });
    }
    rt.evict_dead(Duration::ZERO).await;
    assert!(!rt.inner.live.contains_key(&s.id), "nothing left: it goes");
}

/// Writes queued on a thread with no process (an effort pick) land before
/// it leaves, however a read and the sweep interleave with them: one DB
/// writer per session at a time, so a reload never reads a stale row.
#[tokio::test]
async fn evictions_never_lose_a_queued_write() {
    let (_dir, _host, rt, s) = dormant_thread().await;
    for i in 0..40 {
        let effort = if i % 2 == 0 { "high" } else { "low" };
        rt.set_effort(&s.id, Some(effort)).await.unwrap();
        let (r, ()) = tokio::join!(
            rt.replay_paged_opts(&s.id, 0, Some(1), None, None, true, None),
            rt.evict_dead(Duration::ZERO),
        );
        r.unwrap();
        rt.evict_dead(Duration::ZERO).await;
        assert!(!rt.inner.live.contains_key(&s.id));
        assert_eq!(
            rt.repo()
                .get(&s.id)
                .await
                .unwrap()
                .session
                .effort
                .as_deref(),
            Some(effort),
            "round {i}"
        );
    }
}

/// The same for a closed thread, which every rule lets go: no read drops it
/// before its queued writes landed.
#[tokio::test]
async fn reads_of_a_closed_thread_never_lose_a_queued_write() {
    let (_dir, _host, rt, s) = dormant_thread().await;
    rt.close(&s.id).await.unwrap();
    for i in 0..40 {
        let effort = if i % 2 == 0 { "high" } else { "low" };
        rt.set_effort(&s.id, Some(effort)).await.unwrap();
        rt.replay_paged_opts(&s.id, 0, Some(1), None, None, true, None)
            .await
            .unwrap();
        assert_eq!(
            rt.get(&s.id).await.unwrap().effort.as_deref(),
            Some(effort),
            "round {i}"
        );
    }
    rt.evict_dead(Duration::ZERO).await;
    assert!(!rt.inner.live.contains_key(&s.id), "the sweep lets it go");
}

/// A value given through a private secret request is masked only while its
/// thread is loaded, so a thread holding one never leaves.
#[tokio::test]
async fn a_thread_masking_a_secret_stays_loaded() {
    let (_dir, _host, rt, s) = dormant_thread().await;
    rt.redact_value(&s.id, "hunter2-secret").await.unwrap();
    rt.evict_dead(Duration::ZERO).await;
    rt.replay(&s.id, 0).await.unwrap();
    assert!(rt.inner.live.contains_key(&s.id));
}

/// An agent that exits cleanly (code 0) leaves a thread with no process and
/// no error, which no read lets go: the sweep does.
#[tokio::test]
async fn a_thread_whose_agent_exited_cleanly_leaves_on_the_sweep() {
    let (_dir, host, rt, s) = dormant_thread().await;
    rt.prompt(&s.id, "bye").await.unwrap();
    wait_terminals(&host, 2).await;
    tokio::time::timeout(Duration::from_secs(3), async {
        while rt
            .inner
            .live
            .get(&s.id)
            .is_some_and(|l| l.lock().proc.is_some())
        {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("the agent exits");
    rt.replay(&s.id, 0).await.unwrap();
    assert!(rt.inner.live.contains_key(&s.id), "no read lets it go");
    rt.evict_dead(Duration::ZERO).await;
    assert!(!rt.inner.live.contains_key(&s.id));
}

#[tokio::test]
async fn prompt_validates_attachment_magic_bytes_and_rejects_dash_prefixed_models() {
    use otto_core::agent_runtime::{PromptFile, PromptImage};

    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap().to_string();
    let pool = test_pool().await;
    let host = Arc::new(LibTestHost {
        root: cwd.clone(),
        events: Mutex::new(Vec::new()),
        notify: tokio::sync::Notify::new(),
    });
    let drivers: Arc<dyn DriverFactory> = Arc::new(|_| -> Option<Box<dyn StructuredDriver>> {
        Some(Box::new(TimedShellDriver {
            turn_id: None,
            thought_text: String::new(),
            msg_text: String::new(),
        }))
    });
    let rt = AgentRuntime::new(
        AgentRuntimeRepo::new(pool),
        Arc::clone(&host) as Arc<dyn RuntimeHost>,
        drivers,
        RuntimeConfig {
            attachments_dir: dir.path().join("att"),
            ..RuntimeConfig::default()
        },
    );

    let mk_req = |model: Option<&str>| CreateRuntimeSessionReq {
        title_auto: false,
        provider: Some(RuntimeProvider::Claude),
        cwd: Some(cwd.clone()),
        title: None,
        model: model.map(str::to_string),
        access_mode: Some(RuntimeAccessMode::FullAccess),
        meta: None,
    };
    let bad_create = rt
        .create(
            &"u1".into(),
            &"w1".into(),
            mk_req(Some("-oProxyCommand=evil")),
        )
        .await;
    assert!(matches!(bad_create, Err(otto_core::Error::Invalid(_))));

    let s = rt
        .create(&"u1".into(), &"w1".into(), mk_req(None))
        .await
        .unwrap();

    // Dash-prefixed model rejected on prompt.
    let mut dash_model = RuntimePromptReq::of("hello");
    dash_model.model = Some("--evil-flag".into());
    assert!(matches!(
        rt.prompt_with(&s.id, &dash_model).await,
        Err(otto_core::Error::Invalid(_))
    ));

    // SVG rejected on prompt (`UnsupportedMedia`).
    let mut svg_req = RuntimePromptReq::of("svg");
    svg_req.images.push(PromptImage {
        mime: "image/svg+xml".into(),
        data_base64: "PHN2Zz48L3N2Zz4=".into(),
        name: None,
    });
    assert!(matches!(
        rt.prompt_with(&s.id, &svg_req).await,
        Err(otto_core::Error::UnsupportedMedia(_))
    ));
    // Spoofed PNG bytes ("test") rejected by magic-byte check.
    let mut spoof_png = RuntimePromptReq::of("png");
    spoof_png.images.push(PromptImage {
        mime: "image/png".into(),
        data_base64: "dGVzdA==".into(),
        name: None,
    });
    assert!(matches!(
        rt.prompt_with(&s.id, &spoof_png).await,
        Err(otto_core::Error::Invalid(_))
    ));
    // Spoofed PDF bytes ("test") rejected by magic-byte check.
    let mut spoof_pdf = RuntimePromptReq::of("pdf");
    spoof_pdf.files.push(PromptFile {
        path: None,
        name: "doc.pdf".into(),
        mime: "application/pdf".into(),
        data_base64: "dGVzdA==".into(),
    });
    assert!(matches!(
        rt.prompt_with(&s.id, &spoof_pdf).await,
        Err(otto_core::Error::Invalid(_))
    ));

    rt.close(&s.id).await.unwrap();
}

/// Review R1-039: a re-arm or cancel ends the earlier "Resume at reset"
/// timer (it no longer sleeps on for days), close drops it, and no timer
/// keeps the runtime alive.
#[tokio::test]
async fn a_resume_re_arm_cancel_or_close_ends_the_earlier_timer() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap().to_string();
    let host = Arc::new(LibTestHost {
        root: cwd.clone(),
        events: Mutex::new(Vec::new()),
        notify: tokio::sync::Notify::new(),
    });
    let drivers: Arc<dyn DriverFactory> =
        Arc::new(|_| -> Option<Box<dyn StructuredDriver>> { None });
    let rt = AgentRuntime::new(
        AgentRuntimeRepo::new(test_pool().await),
        Arc::clone(&host) as Arc<dyn RuntimeHost>,
        drivers,
        RuntimeConfig {
            attachments_dir: dir.path().join("att"),
            ..RuntimeConfig::default()
        },
    );
    let sid: Id = "resume-timer-test".into();
    rt.inner
        .repo
        .create(otto_state::NewRuntimeSession {
            id: sid.clone(),
            workspace_id: "w1".into(),
            provider: RuntimeProvider::Codex,
            title: "T".into(),
            cwd,
            model: None,
            access_mode: RuntimeAccessMode::FullAccess,
            created_by: "u1".into(),
            parent_id: None,
            meta: None,
        })
        .await
        .unwrap();
    rt.live(&sid).await.unwrap();
    let (strong, weak) = (Arc::strong_count(&rt.inner), Arc::weak_count(&rt.inner));
    // The timer tasks alive: each holds one weak reference.
    let timers = |n: usize| {
        let inner = Arc::clone(&rt.inner);
        async move {
            for _ in 0..100 {
                if Arc::weak_count(&inner) == weak + n {
                    return true;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            false
        }
    };
    let at = Utc::now() + chrono::Duration::hours(2);
    // A due timer cannot consume the arm while a turn lifecycle operation is
    // holding the prompt lock. The person can still replace it during that wait.
    let live = rt.live(&sid).await.unwrap();
    let prompt_guard = live.prompt_lock.lock().await;
    let due = Utc::now() - chrono::Duration::seconds(1);
    rt.set_resume_at(&sid, Some(due)).await.unwrap();
    let consumed = tokio::time::timeout(Duration::from_millis(200), async {
        loop {
            if super::usage_hook::resume_at::resume_at_of(&rt.get(&sid).await.unwrap()).is_none() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    assert!(
        consumed.is_err(),
        "timer consumed an arm while turn admission was locked"
    );
    rt.set_resume_at(&sid, Some(at)).await.unwrap();
    drop(prompt_guard);
    drop(live);
    rt.set_resume_at(&sid, Some(at + chrono::Duration::minutes(1)))
        .await
        .unwrap();
    assert!(timers(1).await, "the re-armed timer replaced the first");
    assert_eq!(
        Arc::strong_count(&rt.inner),
        strong,
        "no timer holds the runtime"
    );
    rt.set_resume_at(&sid, None).await.unwrap();
    assert!(timers(0).await, "a cancel ends the timer");
    rt.set_resume_at(&sid, Some(at)).await.unwrap();
    assert!(timers(1).await);
    let closed = rt.close(&sid).await.unwrap();
    assert!(timers(0).await, "a close ends the timer");
    let disarmed = |s: &RuntimeSession| {
        s.meta
            .as_ref()
            .is_none_or(|m| m.get(otto_core::agent_runtime::RESUME_AT).is_none())
    };
    assert!(disarmed(&closed));
    assert!(disarmed(&rt.repo().get(&sid).await.unwrap().session));
    assert!(matches!(
        rt.set_resume_at(&sid, Some(at)).await,
        Err(otto_core::Error::Conflict(_))
    ));
    // Previous builds could persist the timer after close. Reopening that
    // row must discard it too, so the UI never shows an inactive timer.
    rt.repo()
        .patch_meta(&sid, &serde_json::json!({"resume_at": at}))
        .await
        .unwrap();
    let reopened = rt.reopen_dormant(&sid).await.unwrap();
    assert!(disarmed(&reopened));
    assert!(disarmed(&rt.repo().get(&sid).await.unwrap().session));
}

/// Review R3-001: startup's re-arm reads the stored time under the timers'
/// lock, so a resume the person sets meanwhile (under that lock, as
/// `set_resume_at` does) is not replaced by the stale one.
#[tokio::test]
async fn a_resume_set_while_startup_re_arms_stays_armed() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap().to_string();
    let host = Arc::new(LibTestHost {
        root: cwd.clone(),
        events: Mutex::new(Vec::new()),
        notify: tokio::sync::Notify::new(),
    });
    let drivers: Arc<dyn DriverFactory> =
        Arc::new(|_| -> Option<Box<dyn StructuredDriver>> { None });
    let rt = AgentRuntime::new(
        AgentRuntimeRepo::new(test_pool().await),
        Arc::clone(&host) as Arc<dyn RuntimeHost>,
        drivers,
        RuntimeConfig {
            attachments_dir: dir.path().join("att"),
            ..RuntimeConfig::default()
        },
    );
    let sid: Id = "resume-timer-test".into();
    rt.inner
        .repo
        .create(otto_state::NewRuntimeSession {
            id: sid.clone(),
            workspace_id: "w1".into(),
            provider: RuntimeProvider::Codex,
            title: "T".into(),
            cwd,
            model: None,
            access_mode: RuntimeAccessMode::FullAccess,
            created_by: "u1".into(),
            parent_id: None,
            meta: None,
        })
        .await
        .unwrap();
    let meta = |t: chrono::DateTime<Utc>| {
        serde_json::Map::from_iter([(
            otto_core::agent_runtime::RESUME_AT.to_string(),
            t.to_rfc3339().into(),
        )])
    };
    let stale = Utc::now() - chrono::Duration::minutes(1);
    rt.update_thread_meta(&sid, meta(stale)).await.unwrap();
    let mut timers = rt.inner.resume_timers.lock().await;
    rt.arm_resumes();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let later = Utc::now() + chrono::Duration::hours(2);
    rt.update_thread_meta(&sid, meta(later)).await.unwrap();
    let person = tokio::spawn(tokio::time::sleep(Duration::from_secs(7200)));
    timers.insert(sid.clone(), person.abort_handle());
    drop(timers);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let armed = rt.inner.resume_timers.lock().await;
    assert!(
        armed.get(&sid).is_some_and(|t| !t.is_finished()),
        "the later resume stays armed"
    );
}

#[tokio::test]
async fn indexed_history_matches_live_pages_without_hydration_on_read_or_seen() {
    use otto_core::agent_runtime::RuntimeReplay;
    use otto_state::RuntimeEntityRow;
    use serde_json::json;
    let (_dir, host, rt, s) = dormant_thread().await;
    let mut rows = vec![];
    // Skip every second ordinal. Older count is a cardinality, not oldest - 1.
    for n in 2..=300u64 {
        let tid = format!("t{n}");
        rows.push(RuntimeEntityRow {
            kind: "turn".into(),
            entity_id: tid.clone(),
            sequence: n * 2 + 5000,
            payload: json!({"id":tid,"ordinal":n*2,"status":"completed"}),
        });
        rows.push(RuntimeEntityRow {
            kind: "turn_item".into(),
            entity_id: format!("a{n}"),
            sequence: n*2+5001,
            payload: json!({"id":format!("a{n}"),"ordinal":n+20,"turn_id":tid,
                "status":"completed","updated_at":Utc::now(),"type":"assistant_message","message_id":tid,
                "streaming":false,"text":"שלום 🌍\n".repeat(5)}),
        });
    }
    rt.repo().upsert_entities(&s.id, &rows).await.unwrap();
    let page = rt
        .repo()
        .history_window(&s.id, None, 21)
        .await
        .unwrap()
        .expect("simple history stays indexed");
    assert_eq!(page.1, 279);
    assert!(page.0.len() < 50);
    let all = super::Projection::load_raw(rt.repo().raw_entities(&s.id).await.unwrap());
    let last = rt.repo().get(&s.id).await.unwrap().seq_reserved;
    for before in [None, Some(1), Some(23), Some(205), Some(599)] {
        let got = rt
            .replay_paged_opts(&s.id, 0, Some(20), before, Some(20), true, Some(100))
            .await
            .unwrap();
        let expected = match before {
            Some(ord) => all.snapshot_before_with_lines(ord, 20, true, Some(100)),
            None => all.snapshot_tail_with_lines(20, true, Some(100)),
        };
        assert_eq!(
            got,
            RuntimeReplay::Snapshot {
                snapshot_sequence: last,
                snapshot: Box::new(expected)
            }
        );
        assert!(!rt.inner.live.contains_key(&s.id));
    }
    let patch = json!({"thread_seen_at":"2026-12-12T12:00:00Z"});
    let updated = rt
        .update_thread_meta(&s.id, patch.as_object().unwrap().clone())
        .await
        .unwrap();
    assert!(!rt.inner.live.contains_key(&s.id));
    assert_eq!(updated.last_sequence, last + 1);
    let ev = host.events.lock().unwrap().last().unwrap().clone();
    assert_eq!(ev.sequence, updated.last_sequence);
    let RuntimeReplay::Snapshot {
        snapshot,
        snapshot_sequence,
    } = rt
        .replay_paged_opts(&s.id, last, Some(20), None, None, true, None)
        .await
        .unwrap()
    else {
        panic!("missing missed event snapshot")
    };
    assert_eq!(snapshot_sequence, updated.last_sequence);
    assert_eq!(snapshot.provider_session.unwrap().thread, Some(patch));
    // Turnless notices are distributed using prefix maxima by the full projection.
    let mut notice = rows[1].clone();
    notice.payload["turn_id"] = json!(null);
    notice.sequence = last + 2;
    rt.repo().upsert_entities(&s.id, &[notice]).await.unwrap();
    assert!(rt
        .repo()
        .history_window(&s.id, None, 21)
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn queued_child_answer_waits_for_a_person_when_the_parent_is_stopped() {
    let (_dir, _host, rt, s) = dormant_thread().await;
    rt.queue_wake(&s.id, &"child".into(), &"turn".into(), "reply".into())
        .await
        .unwrap();
    let live = rt.live(&s.id).await.unwrap();
    let st = live.lock();
    assert!(st.proc.is_none(), "a child started a stopped agent");
    assert_eq!(st.proj.queue.len(), 1);
    assert_eq!(st.proj.queue[0].req.text, "reply");
}

#[tokio::test]
async fn queued_attachments_above_the_event_backlog_cap_are_durable() {
    let (_dir, _host, rt, s) = dormant_thread().await;
    let live = rt.live(&s.id).await.unwrap();
    let mut req = RuntimePromptReq::of("scan");
    req.images.push(otto_core::agent_runtime::PromptImage {
        name: Some("image.png".into()),
        mime: "image/png".into(),
        data_base64: "A".repeat(16 * 1024 * 1024),
    });
    super::admission::check_queue_room(&[], &req).unwrap();
    {
        let mut st = live.lock();
        st.proj.queue.push(super::QueuedRecord {
            id: "qid".into(),
            req: Arc::new(req),
            created_at: Utc::now(),
            error: None,
            wake: None,
            depends_on: Vec::new(),
            submission_id: None,
        });
        super::emit_queue(&rt.inner, &live, &mut st);
    }
    rt.flush_result(&s.id).await.unwrap();
    let rows = rt.inner.repo.entities(&s.id).await.unwrap();
    let q = rows.iter().find(|row| row.kind == super::K_QUEUE).unwrap();
    assert_eq!(q.payload[0]["req"]["images"][0]["name"], "image.png");
}

#[tokio::test]
async fn queue_recovery_holds_an_uncertain_dispatch_until_explicit_retry() {
    use otto_core::agent_runtime::PromptDelivery;
    let (_dir, host, rt, s) = dormant_thread().await;
    let live = rt.live(&s.id).await.unwrap();
    {
        let _prompt = live.prompt_lock.lock().await;
        {
            let mut st = live.lock();
            for id in ["uncertain", "next"] {
                st.proj.queue.push(super::QueuedRecord {
                    id: id.into(),
                    req: Arc::new(RuntimePromptReq::of(id)),
                    created_at: Utc::now(),
                    error: None,
                    wake: None,
                    depends_on: Vec::new(),
                    submission_id: None,
                });
            }
            super::emit_queue(&rt.inner, &live, &mut st);
        }
        super::drain::claim(&live, "uncertain").await.unwrap();
        assert!(
            live.lock().proj.queue[0].error.is_none(),
            "no false error for a connected client"
        );
    }
    // Simulate loss of the daemon with only the pre-write marker durable.
    let reboot = AgentRuntime::new(
        rt.inner.repo.clone(),
        Arc::clone(&rt.inner.host),
        Arc::clone(&rt.inner.drivers),
        rt.inner.config.clone(),
    );
    drop(live);
    drop(rt);
    reboot.recover().await.unwrap();
    wait_terminals(&host, 2).await;
    let recovered = reboot.live(&s.id).await.unwrap();
    {
        let st = recovered.lock();
        assert_eq!(st.proj.queue.len(), 1);
        assert_eq!(st.proj.queue[0].id, "uncertain");
        assert!(st.proj.queue[0]
            .error
            .as_deref()
            .is_some_and(|e| e.contains("before retrying")));
    }
    reboot
        .deliver_queued(&s.id, "uncertain", PromptDelivery::Queue)
        .await
        .unwrap();
    wait_terminals(&host, 3).await;
    assert!(recovered.lock().proj.queue.is_empty());
    reboot.shutdown().await;
}

#[tokio::test]
async fn spend_policy_rechecks_dormant_prompts_before_respawning() {
    let (_dir, _host, rt, session) = dormant_thread().await;
    rt.set_spend_check(Arc::new(|workspace, provider| {
        assert_eq!((workspace, provider), ("w1", "claude"));
        Box::pin(async { Err(otto_core::Error::Invalid("spend cap".into())) })
    }));
    let result = rt.prompt(&session.id, "new work").await;
    assert!(matches!(result, Err(otto_core::Error::Invalid(m)) if m == "spend cap"));
    assert_eq!(rt.turn_ordinal(&session.id).await.unwrap(), 1);
}

#[tokio::test]
async fn queue_dependencies_hold_verify_across_failure_and_restart_while_independent_question_runs()
{
    use otto_core::agent_runtime::PromptDelivery;
    let (_dir, host, rt, s) = dormant_thread().await;
    let live = rt.live(&s.id).await.unwrap();
    {
        let _prompt = live.prompt_lock.lock().await;
        {
            let mut st = live.lock();
            st.proj.queue.push(super::QueuedRecord {
                id: "create".into(),
                req: Arc::new(RuntimePromptReq::of("create")),
                created_at: Utc::now(),
                error: None,
                wake: None,
                depends_on: Vec::new(),
                submission_id: Some("sub-create".into()),
            });
            st.proj.queue.push(super::QueuedRecord {
                id: "verify".into(),
                req: Arc::new(RuntimePromptReq::of("verify")),
                created_at: Utc::now(),
                error: None,
                wake: None,
                depends_on: vec!["create".into()],
                submission_id: Some("sub-verify".into()),
            });
            st.proj.queue.push(super::QueuedRecord {
                id: "question".into(),
                req: Arc::new(RuntimePromptReq::of("question")),
                created_at: Utc::now(),
                error: None,
                wake: None,
                depends_on: Vec::new(),
                submission_id: Some("sub-question".into()),
            });
            super::emit_queue(&rt.inner, &live, &mut st);
        }
        // Claim `create` so simulating a crash/disconnect marks `create` failed on reboot.
        super::drain::claim(&live, "create").await.unwrap();
    }

    // Simulate disconnect / daemon restart: `create` is recovered in failed state,
    // `question` (independent) drains and runs, while `verify` (depends_on: ["create"])
    // MUST stay held in the queue!
    let reboot = AgentRuntime::new(
        rt.inner.repo.clone(),
        Arc::clone(&rt.inner.host),
        Arc::clone(&rt.inner.drivers),
        rt.inner.config.clone(),
    );
    drop(live);
    drop(rt);
    reboot.recover().await.unwrap();
    wait_terminals(&host, 2).await;

    let recovered = reboot.live(&s.id).await.unwrap();
    {
        let st = recovered.lock();
        let ids: Vec<&str> = st.proj.queue.iter().map(|q| q.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["create", "verify"],
            "independent question must run while verify stays held behind failed create"
        );
        assert!(st.proj.queue[0].error.is_some());
        assert_eq!(st.proj.queue[1].depends_on, vec!["create".to_string()]);
    }

    // Direct delivery of `verify` is refused while `create` has not succeeded.
    assert!(reboot
        .deliver_queued(&s.id, "verify", PromptDelivery::Queue)
        .await
        .is_err());

    // Authoritative submission_status reports queued for verify and not_found for unknown.
    let v_status = reboot.submission_status(&s.id, "sub-verify").await.unwrap();
    assert_eq!(v_status.status, "queued");
    assert_eq!(v_status.queued_id.as_deref(), Some("verify"));
    let missing = reboot
        .submission_status(&s.id, "sub-missing")
        .await
        .unwrap();
    assert_eq!(missing.status, "not_found");

    // Retrying `create` lets `create` succeed, which unblocks `verify` to drain next!
    reboot
        .deliver_queued(&s.id, "create", PromptDelivery::Queue)
        .await
        .unwrap();
    wait_terminals(&host, 4).await;
    assert!(
        recovered.lock().proj.queue.is_empty(),
        "once create succeeds, verify drains cleanly"
    );
    reboot.shutdown().await;
}
