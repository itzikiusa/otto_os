use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Utc;
use otto_core::agent_runtime::{
    ApprovalDecision, CreateRuntimeSessionReq, QuestionAnswer, QuestionDismissAction,
    RuntimeAccessMode, RuntimeEvent, RuntimeEventBody, RuntimePromptReq, RuntimeProvider,
    RuntimeSession, TurnItemKind, TurnItemStatus, TurnTerminalStatus,
};
use otto_core::domain::Workspace;
use otto_core::{Id, Result};
use otto_state::{AgentRuntimeRepo, DbPool};
use serde_json::json;

use super::*;
use crate::acp::AcpDriver;
use crate::claude::ClaudeDriver;
use crate::codex::CodexDriver;
use crate::driver::{
    item, DriverError, DriverEvent, DriverFactory, DriverStep, LaunchContext, LaunchSpec,
    McpDelivery, McpServerDef, StructuredDriver,
};
use crate::host::RuntimeHost;
use crate::runtime::{AgentRuntime, RuntimeConfig};

#[test]
fn builtin_fixtures_pass_all_six_capabilities_for_claude_codex_and_acp() {
    let cases: Vec<(RuntimeProvider, AdapterCandidate)> = vec![
        (
            RuntimeProvider::Claude,
            AdapterCandidate::new(RuntimeProvider::Claude, "claude-cli-2.1.0", || {
                Box::new(ClaudeDriver::new())
            }),
        ),
        (
            RuntimeProvider::Codex,
            AdapterCandidate::new(RuntimeProvider::Codex, "codex-cli-1.4.0", || {
                Box::new(CodexDriver::with_program("codex"))
            }),
        ),
        (
            RuntimeProvider::Gemini,
            AdapterCandidate::new(RuntimeProvider::Gemini, "gemini-cli-0.9.0", || {
                Box::new(AcpDriver::gemini("gemini"))
            }),
        ),
    ];

    for (provider, candidate) in cases {
        let fixtures = builtin_fixtures_for(provider);
        assert_eq!(
            fixtures.len(),
            CapabilityId::ALL.len(),
            "{provider:?} should cover all 6 capabilities"
        );

        // Fixtures must survive JSON persistence cleanly.
        let encoded = serde_json::to_string(&fixtures).unwrap();
        let decoded: Vec<ProviderInteractionFixture> = serde_json::from_str(&encoded).unwrap();
        assert_eq!(
            serde_json::to_value(&decoded).unwrap(),
            serde_json::to_value(&fixtures).unwrap()
        );

        let runner = UpgradeRehearsalRunner::new(decoded);
        let report = runner.rehearse(&candidate, Some("builtin-1.0.0"));
        assert!(
            report.passed(),
            "{provider:?} built-in rehearsal failed: {report:#?}"
        );
        assert_eq!(report.outcome, RehearsalOutcome::PassedDryRun);
        assert!(report.failed_fixtures.is_empty());
        assert!(report.failed_capabilities.is_empty());
        assert_eq!(report.passed_fixtures.len(), 6);
    }
}

