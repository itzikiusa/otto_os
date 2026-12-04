use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use otto_core::event::Event;
use sqlx::sqlite::SqlitePoolOptions;
use tokio::sync::{broadcast, mpsc};

use super::*;
use crate::executor::{AgentOutput, AgentProgress, FlowAgentExecutor, FlowTurn};

type Script = dyn Fn(&FlowTurn, usize) -> Value + Send + Sync;

struct MockFlowExecutor {
    calls: Mutex<Vec<FlowTurn>>,
    script: Box<Script>,
    hold_first: bool,
}

impl MockFlowExecutor {
    fn new(script: impl Fn(&FlowTurn, usize) -> Value + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            script: Box::new(script),
            hold_first: false,
        })
    }
    fn with_held_first_turn() -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            hold_first: true,
            script: Box::new(
                |_, _| json!({"checks":[{"command":"check","passed":true,"evidence":"exit 0"}]}),
            ),
        })
    }
}

#[async_trait]
impl FlowAgentExecutor for MockFlowExecutor {
    async fn resolve(
        &self,
        _: &str,
        assignment: &FlowRoleAssignment,
    ) -> Result<FlowRoleAssignment> {
        Ok(FlowRoleAssignment {
            provider: Some(assignment.provider.clone().unwrap_or_else(|| "fake".into())),
            model: Some(
                assignment
                    .model
                    .clone()
                    .unwrap_or_else(|| "flagship".into()),
            ),
            effort: assignment.effort.clone(),
        })
    }

    async fn root(&self, run: &ThreadFlowRun) -> Result<Option<Id>> {
        Ok(Some(
            run.root_session_id
                .clone()
                .unwrap_or_else(|| "root-thread".into()),
        ))
    }

    async fn execute(
        &self,
        turn: FlowTurn,
        progress: mpsc::UnboundedSender<AgentProgress>,
        cancel: CancelSignal,
    ) -> Result<AgentOutput> {
        let n = {
            let mut calls = self.calls.lock().unwrap();
            calls.push(turn.clone());
            calls.len()
        };
        let session = turn.thread.clone().unwrap_or_else(|| format!("worker-{n}"));
        let _ = progress.send(AgentProgress::Started(session.clone()));
        if self.hold_first && n == 1 {
            cancel.cancelled().await;
        }
        tokio::task::yield_now().await;
        Ok(AgentOutput {
            session_id: Some(session),
            model: turn.assignment.model.clone(),
            usage: otto_core::agent_runtime::TurnTokenUsage {
                input_tokens: 10,
                output_tokens: 5,
                cached_input_tokens: Some(8),
                ..Default::default()
            },
            reply: (self.script)(&turn, n).to_string(),
            completed_commands: vec!["check".into()],
            ..AgentOutput::default()
        })
    }
}

async fn setup(
    executor: Arc<MockFlowExecutor>,
) -> (
    Arc<FlowsService>,
    broadcast::Receiver<Event>,
    tempfile::TempDir,
) {
    let fs = tempfile::tempdir().unwrap();
    // Keep the SQLite files and scratch worktrees outside the source repo.
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    sqlx::raw_sql(include_str!(
        "../../../otto-state/migrations/0257_thread_flows.sql"
    ))
    .execute(&pool)
    .await
    .unwrap();
    let (events, rx) = broadcast::channel(512);
    let service =
        FlowsService::with_executor(pool.into(), events, executor, fs.path().join("worktrees"));
    service.initialize().await.unwrap();
    (service, rx, fs)
}

fn step(key: &str, kind: StepKind) -> FlowStepSpec {
    FlowStepSpec {
        key: key.into(),
        title: key.into(),
        kind,
        enabled: true,
        skippable: true,
        delegate_to_ai: false,
        multi_model: false,
        budget_secs: 30,
        description: String::new(),
    }
}

