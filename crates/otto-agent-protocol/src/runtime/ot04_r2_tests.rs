//! Round-2 verification tests covering ALL OT-04.01..OT-04.26 fixes and
//! OT-03.01 / OT-03.04 Rust protocol fixes end-to-end against real `AgentRuntime`.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use base64::Engine as _;
use chrono::Utc;
use otto_core::agent_runtime::{
    AskChildReq, AskChildTarget, CreateRuntimeSessionReq, PlanArtifact, PlanStep, PlanStepStatus,
    PromptDelivery, PromptImage, ProviderFailure, RuntimeEvent, RuntimeEventBody, RuntimePromptReq,
    RuntimeProvider, RuntimeSession, TurnItemKind, TurnItemStatus, TurnTerminalStatus,
    MODEL_SWITCH_REFUSED,
};
use otto_core::domain::Workspace;
use otto_core::{Id, Result};
use otto_state::{AgentRuntimeRepo, DbPool};
use serde_json::json;

use super::*;
use crate::driver::{
    item, DriverError, DriverEvent, DriverFactory, DriverStep, LaunchContext, LaunchSpec,
    McpDelivery, McpServerDef, StructuredDriver,
};
use crate::host::RuntimeHost;

struct R2TestHost {
    root: String,
    events: StdMutex<Vec<Arc<RuntimeEvent>>>,
    notify: tokio::sync::Notify,
    disabled_providers: StdMutex<Vec<String>>,
}

impl R2TestHost {
    fn new(root: String) -> Self {
        Self {
            root,
            events: StdMutex::new(Vec::new()),
            notify: tokio::sync::Notify::new(),
            disabled_providers: StdMutex::new(Vec::new()),
        }
    }

    async fn wait_terminals(&self, want: usize) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let count = self
                .events
                .lock()
                .unwrap()
                .iter()
                .filter(|e| matches!(e.body, RuntimeEventBody::TurnTerminal { .. }))
                .count();
            if count >= want {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for {want} terminal events (saw {count})"
            );
            let _ = tokio::time::timeout(Duration::from_millis(50), self.notify.notified()).await;
        }
    }
}

#[async_trait::async_trait]
impl RuntimeHost for R2TestHost {
    async fn workspace(&self, id: &Id) -> Result<Workspace> {
        Ok(Workspace {
            id: id.clone(),
            name: "R2-WS".into(),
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

    fn is_provider_enabled(&self, slug: &str) -> bool {
        !self
            .disabled_providers
            .lock()
            .unwrap()
            .iter()
            .any(|d| d == slug)
    }
}

#[derive(Default)]
struct CaptureLog {
    prompts: Vec<(RuntimeProvider, RuntimePromptReq)>,
    launches: Vec<(RuntimeProvider, Option<String>)>,
}

/// Configurable scripted shell driver that records every prompt (including
/// handoff text and images!), supports delayed model/effort acks, and can
/// simulate asynchronous dispatch refusal for OT-03.04.
struct R2Driver {
    provider: RuntimeProvider,
    log: Arc<StdMutex<CaptureLog>>,
    confirms_model_flag: bool,
    confirms_effort_flag: bool,
    pending_turn: Option<String>,
    pending_model: Option<String>,
    pending_effort: Option<String>,
    awaiting_dispatch: Option<String>,
}

impl R2Driver {
    fn new(
        provider: RuntimeProvider,
        log: Arc<StdMutex<CaptureLog>>,
        confirms_model_flag: bool,
        confirms_effort_flag: bool,
    ) -> Self {
        Self {
            provider,
            log,
            confirms_model_flag,
            confirms_effort_flag,
            pending_turn: None,
            pending_model: None,
            pending_effort: None,
            awaiting_dispatch: None,
        }
    }
}

const R2_SHELL_SCRIPT: &str = r#"
echo "READY"
while IFS= read -r line; do
  case "$line" in
    ASYNC_FAIL*)
      sleep 0.05
      echo "ASYNC_REFUSED"
      ;;
    DELAY_MODEL_OK*)
      sleep 0.15
      echo "MODEL_OK"
      echo "MSG:model-acked"
      echo "DONE"
      ;;
    DELAY_MODEL_FAIL*)
      sleep 0.15
      echo "MODEL_REFUSED"
      echo "DONE_FAIL"
      ;;
    CLAMP_EFFORT*)
      echo "EFFORT_CLAMP:medium"
      echo "MSG:clamped"
      echo "DONE"
      ;;
    OMIT_EFFORT*)
      echo "MSG:no-effort-ack"
      echo "DONE"
      ;;
    ACK_EFFORT*)
      echo "EFFORT_ACK"
      echo "MSG:acked"
      echo "DONE"
      ;;
    SLOW_TURN*)
      sleep 0.25
      echo "MSG:slow-ok"
      echo "DONE"
      ;;
    *)
      echo "MSG:ok"
      echo "DONE"
      ;;
  esac
done
"#;

impl StructuredDriver for R2Driver {
    fn provider(&self) -> RuntimeProvider {
        self.provider
    }

    fn confirms_model(&self) -> bool {
        self.confirms_model_flag
    }

    fn confirms_effort(&self) -> bool {
        self.confirms_effort_flag
    }

    fn switches_model_live(&self) -> bool {
        true
    }

    fn pending_dispatch(&self) -> Option<&str> {
        self.awaiting_dispatch.as_deref()
    }

    fn launch(&self, ctx: &LaunchContext) -> LaunchSpec {
        self.log
            .lock()
            .unwrap()
            .launches
            .push((self.provider, ctx.model.clone()));
        LaunchSpec {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), R2_SHELL_SCRIPT.into()],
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
        self.log
            .lock()
            .unwrap()
            .prompts
            .push((self.provider, req.clone()));
        self.pending_turn = Some(turn_id.to_string());
        self.pending_model = req.model.clone();
        self.pending_effort = req.effort.clone();
        let mut step = DriverStep::default();
        let tag = if req.text.contains("ASYNC_FAIL") {
            self.awaiting_dispatch = Some(turn_id.to_string());
            "ASYNC_FAIL"
        } else if req.text.contains("DELAY_MODEL_OK") {
            "DELAY_MODEL_OK"
        } else if req.text.contains("DELAY_MODEL_FAIL") {
            "DELAY_MODEL_FAIL"
        } else if req.text.contains("CLAMP_EFFORT") {
            "CLAMP_EFFORT"
        } else if req.text.contains("OMIT_EFFORT") {
            "OMIT_EFFORT"
        } else if req.text.contains("ACK_EFFORT") {
            "ACK_EFFORT"
        } else if req.text.contains("SLOW_TURN") {
            "SLOW_TURN"
        } else {
            "NORMAL"
        };
        step.write(tag.into());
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
        Err(DriverError(format!("unknown {request_id}")))
    }

    fn on_line(&mut self, line: &str) -> DriverStep {
        let mut step = DriverStep::default();
        let turn_id = self.pending_turn.clone().unwrap_or_default();
        if line == "READY" {
            step.push(DriverEvent::Ready {
                native_thread_id: Some(format!("native-{}-thread", self.provider.as_str())),
                model: Some("base-model".into()),
            });
        } else if line == "ASYNC_REFUSED" {
            self.awaiting_dispatch = None;
            step.push(DriverEvent::Terminal {
                status: TurnTerminalStatus::Failed,
                failure: Some(ProviderFailure {
                    class: "provider_error".into(),
                    message: "async dispatch refused".into(),
                    code: None,
                    retryable: None,
                }),
                reason: None,
            });
        } else if line == "MODEL_OK" {
            if let Some(m) = self.pending_model.take() {
                step.push(DriverEvent::ModelApplied { turn_id, model: m });
            }
        } else if line == "MODEL_REFUSED" {
            self.pending_model = None;
            step.push(DriverEvent::Error(ProviderFailure {
                class: "provider_error".into(),
                message: "model not available".into(),
                code: Some(MODEL_SWITCH_REFUSED.into()),
                retryable: None,
            }));
        } else if let Some(clamped) = line.strip_prefix("EFFORT_CLAMP:") {
            step.push(DriverEvent::EffortApplied {
                turn_id,
                level: clamped.to_string(),
                latest: true,
            });
        } else if line == "EFFORT_ACK" {
            if let Some(e) = self.pending_effort.clone() {
                step.push(DriverEvent::EffortApplied {
                    turn_id,
                    level: e,
                    latest: true,
                });
            }
        } else if let Some(msg) = line.strip_prefix("MSG:") {
            step.push(DriverEvent::TextDelta {
                item_id: format!("{turn_id}:msg"),
                message_id: Some(format!("{turn_id}:m")),
                reasoning: false,
                delta: msg.to_string(),
                started_at: Utc::now(),
            });
        } else if line == "DONE" {
            self.awaiting_dispatch = None;
            step.push(DriverEvent::Terminal {
                status: TurnTerminalStatus::Completed,
                failure: None,
                reason: None,
            });
        } else if line == "DONE_FAIL" {
            self.awaiting_dispatch = None;
            step.push(DriverEvent::Terminal {
                status: TurnTerminalStatus::Failed,
                failure: None,
                reason: None,
            });
        }
        step
    }
}