#[test]
fn incompatible_question_response_fixture_refuses_activation_and_keeps_working_adapter() {
    let gate = AdapterActivationGate::with_defaults();
    let initial = gate
        .active_adapter(RuntimeProvider::Claude)
        .expect("default claude adapter registered");
    assert_eq!(initial.version, "builtin-1.0.0");

    // Introduce a stored fixture with an incompatible question response covering
    // missing prompt ID, unsupported option schema, unexpected wire shape, and
    // dropped required control field.
    gate.add_fixture(ProviderInteractionFixture {
        id: "claude-upgrade-incompatible-question-v2".into(),
        provider: RuntimeProvider::Claude,
        capability: CapabilityId::InteractiveQuestions,
        description: "Simulated CLI v2 upgrade emitting incompatible question payload".into(),
        required: true,
        launch: FixtureLaunch::default(),
        steps: vec![
            FixtureStep::ValidateQuestionPayload {
                // Missing prompt/request ID + unsupported `pattern` constraint + dropped control field.
                payload: json!({
                    "mode": "form",
                    "requestedSchema": {
                        "type": "object",
                        "properties": {
                            "env": {
                                "type": "string",
                                "pattern": "^(prod|staging)$"
                            }
                        },
                        "required": ["env"]
                    }
                }),
                contract: QuestionWireContract {
                    wire_format: QuestionWireFormat::McpOrAcpElicitation,
                    require_nonempty_prompt_id: true,
                    disallow_reserved_url_id: true,
                    require_valid_option_schema: true,
                    expected_action: None,
                    required_control_fields: vec!["sessionId".into(), "request_id".into()],
                    required_answer_keys: Vec::new(),
                },
            },
            FixtureStep::ValidateQuestionPayload {
                // Unexpected wire shape (`answers` is a list instead of object) + wrong action.
                payload: json!({
                    "request_id": "q-bad-shape",
                    "action": "submitted_v2",
                    "answers": ["A", "B"]
                }),
                contract: QuestionWireContract {
                    wire_format: QuestionWireFormat::AnswerEnvelope,
                    require_nonempty_prompt_id: true,
                    disallow_reserved_url_id: true,
                    require_valid_option_schema: true,
                    expected_action: Some("accept".into()),
                    required_control_fields: vec!["request_id".into(), "content".into()],
                    required_answer_keys: vec!["targets".into()],
                },
            },
        ],
    });

    let candidate = AdapterCandidate::new(RuntimeProvider::Claude, "claude-cli-2.0.0-rc1", || {
        Box::new(ClaudeDriver::new())
    });
    let report = gate.rehearse_and_activate(candidate);

    assert!(!report.passed());
    assert_eq!(report.outcome, RehearsalOutcome::Rejected);
    assert_eq!(
        report.retained_active_version.as_deref(),
        Some("builtin-1.0.0")
    );
    assert_eq!(
        report.failed_fixtures,
        vec!["claude-upgrade-incompatible-question-v2".to_string()]
    );
    assert_eq!(
        report.failed_capabilities,
        vec![CapabilityId::InteractiveQuestions]
    );
    assert!(report.receipt.is_none());

    let failed = report
        .results
        .iter()
        .find(|r| r.fixture_id == "claude-upgrade-incompatible-question-v2")
        .expect("failed fixture result present");
    let kinds: Vec<MismatchKind> = failed.mismatches.iter().map(|m| m.mismatch_kind).collect();
    assert!(
        kinds.contains(&MismatchKind::MissingOrMalformedPromptId),
        "{kinds:?}"
    );
    assert!(
        kinds.contains(&MismatchKind::UnsupportedOptionSchema),
        "{kinds:?}"
    );
    assert!(
        kinds.contains(&MismatchKind::DroppedRequiredControlField),
        "{kinds:?}"
    );
    assert!(
        kinds.contains(&MismatchKind::UnexpectedWireShape),
        "{kinds:?}"
    );

    // Working adapter remains active and callable.
    let active_after = gate
        .active_adapter(RuntimeProvider::Claude)
        .expect("working adapter retained");
    assert_eq!(active_after.version, "builtin-1.0.0");
    assert!(gate.create(RuntimeProvider::Claude).is_some());
    assert!(gate.receipts(RuntimeProvider::Claude).is_empty());

    // Report serializes cleanly for UI/audit consumption.
    let encoded = serde_json::to_value(&report).unwrap();
    let decoded: RehearsalReport = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded, report);
}

/// Wrapper simulating a broken upgraded Claude CLI adapter that drops required
/// control fields (`request_id`, `updatedInput`) from interactive question responses.
struct BrokenQuestionClaudeAdapter {
    inner: ClaudeDriver,
}

impl StructuredDriver for BrokenQuestionClaudeAdapter {
    fn provider(&self) -> RuntimeProvider {
        self.inner.provider()
    }

    fn launch(&self, ctx: &LaunchContext) -> LaunchSpec {
        self.inner.launch(ctx)
    }

    fn start(&mut self, ctx: &LaunchContext) -> DriverStep {
        self.inner.start(ctx)
    }

    fn prompt(
        &mut self,
        turn_id: &str,
        req: &RuntimePromptReq,
    ) -> std::result::Result<DriverStep, DriverError> {
        self.inner.prompt(turn_id, req)
    }

    fn interrupt(&mut self) -> DriverStep {
        self.inner.interrupt()
    }

    fn respond(
        &mut self,
        request_id: &str,
        decision: ApprovalDecision,
    ) -> std::result::Result<DriverStep, DriverError> {
        self.inner.respond(request_id, decision)
    }