fn request(path: &Path, steps: Vec<FlowStepSpec>, patch: Value) -> StartThreadFlowReq {
    let mut override_ = json!({
        "steps": steps, "min_free_disk_gb":0, "max_ram_percent":100, "max_worktrees":1,
        "require_build_gate_before_review":false,
    });
    for (k, v) in patch.as_object().unwrap() {
        override_[k] = v.clone();
    }
    StartThreadFlowReq {
        preset_id: "/feat".into(),
        root_session_id: None,
        title: None,
        prompt: "Implement and validate the requested behavior".into(),
        cwd: path.to_string_lossy().into_owned(),
        skills: Vec::new(),
        external_links: Vec::new(),
        instructions: String::new(),
        config_override: Some(override_),
    }
}

async fn until(service: &FlowsService, id: &Id, expected: RunStatus) -> FlowRunSnapshot {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let snap = service.snapshot(id).await.unwrap();
            if snap.run.status == expected {
                return snap;
            }
            assert!(
                !snap.run.status.terminal(),
                "run settled early: {:?} {:?}",
                snap.run.status,
                snap.run.error_message
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("expected flow state")
}

#[tokio::test]
async fn waits_for_user_then_resumes_and_broadcasts_the_persisted_rows() {
    let executor = MockFlowExecutor::new(|t, n| {
        if n == 1 {
            return json!({"questions":[{"question":"Which tolerance?","options":["strict","loose"]}]});
        }
        if t.role == AgentRole::Planner {
            assert!(t.prompt.contains("strictly checked"));
        }
        json!({"summary":"verified summary"})
    });
    let (svc, mut events, fs) = setup(executor.clone()).await;
    let mut skipped = step("skip", StepKind::Scan);
    skipped.enabled = false;
    let start = svc
        .start(
            "w".into(),
            "u".into(),
            request(
                fs.path(),
                vec![
                    step("plan", StepKind::Plan),
                    skipped,
                    step("final", StepKind::FinalSummary),
                ],
                json!({}),
            ),
        )
        .await
        .unwrap();
    let data = until(&svc, &start.run.id, RunStatus::WaitingInput).await;
    assert_eq!(data.steps[0].status, StepStatus::WaitingInput);
    assert_eq!(data.steps[1].status, StepStatus::Skipped);
    assert_eq!(executor.calls.lock().unwrap().len(), 1);
    let q = data.questions.first().unwrap();
    assert_eq!(q.status, QuestionStatus::Open);
    let found = std::iter::from_fn(|| events.try_recv().ok()).any(|event| match event {
        Event::ThreadFlowUpdated {
            workspace_id,
            run_id,
            root_session_id,
            kind,
            payload,
        } => {
            assert_eq!(workspace_id, "w");
            assert_eq!(run_id, start.run.id);
            assert_eq!(root_session_id.as_deref(), Some("root-thread"));
            kind == "question" && payload["id"] == q.id
        }
        _ => false,
    });
    assert!(found);
    svc.answer(
        &start.run.id,
        &q.id,
        "u",
        AnswerFlowQuestionReq {
            answer: "strictly checked".into(),
            dismiss: false,
        },
    )
    .await
    .unwrap();
    let data = until(&svc, &start.run.id, RunStatus::Completed).await;
    assert_eq!(data.questions[0].status, QuestionStatus::AnsweredUser);
    assert_eq!(data.run.metrics.tokens_in, 30);
    assert_eq!(data.run.metrics.tokens_out, 15);
    assert_eq!(data.run.metrics.tokens_cached, 24);
    assert_eq!(
        data.run.summary_markdown.as_deref(),
        Some("verified summary")
    );
    assert!(data.run.context_digest.is_some());
    assert!(
        executor
            .calls
            .lock()
            .unwrap()
            .iter()
            .all(|t| t.thread.is_none())
    );
}

#[tokio::test]
async fn delegates_questions_and_reuses_only_matching_threads() {
    let executor = MockFlowExecutor::new(|t, n| {
        if t.role == AgentRole::Conductor {
            return json!({"answer":"use the default"});
        }
        if n == 1 {
            return json!({"questions":[{"question":"Which option?"}]});
        }
        assert!(t.prompt.contains("use the default") || !t.label.starts_with("plan"));
        json!({"summary":"ok"})
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let req = request(
        fs.path(),
        vec![
            step("plan", StepKind::Plan),
            step("summary", StepKind::FinalSummary),
        ],
        json!({"delegate_questions_to_ai":true,"session_mode":"reuse"}),
    );
    let start = svc.start("w".into(), "u".into(), req).await.unwrap();
    let end = until(&svc, &start.run.id, RunStatus::Completed).await;
    assert_eq!(end.questions[0].status, QuestionStatus::AnsweredAi);
    let calls = executor.calls.lock().unwrap();
    assert_eq!(calls[2].thread.as_deref(), Some("worker-1"));
    assert!(calls[3].thread.is_none());
}

#[tokio::test]
async fn build_gate_precedes_lenses_dedup_fixes_and_a_second_verified_review() {
    let executor = MockFlowExecutor::new(|t, _| match t.role {
        AgentRole::Scanner => {
            json!({"checks":[{"command":"check","passed":true,"evidence":"exit 0"}]})
        }
        AgentRole::LensReviewer if t.label.contains("lens-1-") => json!({"findings":[{
            "lens":"correctness","severity":"major","title":"Wrong state update","file_path":"a.txt",
            "line_start":4,"claim":"Uses old value","evidence":"a.txt line 4",
        }]}),
        AgentRole::Skeptic => {
            let claims: Vec<ThreadFlowFinding> = serde_json::from_str(
                t.prompt
                    .split_once("Provide every id exactly once.\n")
                    .unwrap()
                    .1
                    .lines()
                    .next()
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(claims.len(), 1);
            let status = if claims[0].status == FindingStatus::Fixed {
                "reverified"
            } else {
                "verified"
            };
            json!({"verifications":[{"id":claims[0].id,"status":status,"note":"Checked the updated value against source"}]})
        }
        AgentRole::Fixer => {
            std::fs::write(t.cwd.join("a.txt"), "fixed by worker\n").unwrap();
            json!({"summary":"updated it"})
        }
        AgentRole::LensReviewer => {
            assert!(t.prompt.contains("Changes since the preceding review:"));
            assert!(t.prompt.contains("+fixed by worker"));
            assert!(!t.prompt.contains("diff --git a/user.txt"));
            json!({"summary":"delta checked"})
        }
        _ => json!({"summary":"settled"}),
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let repo = fs.path().join("review-repo");
    fixture_repo(&repo).await;
    let req = request(
        &repo,
        vec![
            step("review", StepKind::FullReview),
            step("fix", StepKind::FixLoop),
            step("summary", StepKind::FinalSummary),
        ],
        json!({"require_build_gate_before_review":true,"review_fix_iterations":1,"max_worktrees":2,
        "review_lenses":["correctness","tests"]}),
    );
    let start = svc.start("w".into(), "u".into(), req).await.unwrap();
    let end = until(&svc, &start.run.id, RunStatus::Completed).await;
    assert_eq!(end.run.current_iteration, 2);
    assert_eq!(end.tasks[0].status, TaskStatus::Done);
    assert!(
        end.findings
            .iter()
            .any(|f| f.status == FindingStatus::Deduped)
    );
    assert!(
        end.findings
            .iter()
            .any(|f| f.status == FindingStatus::Reverified)
    );
    let roles: Vec<_> = executor
        .calls
        .lock()
        .unwrap()
        .iter()
        .map(|t| t.role)
        .collect();
    assert_eq!(
        roles,
        [
            AgentRole::Scanner,
            AgentRole::LensReviewer,
            AgentRole::LensReviewer,
            AgentRole::Skeptic,
            AgentRole::Fixer,
            AgentRole::Scanner,
            AgentRole::LensReviewer,
            AgentRole::LensReviewer,
            AgentRole::Skeptic,
            AgentRole::Summarizer
        ]
    );
}

#[tokio::test]
async fn boot_recovery_pauses_interrupted_runs_and_retries_their_pending_step() {
    let executor = MockFlowExecutor::new(|_, _| json!({"summary":"recovered"}));
    let (svc, _, fs) = setup(executor.clone()).await;
    let req = request(
        fs.path(),
        vec![step("summary", StepKind::FinalSummary)],
        json!({}),
    );
    let start = svc.start("w".into(), "u".into(), req).await.unwrap();
    let complete = until(&svc, &start.run.id, RunStatus::Completed).await;
    let id = complete.run.id;
    svc.store
        .change(&id, |snap, _| {
            snap.run.status = RunStatus::Running;
            snap.run.finished_at = None;
            snap.steps[0].status = StepStatus::Running;
            snap.steps[0].finished_at = None;
            Ok(())
        })
        .await
        .unwrap();
    let (events, _) = broadcast::channel(32);
    let restarted = FlowsService::with_executor(
        svc.store.pool.clone(),
        events,
        executor.clone(),
        fs.path().join("worktrees"),
    );
    restarted.initialize().await.unwrap();
    let paused = restarted.snapshot(&id).await.unwrap();
    assert_eq!(paused.run.status, RunStatus::Paused);
    assert_eq!(paused.steps[0].status, StepStatus::Pending);
    restarted
        .control(
            &id,
            ControlFlowReq {
                action: ControlAction::Resume,
                step_key: None,
                reason: None,
            },
        )
        .await
        .unwrap();
    until(&restarted, &id, RunStatus::Completed).await;
    assert_eq!(
        executor.calls.lock().unwrap().len(),
        1,
        "settled receipt must survive restart"
    );
}

#[tokio::test]
async fn preset_overrides_are_scoped_and_reset_with_the_factory_shortcut() {
    let (svc, _, _) = setup(MockFlowExecutor::new(|_, _| json!({}))).await;
    let presets = crate::presets::list(&svc.store, None).await.unwrap();
    assert_eq!(presets.len(), 10);
    let shortcuts: Vec<_> = presets
        .iter()
        .filter_map(|p| p.shortcut.as_deref())
        .collect();
    assert_eq!(
        shortcuts,
        [
            "/feat",
            "/perf",
            "/review",
            "/tests",
            "/bugfix",
            "/refactor",
            "/security",
            "/fixloop",
            "/docs",
            "/release"
        ]
    );
    let initial = crate::presets::resolve(&svc.store, Some("one"), "feature-implementation")
        .await
        .unwrap();
    let overridden = crate::presets::update(
        &svc.store,
        initial,
        "u",
        UpdateFlowPresetReq {
            workspace_id: Some("one".into()),
            shortcut: Some(Some("/ship".into())),
            config: Some(json!({"roles":{"planner":{"provider":"codex","effort":"high"}}})),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(overridden.id, "feature-implementation");
    assert_eq!(
        overridden.config.roles.planner.provider.as_deref(),
        Some("codex")
    );
    assert_eq!(
        crate::presets::resolve(&svc.store, Some("one"), "/ship")
            .await
            .unwrap()
            .id,
        overridden.id
    );
    assert!(
        crate::presets::resolve(&svc.store, Some("two"), "/ship")
            .await
            .is_err()
    );
    assert!(
        crate::presets::delete(&svc.store, overridden, Some("one"))
            .await
            .unwrap()
    );
    assert!(
        crate::presets::resolve(&svc.store, Some("one"), "/feat")
            .await
            .is_ok()
    );
}

async fn fixture_repo(path: &Path) {
    async fn git(path: &Path, args: &[&str]) -> Vec<u8> {
        let out = otto_git_cmd::hardened_command()
            .current_dir(path)
            .args(args)
            .output()
            .await
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    }
    tokio::fs::create_dir_all(path).await.unwrap();
    git(path, &["init", "-q"]).await;
    for file in ["a.txt", "b.txt", "user.txt"] {
        tokio::fs::write(path.join(file), "base\n").await.unwrap();
    }
    git(path, &["add", "."]).await;
    git(
        path,
        &[
            "-c",
            "user.name=Flow Test",
            "-c",
            "user.email=flow@example.invalid",
            "commit",
            "-qm",
            "Fixture",
        ],
    )
    .await;
    tokio::fs::write(path.join("user.txt"), "caller staged change\n")
        .await
        .unwrap();
    git(path, &["add", "user.txt"]).await;
    tokio::fs::write(path.join("user.txt"), "caller also has unstaged changes\n")
        .await
        .unwrap();
}

#[tokio::test]
async fn worktree_tasks_integrate_disjoint_changes_and_keep_the_callers_index() {
    let executor = MockFlowExecutor::new(|turn, _| match turn.role {
        AgentRole::Planner => json!({"tasks":[
            {"title":"A","description":"update A","owned_files":["a.txt"]},
            {"title":"B","description":"update B","owned_files":["b.txt"]}
        ]}),
        AgentRole::Implementer => {
            let file = if turn.prompt.contains("a.txt") {
                "a.txt"
            } else {
                "b.txt"
            };
            assert!(turn.prompt.contains("Keep the public contract"));
            assert!(turn.prompt.contains("integration-skill"));
            assert_eq!(
                std::fs::read_to_string(turn.cwd.join("user.txt")).unwrap(),
                "caller also has unstaged changes\n"
            );
            std::fs::write(turn.cwd.join(file), "worker change\n").unwrap();
            json!({"summary":"integrated","skill_checks":[
                {"skill":"integration-skill","kind":"skill","passed":true,"detail":"Followed the skill's task checklist"},
                {"skill":"integration-skill","kind":"eval","passed":true,"detail":"Ran the requested assertion"}
            ]})
        }
        AgentRole::TaskReviewer => json!({"approved":true,"summary":"reviewed"}),
        _ => json!({"summary":"done"}),
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let mut req = request(
        &repo,
        vec![
            step("list", StepKind::TaskList),
            step("implement", StepKind::Implement),
            step("review", StepKind::TaskReview),
            step("summary", StepKind::FinalSummary),
        ],
        json!({"max_worktrees":2,"max_parallel_agents":2}),
    );
    req.skills = vec!["integration-skill".into()];
    req.instructions = "Keep the public contract".into();
    let start = svc.start("w".into(), "u".into(), req).await.unwrap();
    let end = until(&svc, &start.run.id, RunStatus::Completed).await;
    for file in ["a.txt", "b.txt"] {
        assert_eq!(
            tokio::fs::read_to_string(repo.join(file)).await.unwrap(),
            "worker change\n"
        );
    }
    assert_eq!(
        tokio::fs::read_to_string(repo.join("user.txt"))
            .await
            .unwrap(),
        "caller also has unstaged changes\n"
    );
    let staged = otto_git_cmd::hardened_command()
        .current_dir(&repo)
        .args(["show", ":user.txt"])
        .output()
        .await
        .unwrap();
    assert_eq!(staged.stdout, b"caller staged change\n");
    assert!(
        end.tasks
            .iter()
            .all(|t| t.status == TaskStatus::Done && t.skill_checks.len() == 2)
    );
    assert_ne!(end.tasks[0].worktree_path, end.tasks[1].worktree_path);
    assert!(end.run.metrics.tokens_saved_estimate > 0);
    assert!(
        executor
            .calls
            .lock()
            .unwrap()
            .iter()
            .filter(|t| t.role == AgentRole::Implementer)
            .all(|t| !t.read_only && t.cwd != repo)
    );
}

#[tokio::test]
async fn resource_warning_pauses_before_dispatch() {
    let executor = MockFlowExecutor::new(|_, _| panic!("must pause before starting a worker"));
    let (svc, _, fs) = setup(executor).await;
    let start = svc
        .start(
            "w".into(),
            "u".into(),
            request(
                fs.path(),
                vec![step("plan", StepKind::Plan)],
                json!({"min_free_disk_gb":1e9}),
            ),
        )
        .await
        .unwrap();
    let paused = until(&svc, &start.run.id, RunStatus::Paused).await;
    assert!(
        paused
            .run
            .metrics
            .resources
            .unwrap()
            .warning
            .unwrap()
            .contains("free")
    );
    assert!(paused.agents.is_empty());
}

#[tokio::test]
async fn gate_rejects_a_success_claim_for_a_command_the_agent_did_not_run() {
    let executor = MockFlowExecutor::new(|t, _| {
        assert_eq!(
            t.role,
            AgentRole::Scanner,
            "a failed gate must prevent review dispatch"
        );
        json!({"checks":[{"command":"unobserved build","passed":true,"evidence":"reported exit 0"}]})
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let req = request(
        fs.path(),
        vec![
            step("gate", StepKind::VerifyGate),
            step("review", StepKind::FullReview),
        ],
        json!({}),
    );
    let start = svc.start("w".into(), "u".into(), req).await.unwrap();
    let failed = until(&svc, &start.run.id, RunStatus::Failed).await;
    assert!(
        failed
            .run
            .error_message
            .unwrap()
            .contains("did not pass with evidence")
    );
    assert_eq!(executor.calls.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn performance_summary_preserves_structured_measurements() {
    let executor = MockFlowExecutor::new(|t, _| {
        if t.role == AgentRole::Scanner {
            return json!({"summary":"Baseline p95 latency was 80 ms"});
        }
        assert!(t.prompt.contains("Baseline p95 latency was 80 ms"));
        json!({"summary":"p95 improved", "comparison":[{
            "metric":"p95 latency","baseline":80,"after":64,"delta":-16,"improved":true,"unit":"ms"
        }]})
    });
    let (svc, _, fs) = setup(executor).await;
    let mut req = request(
        fs.path(),
        vec![
            step("perf_scan", StepKind::Scan),
            step("summary", StepKind::FinalSummary),
        ],
        json!({}),
    );
    req.preset_id = "/perf".into();
    let start = svc.start("w".into(), "u".into(), req).await.unwrap();
    let end = until(&svc, &start.run.id, RunStatus::Completed).await;
    let comparison = end.run.comparison.unwrap();
    assert_eq!(comparison[0].baseline, MetricValue::Number(80.0));
    assert_eq!(comparison[0].after, MetricValue::Number(64.0));
    assert!(comparison[0].improved);
}

#[tokio::test]
async fn rest_contract_exercises_preset_crud_and_workspace_roles() {
    use axum::{
        Extension,
        body::{Body, to_bytes},
        http::{Request, StatusCode},
    };
    use otto_core::auth::{AuthUser, BoxFuture, RoleChecker};
    use otto_core::domain::{User, WorkspaceRole};
    use tower::ServiceExt;

    struct Roles;
    impl RoleChecker for Roles {
        fn check<'a>(
            &'a self,
            _: &'a User,
            ws: &'a Id,
            _: WorkspaceRole,
        ) -> BoxFuture<'a, Result<()>> {
            Box::pin(async move {
                if ws == "visible" {
                    Ok(())
                } else {
                    Err(Error::Forbidden("workspace role denied".into()))
                }
            })
        }
    }

    struct TestCtx(Arc<FlowsService>, Arc<dyn RoleChecker>);
    impl crate::FlowsCtx for TestCtx {
        fn flows(&self) -> &Arc<FlowsService> {
            &self.0
        }
        fn roles(&self) -> &Arc<dyn RoleChecker> {
            &self.1
        }
    }

    let (svc, _, fs) = setup(MockFlowExecutor::new(|_, _| json!({}))).await;
    let run = svc
        .start(
            "visible".into(),
            "editor".into(),
            request(fs.path(), vec![step("plan", StepKind::Plan)], json!({})),
        )
        .await
        .unwrap();
    let run_path = format!("/thread-flows/{}", run.run.id);
    let router = crate::api_router(Arc::new(TestCtx(svc, Arc::new(Roles)))).layer(Extension(
        AuthUser(User {
            id: "editor".into(),
            username: "editor".into(),
            display_name: "Editor".into(),
            is_root: false,
            disabled: false,
            created_at: Utc::now(),
        }),
    ));
    let request = |method: &str, path: &str, value: Value| {
        router.clone().oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .header("content-type", "application/json")
                .body(Body::from(value.to_string()))
                .unwrap(),
        )
    };
    let wrong_scope = request(
        "GET",
        &format!("{run_path}?workspace_id=foreign"),
        Value::Null,
    )
    .await
    .unwrap();
    assert_eq!(wrong_scope.status(), StatusCode::FORBIDDEN);
    let matching_scope = request(
        "GET",
        &format!("{run_path}?workspace_id=visible"),
        Value::Null,
    )
    .await
    .unwrap();
    assert_eq!(matching_scope.status(), StatusCode::OK);
    let forbidden = request(
        "GET",
        "/thread-flows/presets?workspace_id=foreign",
        Value::Null,
    )
    .await
    .unwrap();
    assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);
    let response = request(
        "GET",
        "/thread-flows/presets?workspace_id=visible",
        Value::Null,
    )
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let value: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 262144).await.unwrap()).unwrap();
    assert_eq!(value["presets"].as_array().unwrap().len(), 10);
    let draft = json!({
        "workspace_id":"visible", "name":"My preset", "shortcut":"/custom", "category":"custom",
        "config":{"steps":[step("plan", StepKind::Plan)]}
    });
    let create = request("POST", "/thread-flows/presets", draft)
        .await
        .unwrap();
    assert_eq!(create.status(), StatusCode::CREATED);
    let record: FlowPreset =
        serde_json::from_slice(&to_bytes(create.into_body(), 262144).await.unwrap()).unwrap();
    assert_eq!(record.workspace_id.as_deref(), Some("visible"));
    let path = format!("/thread-flows/presets/{}", record.id);
    let renamed = request("PUT", &path, json!({"name":"Renamed","shortcut":null}))
        .await
        .unwrap();
    assert_eq!(renamed.status(), StatusCode::OK);
    let value: Value =
        serde_json::from_slice(&to_bytes(renamed.into_body(), 262144).await.unwrap()).unwrap();
    assert_eq!(value["name"], "Renamed");
    assert!(value["shortcut"].is_null());
    let deleted = request("DELETE", &path, Value::Null).await.unwrap();
    assert_eq!(deleted.status(), StatusCode::OK);
    let value: Value =
        serde_json::from_slice(&to_bytes(deleted.into_body(), 262144).await.unwrap()).unwrap();
    assert_eq!(value, json!({"deleted":true,"reset_builtin":false}));
    assert_eq!(
        request("DELETE", &path, Value::Null)
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn lock_wait_extends_the_budget_and_pause_releases_the_holder() {
    let executor = MockFlowExecutor::with_held_first_turn();
    let (svc, mut events, fs) = setup(executor.clone()).await;
    let holder = svc
        .start(
            "w".into(),
            "u".into(),
            request(
                fs.path(),
                vec![step("gate", StepKind::VerifyGate)],
                json!({}),
            ),
        )
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Event::ThreadFlowUpdated {
                run_id,
                kind,
                payload,
                ..
            } = events.recv().await.unwrap()
                && run_id == holder.run.id
                && kind == "agent"
                && payload["session_id"] == "worker-1"
            {
                break;
            }
        }
    })
    .await
    .unwrap();
    let mut gate = step("gate", StepKind::VerifyGate);
    gate.budget_secs = 1;
    let waiter = svc
        .start(
            "w".into(),
            "u".into(),
            request(fs.path(), vec![gate], json!({})),
        )
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Event::ThreadFlowUpdated {
                run_id,
                kind,
                payload,
                ..
            } = events.recv().await.unwrap()
                && run_id == waiter.run.id
                && kind == "agent"
                && payload["status"] == "waiting_lock"
                && payload["lock_wait_secs"].as_u64().unwrap_or_default() >= 2
            {
                break;
            }
        }
    })
    .await
    .unwrap();
    svc.control(
        &holder.run.id,
        ControlFlowReq {
            action: ControlAction::Pause,
            step_key: None,
            reason: Some("test pause".into()),
        },
    )
    .await
    .unwrap();
    let end = until(&svc, &waiter.run.id, RunStatus::Completed).await;
    assert!(end.run.metrics.lock_wait_secs >= 2);
    assert_eq!(end.run.metrics.lock_wait_secs, end.steps[0].lock_wait_secs);
    assert_eq!(end.steps[0].lock_wait_secs, end.agents[0].lock_wait_secs);
    assert!(end.agents[0].active_secs <= 1);
    let stopped = svc.snapshot(&holder.run.id).await.unwrap();
    assert_eq!(stopped.run.status, RunStatus::Paused);
    assert_eq!(stopped.agents[0].status, AgentStatus::Cancelled);
    assert_eq!(executor.calls.lock().unwrap().len(), 2);
}