async fn make_r2_runtime(
    confirms_model: bool,
    confirms_effort: bool,
) -> (
    tempfile::TempDir,
    DbPool,
    Arc<R2TestHost>,
    Arc<StdMutex<CaptureLog>>,
    AgentRuntime,
) {
    let dir = tempfile::tempdir().unwrap();
    let pool = otto_state::db::test_pool().await;
    let host = Arc::new(R2TestHost::new(dir.path().display().to_string()));
    // Session persistence references both the creator and the host workspace.
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, created_at) VALUES ('u1', 'u', 'x', ?)",
    )
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    for id in ["ws1", "ws-pinned"] {
        sqlx::query(
            "INSERT INTO workspaces (id, name, root_path, created_at) VALUES (?, 'R2-WS', ?, ?)",
        )
        .bind(id)
        .bind(&host.root)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    }

    let log = Arc::new(StdMutex::new(CaptureLog::default()));
    let log_f = Arc::clone(&log);
    let drivers: Arc<dyn DriverFactory> = Arc::new(move |p: RuntimeProvider| {
        if p == RuntimeProvider::Grok {
            // Leave Grok without a driver to exercise unavailable-provider paths.
            return None;
        }
        Some(Box::new(R2Driver::new(
            p,
            Arc::clone(&log_f),
            confirms_model,
            confirms_effort,
        )) as Box<dyn StructuredDriver>)
    });
    let cfg = RuntimeConfig {
        attachments_dir: dir.path().join("attachments"),
        stream_coalesce: Duration::ZERO,
        ..RuntimeConfig::default()
    };
    let rt = AgentRuntime::new(
        AgentRuntimeRepo::new(pool.clone()),
        host.clone(),
        drivers,
        cfg,
    );
    (dir, pool, host, log, rt)
}