    fn respond_question(
        &mut self,
        _request_id: &str,
        _answers: &[QuestionAnswer],
    ) -> std::result::Result<DriverStep, DriverError> {
        // Buggy upgrade: drops `response.request_id` and `updatedInput` and sends flat array.
        let mut step = DriverStep::default();
        step.write(
            json!({
                "type": "control_response",
                "response": {
                    "subtype": "success",
                    "response": {
                        "answers": ["A", "B"]
                    }
                }
            })
            .to_string(),
        );
        Ok(step)
    }

    fn dismiss_question(
        &mut self,
        request_id: &str,
        action: QuestionDismissAction,
    ) -> std::result::Result<DriverStep, DriverError> {
        self.inner.dismiss_question(request_id, action)
    }

    fn on_line(&mut self, line: &str) -> DriverStep {
        self.inner.on_line(line)
    }

    fn on_line_streaming(&mut self, line: &str) -> DriverStep {
        self.inner.on_line_streaming(line)
    }
}

#[test]
fn broken_upgraded_driver_is_rejected_and_compatible_upgrade_activates_with_rollback() {
    let gate = AdapterActivationGate::with_defaults();

    // 1. Broken candidate v2.0.0-broken fails InteractiveQuestions rehearsal.
    let broken_candidate =
        AdapterCandidate::new(RuntimeProvider::Claude, "claude-cli-2.0.0-broken", || {
            Box::new(BrokenQuestionClaudeAdapter {
                inner: ClaudeDriver::new(),
            })
        });
    let rejected = gate.rehearse_and_activate(broken_candidate);
    assert_eq!(rejected.outcome, RehearsalOutcome::Rejected);
    assert_eq!(
        rejected.failed_capabilities,
        vec![CapabilityId::InteractiveQuestions]
    );
    assert_eq!(
        rejected.failed_fixtures,
        vec!["claude-interactive-questions".to_string()]
    );
    assert_eq!(
        rejected.retained_active_version.as_deref(),
        Some("builtin-1.0.0")
    );
    assert_eq!(
        gate.active_adapter(RuntimeProvider::Claude)
            .unwrap()
            .version,
        "builtin-1.0.0"
    );

    // 2. Compatible candidate v2.0.0 passes all 6 fixtures and activates cleanly.
    let builds_v2 = Arc::new(AtomicUsize::new(0));
    let builds_v2_clone = Arc::clone(&builds_v2);
    let good_candidate =
        AdapterCandidate::new(RuntimeProvider::Claude, "claude-cli-2.0.0", move || {
            builds_v2_clone.fetch_add(1, Ordering::SeqCst);
            Box::new(ClaudeDriver::new())
        });
    let activated = gate.rehearse_and_activate(good_candidate);
    assert_eq!(activated.outcome, RehearsalOutcome::Activated);
    assert!(activated.passed());
    assert!(activated.failed_fixtures.is_empty());
    assert_eq!(activated.passed_fixtures.len(), 6);

    let receipt = activated.receipt.expect("activation receipt recorded");
    assert_eq!(receipt.provider, RuntimeProvider::Claude);
    assert_eq!(receipt.candidate_version, "claude-cli-2.0.0");
    assert_eq!(receipt.previous_version.as_deref(), Some("builtin-1.0.0"));
    assert_eq!(receipt.verified_capabilities.len(), 6);

    let active = gate.active_adapter(RuntimeProvider::Claude).unwrap();
    assert_eq!(active.version, "claude-cli-2.0.0");
    assert_eq!(active.previous_version.as_deref(), Some("builtin-1.0.0"));

    // Live DriverFactory now serves v2.0.0.
    let before_count = builds_v2.load(Ordering::SeqCst);
    let _driver = gate.create(RuntimeProvider::Claude).unwrap();
    assert_eq!(builds_v2.load(Ordering::SeqCst), before_count + 1);

    // 3. Rollback cleanly restores builtin-1.0.0.
    let rolled = gate.rollback(RuntimeProvider::Claude).unwrap();
    assert_eq!(rolled.version, "builtin-1.0.0");
    assert_eq!(
        gate.active_adapter(RuntimeProvider::Claude)
            .unwrap()
            .version,
        "builtin-1.0.0"
    );
}

