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
    hold_call: Option<usize>,
}

impl MockFlowExecutor {
    fn new(script: impl Fn(&FlowTurn, usize) -> Value + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            script: Box::new(script),
            hold_call: None,
        })
    }
    fn with_held_first_turn() -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            hold_call: Some(1),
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
        if self.hold_call == Some(n) {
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
    sqlx::raw_sql(include_str!(
        "../../../otto-state/migrations/0258_thread_flow_event_indexes.sql"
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

#[test]
fn json_reports_can_contain_markdown_code_fences() {
    let summary = "Example:\n```json\n{\"ready\":true}\n```";
    let report = json!({"summary":summary});
    assert_eq!(parse_report(&report.to_string()).unwrap().summary, summary);
    assert_eq!(
        parse_report(&format!("```json\n{report}\n```"))
            .unwrap()
            .summary,
        summary
    );
}

#[tokio::test]
async fn a_disconnected_answer_request_still_resumes_the_flow() {
    let executor = MockFlowExecutor::new(|_, n| {
        if n == 1 {
            json!({"questions":[{"question":"Which branch?"}]})
        } else {
            json!({"summary":"answered"})
        }
    });
    let (svc, _, fs) = setup(executor).await;
    let started = svc
        .start(
            "w".into(),
            "u".into(),
            request(fs.path(), vec![step("plan", StepKind::Plan)], json!({})),
        )
        .await
        .unwrap();
    let id = &started.run.id;
    let waiting = until(&svc, id, RunStatus::WaitingInput).await;
    let tx = svc.store.pool.begin().await.unwrap();
    {
        let mut answer = Box::pin(svc.answer(
            id,
            &waiting.questions[0].id,
            "u",
            AnswerFlowQuestionReq {
                answer: "main".into(),
                dismiss: false,
            },
        ));
        assert!(futures_util::poll!(&mut answer).is_pending());
    }
    tx.rollback().await.unwrap();
    let done = until(&svc, id, RunStatus::Completed).await;
    assert_eq!(done.questions[0].answer.as_deref(), Some("main"));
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
            assert!(
                t.thread.is_none(),
                "a delta turn must have a fresh conversation"
            );
            assert!(t.prompt.contains("Changes since the preceding review:"));
            assert!(!t.prompt.contains("Repository digest:"));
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
        "review_lenses":["correctness","tests"],"session_mode":"reuse"}),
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
                adopt_reply: false,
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
async fn escaped_git_paths_cannot_exceed_the_digest_budget() {
    let temp = tempfile::tempdir().unwrap();
    let parent = temp
        .path()
        .join("\u{1}".repeat(235))
        .join("\u{1}".repeat(235));
    tokio::fs::create_dir_all(&parent).await.unwrap();
    let repo = parent.join("\u{1}".repeat(235));
    fixture_repo(&repo).await;
    let root = repo.to_str().unwrap();
    let digest = build_context_digest(root, Some(root)).await.unwrap();
    assert!(digest.to_string().len() <= 8192);
    assert!(
        digest["cwd"]
            .as_str()
            .unwrap()
            .starts_with(temp.path().to_str().unwrap())
    );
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
            std::fs::write(turn.cwd.join(".mcp.json"), "fixture launcher secret").unwrap();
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
    assert!(!repo.join(".mcp.json").exists());
    for task in &end.tasks {
        assert!(!Path::new(task.worktree_path.as_deref().unwrap()).exists());
    }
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
        json!({"checks":[{"command":"he","passed":true,"evidence":"reported exit 0"}]})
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
            if matches!(events.recv().await.unwrap(),
                Event::ThreadFlowUpdated { run_id, kind, payload, .. }
                if run_id == waiter.run.id && kind == "agent" && payload["status"] == "waiting_lock") {
                break;
            }
        }
    }).await.unwrap();
    // The run can temporarily wait for a blocking clarification from a peer.
    svc.store
        .change(&waiter.run.id, |snap, _| {
            snap.run.status = RunStatus::WaitingInput;
            Ok(())
        })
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
    svc.store
        .change(&waiter.run.id, |snap, _| {
            snap.run.status = RunStatus::Running;
            Ok(())
        })
        .await
        .unwrap();
    svc.control(
        &holder.run.id,
        ControlFlowReq {
            action: ControlAction::Pause,
            step_key: None,
            reason: Some("test pause".into()),
            adopt_reply: false,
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

#[tokio::test]
async fn skipping_a_future_phase_while_sampling_does_not_stop_the_run() {
    let executor = MockFlowExecutor::new(|_, _| json!({"summary":"finished"}));
    let (svc, _, fs) = setup(executor).await;
    let run = svc
        .start(
            "w".into(),
            "u".into(),
            request(
                fs.path(),
                vec![
                    step("plan", StepKind::Plan),
                    step("skip", StepKind::Summary),
                    step("final", StepKind::FinalSummary),
                ],
                json!({}),
            ),
        )
        .await
        .unwrap();
    svc.control(
        &run.run.id,
        ControlFlowReq {
            action: ControlAction::SkipStep,
            step_key: Some("skip".into()),
            reason: None,
            adopt_reply: false,
        },
    )
    .await
    .unwrap();
    let end = until(&svc, &run.run.id, RunStatus::Completed).await;
    assert_eq!(end.steps[1].status, StepStatus::Skipped);
    assert_eq!(end.steps[2].status, StepStatus::Completed);
}

#[tokio::test]
async fn fix_loop_runs_initial_review_when_earlier_review_was_disabled() {
    let executor = MockFlowExecutor::new(|_, _| json!({"findings":[]}));
    let (svc, _, fs) = setup(executor.clone()).await;
    let run = svc
        .start(
            "w".into(),
            "u".into(),
            request(
                fs.path(),
                vec![
                    step("review", StepKind::FullReview),
                    step("fix", StepKind::FixLoop),
                ],
                json!({}),
            ),
        )
        .await
        .unwrap();
    svc.control(
        &run.run.id,
        ControlFlowReq {
            action: ControlAction::SkipStep,
            step_key: Some("review".into()),
            reason: None,
            adopt_reply: false,
        },
    )
    .await
    .unwrap();
    until(&svc, &run.run.id, RunStatus::Completed).await;
    assert!(
        executor
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|turn| turn.role == AgentRole::LensReviewer)
    );
}

#[tokio::test]
async fn a_single_worktree_cannot_replace_preexisting_dirty_files() {
    let executor = MockFlowExecutor::new(|turn, _| {
        if turn.role == AgentRole::Planner {
            return json!({"tasks":[{"title":"Update settings","owned_files":["user.txt"]}]});
        }
        std::fs::write(turn.cwd.join("user.txt"), "worker overwrote this\n").unwrap();
        json!({"summary":"updated"})
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let run = svc
        .start(
            "w".into(),
            "u".into(),
            request(
                &repo,
                vec![
                    step("tasks", StepKind::TaskList),
                    step("implement", StepKind::Implement),
                ],
                json!({"max_worktrees":1}),
            ),
        )
        .await
        .unwrap();
    let failed = until(&svc, &run.run.id, RunStatus::Failed).await;
    assert!(
        failed
            .run
            .error_message
            .unwrap()
            .contains("pre-existing uncommitted")
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("user.txt")).unwrap(),
        "caller also has unstaged changes\n"
    );
    assert_ne!(executor.calls.lock().unwrap()[1].cwd, repo);
}

#[tokio::test]
async fn a_failed_fix_cannot_inherit_passing_skill_evidence_from_an_earlier_attempt() {
    let executor = MockFlowExecutor::new(|turn, _| match turn.role {
        AgentRole::Planner => json!({"tasks":[{"title":"Update A","owned_files":["a.txt"]}]}),
        AgentRole::Implementer => json!({"skill_checks":[
            {"skill":"skill-a","kind":"skill","passed":true,"detail":"read skill"},
            {"skill":"skill-a","kind":"eval","passed":true,"detail":"ran eval"},
        ]}),
        AgentRole::TaskReviewer => json!({"approved":false,"summary":"needs a fix"}),
        AgentRole::Fixer => json!({"summary":"claimed a fix without rerunning checks"}),
        role => panic!("unexpected role: {role:?}"),
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let mut req = request(
        &repo,
        vec![
            step("tasks", StepKind::TaskList),
            step("implement", StepKind::Implement),
            step("review", StepKind::TaskReview),
        ],
        json!({}),
    );
    req.skills = vec!["skill-a".into()];
    let run = svc.start("w".into(), "u".into(), req).await.unwrap();
    let failed = until(&svc, &run.run.id, RunStatus::Failed).await;
    assert_eq!(failed.tasks[0].status, TaskStatus::NeedsFixes);
    assert!(!crate::service::skills_passed(&failed.tasks[0], true));
    assert_eq!(executor.calls.lock().unwrap().len(), 4);
}

#[tokio::test]
async fn interrupted_task_fix_is_retried_before_review() {
    let mut executor = MockFlowExecutor::new(|turn, n| match turn.role {
        AgentRole::Planner => json!({"tasks":[{"title":"Update A","owned_files":["a.txt"]}]}),
        AgentRole::Implementer | AgentRole::Fixer => json!({"summary":"implemented"}),
        AgentRole::TaskReviewer => json!({"approved": n != 3, "summary":"review"}),
        role => panic!("unexpected role: {role:?}"),
    });
    Arc::get_mut(&mut executor).unwrap().hold_call = Some(4);
    let (svc, mut events, fs) = setup(executor.clone()).await;
    let run = svc
        .start(
            "w".into(),
            "u".into(),
            request(
                fs.path(),
                vec![
                    step("tasks", StepKind::TaskList),
                    step("implement", StepKind::Implement),
                    step("review", StepKind::TaskReview),
                ],
                json!({}),
            ),
        )
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if matches!(
                events.recv().await.unwrap(),
                Event::ThreadFlowUpdated { kind, payload, .. }
                    if kind == "agent" && payload["session_id"] == "worker-4"
            ) {
                break;
            }
        }
    })
    .await
    .unwrap();
    for action in [ControlAction::Pause, ControlAction::Resume] {
        svc.control(
            &run.run.id,
            ControlFlowReq {
                action,
                step_key: None,
                reason: None,
                adopt_reply: false,
            },
        )
        .await
        .unwrap();
    }
    let done = until(&svc, &run.run.id, RunStatus::Completed).await;
    assert_eq!(done.tasks[0].status, TaskStatus::Done);
    assert_eq!(
        executor
            .calls
            .lock()
            .unwrap()
            .iter()
            .map(|turn| turn.role)
            .collect::<Vec<_>>(),
        [
            AgentRole::Planner,
            AgentRole::Implementer,
            AgentRole::TaskReviewer,
            AgentRole::Fixer,
            AgentRole::Fixer,
            AgentRole::TaskReviewer
        ]
    );
}

#[tokio::test]
async fn a_task_patch_cannot_enqueue_review_for_unintegrated_work() {
    let mut executor = MockFlowExecutor::new(|turn, _| match turn.role {
        AgentRole::Planner => json!({"tasks":[
            {"title":"Update A","owned_files":["a.txt"]},
            {"title":"Update B","owned_files":["b.txt"]},
        ]}),
        _ => json!({"summary":"implemented"}),
    });
    Arc::get_mut(&mut executor).unwrap().hold_call = Some(2);
    let (svc, mut events, fs) = setup(executor).await;
    let mut task = None;
    let run = svc
        .start(
            "w".into(),
            "u".into(),
            request(
                fs.path(),
                vec![
                    step("tasks", StepKind::TaskList),
                    step("implement", StepKind::Implement),
                    step("review", StepKind::TaskReview),
                ],
                json!({}),
            ),
        )
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Event::ThreadFlowUpdated { kind, payload, .. } = events.recv().await.unwrap() {
                if kind == "task" && payload["seq"] == 2 {
                    task = payload["id"].as_str().map(str::to_string);
                }
                if kind == "agent" && payload["session_id"] == "worker-2" {
                    break;
                }
            }
        }
    })
    .await
    .unwrap();
    let result = svc
        .update_task(
            &run.run.id,
            &task.unwrap(),
            UpdateFlowTaskReq {
                status: Some(TaskStatus::InReview),
                review_notes: None,
                skill_checks: None,
            },
        )
        .await;
    assert!(matches!(result, Err(Error::Conflict(_))));
    svc.control(
        &run.run.id,
        ControlFlowReq {
            action: ControlAction::Cancel,
            step_key: None,
            reason: None,
            adopt_reply: false,
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn hitting_the_token_cap_stops_new_turns_and_reports_the_token_percentage() {
    let executor = MockFlowExecutor::new(|_, _| json!({"summary":"ok"}));
    let (svc, _, fs) = setup(executor.clone()).await;
    let run = svc
        .start(
            "w".into(),
            "u".into(),
            request(
                fs.path(),
                vec![
                    step("plan", StepKind::Plan),
                    step("final", StepKind::FinalSummary),
                ],
                json!({"max_total_tokens":10}),
            ),
        )
        .await
        .unwrap();
    let failed = until(&svc, &run.run.id, RunStatus::Failed).await;
    assert_eq!(executor.calls.lock().unwrap().len(), 1);
    assert_eq!(failed.run.metrics.tokens_in, 10);
    assert_eq!(failed.run.metrics.tokens_out, 5);
    assert_eq!(failed.run.metrics.tokens_cached, 8);
    assert_eq!(failed.run.metrics.budget_utilization_pct, 150.0);
    assert!(
        failed
            .run
            .error_message
            .unwrap()
            .contains("token budget exceeded")
    );
}

#[tokio::test]
async fn closed_findings_dedup_across_line_buckets_and_rounds() {
    let executor = MockFlowExecutor::with_held_first_turn();
    let (svc, _, fs) = setup(executor).await;
    let run = svc
        .start(
            "w".into(),
            "u".into(),
            request(fs.path(), vec![step("plan", StepKind::Plan)], json!({})),
        )
        .await
        .unwrap();
    let id = &run.run.id;
    let claim = ReportFlowFindingReq {
        id: None,
        round: Some(1),
        lens: "correctness".into(),
        severity: Severity::Major,
        title: "Worker loses task progress".into(),
        file_path: "./a.txt".into(),
        line_start: Some(20),
        symbol: None,
        claim: "The completion update is lost.".into(),
        evidence: "Observed state in the task row".into(),
        reviewer_session_id: None,
    };
    let original = svc.report_finding(id, claim.clone()).await.unwrap();
    svc.update_finding(
        id,
        &original.id,
        UpdateFlowFindingReq {
            status: FindingStatus::Refuted,
            verifier_note: Some(Some("Update is durable".into())),
            assigned_task_id: None,
            duplicate_of: None,
        },
    )
    .await
    .unwrap();
    let duplicate = svc
        .report_finding(
            id,
            ReportFlowFindingReq {
                round: Some(2),
                lens: "tests".into(),
                line_start: Some(21),
                file_path: "a.txt".into(),
                ..claim.clone()
            },
        )
        .await
        .unwrap();
    assert_eq!(duplicate.status, FindingStatus::Deduped);
    assert_eq!(
        duplicate.duplicate_of.as_deref(),
        Some(original.id.as_str())
    );
    let with_new_evidence = svc
        .report_finding(
            id,
            ReportFlowFindingReq {
                round: Some(2),
                evidence: "The second write did not commit".into(),
                ..claim
            },
        )
        .await
        .unwrap();
    assert_eq!(with_new_evidence.status, FindingStatus::Unverified);
    assert!(with_new_evidence.duplicate_of.is_none());
    let update = |status, duplicate_of| UpdateFlowFindingReq {
        status,
        verifier_note: None,
        assigned_task_id: None,
        duplicate_of,
    };
    assert!(matches!(
        svc.update_finding(
            id,
            &with_new_evidence.id,
            update(FindingStatus::Verified, Some(Some(original.id.clone())))
        )
        .await,
        Err(Error::Invalid(_))
    ));
    svc.update_finding(
        id,
        &with_new_evidence.id,
        update(FindingStatus::Verified, None),
    )
    .await
    .unwrap();
    assert!(matches!(
        svc.update_finding(
            id,
            &with_new_evidence.id,
            update(FindingStatus::Assigned, None)
        )
        .await,
        Err(Error::Invalid(_))
    ));
    svc.control(
        id,
        ControlFlowReq {
            action: ControlAction::Cancel,
            step_key: None,
            reason: None,
            adopt_reply: false,
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn failed_conductor_hands_the_question_to_a_person() {
    let executor = MockFlowExecutor::new(|turn, n| {
        if turn.role == AgentRole::Conductor {
            return json!("invalid report");
        }
        if n == 1 {
            return json!({"questions":[{"question":"Which option?"}]});
        }
        assert!(turn.prompt.contains("Option A"));
        json!({"summary":"done"})
    });
    let (svc, _, fs) = setup(executor).await;
    let run = svc
        .start(
            "w".into(),
            "u".into(),
            request(
                fs.path(),
                vec![step("plan", StepKind::Plan)],
                json!({"delegate_questions_to_ai":true}),
            ),
        )
        .await
        .unwrap();
    let waiting = until(&svc, &run.run.id, RunStatus::WaitingInput).await;
    assert!(waiting.questions[0].blocking);
    svc.answer(
        &run.run.id,
        &waiting.questions[0].id,
        "u",
        AnswerFlowQuestionReq {
            answer: "Option A".into(),
            dismiss: false,
        },
    )
    .await
    .unwrap();
    until(&svc, &run.run.id, RunStatus::Completed).await;
}

#[tokio::test]
async fn old_live_audit_rows_are_pruned_and_checkpoints_survive() {
    let (svc, _, fs) = setup(MockFlowExecutor::new(|_, _| json!({}))).await;
    let run = svc
        .start(
            "w".into(),
            "u".into(),
            request(fs.path(), vec![step("plan", StepKind::Plan)], json!({})),
        )
        .await
        .unwrap();
    let id = &run.run.id;
    until(&svc, id, RunStatus::Completed).await;
    let latest = svc.store.checkpoint(id, "repo").await.unwrap().unwrap();
    svc.store
        .change(id, |_, out| {
            out.extend((0..300).map(|n| ("metrics", json!({"test_event":n}))));
            Ok(())
        })
        .await
        .unwrap();
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM thread_flow_events WHERE run_id = ? AND kind <> 'checkpoint'",
    )
    .bind(id)
    .fetch_one(&svc.store.pool)
    .await
    .unwrap();
    assert_eq!(count, 256);
    assert_eq!(
        svc.store.checkpoint(id, "repo").await.unwrap(),
        Some(latest)
    );
}

#[tokio::test]
async fn answering_wakes_the_questioning_worker_while_a_peer_is_busy() {
    let executor = Arc::new(MockFlowExecutor {
        calls: Mutex::new(Vec::new()),
        script: Box::new(|turn, n| {
            if n == 2 {
                return json!({"questions":[{"question":"Which option?"}]});
            }
            if n == 3 {
                assert!(turn.prompt.contains("Proceed with A"));
            }
            json!({"summary":"ready"})
        }),
        hold_call: Some(1),
    });
    let (svc, mut events, fs) = setup(executor.clone()).await;
    let mut plan = step("plan", StepKind::Plan);
    plan.multi_model = true;
    let run = svc
        .start(
            "w".into(),
            "u".into(),
            request(
                fs.path(),
                vec![plan],
                json!({"extra_planners":[{"provider":"fake","model":"extra"}]}),
            ),
        )
        .await
        .unwrap();
    let pending = until(&svc, &run.run.id, RunStatus::WaitingInput).await;
    svc.answer(
        &run.run.id,
        &pending.questions[0].id,
        "u",
        AnswerFlowQuestionReq {
            answer: "Proceed with A".into(),
            dismiss: false,
        },
    )
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            if let Event::ThreadFlowUpdated {
                run_id,
                kind,
                payload,
                ..
            } = events.recv().await.unwrap()
                && run_id == run.run.id
                && kind == "agent"
                && payload["session_id"] == "worker-3"
                && payload["status"] == "done"
            {
                break;
            }
        }
    })
    .await
    .expect("the answered worker resumes before the held peer settles");
    let current = svc.snapshot(&run.run.id).await.unwrap();
    assert!(
        current
            .agents
            .iter()
            .any(|a| a.session_id.as_deref() == Some("worker-1") && a.finished_at.is_none())
    );
    svc.control(
        &run.run.id,
        ControlFlowReq {
            action: ControlAction::Cancel,
            step_key: None,
            reason: None,
            adopt_reply: false,
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn integration_rejects_a_branch_switch_even_with_identical_source() {
    let executor = Arc::new(MockFlowExecutor {
        calls: Mutex::new(Vec::new()),
        script: Box::new(|turn, _| {
            if turn.role == AgentRole::Planner {
                return json!({"tasks":[{"title":"Update A","owned_files":["a.txt"]}]});
            }
            std::fs::write(turn.cwd.join("a.txt"), "worker change\n").unwrap();
            json!({"summary":"updated"})
        }),
        hold_call: Some(1),
    });
    let (svc, mut events, fs) = setup(executor).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let run = svc
        .start(
            "w".into(),
            "u".into(),
            request(
                &repo,
                vec![
                    step("tasks", StepKind::TaskList),
                    step("work", StepKind::Implement),
                ],
                json!({}),
            ),
        )
        .await
        .unwrap();
    let id = &run.run.id;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Event::ThreadFlowUpdated {
                run_id,
                kind,
                payload,
                ..
            } = events.recv().await.unwrap()
                && run_id == *id
                && kind == "agent"
                && payload["session_id"] == "worker-1"
            {
                break;
            }
        }
    })
    .await
    .unwrap();
    svc.control(
        id,
        ControlFlowReq {
            action: ControlAction::Pause,
            step_key: None,
            reason: None,
            adopt_reply: false,
        },
    )
    .await
    .unwrap();
    let switched = otto_git_cmd::hardened_command()
        .current_dir(&repo)
        .args(["switch", "-c", "another-branch"])
        .output()
        .await
        .unwrap();
    assert!(switched.status.success(), "{switched:?}");
    svc.control(
        id,
        ControlFlowReq {
            action: ControlAction::Resume,
            step_key: None,
            reason: None,
            adopt_reply: false,
        },
    )
    .await
    .unwrap();
    let failed = until(&svc, id, RunStatus::Failed).await;
    assert!(
        failed
            .run
            .error_message
            .unwrap()
            .contains("branch or HEAD changed")
    );
    assert_ne!(
        std::fs::read_to_string(repo.join("a.txt")).unwrap(),
        "worker change\n"
    );
}

#[test]
fn parse_report_handles_prose_multiple_fences_and_null_fields() {
    // Uppercase JSON fence + prose + null context/options.
    let raw = "Here is the scan output:\n```JSON\n{\"summary\":\"ok\",\"questions\":[{\"question\":\"Enable pprof?\",\"context\":null,\"options\":null}]}\n```\n";
    let parsed = parse_report(raw).unwrap();
    assert_eq!(parsed.summary, "ok");
    assert_eq!(parsed.questions.len(), 1);
    assert_eq!(parsed.questions[0].question, "Enable pprof?");
    assert!(parsed.questions[0].context.is_empty());
    assert!(parsed.questions[0].options.is_empty());

    // Multiple fences: picks the last valid report object.
    let multi =
        "Snippet:\n```bash\necho hi\n```\nFinal:\n```\n{\"summary\":\"final\",\"tasks\":null}\n```";
    let parsed_multi = parse_report(multi).unwrap();
    assert_eq!(parsed_multi.summary, "final");

    // Bare embedded JSON object in prose.
    let prose = "Done scanning. Result: {\"summary\":\"measured\",\"questions\":[{\"question\":\"Which env?\"}]} Thanks!";
    let parsed_prose = parse_report(prose).unwrap();
    assert_eq!(parsed_prose.summary, "measured");
    assert_eq!(parsed_prose.questions.len(), 1);
}

struct FailingThenRecoveringExecutor {
    calls: Mutex<Vec<FlowTurn>>,
    manual_reply: Mutex<Option<String>>,
    worker_reply: Mutex<Option<String>>,
}

#[async_trait]
impl FlowAgentExecutor for FailingThenRecoveringExecutor {
    async fn resolve(&self, _: &str, a: &FlowRoleAssignment) -> Result<FlowRoleAssignment> {
        Ok(FlowRoleAssignment {
            provider: Some(a.provider.clone().unwrap_or_else(|| "fake".into())),
            model: Some(a.model.clone().unwrap_or_else(|| "flagship".into())),
            effort: a.effort.clone(),
        })
    }
    async fn root(&self, run: &ThreadFlowRun) -> Result<Option<Id>> {
        Ok(Some(
            run.root_session_id
                .clone()
                .unwrap_or_else(|| "root-recover".into()),
        ))
    }
    async fn execute(
        &self,
        turn: FlowTurn,
        progress: mpsc::UnboundedSender<AgentProgress>,
        _: CancelSignal,
    ) -> Result<AgentOutput> {
        let n = {
            let mut calls = self.calls.lock().unwrap();
            calls.push(turn.clone());
            calls.len()
        };
        let sid = format!("worker-{n}");
        let _ = progress.send(AgentProgress::Started(sid.clone()));
        if n == 1 {
            return Ok(AgentOutput {
                session_id: Some(sid),
                error: Some("simulated stall".into()),
                ..Default::default()
            });
        }
        Ok(AgentOutput {
            session_id: Some(sid),
            reply: json!({"summary": "recovered ok"}).to_string(),
            ..Default::default()
        })
    }
    async fn latest_reply_after(
        &self,
        id: &Id,
        _since: chrono::DateTime<chrono::Utc>,
    ) -> Option<String> {
        if id.starts_with("worker-") {
            self.worker_reply.lock().unwrap().clone()
        } else {
            self.manual_reply.lock().unwrap().clone()
        }
    }
}

#[tokio::test]
async fn resume_from_failed_adopts_manual_reply_questions_and_non_security_scan_gets_shell() {
    let exec = Arc::new(FailingThenRecoveringExecutor {
        calls: Mutex::new(Vec::new()),
        manual_reply: Mutex::new(None),
        worker_reply: Mutex::new(None),
    });
    let fs = tempfile::tempdir().unwrap();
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
    sqlx::raw_sql(include_str!(
        "../../../otto-state/migrations/0258_thread_flow_event_indexes.sql"
    ))
    .execute(&pool)
    .await
    .unwrap();
    let (events, _) = broadcast::channel(64);
    let svc = FlowsService::with_executor(pool.into(), events, exec.clone(), fs.path().join("wt"));
    let run = svc
        .start(
            "w".into(),
            "u".into(),
            request(
                fs.path(),
                vec![step("perf_scan", StepKind::Scan)],
                json!({"capture_before_after": true}),
            ),
        )
        .await
        .unwrap();
    let failed = until(&svc, &run.run.id, RunStatus::Failed).await;
    assert!(
        failed
            .run
            .error_message
            .unwrap()
            .contains("simulated stall")
    );
    // Non-security Scan step on a writable flow gets shell access (read_only == false).
    assert!(!exec.calls.lock().unwrap()[0].read_only);

    // Both worker and root have replies; `adopt_reply: true` ("Use reply")
    // must import ONLY the root thread's reply, not the worker's.
    *exec.worker_reply.lock().unwrap() = Some(
        "```json\n{\"summary\":\"stale worker\",\"questions\":[{\"question\":\"Wrong worker question?\"}]}\n```".into(),
    );
    *exec.manual_reply.lock().unwrap() = Some(
        "```json\n{\"summary\":\"live baseline\",\"questions\":[{\"question\":\"Enable pprof on STG?\",\"options\":[\"Yes\",\"No\"]}]}\n```".into(),
    );
    let resumed = svc
        .control(
            &run.run.id,
            ControlFlowReq {
                action: ControlAction::Resume,
                step_key: None,
                reason: None,
                adopt_reply: true,
            },
        )
        .await
        .unwrap();
    assert_eq!(resumed.run.status, RunStatus::WaitingInput);
    assert_eq!(resumed.questions.len(), 1);
    assert_eq!(resumed.questions[0].question, "Enable pprof on STG?");

    // Answering the question resumes and completes the flow.
    svc.answer(
        &run.run.id,
        &resumed.questions[0].id,
        "u",
        AnswerFlowQuestionReq {
            answer: "Yes".into(),
            dismiss: false,
        },
    )
    .await
    .unwrap();
    let done = until(&svc, &run.run.id, RunStatus::Completed).await;
    assert_eq!(done.steps[0].status, StepStatus::Completed);
}

#[test]
fn parse_report_ignores_trailing_diagnostic_json_and_strict_rejects_prose() {
    let with_trailing_example = "```json\n{\"summary\":\"real report\"}\n```\n\nExample payload:\n```json\n{\"foo\":\"bar\"}\n```";
    let r = super::parse_report(with_trailing_example).unwrap();
    assert_eq!(r.summary, "real report");

    let prose_only = "What failed? It expected {\"summary\":\"placeholder\"} back.";
    assert!(
        super::parse_report_strict(prose_only).is_err(),
        "strict manual adoption must not treat quoted JSON in prose as a report"
    );
    assert!(super::parse_report(prose_only).is_ok());
}

#[tokio::test]
async fn resume_from_failed_guardrails_blank_questions_security_findings_and_skip_step() {
    let exec = Arc::new(FailingThenRecoveringExecutor {
        calls: Mutex::new(Vec::new()),
        manual_reply: Mutex::new(None),
        worker_reply: Mutex::new(None),
    });
    let fs = tempfile::tempdir().unwrap();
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
    sqlx::raw_sql(include_str!(
        "../../../otto-state/migrations/0258_thread_flow_event_indexes.sql"
    ))
    .execute(&pool)
    .await
    .unwrap();
    let (events, _) = broadcast::channel(64);
    let svc = FlowsService::with_executor(pool.into(), events, exec.clone(), fs.path().join("wt"));
    let run = svc
        .start(
            "w".into(),
            "u".into(),
            request(
                fs.path(),
                vec![
                    step("security_scan", StepKind::Scan),
                    step("final", StepKind::Summary),
                ],
                json!({}),
            ),
        )
        .await
        .unwrap();
    let _failed = until(&svc, &run.run.id, RunStatus::Failed).await;

    // 1. Explicit `adopt_reply: true` on a security_scan with blank questions
    // must be rejected (never park in WaitingInput with 0 questions and never
    // silently mark security_scan Completed).
    *exec.manual_reply.lock().unwrap() = Some(
        "```json\n{\"summary\":\"found bug\",\"questions\":[{\"question\":\"   \"}]}\n```".into(),
    );
    let adopt_err = svc
        .control(
            &run.run.id,
            ControlFlowReq {
                action: ControlAction::Resume,
                step_key: None,
                reason: None,
                adopt_reply: true,
            },
        )
        .await;
    assert!(
        adopt_err.is_err(),
        "adopt_reply on security_scan with only blank questions must fail instead of parking or dropping findings"
    );
    // Plain Resume (`adopt_reply: false`) ignores the root reply and retries cleanly.
    let resumed = svc
        .control(
            &run.run.id,
            ControlFlowReq {
                action: ControlAction::Resume,
                step_key: None,
                reason: None,
                adopt_reply: false,
            },
        )
        .await
        .unwrap();
    assert_ne!(resumed.run.status, RunStatus::WaitingInput);
    assert_ne!(resumed.steps[0].status, StepStatus::Completed);
    let done = until(&svc, &run.run.id, RunStatus::Completed).await;
    assert_eq!(done.steps[0].status, StepStatus::Completed);

    // 2. SkipStep on a Failed run skips the failed step and finishes the rest.
    let exec2 = Arc::new(FailingThenRecoveringExecutor {
        calls: Mutex::new(Vec::new()),
        manual_reply: Mutex::new(None),
        worker_reply: Mutex::new(None),
    });
    let pool2 = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    sqlx::raw_sql(include_str!(
        "../../../otto-state/migrations/0257_thread_flows.sql"
    ))
    .execute(&pool2)
    .await
    .unwrap();
    sqlx::raw_sql(include_str!(
        "../../../otto-state/migrations/0258_thread_flow_event_indexes.sql"
    ))
    .execute(&pool2)
    .await
    .unwrap();
    let (events2, _) = broadcast::channel(64);
    let svc2 =
        FlowsService::with_executor(pool2.into(), events2, exec2.clone(), fs.path().join("wt2"));
    let run2 = svc2
        .start(
            "w".into(),
            "u".into(),
            request(
                fs.path(),
                vec![
                    step("security_scan", StepKind::Scan),
                    step("final", StepKind::Summary),
                ],
                json!({}),
            ),
        )
        .await
        .unwrap();
    let _failed2 = until(&svc2, &run2.run.id, RunStatus::Failed).await;
    let skipped = svc2
        .control(
            &run2.run.id,
            ControlFlowReq {
                action: ControlAction::SkipStep,
                step_key: None,
                reason: Some("skip broken scan".into()),
                adopt_reply: false,
            },
        )
        .await
        .unwrap();
    assert_eq!(skipped.steps[0].status, StepStatus::Skipped);
    let done2 = until(&svc2, &run2.run.id, RunStatus::Completed).await;
    assert_eq!(done2.steps[0].status, StepStatus::Skipped);
    assert_eq!(done2.steps[1].status, StepStatus::Completed);

    // 3. On a real Git repo, a shell-enabled scan runs in an isolated detached
    // worktree, keeps it on Failure for Resume, and deletes it immediately
    // when the Failed run is cancelled (discarded).
    let exec3 = Arc::new(FailingThenRecoveringExecutor {
        calls: Mutex::new(Vec::new()),
        manual_reply: Mutex::new(None),
        worker_reply: Mutex::new(None),
    });
    let pool3 = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    sqlx::raw_sql(include_str!(
        "../../../otto-state/migrations/0257_thread_flows.sql"
    ))
    .execute(&pool3)
    .await
    .unwrap();
    sqlx::raw_sql(include_str!(
        "../../../otto-state/migrations/0258_thread_flow_event_indexes.sql"
    ))
    .execute(&pool3)
    .await
    .unwrap();
    let (events3, _) = broadcast::channel(64);
    let wt_root = fs.path().join("wt3");
    let repo3 = fs.path().join("repo3");
    fixture_repo(&repo3).await;
    let svc3 = FlowsService::with_executor(pool3.into(), events3, exec3.clone(), wt_root.clone());
    let run3 = svc3
        .start(
            "w".into(),
            "u".into(),
            request(&repo3, vec![step("perf_scan", StepKind::Scan)], json!({})),
        )
        .await
        .unwrap();
    let _failed3 = until(&svc3, &run3.run.id, RunStatus::Failed).await;
    let run_wt = wt_root.join(&run3.run.id);
    assert!(
        run_wt.join("scan-perf_scan-0").is_dir(),
        "shell-enabled scan must run in an isolated detached worktree and retain it on Failed"
    );
    let cancelled = svc3
        .control(
            &run3.run.id,
            ControlFlowReq {
                action: ControlAction::Cancel,
                step_key: None,
                reason: Some("discarded".into()),
                adopt_reply: false,
            },
        )
        .await
        .unwrap();
    assert_eq!(cancelled.run.status, RunStatus::Cancelled);
    assert!(
        !run_wt.exists(),
        "cancelling a failed run must delete its detached worktree directory"
    );
}