fn png_base64(tag: u8) -> String {
    // Valid 1x1 PNG header + minimal IHDR/IEND bytes with tag variation in IDAT/ancillary bytes.
    let mut bytes = vec![
        0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H', b'D',
        b'R', 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90,
        0x77, 0x53, 0xDE,
    ];
    bytes.push(tag);
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

#[test]
fn ot_04_01_case_sensitive_pins_survive_dedup_and_count_against_small_budget() {
    let mut items = Vec::new();
    for (idx, text) in [
        "[pin] Keep src/Foo.rs untouched",
        "[pin] Keep src/foo.rs untouched",
        "later turn 1",
        "later turn 2",
    ]
    .iter()
    .enumerate()
    {
        let mut u = item(
            format!("u{idx}"),
            TurnItemStatus::Completed,
            None,
            TurnItemKind::UserMessage {
                text: (*text).into(),
                attachments: Vec::new(),
            },
        );
        u.ordinal = idx as u32 + 1;
        u.turn_id = Some(format!("t{idx}"));
        items.push(u);
    }

    let opts_ok = handoff::HandoffOptions {
        destination: handoff::DestinationTarget::new("codex", Some("gpt-5-codex".into())),
        ..Default::default()
    };
    let plan = handoff::build_with_options(
        items.iter(),
        std::iter::empty(),
        "claude",
        "Claude Code",
        "codex",
        &opts_ok,
    );
    assert_eq!(
        plan.report.pinned_kept, 2,
        "both case-distinct pins must survive"
    );
    assert!(plan.handoff.text.contains("src/Foo.rs"));
    assert!(plan.handoff.text.contains("src/foo.rs"));

    // Tight small-model budget that fits 1 pin but overflows with both case-distinct pins.
    let single_cost = handoff::estimate_tokens_with_tokenizer(
        "Pinned decisions & constraints (must be honored):\n- Keep src/Foo.rs untouched\n",
        handoff::DestinationTokenizer::OpenAiO200k,
    );
    let mut opts_tight = handoff::HandoffOptions {
        destination: handoff::DestinationTarget {
            provider: "codex".into(),
            model: Some("gpt-5-codex".into()),
            context_window_override: None,
            // Leave room for compact framing so the pin cap determines overflow.
            max_handoff_tokens_override: Some(single_cost + 64),
            incoming_prompt_tokens: 0,
        },
        overflow_policy: handoff::PinnedOverflowPolicy::PauseOnOverflow,
        ..Default::default()
    };
    opts_tight.max_pinned_tokens = Some(single_cost + 1);
    let single = handoff::build_with_options(
        items[..1].iter(),
        std::iter::empty(),
        "claude",
        "Claude Code",
        "codex",
        &opts_tight,
    );
    assert!(!single.report.paused_for_overflow);
    assert_eq!(single.report.pinned_kept, 1);
    assert!(single.handoff.text.contains("src/Foo.rs"));
    let paused = handoff::build_with_options(
        items.iter(),
        std::iter::empty(),
        "claude",
        "Claude Code",
        "codex",
        &opts_tight,
    );
    assert!(
        paused.report.paused_for_overflow,
        "two distinct case-sensitive pins exceeding small allowance must pause"
    );
    assert_eq!(paused.report.pinned_kept, 1);
    assert_eq!(paused.report.mandatory_pinned_omitted, 1);
}

#[tokio::test]
async fn ot_04_02_codex_persistent_without_model_rejects_before_teardown() {
    let (_dir, _pool, host, _log, rt) = make_r2_runtime(false, false).await;
    let s = rt
        .create(
            &"u1".into(),
            &"ws1".into(),
            CreateRuntimeSessionReq {
                provider: Some(RuntimeProvider::Claude),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    rt.prompt_with(&s.id, &RuntimePromptReq::of("hello"))
        .await
        .unwrap();
    host.wait_terminals(1).await;

    let (epoch_before, native_before, proc_alive_before) = {
        let live = rt.live(&s.id).await.unwrap();
        let st = live.lock();
        (
            st.epoch,
            st.session.native_thread_id.clone(),
            st.proc.is_some(),
        )
    };
    assert!(proc_alive_before);
    assert!(native_before.is_some());

    // Switch Claude -> Codex with effort: persistent and NO destination model!
    let sw_req = RuntimePromptReq {
        provider: Some("codex".into()),
        effort: Some("persistent".into()),
        model: None,
        ..RuntimePromptReq::of("continue on codex")
    };
    let outcome = rt.switch_provider_checked(&s.id, &sw_req).await.unwrap();
    let conflict = match outcome {
        ProviderSwitchOutcome::Interrupted(c) => c,
        ProviderSwitchOutcome::Switched(_) => {
            panic!("expected ProviderSwitchConflict before teardown")
        }
    };
    assert!(
        conflict.effort_proposal.is_some(),
        "should propose supported effort alternatives"
    );
    assert!(rt.last_switch_conflict(&s.id).await.unwrap().is_some());

    // Assert source process, epoch, and native thread ALL survived untouched!
    let live = rt.live(&s.id).await.unwrap();
    {
        let st = live.lock();
        assert_eq!(st.session.provider, RuntimeProvider::Claude);
        assert_eq!(st.epoch, epoch_before);
        assert_eq!(st.session.native_thread_id, native_before);
        assert!(
            st.proc.is_some(),
            "source process must NOT be torn down on conflict"
        );
    }
    rt.shutdown().await;
}

#[test]
fn ot_04_03_staged_cli_binary_with_bad_question_fails_rehearsal_and_retains_working_adapter() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let bad_cli = dir.path().join("bad-claude-cli.sh");
    // Emits an incompatible AskUserQuestion payload (missing prompt ID & invalid schema).
    std::fs::write(
        &bad_cli,
        "#!/bin/sh\necho '{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"s1\"}'\necho '{\"type\":\"control_request\",\"request_id\":\"\",\"request\":{\"subtype\":\"can_use_tool\",\"tool_name\":\"AskUserQuestion\",\"input\":{\"questions\":[]}}}'\n",
    )
    .unwrap();
    std::fs::set_permissions(&bad_cli, std::fs::Permissions::from_mode(0o755)).unwrap();

    let gate = AdapterActivationGate::with_defaults();
    let before = gate.active_adapter(RuntimeProvider::Claude).unwrap();
    let report = gate.rehearse_staged_cli(
        RuntimeProvider::Claude,
        "claude-cli-broken-2.0",
        bad_cli.display().to_string(),
        true,
        true,
    );
    assert!(
        !report.passed(),
        "broken staged CLI binary must be rejected"
    );
    assert_eq!(report.outcome, RehearsalOutcome::Rejected);
    assert!(
        report
            .failed_capabilities
            .contains(&CapabilityId::InteractiveQuestions),
        "must report InteractiveQuestions failure: {report:#?}"
    );
    // Working adapter must remain active!
    let after = gate.active_adapter(RuntimeProvider::Claude).unwrap();
    assert_eq!(after.version, before.version);
}

#[tokio::test]
async fn ot_04_04_05_08_13_24_unified_preview_matches_driver_reattaches_images_excludes_pins_and_traces_lineage(
) {
    let (_dir, pool, host, log, rt) = make_r2_runtime(false, false).await;
    rt.governance().upsert_profile(AccountProfileEntry {
        account_id: "acct-work".into(),
        provider: "claude".into(),
        stable_alias: "work-alias".into(),
        display_name: "Work".into(),
        available: true,
        status: AccountLifecycleStatus::Active,
        retired_at_ms: None,
        migrated_to_account_id: None,
    });
    rt.governance().upsert_profile(AccountProfileEntry {
        account_id: "acct-personal".into(),
        provider: "claude".into(),
        stable_alias: "personal-alias".into(),
        display_name: "Personal".into(),
        available: true,
        status: AccountLifecycleStatus::Active,
        retired_at_ms: None,
        migrated_to_account_id: None,
    });

    let s = rt
        .create(
            &"u1".into(),
            &"ws1".into(),
            CreateRuntimeSessionReq {
                provider: Some(RuntimeProvider::Claude),
                meta: Some(json!({ "account_id": "acct-work" })),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    // Turn 1: contains an inline pin, an open plan, AND architecture.png.
    let mut t1_req =
        RuntimePromptReq::of("[pin] Private decision from turn 1\nInspect architecture");
    t1_req.images.push(PromptImage {
        mime: "image/png".into(),
        data_base64: png_base64(1),
        name: Some("architecture.png".into()),
    });
    let t1_resp = rt.prompt_with(&s.id, &t1_req).await.unwrap();
    host.wait_terminals(1).await;

    // Attach an open plan belonging to Turn 1.
    {
        let live = rt.live(&s.id).await.unwrap();
        let mut st = live.lock();
        let plan = PlanArtifact {
            id: format!("{}:plan", t1_resp.turn_id),
            turn_id: Some(t1_resp.turn_id.clone()),
            steps: vec![PlanStep {
                id: "s1".into(),
                text: "Secret plan step from turn 1".into(),
                status: PlanStepStatus::Running,
            }],
            explanation: Some("Private turn-1 plan".into()),
        };
        st.proj.plans.insert(plan.id.clone(), plan);
    }

    // Turn 2: public follow-up with whiteboard.png and a kept pin.
    let mut t2_req = RuntimePromptReq::of("[pin] Keep public API stable\nDiscuss whiteboard");
    t2_req.images.push(PromptImage {
        mime: "image/png".into(),
        data_base64: png_base64(2),
        name: Some("whiteboard.png".into()),
    });
    let _t2_resp = rt.prompt_with(&s.id, &t2_req).await.unwrap();
    host.wait_terminals(2).await;

    // Find attachment IDs for architecture.png and whiteboard.png.
    let preview_all = rt
        .preview_switch(
            &s.id,
            &SwitchPreviewReq {
                provider: Some("claude".into()),
                account_id: Some("acct-personal".into()),
                model: Some("claude-sonnet-4".into()),
                incoming_text: "Continue on Personal".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(preview_all.handoff.can_transfer);
    assert!(preview_all.handoff.accounts_distinct);
    assert_eq!(preview_all.handoff.available_images.len(), 2);

    // Unavailable destination (Grok has no driver in this test runtime) must block cleanly.
    let unavail = rt
        .preview_switch(
            &s.id,
            &SwitchPreviewReq {
                provider: Some("grok".into()),
                incoming_text: "Try grok".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(!unavail.handoff.can_transfer);
    assert!(unavail.handoff.payload_text.is_empty());
    assert!(unavail.handoff.blocked_reason.is_some());

    // OT-04.05 + OT-04.13: Exclude turn 1 (its pin AND its plan!), select ONLY whiteboard.png!
    let whiteboard_id = preview_all
        .handoff
        .available_images
        .iter()
        .find(|i| i.name.as_deref() == Some("whiteboard.png"))
        .unwrap()
        .attachment_id
        .clone();

    let transfer = SwitchTransferOptions {
        excluded_turn_numbers: vec![1],
        excluded_turn_ids: Vec::new(),
        reattach_image_ids: vec![whiteboard_id.clone()],
        confirmed_effort: None,
    };

    // Preview non-vision model blocks image reattachment cleanly.
    let non_vision_preview = rt
        .preview_switch(
            &s.id,
            &SwitchPreviewReq {
                provider: Some("claude".into()),
                account_id: Some("acct-personal".into()),
                model: Some("codestral".into()),
                incoming_text: "Continue".into(),
                transfer: transfer.clone(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(non_vision_preview.handoff.reattached_images.is_empty());
    assert_eq!(
        non_vision_preview.handoff.blocked_image_reattachments.len(),
        1
    );

    // Preview vision model: check excluded turn-1 pin & plan are absent!
    let vision_preview = rt
        .preview_switch(
            &s.id,
            &SwitchPreviewReq {
                provider: Some("claude".into()),
                account_id: Some("acct-personal".into()),
                model: Some("claude-sonnet-4".into()),
                incoming_text: "Continue on Personal".into(),
                transfer: transfer.clone(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(vision_preview.handoff.can_transfer);
    assert!(!vision_preview
        .handoff
        .payload_text
        .contains("Private decision from turn 1"));
    assert!(!vision_preview
        .handoff
        .payload_text
        .contains("Secret plan step from turn 1"));
    assert!(vision_preview
        .handoff
        .payload_text
        .contains("Keep public API stable"));
    assert_eq!(vision_preview.handoff.reattached_images.len(), 1);
    // OT-04.12 consistency: packing total matches destination estimate!
    assert_eq!(
        vision_preview.handoff.budget_report.total_tokens,
        vision_preview
            .handoff
            .budget_report
            .destination_estimated_tokens
    );

    // Now perform the REAL switch send!
    let sw_req = RuntimePromptReq {
        provider: Some("claude".into()),
        account_id: Some("acct-personal".into()),
        model: Some("claude-sonnet-4".into()),
        ..RuntimePromptReq::of("Continue on Personal")
    };
    rt.prompt_with_switch_options(&s.id, &sw_req, Vec::new(), None, transfer)
        .await
        .unwrap();
    host.wait_terminals(3).await;

    // Verify captured driver input matches preview payload_text byte-for-byte AND
    // received ONLY whiteboard.png (NOT architecture.png), with zero turn-1 leaked pin/plan!
    {
        let prompts = &log.lock().unwrap().prompts;
        let (_, delivered) = prompts.last().unwrap();
        assert!(
            delivered
                .text
                .starts_with(&vision_preview.handoff.payload_text),
            "captured driver handoff must match preview payload_text identically"
        );
        assert!(!delivered.text.contains("Private decision from turn 1"));
        assert!(!delivered.text.contains("Secret plan step from turn 1"));
        assert_eq!(
            delivered.images.len(),
            1,
            "driver must receive exactly the 1 chosen image"
        );
        assert_eq!(delivered.images[0].name.as_deref(), Some("whiteboard.png"));
    }

    // OT-04.08: Export session history produces explicit account labels & per-account turns.
    let exported = rt
        .export_session_history(&s.id, &HashMap::new())
        .await
        .unwrap();
    assert_eq!(exported.account_changes.len(), 1);
    assert_eq!(
        exported.account_changes[0].from_account_label,
        "claude (Work · acct-work)"
    );
    assert_eq!(
        exported.account_changes[0].to_account_label,
        "claude (Personal · acct-personal)"
    );
    assert!(exported.markdown.contains("Work"));
    assert!(exported.markdown.contains("Personal"));

    // OT-04.24: Reopen/hydrate a fresh AgentRuntime over the SAME DB and verify
    // account lineage preserves resumed native_thread_id and disjoint turn IDs!
    rt.shutdown().await;
    let reopened = AgentRuntime::new(
        AgentRuntimeRepo::new(pool),
        host.clone(),
        Arc::new(|_: RuntimeProvider| None),
        RuntimeConfig::default(),
    );
    let mut labels = HashMap::new();
    labels.insert("acct-work".into(), "Work".into());
    labels.insert("acct-personal".into(), "Personal".into());
    let lineage = reopened
        .trace_session_account_lineage(&s.id, &labels)
        .await
        .unwrap();
    assert!(lineage.resumed_native_thread_id.is_some());
    assert_eq!(lineage.segments.len(), 2);
    assert_eq!(lineage.hops.len(), 1);
    assert!(lineage.segments[0]
        .turn_ids
        .iter()
        .all(|t| !lineage.segments[1].turn_ids.contains(t)));
    reopened.shutdown().await;
}

#[tokio::test]
async fn ot_04_07_workspace_pins_enforce_strict_admission_on_create_and_switch() {
    let (_dir, _pool, host, _log, rt) = make_r2_runtime(false, false).await;
    rt.governance()
        .set_workspace_pin_policy(WorkspaceAccountPinPolicy {
            workspace_id: "ws-pinned".into(),
            approved_account_ids: vec!["acct-work".into()],
            allow_default_cli: false,
            enforce_strict: true,
        });

    // Direct create with unapproved account is rejected Forbidden!
    let err = rt
        .create(
            &"u1".into(),
            &"ws-pinned".into(),
            CreateRuntimeSessionReq {
                provider: Some(RuntimeProvider::Claude),
                meta: Some(json!({ "account_id": "acct-personal" })),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(err, otto_core::Error::Forbidden(_)));

    // Approved account succeeds!
    let s = rt
        .create(
            &"u1".into(),
            &"ws-pinned".into(),
            CreateRuntimeSessionReq {
                provider: Some(RuntimeProvider::Claude),
                meta: Some(json!({ "account_id": "acct-work" })),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    rt.prompt_with(&s.id, &RuntimePromptReq::of("work prompt"))
        .await
        .unwrap();
    host.wait_terminals(1).await;

    // Switching to unapproved Personal is rejected Forbidden before teardown!
    let sw_err = rt
        .prompt_with(
            &s.id,
            &RuntimePromptReq {
                account_id: Some("acct-personal".into()),
                ..RuntimePromptReq::of("switch to personal")
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(sw_err, otto_core::Error::Forbidden(_)));
    rt.shutdown().await;
}

#[tokio::test]
async fn ot_04_11_and_23_and_26_reasoning_acks_latency_samples_and_delayed_model_ack() {
    let (_dir, _pool, host, _log, rt) = make_r2_runtime(true, true).await;
    let s = rt
        .create(
            &"u1".into(),
            &"ws1".into(),
            CreateRuntimeSessionReq {
                provider: Some(RuntimeProvider::Claude),
                model: Some("claude-sonnet-4".into()),
                meta: Some(json!({ "account_id": "acct-work" })),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    // 1. Turn 1: establish running process + record latency sample (OT-04.23).
    let t1 = rt
        .prompt_with(
            &s.id,
            &RuntimePromptReq {
                effort: Some("high".into()),
                ..RuntimePromptReq::of("ACK_EFFORT first")
            },
        )
        .await
        .unwrap();
    host.wait_terminals(1).await;

    let acks = rt.reasoning_acknowledgements(&s.id).await.unwrap();
    let rec1 = acks.iter().find(|r| r.turn_id == t1.turn_id).unwrap();
    assert_eq!(rec1.status, ReasoningAckStatus::Acknowledged);
    assert_eq!(rec1.requested_level.as_deref(), Some("high"));
    assert_eq!(rec1.acknowledged_level.as_deref(), Some("high"));

    // 2. Turn 2: clamped effort -> OverriddenByProvider (OT-04.11).
    let t2 = rt
        .prompt_with(
            &s.id,
            &RuntimePromptReq {
                effort: Some("high".into()),
                ..RuntimePromptReq::of("CLAMP_EFFORT second")
            },
        )
        .await
        .unwrap();
    host.wait_terminals(2).await;
    let acks = rt.reasoning_acknowledgements(&s.id).await.unwrap();
    let rec2 = acks.iter().find(|r| r.turn_id == t2.turn_id).unwrap();
    assert_eq!(rec2.status, ReasoningAckStatus::OverriddenByProvider);
    assert_eq!(rec2.acknowledged_level.as_deref(), Some("medium"));

    // 3. Turn 3: omitted effort ack -> DroppedUnsupported (unacknowledged, OT-04.11).
    let t3 = rt
        .prompt_with(
            &s.id,
            &RuntimePromptReq {
                effort: Some("high".into()),
                ..RuntimePromptReq::of("OMIT_EFFORT third")
            },
        )
        .await
        .unwrap();
    host.wait_terminals(3).await;
    let acks = rt.reasoning_acknowledgements(&s.id).await.unwrap();
    let rec3 = acks.iter().find(|r| r.turn_id == t3.turn_id).unwrap();
    assert_eq!(rec3.status, ReasoningAckStatus::DroppedUnsupported);

    // 4. OT-04.26: Delayed live model change stays pending until ModelApplied!
    let (epoch_before, native_before) = {
        let live = rt.live(&s.id).await.unwrap();
        let st = live.lock();
        (st.epoch, st.session.native_thread_id.clone())
    };
    let _t4 = rt
        .prompt_with(
            &s.id,
            &RuntimePromptReq {
                model: Some("claude-opus-4".into()),
                ..RuntimePromptReq::of("DELAY_MODEL_OK switch live")
            },
        )
        .await
        .unwrap();
    // Immediately after start_turn (during 150ms delay), old model MUST still be active!
    {
        let live = rt.live(&s.id).await.unwrap();
        let st = live.lock();
        assert_eq!(
            st.session.model.as_deref(),
            Some("claude-sonnet-4"),
            "old model must remain visible while adapter acknowledgement is delayed"
        );
        assert!(st.pending_model_switch.is_some());
    }
    host.wait_terminals(4).await;
    // After ModelApplied, new model is committed AND process/native_thread preserved!
    {
        let live = rt.live(&s.id).await.unwrap();
        let st = live.lock();
        assert_eq!(st.session.model.as_deref(), Some("claude-opus-4"));
        assert!(st.pending_model_switch.is_none());
        assert_eq!(st.epoch, epoch_before, "process must be preserved in place");
        assert_eq!(st.session.native_thread_id, native_before);
    }

    // 5. OT-04.26: Delayed refused live model change keeps old model intact!
    let _t5 = rt
        .prompt_with(
            &s.id,
            &RuntimePromptReq {
                model: Some("nonexistent-model".into()),
                ..RuntimePromptReq::of("DELAY_MODEL_FAIL refuse live")
            },
        )
        .await
        .unwrap();
    host.wait_terminals(5).await;
    {
        let live = rt.live(&s.id).await.unwrap();
        let st = live.lock();
        assert_eq!(st.session.model.as_deref(), Some("claude-opus-4"));
        assert!(st.pending_model_switch.is_none());
    }

    // 6. OT-04.23: Real measured latency samples recorded for Claude Work + unavailable Grok separated!
    let latency = rt.governance().compare_latency(&[
        ConfiguredProviderSlot {
            provider: "claude".into(),
            account_id: Some("acct-work".into()),
            label: "Work".into(),
            available: true,
        },
        ConfiguredProviderSlot {
            provider: "grok".into(),
            account_id: None,
            label: "Grok".into(),
            available: false,
        },
    ]);
    assert_eq!(latency.len(), 2);
    assert!(latency[0].useful_sample_count >= 4);
    assert!(latency[0].available);
    assert!(!latency[1].available);
    rt.shutdown().await;
}

#[tokio::test]
async fn ot_04_14_child_tool_comparison_and_account_preservation() {
    let (_dir, _pool, host, _log, rt) = make_r2_runtime(false, false).await;
    let parent = rt
        .create(
            &"u1".into(),
            &"ws1".into(),
            CreateRuntimeSessionReq {
                provider: Some(RuntimeProvider::Claude),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    let reqs = SubagentToolRequirements {
        required_tools: vec!["mcp".into()],
        optional_tools: vec!["vision".into()],
        requires_mcp: true,
        ..Default::default()
    };
    let cmp = rt
        .compare_child_tools(
            &parent.id,
            &reqs,
            &[
                (RuntimeProvider::Claude, None, Some("acct-work".into())),
                (RuntimeProvider::Pi, None, None),
                (RuntimeProvider::Grok, None, None),
            ],
        )
        .await
        .unwrap();
    assert_eq!(cmp.recommended_provider.as_deref(), Some("claude"));
    assert_eq!(cmp.recommended_account_id.as_deref(), Some("acct-work"));
    let claude_cand = cmp
        .candidates
        .iter()
        .find(|c| c.provider == "claude")
        .unwrap();
    let pi_cand = cmp.candidates.iter().find(|c| c.provider == "pi").unwrap();
    let grok_cand = cmp
        .candidates
        .iter()
        .find(|c| c.provider == "grok")
        .unwrap();
    assert!(claude_cand.compatible && claude_cand.available);
    assert!(!pi_cand.compatible && pi_cand.available);
    assert!(!grok_cand.compatible && !grok_cand.available);

    // Assigning Pi with required MCP is blocked before opening peer!
    let blocked = rt
        .ask_children_with_options(
            &parent.id,
            AskChildReq {
                prompt: "need mcp".into(),
                targets: vec![AskChildTarget {
                    provider: RuntimeProvider::Pi,
                    provider_slug: None,
                    model: None,
                    effort: None,
                }],
                title: None,
                access_mode: None,
                to_me_only: true,
                images: Vec::new(),
            },
            &[None],
            Some(&reqs),
        )
        .await;
    assert!(matches!(blocked, Err(otto_core::Error::Conflict(_))));

    // Assigning Claude with acct-work preserves account_id on the created child!
    let children = rt
        .ask_children_with_options(
            &parent.id,
            AskChildReq {
                prompt: "use mcp".into(),
                targets: vec![AskChildTarget {
                    provider: RuntimeProvider::Claude,
                    provider_slug: None,
                    model: None,
                    effort: None,
                }],
                title: Some("Worker".into()),
                access_mode: None,
                to_me_only: true,
                images: Vec::new(),
            },
            &[Some("acct-work".into())],
            Some(&reqs),
        )
        .await
        .unwrap();
    assert_eq!(children.len(), 1);
    assert_eq!(children[0].account_id(), Some("acct-work"));
    host.wait_terminals(1).await;
    rt.shutdown().await;
}

#[test]
fn ot_04_16_17_18_19_20_21_25_governance_store_persists_across_reload() {
    let dir = tempfile::tempdir().unwrap();
    let store_path = dir.path().join("account-governance.json");
    let custom_bin = dir.path().join("custom-claude");
    std::fs::write(&custom_bin, "#!/bin/sh\n").unwrap();

    {
        let store = AccountGovernanceStore::open(Some(store_path.clone()));
        store.upsert_profile(AccountProfileEntry {
            account_id: "acct-work".into(),
            provider: "claude".into(),
            stable_alias: "work-alias".into(),
            display_name: "Work".into(),
            available: true,
            status: AccountLifecycleStatus::Active,
            retired_at_ms: None,
            migrated_to_account_id: None,
        });
        store.upsert_profile(AccountProfileEntry {
            account_id: "acct-personal".into(),
            provider: "claude".into(),
            stable_alias: "personal-alias".into(),
            display_name: "Personal".into(),
            available: true,
            status: AccountLifecycleStatus::Active,
            retired_at_ms: None,
            migrated_to_account_id: None,
        });
        store.register_job(AccountBoundJob {
            job_id: "job-work-1".into(),
            title: "Nightly".into(),
            kind: JobKind::ScheduledTask,
            provider: "claude".into(),
            account_id: "acct-work".into(),
            account_alias: Some("work-alias".into()),
            workspace_id: "ws1".into(),
            next_run_at_ms: Some(1_000),
            migrated_from_account_id: None,
        });
        store.register_job(AccountBoundJob {
            job_id: "job-personal-1".into(),
            title: "Personal digest".into(),
            kind: JobKind::ScheduledTask,
            provider: "claude".into(),
            account_id: "acct-personal".into(),
            account_alias: Some("personal-alias".into()),
            workspace_id: "ws1".into(),
            next_run_at_ms: Some(2_000),
            migrated_from_account_id: None,
        });

        // OT-04.21: Rename Work -> Work EU while keeping work-alias immutable.
        let renamed = store
            .rename_display_name("acct-work", "Work EU", 100)
            .unwrap();
        assert!(renamed.alias_unchanged);
        assert_eq!(renamed.stable_alias, "work-alias");

        // OT-04.18: Login failure attributed strictly to Work, redacting token.
        let fail = store.record_login_failure(
            "lf-1",
            "claude",
            "acct-work",
            None,
            "/profiles/work",
            "claude",
            Some(1),
            "expired token sk-ant-secret123",
            200,
        );
        assert!(!fail.sanitized_error.contains("sk-ant-secret123"));
        assert!(store.login_failure_for("claude", "acct-personal").is_none());

        // OT-04.20: Workspace defaults vs isolated profile settings strip secrets.
        store.set_workspace_defaults(
            "ws1",
            BTreeMap::from([
                ("model".into(), "claude-sonnet-4".into()),
                ("api_key".into(), "should-be-stripped".into()),
            ]),
        );
        store.set_profile_settings(
            "claude",
            "acct-work",
            "/profiles/work",
            "/profiles/work/settings.json",
            BTreeMap::from([("model".into(), "claude-opus-4".into())]),
        );

        // OT-04.19: Custom adapter command override.
        store.register_adapter_command(ConfiguredAdapterEntry {
            adapter_id: "claude-custom".into(),
            provider: RuntimeProvider::Claude,
            account_id: Some("acct-work".into()),
            configured_program: Some(custom_bin.display().to_string()),
        });

        // OT-04.25: Billing arrangements.
        store.set_billing_arrangement(
            "claude",
            Some("acct-work"),
            BillingArrangement::Subscription {
                plan_name: "Max".into(),
            },
        );
        store.set_billing_arrangement(
            "codex",
            None,
            BillingArrangement::ApiPayPerToken {
                billing_org: "org-api".into(),
            },
        );

        // OT-04.17: Migrate Work jobs to Personal and retire Work.
        let receipt = store
            .migrate_and_retire("acct-work", "acct-personal", 300)
            .unwrap();
        assert_eq!(receipt.migrated_jobs.len(), 1);
        assert_eq!(receipt.migrated_jobs[0].job_id, "job-work-1");
        assert!(receipt.history_preserved);
    }

    // Reload from disk and verify ALL governance state survived!
    let reloaded = AccountGovernanceStore::open(Some(store_path));
    let resolved = reloaded.resolve_alias("work-alias").unwrap();
    assert_eq!(resolved.display_name, "Work EU");
    let jobs = reloaded.jobs();
    let migrated = jobs.iter().find(|j| j.job_id == "job-work-1").unwrap();
    assert_eq!(migrated.account_id, "acct-personal");
    assert_eq!(
        migrated.migrated_from_account_id.as_deref(),
        Some("acct-work")
    );

    let diff_work = reloaded.profile_override_diff("ws1", "claude", "acct-work");
    assert_eq!(diff_work.override_count, 1);
    assert!(diff_work.entries.iter().all(|e| e.key != "api_key"));
    let diff_personal = reloaded.profile_override_diff("ws1", "claude", "acct-personal");
    assert_eq!(diff_personal.override_count, 0);

    let custom_exec = report_configured_adapter_executable(
        &*crate::default_drivers(),
        RuntimeProvider::Claude,
        Some("claude-custom"),
        Some("acct-work"),
        reloaded.configured_adapters()[0]
            .configured_program
            .as_deref(),
        &[],
    );
    assert!(custom_exec.available);
    assert_eq!(
        custom_exec.resolved_path.as_deref(),
        Some(custom_bin.to_str().unwrap())
    );
}

#[tokio::test]
async fn ot_03_01_submission_id_persists_across_restart_reports_pending_and_binds_payload() {
    let (_dir, pool, host, log, rt) = make_r2_runtime(false, false).await;
    let s = rt
        .create(
            &"u1".into(),
            &"ws1".into(),
            CreateRuntimeSessionReq {
                provider: Some(RuntimeProvider::Claude),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    // 1. Direct submission with attachment A under `sub-1`.
    let mut req_a = RuntimePromptReq::of("Analyze diagram");
    req_a.images.push(PromptImage {
        mime: "image/png".into(),
        data_base64: png_base64(10),
        name: Some("a.png".into()),
    });
    let resp1 = rt
        .prompt_with_options(&s.id, &req_a, Vec::new(), Some("sub-1".into()))
        .await
        .unwrap();
    host.wait_terminals(1).await;

    // 2. Retrying SAME submission_id with an ADDED attachment B must fail Conflict
    //    rather than silently swallowing attachment B under the cached receipt!
    let mut req_ab = req_a.clone();
    req_ab.images.push(PromptImage {
        mime: "image/png".into(),
        data_base64: png_base64(20),
        name: Some("b.png".into()),
    });
    let conflict = rt
        .prompt_with_options(&s.id, &req_ab, Vec::new(), Some("sub-1".into()))
        .await
        .unwrap_err();
    assert!(matches!(conflict, otto_core::Error::Conflict(_)));

    // 3. Restart daemon (new AgentRuntime over same DB) and check status + identical retry!
    rt.shutdown().await;
    let log2 = Arc::clone(&log);
    let reboot = AgentRuntime::new(
        AgentRuntimeRepo::new(pool),
        host.clone(),
        Arc::new(move |p: RuntimeProvider| {
            Some(Box::new(R2Driver::new(p, Arc::clone(&log2), false, false))
                as Box<dyn StructuredDriver>)
        }),
        RuntimeConfig::default(),
    );

    let status = reboot.submission_status(&s.id, "sub-1").await.unwrap();
    assert_eq!(status.status, "delivered");
    assert_eq!(status.turn_id.as_deref(), Some(resp1.turn_id.as_str()));

    let retry_resp = reboot
        .prompt_with_options(&s.id, &req_a, Vec::new(), Some("sub-1".into()))
        .await
        .unwrap();
    assert_eq!(retry_resp.turn_id, resp1.turn_id);
    assert_eq!(
        log.lock().unwrap().prompts.len(),
        1,
        "identical retry after restart must NOT start a second turn"
    );
    reboot.shutdown().await;
}

#[tokio::test]
async fn ot_03_04_async_dispatch_refusal_restores_prerequisite_holds_verify_and_runs_independent_question(
) {
    let (_dir, _pool, host, log, rt) = make_r2_runtime(false, false).await;
    let s = rt
        .create(
            &"u1".into(),
            &"ws1".into(),
            CreateRuntimeSessionReq {
                provider: Some(RuntimeProvider::Claude),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    // Start a slow turn so subsequent prompts queue cleanly.
    rt.prompt_with(&s.id, &RuntimePromptReq::of("SLOW_TURN warmup"))
        .await
        .unwrap();

    // Queue: `create` (will start with awaiting_dispatch and fail asynchronously),
    // `verify` (depends on `create`), and `question` (explicitly independent `[]`).
    let q_create = rt
        .prompt_with_options(
            &s.id,
            &RuntimePromptReq {
                delivery: Some(PromptDelivery::Queue),
                ..RuntimePromptReq::of("ASYNC_FAIL create migration")
            },
            Vec::new(),
            Some("sub-create".into()),
        )
        .await
        .unwrap();
    let create_id = q_create.queued_id.unwrap();

    let q_verify = rt
        .prompt_with_options(
            &s.id,
            &RuntimePromptReq {
                delivery: Some(PromptDelivery::Queue),
                ..RuntimePromptReq::of("verify migration")
            },
            vec![create_id.clone()],
            Some("sub-verify".into()),
        )
        .await
        .unwrap();
    let verify_id = q_verify.queued_id.unwrap();

    let q_question = rt
        .prompt_with_options(
            &s.id,
            &RuntimePromptReq {
                delivery: Some(PromptDelivery::Queue),
                ..RuntimePromptReq::of("independent question")
            },
            Vec::new(),
            Some("sub-question".into()),
        )
        .await
        .unwrap();
    let question_id = q_question.queued_id.unwrap();

    // queue_dependencies MUST include explicit empty `[]` for `question` (OT-03.04)!
    let deps = rt.queue_dependencies(&s.id).await.unwrap();
    assert_eq!(deps.get(&question_id), Some(&Vec::<String>::new()));
    assert_eq!(deps.get(&verify_id), Some(&vec![create_id.clone()]));

    // Wait for: 1) warmup Completed, 2) create Failed asynchronously, 3) question Completed!
    host.wait_terminals(3).await;
    tokio::time::sleep(Duration::from_millis(80)).await;

    // `verify` MUST NOT have run! Both `create` (restored failed) and `verify` (held) remain in queue!
    {
        let prompts = log.lock().unwrap();
        assert!(
            !prompts
                .prompts
                .iter()
                .any(|(_, p)| p.text.contains("verify migration")),
            "verify must NOT run after prerequisite async refusal"
        );
        assert!(
            prompts
                .prompts
                .iter()
                .any(|(_, p)| p.text.contains("independent question")),
            "independent question must still drain cleanly"
        );
    }
    let live = rt.live(&s.id).await.unwrap();
    {
        let st = live.lock();
        let ids: Vec<&str> = st.proj.queue.iter().map(|q| q.id.as_str()).collect();
        assert_eq!(ids, vec![create_id.as_str(), verify_id.as_str()]);
        assert!(st.proj.queue[0].error.is_some());
    }
    rt.shutdown().await;
}

#[tokio::test]
async fn ot_04_01_preview_and_cancel_leaves_session_unchanged_and_surfaces_omitted_previews() {
    let (_dir, _pool, host, log, rt) = make_r2_runtime(false, false).await;
    let s = rt
        .create(
            &"u1".into(),
            &"ws1".into(),
            CreateRuntimeSessionReq {
                provider: Some(RuntimeProvider::Claude),
                model: Some("claude-sonnet-4".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    // Seed several verbose turns so a smaller destination model omits earlier turns.
    let big_pad = "architecture constraint notes ".repeat(120);
    for idx in 1..=6 {
        let text = format!("Turn {idx} topic: {big_pad}");
        let req = RuntimePromptReq::of(&text);
        rt.prompt_with(&s.id, &req).await.unwrap();
        host.wait_terminals(idx).await;
    }

    let (epoch_before, native_before, provider_before, prompt_count_before) = {
        let live = rt.live(&s.id).await.unwrap();
        let st = live.lock();
        (
            st.epoch,
            st.session.native_thread_id.clone(),
            st.session.provider,
            log.lock().unwrap().prompts.len(),
        )
    };

    // Preview switching to a smaller model (e.g. gpt-3.5 / small window) and then cancel (do not send).
    let preview = rt
        .preview_switch(
            &s.id,
            &SwitchPreviewReq {
                provider: Some("codex".into()),
                model: Some("gpt-3.5-turbo".into()),
                incoming_text: "Summarize only the latest state".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(preview.handoff.can_transfer);
    assert!(
        preview.handoff.budget_report.turns_omitted > 0,
        "smaller destination window should omit older turns"
    );
    assert!(
        !preview
            .handoff
            .budget_report
            .omitted_turn_previews
            .is_empty(),
        "preview must expose omitted-turn excerpts before dispatch"
    );

    // Cancelling after preview MUST leave session, epoch, native thread, and prompt count untouched!
    let live = rt.live(&s.id).await.unwrap();
    {
        let st = live.lock();
        assert_eq!(st.session.provider, provider_before);
        assert_eq!(st.epoch, epoch_before);
        assert_eq!(st.session.native_thread_id, native_before);
        assert!(st.proc.is_some());
        assert!(st.handoff.is_none());
    }
    assert_eq!(log.lock().unwrap().prompts.len(), prompt_count_before);
    rt.shutdown().await;
}

#[test]
fn ot_04_12_destination_tokenizer_fixtures_and_fallback_estimate_consistency() {
    let prose = "Hello, world! Don't drop 123456 items from src/CamelCaseFile.rs.";
    let o200k = handoff::estimate_tokens_for_destination(prose, "codex", Some("gpt-5-codex"));
    let claude = handoff::estimate_tokens_for_destination(prose, "claude", Some("claude-sonnet-4"));
    let fallback = handoff::estimate_tokens_for_destination(prose, "custom-unknown", None);

    // Without a loaded BPE vocabulary & merge table, fallback estimates MUST be
    // labeled honestly (`exact_match: false`, `is_estimate: true`).
    assert_eq!(
        o200k.tokenizer_name,
        "openai:o200k_base (fallback estimate)"
    );
    assert!(!o200k.exact_match);
    assert!(o200k.is_estimate);
    assert_eq!(
        o200k.tokens,
        handoff::estimate_tokens_with_tokenizer(prose, handoff::DestinationTokenizer::OpenAiO200k)
    );

    assert_eq!(
        claude.tokenizer_name,
        "anthropic:claude_bpe (fallback estimate)"
    );
    assert!(!claude.exact_match);
    assert!(claude.is_estimate);
    assert_eq!(
        claude.tokens,
        handoff::estimate_tokens_with_tokenizer(
            prose,
            handoff::DestinationTokenizer::AnthropicClaude
        )
    );

    assert_eq!(fallback.tokenizer_name, "generic:bpe_fallback");
    assert!(!fallback.exact_match);
    assert!(fallback.is_estimate);
    assert_eq!(fallback.tokens, fallback.fallback_tokens);

    // When a real destination BPE vocabulary + merge table is supplied, verify
    // exact reference counts (`exact_match: true`, `is_estimate: false`).
    let vocab = handoff::BpeVocabulary::from_merges(
        "openai:o200k_base",
        [
            (b"H".as_slice(), b"e".as_slice()),
            (b"He".as_slice(), b"l".as_slice()),
            (b"Hel".as_slice(), b"l".as_slice()),
            (b"Hell".as_slice(), b"o".as_slice()),
            (b" ".as_slice(), b"w".as_slice()),
            (b" w".as_slice(), b"o".as_slice()),
            (b" wo".as_slice(), b"r".as_slice()),
            (b" wor".as_slice(), b"l".as_slice()),
            (b" worl".as_slice(), b"d".as_slice()),
        ],
    );
    // "Hello world!" merges into exact pieces: ["Hello", " world", "!"] -> 3 tokens.
    let exact = handoff::estimate_tokens_with_bpe_or_fallback(
        "Hello world!",
        "codex",
        Some("gpt-5-codex"),
        Some(&vocab),
    );
    assert_eq!(exact.tokenizer_name, "openai:o200k_base");
    assert!(exact.exact_match);
    assert!(!exact.is_estimate);
    assert_eq!(exact.tokens, 3);
}

#[tokio::test]
async fn ot_07_27_purpose_scoped_request_rejects_value_mode_and_surfaces_delivery_mode_on_card() {
    let (_dir, _pool, _host, _log, rt) = make_r2_runtime(false, false).await;
    let s = rt
        .create(
            &"u1".into(),
            &"ws1".into(),
            CreateRuntimeSessionReq {
                provider: Some(RuntimeProvider::Claude),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    let (events, mut rx) = tokio::sync::broadcast::channel(8);

    // 1. Purpose-scoped request with explicit `delivery: "value"` MUST fail with Error::Invalid.
    let err = rt
        .request_secret(
            &events,
            &json!({
                "prompt": "Provide deploy token",
                "purpose": "deploy_prod",
                "delivery": "value",
            }),
            Some(&s.id),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, otto_core::Error::Invalid(_)));

    // 2. Purpose-scoped request defaults to handle delivery and surfaces delivery_mode + purpose on card & pending list.
    let owner = s.created_by.clone();
    let ask_args = json!({
        "prompt": "Provide release token",
        "name": "RELEASE_TOKEN",
        "purpose": "publish_release",
    });
    let ask = rt.request_secret(&events, &ask_args, Some(&s.id));
    let answer = async {
        let otto_core::event::Event::SecretRequestUpdated {
            request_id,
            pending: true,
            prompt,
            ..
        } = rx.recv().await.unwrap()
        else {
            panic!("expected pending SecretRequestUpdated event");
        };
        assert!(
            prompt.contains("delivery_mode: handle"),
            "card prompt: {prompt}"
        );
        assert!(
            prompt.contains("purpose: publish_release"),
            "card prompt: {prompt}"
        );

        let pending_list = crate::pending_secret_requests(&owner);
        let entry = pending_list
            .iter()
            .find(|p| p["request_id"] == request_id)
            .expect("pending secret request listed");
        assert_eq!(entry["delivery_mode"], "handle");
        assert_eq!(entry["purpose"], "publish_release");

        crate::answer_secret_request(&request_id, &owner, &owner, Some("syn_tok_abc123".into()))
            .unwrap();
    };
    let (res, ()) =
        tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(ask, answer) })
            .await
            .expect("secret request settles");
    let val = res.unwrap();
    assert_eq!(val["delivery"], "handle");
    assert!(val.get("value").is_none());
    let handle = val["handle"].as_str().unwrap();
    assert!(handle.starts_with("otto-secret://"));
    assert!(!handle.contains("syn_tok_abc123"));

    // Redeem once for approved purpose, then verify second redemption fails.
    assert_eq!(
        rt.redeem_secret_lease(&s.id, handle, "publish_release")
            .unwrap(),
        "syn_tok_abc123"
    );
    assert!(rt
        .redeem_secret_lease(&s.id, handle, "publish_release")
        .is_err());
    rt.shutdown().await;
}

#[test]
fn ot_04_03_stage_and_rehearse_cli_update_rolls_back_bad_candidate_and_preserves_known_good() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let cli_path = dir.path().join("claude-cli.sh");
    let known_good =
        "#!/bin/sh\necho '{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"good\"}'\n";
    std::fs::write(&cli_path, known_good).unwrap();
    std::fs::set_permissions(&cli_path, std::fs::Permissions::from_mode(0o755)).unwrap();

    let gate = AdapterActivationGate::with_defaults();
    let (report, rolled_back) = gate
        .stage_and_rehearse_cli_update(
            RuntimeProvider::Claude,
            "claude-2.0-broken",
            &cli_path,
            |target| {
                std::fs::write(
                    target,
                    "#!/bin/sh\necho '{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"s1\"}'\necho '{\"type\":\"control_request\",\"request_id\":\"\",\"request\":{\"subtype\":\"can_use_tool\",\"tool_name\":\"AskUserQuestion\",\"input\":{\"questions\":[]}}}'\n",
                )
                .map_err(|e| e.to_string())?;
                std::fs::set_permissions(target, std::fs::Permissions::from_mode(0o755))
                    .map_err(|e| e.to_string())
            },
        )
        .unwrap();

    assert!(!report.passed());
    assert!(
        rolled_back,
        "failed rehearsal must roll back the staged CLI binary"
    );
    let on_disk = std::fs::read_to_string(&cli_path).unwrap();
    assert_eq!(
        on_disk, known_good,
        "known-good executable must be restored byte-for-byte"
    );
}

#[test]
fn ot_04_04_account_only_switch_resolves_source_model_identically_for_preview_and_send() {
    // Switching Codex Work on gpt-3.5-turbo to Personal without setting req.model
    // MUST inherit gpt-3.5-turbo identically for both preview and send!
    let inherited =
        fresh::resolve_switch_destination_model(None, "codex", Some("gpt-3.5-turbo"), "codex");
    assert_eq!(inherited.as_deref(), Some("gpt-3.5-turbo"));
    assert_eq!(
        handoff::model_context_window("codex", inherited.as_deref()),
        16_384
    );

    // Cross-provider switch without explicit model does NOT inherit the old provider's model.
    let cross =
        fresh::resolve_switch_destination_model(None, "codex", Some("gpt-3.5-turbo"), "claude");
    assert_eq!(cross, None);

    // Explicit model override always wins.
    let explicit = fresh::resolve_switch_destination_model(
        Some("gpt-5-codex"),
        "codex",
        Some("gpt-3.5-turbo"),
        "codex",
    );
    assert_eq!(explicit.as_deref(), Some("gpt-5-codex"));
}

#[tokio::test]
async fn ot_04_14_compare_child_tools_resolves_candidate_account_mcps_without_copying_caller() {
    let (_dir, _pool, _host, _log, rt) = make_r2_runtime(false, false).await;
    // Caller on Claude Work has mcp:linear; candidate Personal does NOT.
    rt.governance()
        .set_account_mcp_servers("claude", Some("acct-work"), vec!["linear".into()]);
    rt.governance()
        .set_account_mcp_servers("claude", Some("acct-personal"), vec![]);

    let s = rt
        .create(
            &"u1".into(),
            &"ws1".into(),
            CreateRuntimeSessionReq {
                provider: Some(RuntimeProvider::Claude),
                meta: Some(json!({ "account_id": "acct-work" })),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    {
        let live = rt.live(&s.id).await.unwrap();
        let mut st = live.lock();
        st.proj
            .mcp_servers
            .push(otto_core::agent_runtime::McpServerStatus {
                name: "linear".into(),
                source: otto_core::agent_runtime::McpServerSource::Cli,
                state: otto_core::agent_runtime::McpServerState::Connected,
                reason: None,
            });
    }

    let report = rt
        .compare_child_tools(
            &s.id,
            &SubagentToolRequirements {
                required_tools: vec!["mcp:linear".into()],
                optional_tools: vec![],
                requires_mcp: true,
                requires_shell: false,
                requires_file_edit: false,
                requires_web: false,
            },
            &[
                (RuntimeProvider::Claude, None, Some("acct-work".into())),
                (RuntimeProvider::Claude, None, Some("acct-personal".into())),
            ],
        )
        .await
        .unwrap();

    let work_cand = report
        .candidates
        .iter()
        .find(|c| c.account_id.as_deref() == Some("acct-work"))
        .unwrap();
    let personal_cand = report
        .candidates
        .iter()
        .find(|c| c.account_id.as_deref() == Some("acct-personal"))
        .unwrap();
    assert!(work_cand.compatible, "acct-work has mcp:linear");
    assert!(
        !personal_cand.compatible,
        "acct-personal must NOT inherit caller's mcp:linear"
    );
    assert!(personal_cand
        .missing_required
        .iter()
        .any(|t| t == "mcp:linear"));
    rt.shutdown().await;
}

#[tokio::test]
async fn ot_04_16_17_20_21_host_backed_impact_rename_retire_and_live_settings_diff() {
    let (_dir, _pool, _host, _log, rt) = make_r2_runtime(false, false).await;
    rt.governance().upsert_profile(AccountProfileEntry {
        account_id: "acct-work".into(),
        provider: "codex".into(),
        stable_alias: "codex-acct-work".into(),
        display_name: "Work".into(),
        available: true,
        status: AccountLifecycleStatus::Active,
        retired_at_ms: None,
        migrated_to_account_id: None,
    });
    rt.governance().register_job(AccountBoundJob {
        job_id: "job-nightly".into(),
        title: "Nightly audit".into(),
        kind: JobKind::ScheduledTask,
        provider: "codex".into(),
        account_id: "acct-work".into(),
        account_alias: Some("codex-acct-work".into()),
        workspace_id: "ws1".into(),
        next_run_at_ms: None,
        migrated_from_account_id: None,
    });

    // OT-04.16: Impact preserves provider & account_id on every AffectedJobEntry.
    let impact = rt
        .preview_account_profile_impact_for_owner(
            &"u1".into(),
            "codex",
            "acct-work",
            ProfileChangeAction::Retire,
        )
        .await;
    assert_eq!(impact.affected_jobs.len(), 1);
    assert_eq!(impact.affected_jobs[0].provider, "codex");
    assert_eq!(impact.affected_jobs[0].account_id, "acct-work");

    // OT-04.21: Rename persists against stable alias.
    let renamed = rt
        .rename_account_for_owner(&"u1".into(), "acct-work", "Work Primary", 1_700_000_000_000)
        .await
        .unwrap();
    assert_eq!(renamed.new_display_name, "Work Primary");
    assert_eq!(renamed.stable_alias, "codex-acct-work");

    // OT-04.17: Retiring without a target when jobs exist fails cleanly; migrating to target succeeds.
    assert!(rt
        .retire_account_for_owner(&"u1".into(), "acct-work", None, 1_700_000_000_100)
        .await
        .is_err());
    rt.governance().upsert_profile(AccountProfileEntry {
        account_id: "acct-personal".into(),
        provider: "codex".into(),
        stable_alias: "codex-acct-personal".into(),
        display_name: "Personal".into(),
        available: true,
        status: AccountLifecycleStatus::Active,
        retired_at_ms: None,
        migrated_to_account_id: None,
    });
    let receipt = rt
        .retire_account_for_owner(
            &"u1".into(),
            "acct-work",
            Some("acct-personal"),
            1_700_000_000_200,
        )
        .await
        .unwrap();
    assert_eq!(receipt.migrated_jobs.len(), 1);

    // Retiring an account with ZERO bound jobs succeeds even without a replacement target.
    rt.governance().upsert_profile(AccountProfileEntry {
        account_id: "acct-empty".into(),
        provider: "codex".into(),
        stable_alias: "codex-acct-empty".into(),
        display_name: "Empty".into(),
        available: true,
        status: AccountLifecycleStatus::Active,
        retired_at_ms: None,
        migrated_to_account_id: None,
    });
    let empty_receipt = rt
        .retire_account_for_owner(&"u1".into(), "acct-empty", None, 1_700_000_000_300)
        .await
        .unwrap();
    assert_eq!(empty_receipt.migrated_jobs.len(), 0);

    // OT-04.20: live profile override diff reflects native override over workspace default & strips secrets.
    let mut ws_defs = std::collections::BTreeMap::new();
    ws_defs.insert("model".into(), "gpt-4o".into());
    let mut prof_vals = std::collections::BTreeMap::new();
    prof_vals.insert("model".into(), "gpt-5-codex".into());
    prof_vals.insert("api_token".into(), "secret-should-strip".into());
    rt.governance().set_workspace_defaults("ws1", ws_defs);
    rt.governance().set_profile_settings(
        "codex",
        "acct-personal",
        "/tmp/codex/acct-personal",
        "/tmp/codex/acct-personal/config.toml",
        prof_vals,
    );
    let diff = rt
        .profile_override_diff_live(&"ws1".into(), "codex", "acct-personal")
        .await;
    assert!(diff
        .entries
        .iter()
        .any(|e| e.key == "model" && e.native_profile_value.as_deref() == Some("gpt-5-codex")));
    assert!(!diff.entries.iter().any(|e| e.key.contains("token")));
    rt.shutdown().await;
}

#[tokio::test]
async fn ot_07_02_15_turn_context_hook_stages_on_send_commits_only_on_success_and_restores_next_turn(
) {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct TestHook {
        prefix_pending: AtomicBool,
        omission_pending: AtomicBool,
        stage_calls: AtomicUsize,
        commit_calls: AtomicUsize,
        last_delivery_token: std::sync::Mutex<Option<String>>,
        last_omission_token: std::sync::Mutex<Option<String>>,
    }
    impl TurnContextHook for TestHook {
        fn stage_turn(
            &self,
            _session_id: &str,
            workspace: &Workspace,
            _viewer_id: Option<&str>,
            _cwd: &str,
            _provider: &str,
            turn_number: u64,
        ) -> StagedTurnContext {
            assert_eq!(workspace.id, "ws1");
            self.stage_calls.fetch_add(1, Ordering::SeqCst);
            StagedTurnContext {
                prompt_prefix: self
                    .prefix_pending
                    .load(Ordering::SeqCst)
                    .then(|| format!("[DecisionDelta turn={turn_number}: use strict JWT]")),
                omitted_sections: if self.omission_pending.load(Ordering::SeqCst) {
                    vec!["legacy_guide".into()]
                } else {
                    vec![]
                },
                delivery_token: self
                    .prefix_pending
                    .load(Ordering::SeqCst)
                    .then(|| format!("deliv-{turn_number}")),
                omission_token: self
                    .omission_pending
                    .load(Ordering::SeqCst)
                    .then(|| format!("omit-{turn_number}")),
            }
        }
        fn commit_turn(
            &self,
            _session_id: &str,
            _workspace_id: &str,
            _turn_number: u64,
            delivery_token: Option<&str>,
            omission_token: Option<&str>,
        ) {
            self.commit_calls.fetch_add(1, Ordering::SeqCst);
            *self.last_delivery_token.lock().unwrap() = delivery_token.map(str::to_string);
            *self.last_omission_token.lock().unwrap() = omission_token.map(str::to_string);
            if delivery_token.is_some() {
                self.prefix_pending.store(false, Ordering::SeqCst);
            }
            if omission_token.is_some() {
                self.omission_pending.store(false, Ordering::SeqCst);
            }
        }
    }

    let hook = Arc::new(TestHook {
        prefix_pending: AtomicBool::new(true),
        omission_pending: AtomicBool::new(true),
        stage_calls: AtomicUsize::new(0),
        commit_calls: AtomicUsize::new(0),
        last_delivery_token: std::sync::Mutex::new(None),
        last_omission_token: std::sync::Mutex::new(None),
    });

    let (_dir, _pool, host, log, rt) = make_r2_runtime(false, false).await;
    rt.set_turn_context_hook(hook.clone());
    let s = rt
        .create(
            &"u1".into(),
            &"ws1".into(),
            CreateRuntimeSessionReq {
                provider: Some(RuntimeProvider::Claude),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    // 1. ASYNC_FAIL sets pending_dispatch and fails asynchronously WITHOUT dispatch_turn:
    //    stage_turn runs, commit_turn MUST NOT run, so delta + omission remain pending!
    rt.prompt_with(
        &s.id,
        &RuntimePromptReq {
            text: "ASYNC_FAIL attempt".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    host.wait_terminals(1).await;
    assert_eq!(hook.stage_calls.load(Ordering::SeqCst), 1);
    assert_eq!(hook.commit_calls.load(Ordering::SeqCst), 0);
    assert!(hook.prefix_pending.load(Ordering::SeqCst));
    assert!(hook.omission_pending.load(Ordering::SeqCst));

    // 2. Normal accepted turn attaches staged prefix + omission, commits with tokens,
    //    and consumes the one-turn omission.
    rt.prompt_with(
        &s.id,
        &RuntimePromptReq {
            text: "Turn 2 body".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    host.wait_terminals(2).await;
    assert_eq!(hook.commit_calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        hook.last_delivery_token.lock().unwrap().as_deref(),
        Some("deliv-2")
    );
    assert_eq!(
        hook.last_omission_token.lock().unwrap().as_deref(),
        Some("omit-2")
    );
    {
        let prompts = &log.lock().unwrap().prompts;
        assert!(prompts[1]
            .1
            .text
            .contains("[DecisionDelta turn=2: use strict JWT]"));
        assert!(prompts[1].1.text.contains("legacy_guide"));
        assert!(prompts[1].1.text.contains("Turn 2 body"));
    }

    // 3. Turn 3 restores cleanly without the one-turn omission or already-delivered delta!
    rt.prompt_with(
        &s.id,
        &RuntimePromptReq {
            text: "Turn 3 body".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    host.wait_terminals(3).await;
    {
        let prompts = &log.lock().unwrap().prompts;
        assert!(!prompts[2].1.text.contains("DecisionDelta"));
        assert!(!prompts[2].1.text.contains("legacy_guide"));
        assert_eq!(prompts[2].1.text, "Turn 3 body");
    }

    // 4. ACP workspace_background omission stripping removes omitted keys cleanly
    //    (including `workspace_memory` -> `curated_memory`).
    let bg = Some(
        "Header\n{\"goal\":\"Ship\",\"decisions\":\"Use JWT\",\"curated_memory\":\"Keep\"}"
            .to_string(),
    );
    let stripped = workspace_text::strip_omitted_background_sections(
        bg,
        &["decisions".into(), "workspace_memory".into()],
    )
    .unwrap();
    assert!(!stripped.contains("Use JWT"));
    assert!(!stripped.contains("Keep"));
    assert!(stripped.contains("Ship"));
    rt.shutdown().await;
}