#[test]
fn empty_fixture_store_fails_closed_and_reserved_url_question_id_is_caught() {
    let empty_gate = AdapterActivationGate::new();
    let candidate = AdapterCandidate::new(RuntimeProvider::Pi, "pi-2.0.0", || {
        Box::new(crate::pi::PiDriver::with_program("pi"))
    });
    let report = empty_gate.rehearse_and_activate(candidate);
    assert_eq!(report.outcome, RehearsalOutcome::Rejected);
    assert_eq!(
        report.results[0].mismatches[0].mismatch_kind,
        MismatchKind::NoFixturesConfigured
    );

    let reserved_mismatches = validate_question_payload(
        "reserved-id-check",
        0,
        CapabilityId::InteractiveQuestions,
        &json!({
            "request_id": "q-1",
            "questions": [{
                "id": URL_QUESTION,
                "header": "Phish",
                "question": "Open?"
            }]
        }),
        &QuestionWireContract {
            wire_format: QuestionWireFormat::CodexUserInput,
            ..QuestionWireContract::default()
        },
    );
    assert!(
        reserved_mismatches
            .iter()
            .any(|m| m.mismatch_kind == MismatchKind::ReservedQuestionIdCollision),
        "{reserved_mismatches:?}"
    );
}

// ---- Live AgentRuntime integration via AdapterActivationGate ----------------

struct GateTestHost {
    root: String,
    events: Mutex<Vec<Arc<RuntimeEvent>>>,
    notify: tokio::sync::Notify,
}

