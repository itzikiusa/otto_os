use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Utc;
use otto_core::agent_runtime::{
    ApprovalDecision, CreateRuntimeSessionReq, ProviderTurnStatus, RuntimeAccessMode, RuntimeEvent,
    RuntimeEventBody, RuntimePromptReq, RuntimeProvider, RuntimeSession, RuntimeSessionStatus,
    TurnItemKind, TurnItemStatus, TurnTerminalStatus,
};
use otto_core::domain::Workspace;
use otto_core::{Error, Id, Result};
use otto_state::{AgentRuntimeRepo, DbPool};
use serde_json::json;

use super::*;
use crate::driver::{
    item, DriverError, DriverEvent, DriverFactory, DriverStep, LaunchContext, LaunchSpec,
    McpDelivery, McpServerDef, StructuredDriver,
};
use crate::host::RuntimeHost;
use crate::runtime::{AgentRuntime, RuntimeConfig};

fn sample_session(provider: RuntimeProvider, meta: Option<Value>) -> RuntimeSession {
    let now = Utc::now();
    RuntimeSession {
        id: "s-1".into(),
        workspace_id: "w-1".into(),
        provider,
        title: "Restricted audit".into(),
        cwd: "/workspace".into(),
        model: Some("claude-sonnet-4".into()),
        effort: Some("high".into()),
        native_thread_id: Some("native-thread-42".into()),
        status: RuntimeSessionStatus::Idle,
        access_mode: RuntimeAccessMode::ApprovalRequired,
        created_by: "u-1".into(),
        created_at: now,
        last_active_at: now,
        last_sequence: 19,
        parent_id: None,
        ui_control: None,
        background_tasks: Vec::new(),
        meta,
        capabilities: RuntimeCapabilities::for_provider(provider),
        title_auto: false,
        last_turn_status: None,
        last_error_class: None,
    }
}

fn sample_preserved(session: &RuntimeSession) -> PreservedConversationState {
    PreservedConversationState {
        session_id: session.id.clone(),
        provider: session.provider,
        provider_slug: session.provider_slug().to_string(),
        native_thread_id: session.native_thread_id.clone(),
        last_turn_id: Some("turn-1".into()),
        last_turn_ordinal: 1,
        last_sequence: session.last_sequence,
        resumable: true,
    }
}

#[test]
fn restricted_task_to_incompatible_adapter_reports_every_unmet_control_and_suggests_compatible() {
    let meta = json!({
        "sandbox_required": true,
        "read_only": true,
        "mcp_profiles": ["db-readonly", "audit"],
        "network_profile_id": "prod-vpn",
        "structured_questions_required": true,
        "effort_lock": "high"
    });
    let session = sample_session(RuntimeProvider::Claude, Some(meta));
    let req = RuntimePromptReq {
        provider: Some("pi".into()),
        plan: true,
        text: "continue review".into(),
        ..Default::default()
    };

    let reqs = extract_control_requirements(&session, &req, true, true);
    let dest = ProviderCapabilities::for_provider(RuntimeProvider::Pi);
    let known = known_adapter_profiles(Vec::new());
    let conflict =
        evaluate_provider_switch_controls(sample_preserved(&session), &dest, &reqs, &known)
            .expect_err("pi cannot honor all restricted task controls");

    assert_eq!(conflict.code, PROVIDER_SWITCH_CONFLICT_CODE);
    assert_eq!(conflict.from_provider, "claude");
    assert_eq!(conflict.to_provider, "pi");
    assert!(conflict.preserved_conversation.resumable);
    assert_eq!(
        conflict.preserved_conversation.native_thread_id.as_deref(),
        Some("native-thread-42")
    );

    let unmet_kinds: Vec<ControlKind> = conflict.unmet_controls.iter().map(|u| u.control).collect();
    assert!(
        unmet_kinds.contains(&ControlKind::ApprovalTrustMode),
        "{unmet_kinds:?}"
    );
    assert!(
        unmet_kinds.contains(&ControlKind::ReadOnlyEnforcement),
        "{unmet_kinds:?}"
    );
    assert!(
        unmet_kinds.contains(&ControlKind::ToolMcpAllowlist),
        "{unmet_kinds:?}"
    );
    assert!(
        unmet_kinds.contains(&ControlKind::NetworkGuard),
        "{unmet_kinds:?}"
    );
    assert!(
        unmet_kinds.contains(&ControlKind::StructuredQuestions),
        "{unmet_kinds:?}"
    );

    // Every unmet entry must carry a clear explanation and support level.
    for u in &conflict.unmet_controls {
        assert!(!u.explanation.is_empty());
        assert!(!u.required_level.is_empty());
        assert_ne!(u.destination_support, ControlSupport::Full);
    }

    // Full-capability adapters supporting plan mode + high effort + MCP + network guard are suggested.
    for expected in ["agy", "claude", "codex", "opencode"] {
        assert!(
            conflict.suggested_adapters.iter().any(|a| a == expected),
            "expected '{expected}' in suggestions: {:?}",
            conflict.suggested_adapters
        );
    }
    assert!(!conflict.suggested_adapters.iter().any(|a| a == "pi"));
    assert!(!conflict.suggested_adapters.iter().any(|a| a == "gemini"));

    // Summary explains conflict and reassures that original conversation stays resumable.
    assert!(conflict.summary.contains("interrupted"));
    assert!(conflict.summary.contains("resumable"));

    // JSON round-trip for UI consumption.
    let serialized = serde_json::to_value(&conflict).unwrap();
    let round_trip: ProviderSwitchConflict = serde_json::from_value(serialized).unwrap();
    assert_eq!(round_trip, *conflict);
}

