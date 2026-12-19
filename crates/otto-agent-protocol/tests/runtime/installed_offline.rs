//! Opt-in tests against installed clients with a local model fixture. The
//! wrapper runs each CLI with a new profile under Seatbelt. No login needed.
//! cargo test -p otto-agent-protocol --test it installed_offline -- --ignored
use super::*;

struct Offline(Arc<TestHost>);

#[async_trait::async_trait]
impl RuntimeHost for Offline {
    fn teaches_delegation(&self) -> bool {
        true
    }
    async fn workspace(&self, id: &Id) -> Result<Workspace> {
        self.0.workspace(id).await
    }
    async fn sandboxed(&self, _: &RuntimeSession) -> bool {
        true
    }
    async fn prepare_spawn(
        &self,
        _: &Workspace,
        s: &RuntimeSession,
        spec: &mut LaunchSpec,
        _: McpDelivery,
    ) -> Result<Vec<McpServerDef>> {
        assert_eq!(spec.program, s.provider.as_str());
        let wrapper = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/runtime/installed_offline.py"
        );
        spec.args.splice(
            0..0,
            [
                "-I".to_string(),
                wrapper.to_string(),
                std::mem::replace(&mut spec.program, "/usr/bin/python3".into()),
            ],
        );
        spec.args.append(&mut spec.tail_args);
        Ok(Vec::new())
    }
    fn publish(&self, session: &RuntimeSession, event: Arc<RuntimeEvent>) {
        self.0.publish(session, event);
    }
}

async fn check(provider: RuntimeProvider, model: &str) {
    let dir = tempfile::Builder::new()
        .prefix("otto-offline-")
        .tempdir_in("/private/tmp")
        .unwrap();
    let checkout = dir.path().join("workspace");
    std::fs::create_dir(&checkout).unwrap();
    let cwd = checkout.to_str().unwrap();
    let host = TestHost::new(cwd, false);
    let rt = AgentRuntime::new(
        AgentRuntimeRepo::new(pool().await),
        Arc::new(Offline(host.clone())),
        otto_agent_protocol::default_drivers(),
        RuntimeConfig {
            attachments_dir: dir.path().join("attachments"),
            ..RuntimeConfig::default()
        },
    );
    let session = rt
        .create(
            &"u1".into(),
            &"w1".into(),
            CreateRuntimeSessionReq {
                title_auto: false,
                provider: Some(provider),
                cwd: Some(cwd.into()),
                title: None,
                model: Some(model.into()),
                access_mode: Some(RuntimeAccessMode::ApprovalRequired),
                meta: None,
            },
        )
        .await
        .unwrap();
    // Each answer needs every earlier message in order, including the
    // assistant replies. Send again as soon as Otto marks the turn done.
    for (question, expected) in [
        ("otto_first_λ", "echo_one"),
        ("otto_follow_π", "echo_two"),
        ("otto_third_δ", "echo_three"),
    ] {
        let sent = rt.prompt(&session.id, question).await.unwrap();
        let result = host
            .wait(|e| {
                matches!(&e.body, RuntimeEventBody::TurnTerminal { turn_id, .. }
                    if turn_id == &sent.turn_id)
            })
            .await;
        if terminal(&result) != Some(TurnTerminalStatus::Completed) {
            rt.shutdown().await;
            panic!("{provider:?} did not complete: {:?}", result.body);
        }
        let reply: String = host
            .items()
            .into_iter()
            .filter(|i| i.turn_id.as_ref() == Some(&sent.turn_id))
            .filter_map(|i| match i.kind {
                TurnItemKind::AssistantMessage { text, .. } => Some(text),
                _ => None,
            })
            .collect();
        if reply.trim() != expected {
            rt.shutdown().await;
            panic!("{provider:?} expected {expected}, got {reply:?}");
        }
    }
    rt.shutdown().await;
}

#[tokio::test]
#[ignore = "requires a local Codex installation and sandbox-exec"]
async fn codex() {
    check(RuntimeProvider::Codex, "gpt-5.4").await;
}

#[tokio::test]
#[ignore = "requires a local Claude Code installation and sandbox-exec"]
async fn claude() {
    check(RuntimeProvider::Claude, "claude-sonnet-4-6").await;
}

#[tokio::test]
#[ignore = "requires a local Pi installation and sandbox-exec"]
async fn pi() {
    check(RuntimeProvider::Pi, "fixture/local").await;
}

#[tokio::test]
#[ignore = "requires a local OpenCode installation and sandbox-exec"]
async fn opencode() {
    check(RuntimeProvider::Opencode, "fixture/local").await;
}

#[tokio::test]
#[ignore = "requires a local Gemini CLI installation and sandbox-exec"]
async fn gemini() {
    check(RuntimeProvider::Gemini, "gemini-2.5-flash").await;
}