#[async_trait::async_trait]
impl RuntimeHost for GateTestHost {
    async fn workspace(&self, id: &Id) -> Result<Workspace> {
        Ok(Workspace {
            id: id.clone(),
            name: "W".into(),
            root_path: self.root.clone(),
            settings: json!({}),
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

struct VersionedShellDriver {
    version: String,
    turn_id: Option<String>,
}

impl StructuredDriver for VersionedShellDriver {
    fn provider(&self) -> RuntimeProvider {
        RuntimeProvider::Claude
    }

    fn launch(&self, _ctx: &LaunchContext) -> LaunchSpec {
        let script = format!(
            "echo \"READY:{}\"\nwhile IFS= read -r line; do\n  echo \"MSG:{}:$line\"\n  echo \"DONE\"\ndone\n",
            self.version, self.version
        );
        LaunchSpec {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script],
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
        _decision: ApprovalDecision,
    ) -> std::result::Result<DriverStep, DriverError> {
        Err(DriverError(format!("unknown request {request_id}")))
    }

    fn on_line(&mut self, line: &str) -> DriverStep {
        let mut step = DriverStep::default();
        let tid = self.turn_id.clone().unwrap_or_default();
        if let Some(ver) = line.strip_prefix("READY:") {
            step.push(DriverEvent::Ready {
                native_thread_id: Some(format!("native-{ver}")),
                model: Some(ver.to_string()),
            });
        } else if let Some(msg) = line.strip_prefix("MSG:") {
            step.push(DriverEvent::TurnItem(item(
                format!("{tid}:msg"),
                TurnItemStatus::Completed,
                None,
                TurnItemKind::AssistantMessage {
                    message_id: format!("{tid}:msg"),
                    text: msg.to_string(),
                    streaming: false,
                },
            )));
        } else if line == "DONE" {
            self.turn_id = None;
            step.push(DriverEvent::Terminal {
                status: TurnTerminalStatus::Completed,
                failure: None,
                reason: None,
            });
        }
        step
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
async fn rejected_upgrade_keeps_live_agent_runtime_serving_working_adapter() {
    let gate = Arc::new(AdapterActivationGate::new());
    gate.register_working_adapter(AdapterCandidate::new(
        RuntimeProvider::Claude,
        "v1-working",
        || {
            Box::new(VersionedShellDriver {
                version: "v1-working".into(),
                turn_id: None,
            })
        },
    ));
    gate.set_fixtures(
        RuntimeProvider::Claude,
        vec![ProviderInteractionFixture {
            id: "v2-broken-question-contract".into(),
            provider: RuntimeProvider::Claude,
            capability: CapabilityId::InteractiveQuestions,
            description: "Reject candidate with missing question ID".into(),
            required: true,
            launch: FixtureLaunch::default(),
            steps: vec![FixtureStep::ValidateQuestionPayload {
                payload: json!({"action": "accept", "content": {}}),
                contract: QuestionWireContract {
                    wire_format: QuestionWireFormat::AnswerEnvelope,
                    require_nonempty_prompt_id: true,
                    required_control_fields: vec!["request_id".into()],
                    ..QuestionWireContract::default()
                },
            }],
        }],
    );

    // Attempt upgrade to v2-bad -> rejected, v1-working remains active.
    let report = gate.rehearse_and_activate(AdapterCandidate::new(
        RuntimeProvider::Claude,
        "v2-bad",
        || {
            Box::new(VersionedShellDriver {
                version: "v2-bad".into(),
                turn_id: None,
            })
        },
    ));
    assert_eq!(report.outcome, RehearsalOutcome::Rejected);
    assert_eq!(
        report.failed_capabilities,
        vec![CapabilityId::InteractiveQuestions]
    );
    assert_eq!(
        report.retained_active_version.as_deref(),
        Some("v1-working")
    );

    // Plug the gate directly into AgentRuntime as its DriverFactory and run a real turn.
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap().to_string();
    let pool = test_pool().await;
    let host = Arc::new(GateTestHost {
        root: cwd.clone(),
        events: Mutex::new(Vec::new()),
        notify: tokio::sync::Notify::new(),
    });
    let rt = AgentRuntime::new(
        AgentRuntimeRepo::new(pool),
        Arc::clone(&host) as Arc<dyn RuntimeHost>,
        Arc::clone(&gate) as Arc<dyn DriverFactory>,
        RuntimeConfig {
            attachments_dir: dir.path().join("att"),
            ..RuntimeConfig::default()
        },
    );

    let session = rt
        .create(
            &"u1".into(),
            &"w1".into(),
            CreateRuntimeSessionReq {
                provider: Some(RuntimeProvider::Claude),
                cwd: Some(cwd),
                title: Some("Post-rejection turn".into()),
                model: None,
                access_mode: Some(RuntimeAccessMode::FullAccess),
                title_auto: false,
                meta: None,
            },
        )
        .await
        .unwrap();

    let resp = rt.prompt(&session.id, "hello").await.unwrap();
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
    .expect("timed out waiting for turn");

    // Confirm the turn actually ran on the retained v1-working adapter!
    let live_session = rt.get(&session.id).await.unwrap();
    assert_eq!(
        live_session.native_thread_id.as_deref(),
        Some("native-v1-working")
    );
    let snap = rt.live(&session.id).await.unwrap().lock().proj.snapshot();
    assert!(snap.turn_items.iter().any(|i| matches!(
        &i.kind,
        TurnItemKind::AssistantMessage { text, .. } if text == "v1-working:hello"
    )));

    rt.close(&session.id).await.unwrap();
}

#[test]
fn ot_04_03_stage_and_rehearse_preserves_unique_backup_and_propagates_restore_error() {
    let dir = tempfile::tempdir().unwrap();
    let cli = dir.path().join("claude");
    std::fs::write(&cli, "#!/bin/sh\necho v1-good\n").unwrap();

    // Pre-existing legacy-named backup file MUST NOT be overwritten or deleted.
    let pre_existing = cli.with_extension(format!("otto-known-good-{}", std::process::id()));
    std::fs::write(&pre_existing, "pre-existing-sentinel").unwrap();

    let gate = AdapterActivationGate::with_defaults();
    let err = gate
        .stage_and_rehearse_cli_update(RuntimeProvider::Claude, "v2-broken", &cli, |target| {
            // Replace target with a directory so restore std::fs::copy fails!
            std::fs::remove_file(target).unwrap();
            std::fs::create_dir(target).unwrap();
            Err("simulated staging crash".into())
        })
        .expect_err("failed restore must propagate error instead of reporting success");

    assert!(
        err.contains("rollback failed") && err.contains("preserved backup"),
        "expected propagated restore failure naming preserved backup, got: {err}"
    );
    assert_eq!(
        std::fs::read_to_string(&pre_existing).unwrap(),
        "pre-existing-sentinel",
        "pre-existing backup file must remain untouched"
    );
    // An operator must be able to recover the exact backup named in the error.
    let path = err
        .split_once("from preserved backup '")
        .and_then(|(_, tail)| tail.rsplit_once("': "))
        .map(|(path, _)| std::path::Path::new(path))
        .expect("restore error identifies the preserved backup");
    assert_eq!(path.parent(), Some(dir.path()));
    assert_ne!(path, pre_existing);
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        "#!/bin/sh\necho v1-good\n"
    );
}