#[test]
fn sandbox_and_model_lock_and_explicit_required_controls_are_enforced() {
    let meta = json!({
        "model_lock": "claude-sonnet",
        "required_controls": [
            "sandbox_confinement",
            {
                "control": "approval_trust_mode",
                "required_level": "approval-required",
                "reason": "regulatory change control requires human approval"
            }
        ]
    });
    let session = sample_session(RuntimeProvider::Claude, Some(meta));
    let req = RuntimePromptReq::of("switch");
    let reqs = extract_control_requirements(&session, &req, false, false);

    // Custom adapter that drops sandbox confinement and only offers full-access.
    let mut broken = ProviderCapabilities::for_provider(RuntimeProvider::Codex);
    broken.adapter_id = "unconfined-codex".into();
    broken.sandbox_confinement = ControlSupport::Unsupported;
    broken.interactive_approval_gating = ControlSupport::Unsupported;
    broken.approval_modes = vec![RuntimeAccessMode::FullAccess];

    let known = known_adapter_profiles([broken.clone()]);
    let conflict =
        evaluate_provider_switch_controls(sample_preserved(&session), &broken, &reqs, &known)
            .expect_err("unconfined adapter must be rejected");

    let kinds: Vec<ControlKind> = conflict.unmet_controls.iter().map(|u| u.control).collect();
    assert!(kinds.contains(&ControlKind::SandboxConfinement));
    assert!(kinds.contains(&ControlKind::ApprovalTrustMode));
    assert!(kinds.contains(&ControlKind::ModelEffortLock));
    // Only Claude satisfies the `model:claude-sonnet` lock plus sandbox + approvals.
    assert_eq!(conflict.suggested_adapters, vec!["claude".to_string()]);
}

#[test]
fn unrestricted_task_switches_cleanly_across_compatible_providers() {
    let session = sample_session(RuntimeProvider::Claude, None);
    let req = RuntimePromptReq {
        provider: Some("gemini".into()),
        text: "continue".into(),
        ..Default::default()
    };
    let reqs = extract_control_requirements(&session, &req, false, false);
    let dest = ProviderCapabilities::for_provider(RuntimeProvider::Gemini);
    let known = known_adapter_profiles(Vec::new());
    let checked =
        evaluate_provider_switch_controls(sample_preserved(&session), &dest, &reqs, &known)
            .expect("unrestricted task should switch to gemini cleanly");
    assert_eq!(checked.len(), 1);
    assert_eq!(checked[0].control, ControlKind::ApprovalTrustMode);
}

#[test]
fn plan_mode_and_effort_lock_interrupt_switch_to_gemini() {
    let session = sample_session(RuntimeProvider::Claude, None);
    let req = RuntimePromptReq {
        provider: Some("gemini".into()),
        plan: true,
        effort: Some("high".into()),
        text: "analyze safely".into(),
        ..Default::default()
    };
    let reqs = extract_control_requirements(&session, &req, false, false);
    let dest = ProviderCapabilities::for_provider(RuntimeProvider::Gemini);
    let known = known_adapter_profiles(Vec::new());
    let conflict =
        evaluate_provider_switch_controls(sample_preserved(&session), &dest, &reqs, &known)
            .expect_err("gemini lacks plan_mode and effort levels");

    let kinds: Vec<ControlKind> = conflict.unmet_controls.iter().map(|u| u.control).collect();
    assert!(kinds.contains(&ControlKind::ReadOnlyEnforcement));
    assert!(kinds.contains(&ControlKind::ModelEffortLock));
    assert!(conflict.suggested_adapters.iter().any(|a| a == "codex"));
}

// ---- Live AgentRuntime tests (OT-04.02 end-to-end verification) ------------

struct ControlTestHost {
    root: String,
    sandboxed: bool,
    network_guard: bool,
    events: Mutex<Vec<Arc<RuntimeEvent>>>,
    notify: tokio::sync::Notify,
}

#[async_trait::async_trait]
impl RuntimeHost for ControlTestHost {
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
        self.sandboxed
    }

    fn network_profile_active(&self, _s: &RuntimeSession) -> bool {
        self.network_guard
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

struct EchoShellDriver {
    provider: RuntimeProvider,
    native_id: String,
    turn_id: Option<String>,
}

impl StructuredDriver for EchoShellDriver {
    fn provider(&self) -> RuntimeProvider {
        self.provider
    }

    fn launch(&self, _ctx: &LaunchContext) -> LaunchSpec {
        let script = format!(
            "echo \"READY:{}\"\nwhile IFS= read -r line; do\n  echo \"MSG:echo:$line\"\n  echo \"DONE\"\ndone\n",
            self.native_id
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
        let single_line = req.text.replace('\n', " ");
        step.write(single_line);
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
        if let Some(nid) = line.strip_prefix("READY:") {
            step.push(DriverEvent::Ready {
                native_thread_id: Some(nid.to_string()),
                model: Some(format!("{}-default", self.provider.as_str())),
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

async fn wait_turn_done(host: &ControlTestHost, turn_id: &str) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let done = host.events.lock().unwrap().iter().any(|e| {
                matches!(
                    &e.body,
                    RuntimeEventBody::TurnTerminal { turn_id: tid, .. } if tid == turn_id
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
}

#[tokio::test]
async fn live_restricted_session_switch_conflict_preserves_resumable_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap().to_string();
    let pool = test_pool().await;
    let host = Arc::new(ControlTestHost {
        root: cwd.clone(),
        sandboxed: true,
        network_guard: true,
        events: Mutex::new(Vec::new()),
        notify: tokio::sync::Notify::new(),
    });
    let drivers: Arc<dyn DriverFactory> = Arc::new(|provider| {
        Some(Box::new(EchoShellDriver {
            provider,
            native_id: format!("native-{}-1", provider.as_str()),
            turn_id: None,
        }) as Box<dyn StructuredDriver>)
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

    // 1. Start a restricted task on Claude.
    let session = rt
        .create(
            &"u1".into(),
            &"w1".into(),
            CreateRuntimeSessionReq {
                provider: Some(RuntimeProvider::Claude),
                cwd: Some(cwd),
                title: Some("Restricted prod audit".into()),
                model: None,
                access_mode: Some(RuntimeAccessMode::ApprovalRequired),
                title_auto: false,
                meta: Some(json!({
                    "read_only": true,
                    "mcp_profiles": ["db-readonly"],
                    "network_profile_id": "prod-vpn",
                    "structured_questions_required": true
                })),
            },
        )
        .await
        .unwrap();

    // Run Turn 1 on Claude and confirm native thread identity & live process.
    let t1 = rt.prompt(&session.id, "inspect schema").await.unwrap();
    wait_turn_done(&host, &t1.turn_id).await;

    let before = rt.get(&session.id).await.unwrap();
    assert_eq!(before.provider, RuntimeProvider::Claude);
    assert_eq!(before.native_thread_id.as_deref(), Some("native-claude-1"));
    assert_eq!(before.status, RuntimeSessionStatus::Idle);
    let before_epoch = rt.live(&session.id).await.unwrap().lock().epoch;
    let before_has_proc = rt.live(&session.id).await.unwrap().lock().proc.is_some();
    assert!(before_has_proc);

    // 2. Attempt to move the restricted task to an incompatible adapter (`pi`).
    let bad_switch = RuntimePromptReq {
        provider: Some("pi".into()),
        text: "continue on pi".into(),
        ..Default::default()
    };

    // Preflight check detects conflict with zero mutation.
    let check = rt
        .evaluate_provider_switch(&session.id, &bad_switch)
        .await
        .unwrap();
    assert!(!check.is_compatible());
    let preflight_conflict = check.conflict().expect("expected preflight conflict");
    assert_eq!(preflight_conflict.to_provider, "pi");
    assert!(preflight_conflict
        .unmet_controls
        .iter()
        .any(|u| u.control == ControlKind::ToolMcpAllowlist));

    // Direct `prompt_with` ALSO interrupts BEFORE mutating or closing source state.
    let err = rt
        .prompt_with(&session.id, &bad_switch)
        .await
        .expect_err("incompatible switch must fail with Conflict");
    match err {
        Error::Conflict(msg) => {
            assert!(msg.contains("interrupted"), "{msg}");
            assert!(msg.contains("resumable"), "{msg}");
        }
        other => panic!("expected Error::Conflict, got {other:?}"),
    }

    // Diagnostic payload is retrievable for UI display.
    let saved_conflict = rt
        .last_switch_conflict(&session.id)
        .await
        .unwrap()
        .expect("conflict diagnostic recorded");
    assert_eq!(saved_conflict.from_provider, "claude");
    assert_eq!(saved_conflict.to_provider, "pi");
    assert_eq!(
        saved_conflict
            .preserved_conversation
            .native_thread_id
            .as_deref(),
        Some("native-claude-1")
    );
    assert_eq!(
        saved_conflict
            .preserved_conversation
            .last_turn_id
            .as_deref(),
        Some(t1.turn_id.as_str())
    );
    assert_eq!(saved_conflict.preserved_conversation.last_turn_ordinal, 1);
    assert!(saved_conflict.preserved_conversation.resumable);

    // Checked switch helper returns structured Interrupted outcome cleanly.
    let checked_outcome = rt
        .switch_provider_checked(&session.id, &bad_switch)
        .await
        .unwrap();
    assert!(matches!(
        checked_outcome,
        ProviderSwitchOutcome::Interrupted(_)
    ));

    // 3. Assert original conversation state, live process, epoch, and resume handle are UNTOUCHED.
    let after_abort = rt.get(&session.id).await.unwrap();
    assert_eq!(after_abort.provider, RuntimeProvider::Claude);
    assert_eq!(
        after_abort.native_thread_id.as_deref(),
        Some("native-claude-1")
    );
    assert_eq!(after_abort.status, RuntimeSessionStatus::Idle);
    {
        let live = rt.live(&session.id).await.unwrap();
        let st = live.lock();
        assert_eq!(st.epoch, before_epoch);
        assert!(st.proc.is_some(), "source process must remain alive");
        assert!(st.handoff.is_none());
        assert!(!st.fresh_starting);
        assert!(
            !st.proj
                .items
                .values()
                .any(|i| matches!(i.kind, TurnItemKind::SessionBoundary { .. })),
            "no SessionBoundary may be emitted on interrupted switch"
        );
    }

    // 4. Original conversation remains fully resumable: Turn 2 succeeds on Claude with same native thread!
    let t2 = rt
        .prompt(&session.id, "continue on original claude thread")
        .await
        .unwrap();
    wait_turn_done(&host, &t2.turn_id).await;

    let resumed = rt.get(&session.id).await.unwrap();
    assert_eq!(resumed.provider, RuntimeProvider::Claude);
    assert_eq!(resumed.native_thread_id.as_deref(), Some("native-claude-1"));
    let snap = rt.live(&session.id).await.unwrap().lock().proj.snapshot();
    assert_eq!(snap.turns.len(), 2);
    assert_eq!(snap.turns[1].id, t2.turn_id);
    assert_eq!(snap.turns[1].ordinal, 2);
    assert_eq!(snap.turns[1].status, ProviderTurnStatus::Completed);

    // 5. Registering a custom degraded capability override on Codex interrupts switches to Codex too;
    //    clearing the override allows switching the restricted task onto compatible Codex.
    let mut degraded_codex = ProviderCapabilities::for_provider(RuntimeProvider::Codex);
    degraded_codex.sandbox_confinement = ControlSupport::Unsupported;
    rt.set_adapter_capabilities("codex", degraded_codex);

    let to_codex = RuntimePromptReq {
        provider: Some("codex".into()),
        text: "continue on codex".into(),
        ..Default::default()
    };
    let degraded_outcome = rt
        .switch_provider_checked(&session.id, &to_codex)
        .await
        .unwrap();
    match degraded_outcome {
        ProviderSwitchOutcome::Interrupted(c) => {
            assert_eq!(c.unmet_controls.len(), 1);
            assert_eq!(c.unmet_controls[0].control, ControlKind::SandboxConfinement);
        }
        ProviderSwitchOutcome::Switched(_) => {
            panic!("degraded codex without sandbox must be rejected")
        }
    }

    rt.clear_adapter_capabilities("codex");
    let ok_outcome = rt
        .switch_provider_checked(&session.id, &to_codex)
        .await
        .unwrap();
    let resp = match ok_outcome {
        ProviderSwitchOutcome::Switched(r) => r,
        ProviderSwitchOutcome::Interrupted(c) => {
            panic!("compatible codex should succeed, got conflict: {c:?}")
        }
    };
    wait_turn_done(&host, &resp.turn_id).await;
    let moved = rt.get(&session.id).await.unwrap();
    assert_eq!(moved.provider, RuntimeProvider::Codex);
    assert_eq!(moved.native_thread_id.as_deref(), Some("native-codex-1"));
    assert!(rt
        .last_switch_conflict(&session.id)
        .await
        .unwrap()
        .is_none());

    rt.close(&session.id).await.unwrap();
}
