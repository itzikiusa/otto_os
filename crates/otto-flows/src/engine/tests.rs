use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use otto_core::event::Event;
use sqlx::sqlite::SqlitePoolOptions;
use tokio::sync::{broadcast, mpsc};

use super::*;
use crate::executor::{AgentOutput, AgentProgress, FlowAgentExecutor, FlowTurn, ObservedCommand};

/// Commands a thread ran with exit 0 and the given output.
fn ran(commands: &[&str]) -> Vec<ObservedCommand> {
    commands
        .iter()
        .map(|command| ObservedCommand {
            command: (*command).into(),
            exit_code: Some(0),
            passed: true,
            output_tail: Some(String::new()),
        })
        .collect()
}

type Script = dyn Fn(&FlowTurn, usize) -> Value + Send + Sync;

struct MockFlowExecutor {
    calls: Mutex<Vec<FlowTurn>>,
    script: Box<Script>,
    hold_call: Option<usize>,
    /// Answer checklist verification turns with a pass for every check.
    auto_verify: bool,
}

/// The ids of the checks a verifier turn was asked to verify.
fn verifier_ids(prompt: &str) -> Vec<String> {
    (verifier_checks(prompt).iter())
        .filter_map(|row| row["id"].as_str().map(str::to_string))
        .collect()
}

/// The checks a verifier turn was asked to verify, as it reads them.
fn verifier_checks(prompt: &str) -> Vec<Value> {
    match prompt.find("Checks: [") {
        Some(at) => serde_json::Deserializer::from_str(&prompt[at + 8..])
            .into_iter()
            .next()
            .and_then(|row: serde_json::Result<Vec<Value>>| row.ok())
            .unwrap_or_default(),
        None => context_items(prompt, "triage-"),
    }
}

/// The run-context files the mock's turns were handed, by path, as read when
/// the turn ran: a finished run removes them.
static CONTEXTS: std::sync::LazyLock<Mutex<std::collections::HashMap<String, String>>> =
    std::sync::LazyLock::new(Default::default);

/// The paths of the run-context files a prompt hands over.
fn context_paths(prompt: &str) -> impl Iterator<Item = &str> {
    prompt
        .split("read the whole file ")
        .skip(1)
        .filter_map(|rest| rest.split_once(" (a JSON array").map(|(path, _)| path))
}

/// The items a prompt handed over in the run-context file whose name
/// starts with `name` (`token_opt::context_file`); empty when it has none.
fn context_items(prompt: &str, name: &str) -> Vec<Value> {
    context_paths(prompt)
        .find(|path| {
            Path::new(path)
                .file_name()
                .and_then(|f| f.to_str())
                .is_some_and(|f| f.starts_with(name))
        })
        .map(|path| serde_json::from_str(&CONTEXTS.lock().unwrap()[path]).unwrap())
        .unwrap_or_default()
}

impl MockFlowExecutor {
    fn new(script: impl Fn(&FlowTurn, usize) -> Value + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            script: Box::new(script),
            hold_call: None,
            auto_verify: true,
        })
    }

    fn with_held_first_turn() -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            hold_call: Some(1),
            auto_verify: true,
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
        workspace: &str,
        assignment: &FlowRoleAssignment,
    ) -> Result<FlowRoleAssignment> {
        if workspace == "no-claude" && assignment.provider.as_deref() == Some("claude") {
            return Err(Error::Invalid("claude is unavailable".into()));
        }
        Ok(FlowRoleAssignment {
            provider: Some(assignment.provider.clone().unwrap_or_else(|| "fake".into())),
            model: Some(
                assignment
                    .model
                    .clone()
                    .unwrap_or_else(|| "flagship".into()),
            ),
            effort: assignment.effort.clone(),
            account_id: assignment.account_id.clone(),
        })
    }

    async fn lighter(&self, provider: &str) -> Option<String> {
        (provider == "claude").then(|| "claude-light".into())
    }

    fn sealed(&self, provider: &str) -> bool {
        provider != "codex"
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
        for path in context_paths(&turn.prompt) {
            let body = std::fs::read_to_string(path).unwrap();
            CONTEXTS.lock().unwrap().insert(path.to_string(), body);
        }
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
                cache_write_tokens: Some(1),
                cache_write_1h_tokens: Some(1),
                model_calls: Some(2),
                first_context_tokens: Some(4),
                peak_context_tokens: Some(6),
                answered_by: Some("claude-opus-5-6".into()),
                ..Default::default()
            },
            reply: if self.auto_verify && turn.prompt.contains("VERIFY THESE CHECKS") {
                let checks: Vec<_> = verifier_ids(&turn.prompt)
                    .into_iter()
                    .map(|id| json!({"id": id, "passed": true, "command": "check", "evidence": "a.txt:1 holds it"}))
                    .collect();
                json!({"summary": "verified", "checks": checks})
            } else {
                (self.script)(&turn, n)
            }
            .to_string(),
            commands: ran(&["check"]),
            ..AgentOutput::default()
        })
    }
}

mod branch;
mod build_review;
mod capacity;
mod check_runner;
mod early;
mod economy;
mod factory;
mod facts;
mod gaps;
mod governed;
mod limits;
mod live;
mod multirepo;
mod old_errors;
mod onward;
mod permission;
mod plan_change;
mod planner_repos;
mod record;
mod scan;
mod security;
mod stuck_tasks;
mod waits;

/// An in-memory database with the Thread Flow migrations.
async fn flow_pool() -> sqlx::SqlitePool {
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        // Like otto_state::test_pool: an acquire cancelled during the health
        // check drops the only connection, and the in-memory database with it.
        .test_before_acquire(false)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    for ddl in [
        include_str!("../../../otto-state/migrations/0257_thread_flows.sql"),
        include_str!("../../../otto-state/migrations/0258_thread_flow_event_indexes.sql"),
        include_str!("../../../otto-state/migrations/0260_thread_flow_checks.sql"),
        include_str!("../../../otto-state/migrations/0263_thread_flow_attachments.sql"),
        include_str!("../../../otto-state/migrations/0265_thread_flow_finding_verdicts.sql"),
        include_str!("../../../otto-state/migrations/0311_thread_flow_directions.sql"),
        include_str!("../../../otto-state/migrations/0314_thread_flow_branch.sql"),
        include_str!("../../../otto-state/migrations/0315_thread_flow_agent_live.sql"),
        include_str!("../../../otto-state/migrations/0317_thread_flow_outcome.sql"),
        include_str!("../../../otto-state/migrations/0319_thread_flow_agent_usage.sql"),
        include_str!("../../../otto-state/migrations/0324_thread_flow_plan_changes.sql"),
        include_str!("../../../otto-state/migrations/0325_thread_flow_permissions.sql"),
        include_str!("../../../otto-state/migrations/0326_thread_flow_waits.sql"),
        include_str!("../../../otto-state/migrations/0327_thread_flow_agent_start.sql"),
    ] {
        sqlx::raw_sql(ddl).execute(&pool).await.unwrap();
    }
    pool
}

/// A query cancelled while the pool hands out its only connection must not
/// take the in-memory database with it (tests cancel admits by timeout).
#[tokio::test]
async fn flow_pool_survives_a_cancelled_acquire() {
    use futures_util::FutureExt;
    let pool = flow_pool().await;
    for _ in 0..20 {
        while pool.num_idle() == 0 {
            tokio::task::yield_now().await;
        }
        drop(pool.acquire().now_or_never());
        sqlx::query("SELECT 1 FROM thread_flow_runs")
            .fetch_optional(&pool)
            .await
            .unwrap();
    }
}

async fn setup(
    executor: Arc<dyn FlowAgentExecutor>,
) -> (
    Arc<FlowsService>,
    broadcast::Receiver<Event>,
    tempfile::TempDir,
) {
    let fs = tempfile::tempdir().unwrap();
    // Keep the SQLite files and scratch worktrees outside the source repo.
    let pool = flow_pool().await;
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
        attachments: Vec::new(),
        branch: None,
        base: None,
    }
}

async fn until(service: &FlowsService, id: &Id, expected: RunStatus) -> FlowRunSnapshot {
    // Long enough for a busy machine; a wrong end fails at once below.
    tokio::time::timeout(Duration::from_secs(120), async {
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
    .unwrap_or_else(|_| panic!("expected flow state {expected:?}"))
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
    // What the provider reported survives the store, for the run's cost.
    let usage = data.agents[0].usage.as_ref().expect("the turn's usage");
    assert_eq!(usage.answered_by.as_deref(), Some("claude-opus-5-6"));
    assert_eq!(usage.cache_write_1h_tokens, Some(1));
    // Per step and role: where the run's tokens went.
    assert_eq!(data.agents[0].step_id.as_ref(), Some(&data.steps[0].id));
    let plan = FlowSpend {
        agents: 2,
        fresh_input: 2,
        cache_write: 2,
        cache_write_1h: 2,
        cache_read: 16,
        output: 10,
        model_calls: 4,
        first_context: 8,
        peak_context: 6,
        ..FlowSpend::of(Some(data.steps[0].id.clone()), AgentRole::Planner)
    };
    assert_eq!(data.run.metrics.spent[0], plan);
    let last = &data.run.metrics.spent[1];
    assert_eq!(last.step_id.as_ref(), Some(&data.steps[2].id));
    assert_eq!(data.agents[0].began, Some(AgentStart::Fresh));
    assert_eq!(
        data.run.summary_markdown.as_deref(),
        Some("verified summary")
    );
    assert!(data.run.context_digest.is_some());
    // The answers continue the asking thread with only the follow-up; the
    // next step starts a fresh thread with the full brief.
    let calls = executor.calls.lock().unwrap();
    assert!(calls[0].thread.is_none());
    assert_eq!(calls[1].thread.as_deref(), Some("worker-1"));
    assert!(!calls[1].prompt.contains("Otto Thread Flow |"));
    assert!(calls[1].prompt.contains("Answers to your clarifications"));
    assert!(calls[2].thread.is_none());
    assert!(calls[2].prompt.contains("Otto Thread Flow |"));
    // A later step still sees the person's answer.
    assert!(calls[2].prompt.contains("strictly checked"));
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
            let claims: Vec<Value> = serde_json::from_str(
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
            let status = if claims[0]["status"] == "fixed" {
                "reverified"
            } else {
                "verified"
            };
            json!({"verifications":[{"id":claims[0]["id"],"status":status,"note":"Checked the updated value against source"}]})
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
    assert_eq!(presets.len(), 12);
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
            "/port",
            "/security",
            "/fixloop",
            "/docs",
            "/release",
            "/moonshot"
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
    assert!(digest.to_string().len() <= 8 * 1024);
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
        AgentRole::Planner => json!({"checklist":[{"title":"Tests pass"}],"tasks":[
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
                "base\n",
                "the run's branch starts from the last commit, not the checkout's edits"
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
        assert_eq!(landed(repo.join(file)).unwrap(), "worker change\n");
    }
    assert_eq!(
        std::fs::read_to_string(repo.join("user.txt")).unwrap(),
        "caller also has unstaged changes\n"
    );
    // The checkout never got the work: it is on the run's branch.
    assert_eq!(
        std::fs::read_to_string(repo.join("a.txt")).unwrap(),
        "base\n"
    );
    assert!(end.run.branch.as_deref().unwrap().starts_with("otto/flow-"));
    assert!(
        end.run
            .branch_notice
            .as_deref()
            .unwrap()
            .contains("uncommitted")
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
async fn a_resource_warning_holds_new_agents_without_pausing_the_flow() {
    let executor = MockFlowExecutor::new(|_, _| panic!("must wait before starting a worker"));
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
    let id = &start.run.id;
    tokio::time::timeout(Duration::from_secs(10), async {
        while !svc
            .snapshot(id)
            .await
            .unwrap()
            .run
            .metrics
            .resources
            .is_some_and(|sample| sample.warning.is_some())
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("a resource warning");
    // Well past the three samples: the flow still runs and only waits.
    tokio::time::sleep(Duration::from_millis(400)).await;
    let held = svc.snapshot(id).await.unwrap();
    assert_eq!(held.run.status, RunStatus::Running);
    assert!(held.run.error_message.is_none());
    assert!(held.agents.is_empty());
    assert!(
        held.run
            .metrics
            .resources
            .unwrap()
            .warning
            .unwrap()
            .contains("free")
    );
    // The wait is cancel-aware.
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
    until(&svc, id, RunStatus::Cancelled).await;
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
    use otto_core::auth::{AuthContext, AuthUser, BoxFuture, RoleChecker};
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

    // The held first turn keeps the run open for the check routes.
    let (svc, _, fs) = setup(MockFlowExecutor::with_held_first_turn()).await;
    let run = svc
        .start(
            "visible".into(),
            "editor".into(),
            request(fs.path(), vec![step("plan", StepKind::Plan)], json!({})),
        )
        .await
        .unwrap();
    let mut elsewhere = request(fs.path(), vec![step("plan", StepKind::Plan)], json!({}));
    elsewhere.root_session_id = Some("hidden-root".into());
    let hidden = svc
        .start("hidden".into(), "editor".into(), elsewhere)
        .await
        .unwrap();
    let run_path = format!("/thread-flows/{}", run.run.id);
    let user = User {
        id: "editor".into(),
        username: "editor".into(),
        display_name: "Editor".into(),
        is_root: false,
        disabled: false,
        created_at: Utc::now(),
    };
    let unsigned = crate::api_router(Arc::new(TestCtx(svc, Arc::new(Roles))))
        .layer(Extension(AuthUser(user.clone())));
    let router = unsigned
        .clone()
        .layer(Extension(AuthContext::automation(&user, "test")));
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
    let check =
        json!({"title":"Builds","kind":"command","priority":"high","command":"cargo build"});
    let added = request("POST", &format!("{run_path}/checks"), check.clone())
        .await
        .unwrap();
    assert_eq!(added.status(), StatusCode::CREATED);
    let added: ThreadFlowCheck =
        serde_json::from_slice(&to_bytes(added.into_body(), 262144).await.unwrap()).unwrap();
    let check_path = format!("{run_path}/checks/{}", added.id);
    // Without a person's credential nothing of a run is settled.
    for (method, path, body) in [
        (
            "PATCH",
            check_path.clone(),
            json!({"status":"not_relevant"}),
        ),
        (
            "POST",
            format!("{run_path}/control"),
            json!({"action":"cancel"}),
        ),
        (
            "POST",
            format!("{run_path}/questions/q/answer"),
            json!({"answer":"Go"}),
        ),
    ] {
        let asked = Request::builder()
            .method(method)
            .uri(&path)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let denied = unsigned.clone().oneshot(asked).await.unwrap();
        assert_eq!(denied.status(), StatusCode::FORBIDDEN, "{method} {path}");
    }
    let patched = request("PATCH", &check_path, json!({"status":"not_relevant"}))
        .await
        .unwrap();
    assert_eq!(patched.status(), StatusCode::OK);
    for (method, path) in [
        ("POST", format!("{run_path}/checks?workspace_id=foreign")),
        ("PATCH", format!("{check_path}?workspace_id=foreign")),
        ("POST", format!("/thread-flows/{}/checks", hidden.run.id)),
    ] {
        let denied = request(method, &path, check.clone()).await.unwrap();
        assert_eq!(denied.status(), StatusCode::FORBIDDEN, "{method} {path}");
    }
    let invalid = request("PATCH", &check_path, json!({"status":"passed"}))
        .await
        .unwrap();
    assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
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
    assert_eq!(value["presets"].as_array().unwrap().len(), 12);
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
async fn disabled_review_and_verify_steps_stay_skipped_in_the_fix_loop() {
    let executor = MockFlowExecutor::new(|turn, _| {
        panic!("a skipped review must not dispatch {:?}", turn.role)
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let mut review = step("review", StepKind::FullReview);
    review.enabled = false;
    let mut verify = step("verify", StepKind::VerifyFindings);
    verify.enabled = false;
    let run = svc
        .start(
            "w".into(),
            "u".into(),
            request(
                fs.path(),
                vec![review, verify, step("fix", StepKind::FixLoop)],
                json!({"review_fix_iterations":2}),
            ),
        )
        .await
        .unwrap();
    let end = until(&svc, &run.run.id, RunStatus::Completed).await;
    assert_eq!(end.steps[0].status, StepStatus::Skipped);
    assert_eq!(end.steps[1].status, StepStatus::Skipped);
    assert_eq!(end.steps[2].status, StepStatus::Completed);
    assert!(executor.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_skipped_build_gate_step_lets_the_review_run_without_a_gate() {
    let executor = MockFlowExecutor::new(|turn, _| match turn.role {
        AgentRole::Scanner => panic!("the build gate step was skipped"),
        AgentRole::LensReviewer => json!({"summary":"clean","findings":[]}),
        _ => json!({"summary":"ok","verifications":[]}),
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let mut gate = step("gate", StepKind::VerifyGate);
    gate.enabled = false;
    let run = svc
        .start(
            "w".into(),
            "u".into(),
            request(
                fs.path(),
                vec![gate, step("review", StepKind::FullReview)],
                json!({"require_build_gate_before_review":true,"review_lenses":["correctness"]}),
            ),
        )
        .await
        .unwrap();
    let end = until(&svc, &run.run.id, RunStatus::Completed).await;
    assert_eq!(end.steps[0].status, StepStatus::Skipped);
    let calls = executor.calls.lock().unwrap();
    assert!(calls.iter().any(|t| t.role == AgentRole::LensReviewer));
    assert!(calls.iter().all(|t| t.role != AgentRole::Scanner));
}

#[tokio::test]
async fn a_dirty_checkout_is_left_alone_and_the_run_says_so() {
    let executor = MockFlowExecutor::new(|turn, _| {
        if turn.role == AgentRole::Planner {
            return json!({"checklist":[{"title":"Tests pass"}],"tasks":[{"title":"Update settings","owned_files":["user.txt"]}]});
        }
        if turn.role == AgentRole::Implementer {
            let file = turn.cwd.join("user.txt");
            assert_eq!(std::fs::read_to_string(&file).unwrap(), "base\n");
            std::fs::write(file, "worker overwrote this\n").unwrap();
        }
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
    // The worker started from the last commit on the run's own branch; the
    // person's uncommitted edits stay theirs, and the run says so.
    let done = until(&svc, &run.run.id, RunStatus::Completed).await;
    assert_eq!(
        landed(repo.join("user.txt")).unwrap(),
        "worker overwrote this\n"
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("user.txt")).unwrap(),
        "caller also has unstaged changes\n"
    );
    let notice = done.run.branch_notice.unwrap();
    assert!(notice.contains("1 uncommitted change(s)"), "{notice}");
    let staged = otto_git_cmd::hardened_command()
        .current_dir(&repo)
        .args(["show", ":user.txt"])
        .output()
        .await
        .unwrap();
    assert_eq!(staged.stdout, b"caller staged change\n");
    let calls = executor.calls.lock().unwrap();
    let worker = calls
        .iter()
        .find(|t| t.role == AgentRole::Implementer)
        .unwrap();
    assert!(worker.cwd.starts_with(&svc.worktrees), "{:?}", worker.cwd);
}

#[tokio::test]
async fn a_task_conflicting_with_its_branch_pauses_the_run_with_the_files() {
    let stopped = std::sync::atomic::AtomicBool::new(false);
    let executor = OutputExecutor::new(move |turn, n| {
        if turn.role == AgentRole::Planner {
            let plan = json!({"checklist":[{"title":"Tests pass"}],"tasks":[{"title":"Update A","owned_files":["a.txt"]}]});
            return turn_output(turn, n, plan.to_string());
        }
        if turn.role == AgentRole::PlanReviewer {
            return turn_output(turn, n, json!({"summary":"covered"}).to_string());
        }
        std::fs::write(turn.cwd.join("a.txt"), "worker change\n").unwrap();
        // Stopped once with its edits saved.
        if !stopped.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return AgentOutput {
                error: Some("You've hit your weekly limit · resets Dec 28 at 10am".into()),
                error_class: Some("usage_limit".into()),
                ..turn_output(turn, n, "")
            };
        }
        // Someone edits the same file in the run's own worktree meanwhile.
        let work = turn.cwd.ancestors().nth(1).unwrap().join(INTEGRATION_DIR);
        std::fs::write(work.join("a.txt"), "edited by someone\n").unwrap();
        turn_output(turn, n, json!({"summary":"updated"}).to_string())
    });
    let (svc, _, fs) = setup(executor).await;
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
                json!({}),
            ),
        )
        .await
        .unwrap();
    let limited = until(&svc, &run.run.id, RunStatus::Paused).await;
    let step = &limited.steps[1].id;
    let saved = format!("{step}:task-{}-0-saved", limited.tasks[0].id);
    let copy = async || svc.store.checkpoint(&run.run.id, &saved).await.unwrap();
    while copy().await.is_none() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    planner_repos::resume(&svc, &run.run.id).await;
    // A clear gate, not a failure: Resume rebuilds the task from the branch.
    let paused = until(&svc, &run.run.id, RunStatus::Paused).await;
    assert_eq!(copy().await, Some(Value::Null), "it starts afresh");
    let message = paused.run.error_message.unwrap();
    assert!(
        message.contains("conflicts with work already on branch otto/flow-"),
        "{message}"
    );
    assert!(message.contains("a.txt"), "{message}");
    // The person's checkout is untouched.
    assert_eq!(
        std::fs::read_to_string(repo.join("a.txt")).unwrap(),
        "base\n"
    );
}

/// What the person is asked when a task changes files outside its list, and
/// what each answer does: `strays` are what the first attempt also writes.
async fn stray(
    strays: &'static [&'static str],
    answer: Option<&str>,
) -> (
    FlowRunSnapshot,
    Option<ThreadFlowQuestion>,
    usize,
    tempfile::TempDir,
) {
    let executor = MockFlowExecutor::new(move |turn, n| match turn.role {
        AgentRole::Planner => json!({"checklist":[{"title":"Tests pass"}],"tasks":[
            {"title":"Update A","owned_files":["a.txt"]},
            {"title":"Update C","owned_files":["c.txt"]}]}),
        AgentRole::Implementer if turn.prompt.contains("Update C") => json!({"summary":"nothing"}),
        AgentRole::Implementer => {
            std::fs::write(turn.cwd.join("a.txt"), format!("mine {n}\n")).unwrap();
            if !turn.prompt.contains("asked for another attempt") {
                for file in strays {
                    let path = turn.cwd.join(file);
                    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                    std::fs::write(path, "stray\n").unwrap();
                }
            }
            json!({"summary":"updated"})
        }
        AgentRole::PlanReviewer => json!({"summary":"covered"}),
        role => panic!("unexpected role: {role:?}"),
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let steps = vec![
        step("tasks", StepKind::TaskList),
        step("implement", StepKind::Implement),
    ];
    let run = svc
        .start("w".into(), "u".into(), request(&repo, steps, json!({})))
        .await
        .unwrap();
    let id = run.run.id;
    let mut asked = None;
    if let Some(answer) = answer {
        let q = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let snap = svc.snapshot(&id).await.unwrap();
                assert_ne!(snap.run.status, RunStatus::Completed, "nobody was asked");
                if let Some(q) = snap.questions.into_iter().next() {
                    return q;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let req = AnswerFlowQuestionReq {
            answer: answer.into(),
            dismiss: false,
        };
        svc.answer(&id, &q.id, "u", req).await.unwrap();
        asked = Some(q);
    }
    let done = until(&svc, &id, RunStatus::Completed).await;
    let builds = (executor.calls.lock().unwrap().iter())
        .filter(|t| t.role == AgentRole::Implementer && t.prompt.contains("Task 1: Update A"))
        .count();
    (done, asked, builds, fs)
}

#[tokio::test]
async fn a_file_beside_the_tasks_own_becomes_the_tasks() {
    let (done, _, builds, fs) = stray(&["a_test.txt"], None).await;
    assert!(done.questions.is_empty());
    assert_eq!(done.tasks[0].owned_files, ["a.txt", "a_test.txt"]);
    let notes = done.tasks[0].review_notes.as_deref().unwrap();
    assert!(notes.contains("outside the task's planned files: a_test.txt"));
    assert_eq!(builds, 1);
    assert_eq!(
        landed(fs.path().join("repo/a_test.txt")).unwrap(),
        "stray\n"
    );
}

#[tokio::test]
async fn a_file_that_is_not_the_tasks_to_change_asks_the_person() {
    // Another task's file.
    let (done, asked, builds, fs) = stray(&["c.txt"], Some("Allow the change")).await;
    let q = asked.unwrap();
    assert_eq!(
        q.question,
        "Task 1 (Update A) changed c.txt, which is not in its list of files. Keep the change?"
    );
    assert!(
        q.context.contains("c.txt: it belongs to task 2"),
        "{}",
        q.context
    );
    assert_eq!(q.options, ["Allow the change", "Retry the task without it"]);
    assert_eq!((builds, done.tasks[0].status), (1, TaskStatus::Done));
    assert_eq!(landed(fs.path().join("repo/c.txt")).unwrap(), "stray\n");
    // CI settings; the next attempt leaves them alone.
    let hidden = &[".github/ci.yml"];
    let (done, asked, builds, fs) = stray(hidden, Some("Retry the task without it")).await;
    assert!(asked.unwrap().context.contains("hidden file"));
    assert_eq!((builds, done.tasks[0].status), (2, TaskStatus::Done));
    assert_eq!(done.tasks[0].owned_files, ["a.txt"]);
    assert!(
        landed(fs.path().join("repo/a.txt"))
            .unwrap()
            .starts_with("mine")
    );
    assert!(landed(fs.path().join("repo/.github/ci.yml")).is_err());
}

#[tokio::test]
async fn a_separate_task_review_step_sees_the_files_the_build_changed() {
    let executor = MockFlowExecutor::new(|turn, _| match turn.role {
        AgentRole::Planner => {
            json!({"checklist":[{"title":"Tests pass"}],"tasks":[{"title":"Update A","owned_files":["a.txt"]}]})
        }
        AgentRole::Implementer => {
            std::fs::write(turn.cwd.join("a.txt"), "built\n").unwrap();
            json!({"summary":"updated"})
        }
        AgentRole::TaskReviewer => json!({"approved":true,"summary":"fine"}),
        _ => json!({"summary":"covered"}),
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let steps = vec![
        step("tasks", StepKind::TaskList),
        step("implement", StepKind::Implement),
        step("review", StepKind::TaskReview),
    ];
    let run = svc
        .start("w".into(), "u".into(), request(&repo, steps, json!({})))
        .await
        .unwrap();
    until(&svc, &run.run.id, RunStatus::Completed).await;
    let calls = executor.calls.lock().unwrap();
    let review = calls
        .iter()
        .find(|t| t.role == AgentRole::TaskReviewer)
        .unwrap();
    let at = review.prompt.find("(git diff --stat):").unwrap();
    let end = review
        .prompt
        .find("Existing checks and implementation report")
        .unwrap();
    let stat = &review.prompt[at..end];
    assert!(stat.contains("a.txt"), "{stat}");
}

#[tokio::test]
async fn a_failed_fix_cannot_inherit_passing_skill_evidence_from_an_earlier_attempt() {
    let executor = MockFlowExecutor::new(|turn, _| match turn.role {
        AgentRole::Planner => {
            json!({"checklist":[{"title":"Tests pass"}],"tasks":[{"title":"Update A","owned_files":["a.txt"]}]})
        }
        AgentRole::Implementer => json!({"skill_checks":[
            {"skill":"skill-a","kind":"skill","passed":true,"detail":"read skill"},
            {"skill":"skill-a","kind":"eval","passed":true,"detail":"ran eval"},
        ]}),
        AgentRole::TaskReviewer => json!({"approved":false,"summary":"needs a fix"}),
        AgentRole::Fixer => json!({"summary":"claimed a fix without rerunning checks"}),
        AgentRole::PlanReviewer => json!({"summary":"covered"}),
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
    // The fix and its one skill-check repair go on where the code was written.
    let calls = executor.calls.lock().unwrap();
    assert_eq!(calls.len(), 6);
    assert_eq!(calls[5].role, AgentRole::Fixer);
    assert_eq!(calls[4].thread.as_deref(), Some("worker-3"));
    assert_eq!(calls[5].thread.as_deref(), Some("worker-3"));
    assert!(calls[5].prompt.contains("SKILL CHECK CORRECTION"));
}

#[tokio::test]
async fn a_skill_check_repair_turn_rescues_a_task_in_the_same_thread() {
    let executor = MockFlowExecutor::new(|turn, _| match turn.role {
        AgentRole::Planner => {
            json!({"checklist":[{"title":"Tests pass"}],"tasks":[{"title":"Update A","owned_files":["a.txt"]}]})
        }
        AgentRole::Implementer if turn.prompt.contains("SKILL CHECK CORRECTION") => {
            json!({"summary":"checked","skill_checks":[
                {"skill":"skill-a","kind":"skill","passed":true,"detail":"read the skill"},
                {"skill":"skill-a","kind":"eval","passed":true,"detail":"ran its eval"},
            ]})
        }
        AgentRole::Implementer => {
            std::fs::write(turn.cwd.join("a.txt"), "worker change\n").unwrap();
            json!({"summary":"implemented without evidence"})
        }
        AgentRole::PlanReviewer => json!({"summary":"covered"}),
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
        ],
        json!({}),
    );
    req.skills = vec!["skill-a".into()];
    let run = svc.start("w".into(), "u".into(), req).await.unwrap();
    let done = until(&svc, &run.run.id, RunStatus::Completed).await;
    assert!(crate::service::skills_passed(&done.tasks[0], true));
    assert_eq!(landed(repo.join("a.txt")).unwrap(), "worker change\n");
    let calls = executor.calls.lock().unwrap();
    assert_eq!(calls.len(), 4);
    assert_eq!(calls[3].thread.as_deref(), Some("worker-3"));
}

#[tokio::test]
async fn interrupted_task_fix_is_retried_before_review() {
    let mut executor = MockFlowExecutor::new(|turn, n| match turn.role {
        AgentRole::Planner => {
            json!({"checklist":[{"title":"Tests pass"}],"tasks":[{"title":"Update A","owned_files":["a.txt"]}]})
        }
        AgentRole::Implementer | AgentRole::Fixer => json!({"summary":"implemented"}),
        AgentRole::TaskReviewer => json!({"approved": n != 4, "summary":"review"}),
        AgentRole::PlanReviewer => json!({"summary":"covered"}),
        role => panic!("unexpected role: {role:?}"),
    });
    Arc::get_mut(&mut executor).unwrap().hold_call = Some(5);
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
                    if kind == "agent" && payload["role"] == "fixer" && !payload["session_id"].is_null()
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
            AgentRole::PlanReviewer,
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
        AgentRole::Planner => json!({"checklist":[{"title":"Tests pass"}],"tasks":[
            {"title":"Update A","owned_files":["a.txt"]},
            {"title":"Update B","owned_files":["b.txt"]},
        ]}),
        _ => json!({"summary":"implemented"}),
    });
    Arc::get_mut(&mut executor).unwrap().hold_call = Some(3);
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
                if kind == "agent" && payload["session_id"] == "worker-3" {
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
    // A budget parks the run (Resume grants more) instead of failing it.
    let failed = until(&svc, &run.run.id, RunStatus::Paused).await;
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
                ..claim.clone()
            },
        )
        .await
        .unwrap();
    assert_eq!(with_new_evidence.status, FindingStatus::Unverified);
    assert!(with_new_evidence.duplicate_of.is_none());
    // What was merged into a finding a person refutes counts again.
    let merged: Vec<Id> = (svc.store)
        .change(id, |s, _| {
            for title in ["First", "Same"] {
                let claim = ReportFlowFindingReq {
                    lens: crate::engine::discovery::CANDIDATE.into(),
                    title: title.into(),
                    file_path: format!("{title}.rs"),
                    ..claim.clone()
                };
                crate::service::record_finding(s, claim)?;
            }
            let ids: Vec<Id> = s
                .findings
                .iter()
                .rev()
                .take(2)
                .map(|f| f.id.clone())
                .collect();
            crate::engine::review::merge(&mut s.findings, &ids[0], &ids[1], "same".into());
            Ok(ids)
        })
        .await
        .unwrap();
    let refuted = UpdateFlowFindingReq {
        status: FindingStatus::Refuted,
        verifier_note: None,
        assigned_task_id: None,
        duplicate_of: None,
    };
    svc.update_finding(id, &merged[1], refuted).await.unwrap();
    let snap = svc.snapshot(id).await.unwrap();
    let same = snap.findings.iter().find(|f| f.id == merged[0]).unwrap();
    assert_eq!(
        (same.status, &same.duplicate_of),
        (FindingStatus::Unverified, &None)
    );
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
        // Delegated runs answer routine questions at once; one that approves
        // something outward-facing still waits for the person.
        if n == 1 {
            return json!({"questions":[{"question":"Approve publishing the release notes?"}]});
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
    tokio::time::sleep(Duration::from_millis(200)).await;
    let waiting = svc.snapshot(&run.run.id).await.unwrap();
    assert_eq!(waiting.questions[0].status, QuestionStatus::Open);
    assert!(waiting.questions[0].auto_answer_at.is_none());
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
        auto_verify: true,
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
    let (svc, _, fs) = setup(executor.clone()).await;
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
    // The answer continues the asking thread (worker-2) while worker-1 is held.
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let snap = svc.snapshot(&run.run.id).await.unwrap();
            let done = snap
                .agents
                .iter()
                .filter(|a| {
                    a.session_id.as_deref() == Some("worker-2") && a.status == AgentStatus::Done
                })
                .count();
            if done == 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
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
async fn the_person_switching_branch_and_committing_mid_run_does_not_touch_the_run() {
    let executor = Arc::new(MockFlowExecutor {
        auto_verify: true,
        calls: Mutex::new(Vec::new()),
        script: Box::new(|turn, _| {
            if turn.role == AgentRole::Planner {
                return json!({"checklist":[{"title":"Tests pass"}],"tasks":[{"title":"Update A","owned_files":["a.txt"]}]});
            }
            if turn.role == AgentRole::Implementer {
                std::fs::write(turn.cwd.join("a.txt"), "worker change\n").unwrap();
            }
            json!({"summary":"updated"})
        }),
        hold_call: Some(1),
    });
    let (svc, mut events, fs) = setup(executor.clone()).await;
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
    let committed = otto_git_cmd::hardened_command()
        .current_dir(&repo)
        .args([
            "-c",
            "user.name=P",
            "-c",
            "user.email=p@example.invalid",
            "commit",
            "-qam",
            "mine",
        ])
        .output()
        .await
        .unwrap();
    assert!(committed.status.success(), "{committed:?}");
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
    let done = until(&svc, id, RunStatus::Completed).await;
    assert_eq!(landed(repo.join("a.txt")).unwrap(), "worker change\n");
    // The person's branch and commit are as they left them.
    let head = otto_git_cmd::hardened_command()
        .current_dir(&repo)
        .args(["log", "-1", "--format=%s %D"])
        .output()
        .await
        .unwrap();
    assert!(String::from_utf8_lossy(&head.stdout).starts_with("mine HEAD -> another-branch"));
    assert_eq!(
        std::fs::read_to_string(repo.join("a.txt")).unwrap(),
        "base\n"
    );
    assert!(done.run.error_message.is_none());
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

/// Records, per call, whether a stray file sits in the turn's checkout.
struct StrayProbe {
    inner: FailingThenRecoveringExecutor,
    stray: Mutex<Vec<bool>>,
}

#[async_trait]
impl FlowAgentExecutor for StrayProbe {
    async fn resolve(&self, w: &str, a: &FlowRoleAssignment) -> Result<FlowRoleAssignment> {
        self.inner.resolve(w, a).await
    }
    async fn root(&self, run: &ThreadFlowRun) -> Result<Option<Id>> {
        self.inner.root(run).await
    }
    async fn execute(
        &self,
        turn: FlowTurn,
        progress: mpsc::UnboundedSender<AgentProgress>,
        cancel: CancelSignal,
    ) -> Result<AgentOutput> {
        self.stray
            .lock()
            .unwrap()
            .push(turn.cwd.join("stray.txt").exists());
        self.inner.execute(turn, progress, cancel).await
    }
    async fn latest_reply_after(
        &self,
        id: &Id,
        since: chrono::DateTime<chrono::Utc>,
    ) -> Option<String> {
        self.inner.latest_reply_after(id, since).await
    }
}

/// G-305: a scan checkout whose folder exists but was never marked ready (an
/// interrupted pass) is prepared again on resume, not measured half-made.
#[tokio::test]
async fn a_scan_checkout_without_its_ready_mark_is_prepared_again() {
    let fs = tempfile::tempdir().unwrap();
    let exec = Arc::new(StrayProbe {
        inner: FailingThenRecoveringExecutor {
            calls: Mutex::new(Vec::new()),
            manual_reply: Mutex::new(None),
            worker_reply: Mutex::new(None),
        },
        stray: Mutex::new(Vec::new()),
    });
    let pool = flow_pool().await;
    let (events, _) = broadcast::channel(64);
    let (wt_root, repo) = (fs.path().join("wt"), fs.path().join("repo"));
    fixture_repo(&repo).await;
    let svc =
        FlowsService::with_executor(pool.clone().into(), events, exec.clone(), wt_root.clone());
    let run = svc
        .start(
            "w".into(),
            "u".into(),
            request(&repo, vec![step("perf_scan", StepKind::Scan)], json!({})),
        )
        .await
        .unwrap();
    until(&svc, &run.run.id, RunStatus::Failed).await;
    let scan = wt_root.join(&run.run.id).join("scan-perf_scan-0");
    std::fs::write(scan.join("stray.txt"), "half-made\n").unwrap();
    sqlx::query(
        "DELETE FROM thread_flow_events WHERE kind = 'checkpoint'
         AND json_extract(payload_json, '$.key') LIKE '%checkout-ready-%'",
    )
    .execute(&pool)
    .await
    .unwrap();
    svc.control(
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
    until(&svc, &run.run.id, RunStatus::Completed).await;
    assert_eq!(*exec.stray.lock().unwrap(), [false, false], "re-prepared");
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
            account_id: a.account_id.clone(),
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
        for path in context_paths(&turn.prompt) {
            let body = std::fs::read_to_string(path).unwrap();
            CONTEXTS.lock().unwrap().insert(path.to_string(), body);
        }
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
        let delegated = turn.role == AgentRole::Conductor;
        Ok(AgentOutput {
            session_id: Some(sid),
            reply: if delegated {
                json!({"answer":"Use the pinned interpreter."})
            } else {
                json!({"summary": "recovered ok"})
            }
            .to_string(),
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
    let pool = flow_pool().await;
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
    let pool = flow_pool().await;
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
    let pool2 = flow_pool().await;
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
    let pool3 = flow_pool().await;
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

#[test]
fn command_matching_handles_real_shell_wrappers_and_blocks_spoofing() {
    use super::review::command_matches_any_evidence;
    use crate::token_opt::{normalize_owned_path, owned_path, task_owned_path};

    let executed = vec![
        r#"CARGO_INCREMENTAL=0 scripts/check.sh"#.to_string(),
        r#"CARGO_INCREMENTAL=0 cargo fmt --all --check >/tmp/fmt.out 2>&1"#.to_string(),
        r#"CARGO_INCREMENTAL=0 cargo check -p otto-core 2>&1"#.to_string(),
        r#"/bin/zsh -lc '(cd ./ui && npm run check 2>&1)'"#.to_string(),
        r#"env CARGO_INCREMENTAL=0 /bin/bash -lc 'cargo test --lib'"#.to_string(),
        "cargo test \\\n  --doc".to_string(),
        // A bare relative `cd` attests (agents write it that way):
        r#"cd ui && npm run check --bare-cdpath"#.to_string(),
        // Unsafe wrappers that MUST NOT attest the masked command (even verbatim):
        r#"/bin/zsh -lc 'cargo test --outer-pipe' | tail -5"#.to_string(),
        r#"/bin/zsh -lc 'cargo test --outer-or' || true"#.to_string(),
        r#"set -o pipefail && set +o pipefail && cargo test --toggled-pipefail | tail -3"#
            .to_string(),
        r#"set -e; cargo clippy --lib; echo done"#.to_string(),
        r#"cargo test --masked-pipe | tail -20"#.to_string(),
        r#"true || cargo test --masked-or"#.to_string(),
        r#"cargo test --masked-and-or && echo ok || true"#.to_string(),
        r#"cargo test --masked-seq; echo done"#.to_string(),
        r#"! cargo test --negated"#.to_string(),
        r#"exit 0 && cargo test --unreachable-exit"#.to_string(),
        r#"exec true && cargo test --unreachable-exec"#.to_string(),
        r#"command exit 0 && cargo test --unreachable-dispatch"#.to_string(),
        r#"cd ../other && cargo test --outside-rel"#.to_string(),
        r#"cd /tmp/other && cargo test --outside-abs"#.to_string(),
        r#"SKIP_TESTS=1 cargo test --masked-env"#.to_string(),
        r#"echo cargo test --echo"#.to_string(),
        r#"check"#.to_string(),
    ];
    assert!(command_matches_any_evidence(
        "CARGO_INCREMENTAL=0 scripts/check.sh",
        &executed
    ));
    assert!(command_matches_any_evidence(
        "CARGO_INCREMENTAL=0 cargo fmt --all --check",
        &executed
    ));
    assert!(command_matches_any_evidence(
        "CARGO_INCREMENTAL=0 cargo check -p otto-core",
        &executed
    ));
    assert!(command_matches_any_evidence(
        "cargo check -p otto-core",
        &executed
    ));
    assert!(command_matches_any_evidence(
        "cd ./ui && npm run check",
        &executed
    ));
    assert!(command_matches_any_evidence("cargo test --lib", &executed));
    assert!(command_matches_any_evidence("cargo test --doc", &executed));
    assert!(command_matches_any_evidence(
        "cd ui && npm run check --bare-cdpath",
        &executed
    ));
    // `cd ./ui/` and `cd ui` name the same folder.
    assert!(command_matches_any_evidence(
        "cd ./ui/ && npm run check --bare-cdpath",
        &executed
    ));

    // Must reject masked pipelines, || chains, any ; sequence, negation,
    // verbatim masked commands, non-benign env overrides, mismatched cd,
    // `cd ~` / `cd -`, echo spoofing, and substrings.
    assert!(!command_matches_any_evidence(
        "cd ~ && npm run check --bare-cdpath",
        &["cd ~ && npm run check --bare-cdpath".to_string()]
    ));
    assert!(!command_matches_any_evidence(
        "cd - && npm run check --bare-cdpath",
        &["cd - && npm run check --bare-cdpath".to_string()]
    ));
    assert!(!command_matches_any_evidence(
        "cd other && npm run check --bare-cdpath",
        &executed
    ));
    assert!(!command_matches_any_evidence(
        "cargo test --outer-pipe",
        &executed
    ));
    assert!(!command_matches_any_evidence(
        "cargo test --outer-or",
        &executed
    ));
    assert!(!command_matches_any_evidence(
        "cargo test --toggled-pipefail",
        &executed
    ));
    assert!(!command_matches_any_evidence(
        "cargo clippy --lib",
        &executed
    ));
    assert!(!command_matches_any_evidence(
        "cargo test --masked-pipe",
        &executed
    ));
    assert!(!command_matches_any_evidence(
        "cargo test --masked-pipe | tail -20",
        &executed
    ));
    assert!(!command_matches_any_evidence(
        "cargo test --masked-or",
        &executed
    ));
    assert!(!command_matches_any_evidence(
        "true || cargo test --masked-or",
        &executed
    ));
    assert!(!command_matches_any_evidence(
        "cargo test --masked-and-or",
        &executed
    ));
    assert!(!command_matches_any_evidence(
        "cargo test --masked-seq",
        &executed
    ));
    assert!(!command_matches_any_evidence(
        "cargo test --negated",
        &executed
    ));
    assert!(!command_matches_any_evidence(
        "cargo test --unreachable-exit",
        &executed
    ));
    assert!(!command_matches_any_evidence(
        "cargo test --unreachable-exec",
        &executed
    ));
    assert!(!command_matches_any_evidence(
        "cargo test --unreachable-dispatch",
        &executed
    ));
    assert!(!command_matches_any_evidence(
        "cd ../other && cargo test --outside-rel",
        &executed
    ));
    assert!(!command_matches_any_evidence(
        "cd /tmp/other && cargo test --outside-abs",
        &executed
    ));
    assert!(!command_matches_any_evidence(
        "cargo test --masked-env",
        &executed
    ));
    // Variables that select which tests run must be in the reported command.
    for env in [
        "GOFLAGS=-run=none",
        "RUSTFLAGS=--cfg=skip",
        "NEXTEST_PROFILE=smoke",
    ] {
        let ran = vec![format!("{env} go test ./...")];
        assert!(
            !command_matches_any_evidence("go test ./...", &ran),
            "{env}"
        );
        assert!(command_matches_any_evidence(&ran[0], &ran), "{env}");
    }
    assert!(!command_matches_any_evidence("npm run check", &executed));
    assert!(!command_matches_any_evidence("he", &executed));
    assert!(!command_matches_any_evidence(
        "cargo test --echo",
        &executed
    ));
    assert!(!command_matches_any_evidence(
        "cargo check -p otto-server",
        &executed
    ));
    assert!(!command_matches_any_evidence("", &executed));

    // Path normalization & external-repo scope safety.
    assert_eq!(
        normalize_owned_path("./crates/otto-flows/"),
        "crates/otto-flows"
    );
    assert_eq!(normalize_owned_path(" ~/go_utilities/ "), "~/go_utilities");
    assert!(owned_path(&normalize_owned_path("./crates/otto-flows/")));
    assert!(!owned_path(&normalize_owned_path("~/go_utilities/")));
    assert!(task_owned_path(&normalize_owned_path("~/go_utilities/")));
    assert!(task_owned_path(&normalize_owned_path(
        "/Users/dev/sinatra-games-go/"
    )));
    assert!(!task_owned_path("../secret"));
    assert!(!task_owned_path("~/../.ssh"));
    assert!(!task_owned_path("/etc/passwd"));
    assert!(!task_owned_path("~/repo/.git/config"));
    assert!(!task_owned_path("~/repo/.env"));
    assert!(!task_owned_path("src\\main.rs"));

    // Symlink escape containment for `cd <subdir> && <cmd>` against a real checkout.
    #[cfg(unix)]
    {
        use super::review::command_matches_any_evidence_in;
        let tmp = tempfile::tempdir().unwrap();
        let checkout = tmp.path().join("checkout");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(checkout.join("ui")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, checkout.join("escape")).unwrap();
        let exec_cmds = vec![
            "cd ./ui && npm run check".to_string(),
            "cd ./escape && npm run check".to_string(),
        ];
        assert!(command_matches_any_evidence_in(
            "cd ./ui && npm run check",
            &exec_cmds,
            Some(&checkout),
            None
        ));
        assert!(!command_matches_any_evidence_in(
            "cd ./escape && npm run check",
            &exec_cmds,
            Some(&checkout),
            None
        ));
        // A rooted `cd <checkout>/ui` (either spelling of the checkout path)
        // is the same folder as `cd ui`; a folder outside it never attests.
        let canon = std::fs::canonicalize(&checkout).unwrap();
        for rooted in [checkout.join("ui"), canon.join("ui")] {
            let rooted = vec![format!("cd {} && npm run check", rooted.display())];
            assert!(command_matches_any_evidence_in(
                "cd ui && npm run check",
                &rooted,
                Some(&checkout),
                None
            ));
        }
        let outside_cmd = format!("cd {} && npm run check", outside.display());
        assert!(!command_matches_any_evidence_in(
            &outside_cmd,
            std::slice::from_ref(&outside_cmd),
            Some(&checkout),
            None
        ));
        // Without a known checkout an absolute folder cannot be resolved.
        let rooted = format!("cd {} && npm run check", checkout.join("ui").display());
        assert!(!command_matches_any_evidence_in(
            &rooted,
            std::slice::from_ref(&rooted),
            None,
            None
        ));
        // A monorepo package's gate may attest a repository-root check
        // (`cd ..`) inside the worktree, never a folder above it.
        let package = checkout.join("ui");
        let root_check = vec!["cd .. && cargo test".to_string()];
        assert!(command_matches_any_evidence_in(
            "cd .. && cargo test",
            &root_check,
            Some(&package),
            Some(&checkout)
        ));
        let rooted = vec![format!("cd {} && cargo test", checkout.display())];
        assert!(command_matches_any_evidence_in(
            "cd .. && cargo test",
            &rooted,
            Some(&package),
            Some(&checkout)
        ));
        let above = vec!["cd ../.. && cargo test".to_string()];
        assert!(!command_matches_any_evidence_in(
            "cd ../.. && cargo test",
            &above,
            Some(&package),
            Some(&checkout)
        ));
        // Without the worktree root, the package folder is the limit.
        assert!(!command_matches_any_evidence_in(
            "cd .. && cargo test",
            &root_check,
            Some(&package),
            None
        ));
        // `CDPATH` on the `cd` (inline or on a shell wrapper) never attests.
        for spoof in [
            "CDPATH=/tmp cd ui && npm run check",
            "CDPATH=/tmp /bin/bash -lc 'cd ui && npm run check'",
        ] {
            assert!(!command_matches_any_evidence_in(
                spoof,
                &[spoof.to_string()],
                Some(&checkout),
                None
            ));
        }
    }
}

#[tokio::test]
async fn performance_optimization_multi_repo_external_paths_and_wrapped_gate_commands() {
    struct CustomCmdExecutor {
        calls: Mutex<Vec<FlowTurn>>,
        saw_full_baseline_in_tasks: Mutex<bool>,
        saw_external_path_rejection: Mutex<bool>,
    }
    #[async_trait]
    impl FlowAgentExecutor for CustomCmdExecutor {
        async fn resolve(&self, _: &str, a: &FlowRoleAssignment) -> Result<FlowRoleAssignment> {
            Ok(FlowRoleAssignment {
                provider: Some(a.provider.clone().unwrap_or_else(|| "fake".into())),
                model: Some(a.model.clone().unwrap_or_else(|| "flagship".into())),
                effort: a.effort.clone(),
                account_id: a.account_id.clone(),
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
            _: CancelSignal,
        ) -> Result<AgentOutput> {
            let n = {
                let mut calls = self.calls.lock().unwrap();
                calls.push(turn.clone());
                calls.len()
            };
            let _ = progress.send(AgentProgress::Started(format!("worker-{n}")));
            let mut commands = Vec::new();
            let reply = if turn.prompt.contains("VERIFY THESE CHECKS") {
                let checks: Vec<_> = verifier_ids(&turn.prompt)
                    .into_iter()
                    .map(|id| json!({"id": id, "passed": true, "evidence": "a.txt:1 is fast"}))
                    .collect();
                json!({"summary": "verified", "checks": checks})
            } else if turn.label.starts_with("Baseline") {
                // > 9 KB baseline table so we verify it is NOT truncated at 4 KB.
                let mut body = String::from("# Baseline & Scope Scan\n");
                for i in 0..160 {
                    body.push_str(&format!("| svc-{i:03} | 512Mi | 120ms | 240ms | 480ms |\n"));
                }
                body.push_str("MARKER_END_OF_BASELINE_TABLE");
                json!({"summary": body})
            } else if turn.label.starts_with("Blueprint") {
                if turn.prompt.contains("MARKER_END_OF_BASELINE_TABLE") {
                    *self.saw_full_baseline_in_tasks.lock().unwrap() = true;
                }
                if turn.prompt.contains("VALIDATION CORRECTION:") {
                    *self.saw_external_path_rejection.lock().unwrap() = true;
                    // Self-healed to repo-relative path for writable Git flow.
                    json!({
                        "summary": "In-repo perf task",
                        "checklist": [{"title": "p99 under 200 ms"}],
                        "tasks": [
                            {"title": "Optimize hot path", "description": "Update a.txt", "owned_paths": ["./a.txt"]}
                        ]
                    })
                } else {
                    // First attempt proposes external paths — rejected in writable Git mode
                    // (accepted in read-only mode).
                    json!({
                        "summary": "Multi-repo perf plan",
                        "checklist": [{"title": "p99 under 200 ms"}],
                        "tasks": [
                            {"title": "Shared libs", "description": "Audit go_utilities", "owned_files": ["~/go_utilities/"]},
                            {"title": "Sinatra games", "description": "Audit sinatra-games-go", "owned_paths": ["~/sinatra-games-go/"]}
                        ]
                    })
                }
            } else if turn.label.starts_with("Build") {
                let p = turn.cwd.join("a.txt");
                if p.exists() {
                    let _ = std::fs::write(&p, "optimized\n");
                }
                json!({"summary": "Optimized hot path"})
            } else if turn.label.starts_with("Per-Task Review") {
                json!({"approved": true, "summary": "Optimization verified"})
            } else if turn.prompt.contains("BUILD & TEST GATE") {
                commands = ran(&[
                    r#"CARGO_INCREMENTAL=0 scripts/check.sh"#,
                    r#"CARGO_INCREMENTAL=0 cargo fmt --all --check >/tmp/fmt.out 2>&1"#,
                    r#"CARGO_INCREMENTAL=0 cargo check -p otto-core 2>&1"#,
                ]);
                json!({
                    "summary": "Build gate passed",
                    "checks": [
                        {"command": "CARGO_INCREMENTAL=0 scripts/check.sh", "passed": true, "evidence": "exit=0"},
                        {"command": "CARGO_INCREMENTAL=0 cargo fmt --all --check", "passed": true, "evidence": "exit=0"},
                        {"command": "CARGO_INCREMENTAL=0 cargo check -p otto-core", "passed": true, "evidence": "exit=0"}
                    ]
                })
            } else if turn.role == AgentRole::LensReviewer {
                // Deliberately omit `lens` and use `"high"` severity to test resilient serde.
                json!({
                    "summary": "Reviewed",
                    "findings": [{
                        "severity": "high",
                        "title": "Large allocation in hot loop",
                        "file_path": "./a.txt",
                        "line_start": 1,
                        "evidence": "Allocates per request"
                    }]
                })
            } else if turn.role == AgentRole::Skeptic {
                let verifications: Vec<Value> = extract_skeptic_findings(&turn.prompt)
                    .into_iter()
                    .filter_map(|item| {
                        item["id"].as_str().map(|id| {
                            json!({
                                "id": id,
                                "status": "Refuted",
                                "note": "Verified not reproducible"
                            })
                        })
                    })
                    .collect();
                json!({"summary": "Verified", "verifications": verifications})
            } else {
                // FinalSummary with null after/delta/improved fields.
                json!({
                    "summary": "Final performance report",
                    "comparison": [{
                        "metric": "p99 latency",
                        "baseline": 480,
                        "after": null,
                        "delta": null,
                        "improved": null,
                        "unit": "ms"
                    }]
                })
            };
            Ok(AgentOutput {
                session_id: Some(format!("worker-{n}")),
                model: turn.assignment.model,
                reply: reply.to_string(),
                commands,
                ..AgentOutput::default()
            })
        }
    }

    let fs = tempfile::tempdir().unwrap();
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let pool = flow_pool().await;
    let (events, _) = broadcast::channel(512);
    let exec = Arc::new(CustomCmdExecutor {
        calls: Mutex::new(Vec::new()),
        saw_full_baseline_in_tasks: Mutex::new(false),
        saw_external_path_rejection: Mutex::new(false),
    });
    let svc = FlowsService::with_executor(pool.into(), events, exec.clone(), fs.path().join("wt"));
    svc.initialize().await.unwrap();

    // 1. Writable Git flow rejects external `~/` paths and self-heals to repo-relative ownership.
    let req = StartThreadFlowReq {
        preset_id: "performance-optimization".into(),
        root_session_id: None,
        title: None,
        prompt: "Review prod services and optimize hot path".into(),
        cwd: repo.to_string_lossy().into_owned(),
        skills: Vec::new(),
        external_links: Vec::new(),
        instructions: String::new(),
        config_override: Some(json!({
            "min_free_disk_gb": 0,
            "max_ram_percent": 100,
            "review_lenses": ["performance"],
            "review_fix_iterations": 1
        })),
        attachments: Vec::new(),
        branch: None,
        base: None,
    };
    let started = svc.start("w".into(), "u".into(), req).await.unwrap();
    let done = until(&svc, &started.run.id, RunStatus::Completed).await;
    assert!(*exec.saw_full_baseline_in_tasks.lock().unwrap());
    assert!(*exec.saw_external_path_rejection.lock().unwrap());
    assert_eq!(done.tasks.len(), 1);
    assert_eq!(done.tasks[0].owned_files, vec!["a.txt"]);
    assert_eq!(done.run.comparison.as_ref().unwrap().len(), 1);

    // 2. Read-only flow accepts normalized external multi-repo paths (`~/...`).
    let ro_req = StartThreadFlowReq {
        preset_id: "performance-optimization".into(),
        root_session_id: None,
        title: None,
        prompt: "Read-only multi-repo perf audit".into(),
        cwd: repo.to_string_lossy().into_owned(),
        skills: Vec::new(),
        external_links: Vec::new(),
        instructions: String::new(),
        config_override: Some(json!({
            "read_only": true,
            "min_free_disk_gb": 0,
            "max_ram_percent": 100,
            "review_lenses": ["performance"],
            "review_fix_iterations": 1
        })),
        attachments: Vec::new(),
        branch: None,
        base: None,
    };
    let ro_started = svc.start("w".into(), "u".into(), ro_req).await.unwrap();
    let ro_done = until(&svc, &ro_started.run.id, RunStatus::Completed).await;
    assert_eq!(ro_done.tasks.len(), 2);
    assert_eq!(ro_done.tasks[0].owned_files, vec!["~/go_utilities"]);
    assert_eq!(ro_done.tasks[1].owned_files, vec!["~/sinatra-games-go"]);
}

#[tokio::test]
async fn every_builtin_preset_completes_end_to_end_in_git_repo() {
    let presets = crate::presets::builtins();
    assert_eq!(presets.len(), 12);

    for preset in presets {
        let executor = MockFlowExecutor::new(|turn, n| match turn.role {
            AgentRole::Scanner
                if turn.label.starts_with("Build Gate") || turn.label.contains("gate") =>
            {
                json!({"summary":"gate ok","checks":[{"command":"check","passed":true,"evidence":"exit 0"}]})
            }
            AgentRole::Scanner if turn.label.starts_with("Threat Model") => {
                json!({
                    "summary": "security scan complete",
                    "findings": [{
                        "severity": "major",
                        "title": "Unchecked input",
                        "file_path": "./a.txt",
                        "line_start": 1,
                        "claim": "Input needs validation",
                        "evidence": "line 1"
                    }]
                })
            }
            AgentRole::Scanner | AgentRole::PlanReviewer | AgentRole::Summarizer => {
                json!({"summary": format!("done {}", turn.label)})
            }
            AgentRole::Planner if turn.label.starts_with("Blueprint") => {
                json!({"summary":"tasks","checklist":[{"title":"Tests pass"}],"tasks":[{"title":"Update a","description":"edit a","owned_files":["./a.txt"]}]})
            }
            AgentRole::Planner | AgentRole::Conductor => json!({"summary":"plan ready"}),
            AgentRole::Implementer | AgentRole::Fixer => {
                let p = turn.cwd.join("a.txt");
                if p.exists() {
                    let _ = std::fs::write(&p, format!("updated by turn {n}\n"));
                }
                json!({"summary":"implemented"})
            }
            AgentRole::TaskReviewer => json!({"approved": true, "summary": "looks good"}),
            AgentRole::LensReviewer => json!({"summary": "clean", "findings": []}),
            AgentRole::Skeptic => {
                let verifications: Vec<Value> = extract_skeptic_findings(&turn.prompt)
                    .into_iter()
                    .filter_map(|item| {
                        let id = item["id"].as_str()?;
                        let status = if item["status"] == "fixed" || item["status"] == "verified" {
                            "reverified"
                        } else {
                            "refuted"
                        };
                        Some(json!({"id": id, "status": status, "note": "checked source"}))
                    })
                    .collect();
                json!({"summary": "verified", "verifications": verifications})
            }
        });
        let (svc, mut events, fs) = setup(executor).await;
        let repo = fs.path().join("repo");
        fixture_repo(&repo).await;
        let req = StartThreadFlowReq {
            preset_id: preset.id.clone(),
            root_session_id: None,
            title: None,
            prompt: format!("Run full preset {}", preset.id),
            cwd: repo.to_string_lossy().into_owned(),
            skills: Vec::new(),
            external_links: Vec::new(),
            instructions: String::new(),
            config_override: Some(json!({
                "min_free_disk_gb": 0,
                "max_ram_percent": 100,
                "review_lenses": ["correctness"],
                "review_fix_iterations": 1
            })),
            attachments: Vec::new(),
            branch: None,
            base: None,
        };
        let mut req = req;
        if preset.config.explore_on_miss {
            // This plan has no metric target; the Moonshot tests cover exploring.
            req.config_override.as_mut().unwrap()["explore_on_miss"] = json!(false);
        }
        let started = svc.start("w".into(), "u".into(), req).await.unwrap();
        // Watch committed transitions without polling the fixture's sole
        // SQLite connection. Only the first completion of each step resets
        // the stall deadline, so repeated metrics cannot hide a stuck flow.
        let mut completed = std::collections::HashSet::new();
        let stall = Duration::from_secs(10);
        let mut deadline = tokio::time::Instant::now() + stall;
        loop {
            let event = tokio::time::timeout_at(deadline, events.recv())
                .await
                .unwrap_or_else(|_| panic!("preset {} stalled after {completed:?}", preset.id))
                .expect("preset event stream interrupted");
            let Event::ThreadFlowUpdated {
                run_id,
                kind,
                payload,
                ..
            } = event
            else {
                continue;
            };
            if run_id != started.run.id {
                continue;
            }
            if kind == "run" && !matches!(payload["status"].as_str(), Some("queued" | "running")) {
                break;
            }
            if kind == "step"
                && payload["status"] == "completed"
                && completed.insert(payload["step_key"].as_str().unwrap().to_owned())
            {
                deadline = tokio::time::Instant::now() + stall;
            }
        }
        let done = svc.snapshot(&started.run.id).await.unwrap();
        assert_eq!(
            done.run.status,
            RunStatus::Completed,
            "preset {} failed: {:?}",
            preset.id,
            done.run.error_message
        );
    }
}

#[tokio::test]
async fn self_healing_repairs_prose_overlaps_missing_approved_and_skeptic_omission() {
    let seen_task_list = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen_review = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen_skeptic = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let tl = seen_task_list.clone();
    let rv = seen_review.clone();
    let sk = seen_skeptic.clone();

    struct RepairExecutor {
        calls: Mutex<Vec<FlowTurn>>,
        tl: Arc<std::sync::atomic::AtomicUsize>,
        rv: Arc<std::sync::atomic::AtomicUsize>,
        sk: Arc<std::sync::atomic::AtomicUsize>,
    }
    #[async_trait]
    impl FlowAgentExecutor for RepairExecutor {
        async fn resolve(&self, _: &str, a: &FlowRoleAssignment) -> Result<FlowRoleAssignment> {
            Ok(FlowRoleAssignment {
                provider: Some(a.provider.clone().unwrap_or_else(|| "fake".into())),
                model: Some(a.model.clone().unwrap_or_else(|| "flagship".into())),
                effort: a.effort.clone(),
                account_id: a.account_id.clone(),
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
            _: CancelSignal,
        ) -> Result<AgentOutput> {
            let n = {
                let mut calls = self.calls.lock().unwrap();
                calls.push(turn.clone());
                calls.len()
            };
            let _ = progress.send(AgentProgress::Started(format!("worker-{n}")));
            let reply = if turn.label.starts_with("plan") {
                if n == 1 {
                    // Plain prose without JSON -> auto format-repair must recover on turn 2.
                    "Here is my plain prose plan without JSON.".to_string()
                } else {
                    assert!(turn.prompt.contains("FORMAT CORRECTION"));
                    json!({"summary": "Recovered JSON plan"}).to_string()
                }
            } else if turn.prompt.contains(IS_COVERAGE) {
                json!({"summary": "covered"}).to_string()
            } else if turn.label.starts_with("tasks") {
                let attempt = self.tl.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if attempt == 0 {
                    // Overlapping paths -> auto repair must recover.
                    json!({"summary":"bad","tasks":[
                        {"title":"T1","owned_files":["src/"]},
                        {"title":"T2","owned_files":["src/a.rs"]}
                    ]})
                    .to_string()
                } else {
                    assert!(turn.prompt.contains("VALIDATION CORRECTION"));
                    json!({"summary":"good","replace_all":true,"checklist":[{"title":"Tests pass"}],"tasks":[{"title":"T1","owned_files":["a.txt"]}]})
                        .to_string()
                }
            } else if turn.role == AgentRole::Implementer {
                json!({"summary": "done"}).to_string()
            } else if turn.role == AgentRole::TaskReviewer {
                let attempt = self.rv.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if attempt == 0 {
                    // Omit `approved` -> auto repair must recover.
                    json!({"summary": "Forgot approved boolean"}).to_string()
                } else {
                    assert!(turn.prompt.contains("VALIDATION CORRECTION"));
                    json!({"approved": true, "summary": "Approved"}).to_string()
                }
            } else if turn.role == AgentRole::LensReviewer {
                json!({
                    "summary": "1 finding",
                    "findings": [{
                        "severity": "minor",
                        "title": "Check error",
                        "file_path": "a.txt",
                        "claim": "Unchecked error",
                        "evidence": "line 1"
                    }]
                })
                .to_string()
            } else if turn.role == AgentRole::Skeptic {
                let attempt = self.sk.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if attempt == 0 {
                    // Omit the finding id -> auto repair must recover.
                    json!({"summary": "Forgot ids", "verifications": []}).to_string()
                } else {
                    assert!(turn.prompt.contains("VALIDATION CORRECTION"));
                    let verifications: Vec<Value> = extract_skeptic_findings(&turn.prompt)
                        .into_iter()
                        .filter_map(|item| {
                            item["id"].as_str().map(|id| {
                                json!({
                                    "id": id,
                                    "status": "refuted",
                                    "note": "Verified not an issue"
                                })
                            })
                        })
                        .collect();
                    json!({"summary": "All verified", "verifications": verifications}).to_string()
                }
            } else {
                json!({"summary": "ok"}).to_string()
            };
            Ok(AgentOutput {
                session_id: Some(format!("worker-{n}")),
                model: turn.assignment.model,
                reply,
                commands: ran(&["check"]),
                ..AgentOutput::default()
            })
        }
    }

    let fs = tempfile::tempdir().unwrap();
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let pool = flow_pool().await;
    let (events, _) = broadcast::channel(512);
    let exec = Arc::new(RepairExecutor {
        calls: Mutex::new(Vec::new()),
        tl,
        rv,
        sk,
    });
    let svc = FlowsService::with_executor(pool.into(), events, exec, fs.path().join("wt"));
    svc.initialize().await.unwrap();
    let req = request(
        &repo,
        vec![
            step("plan", StepKind::Plan),
            step("tasks", StepKind::TaskList),
            step("impl", StepKind::Implement),
            step("tr", StepKind::TaskReview),
            step("rev", StepKind::FullReview),
            step("ver", StepKind::VerifyFindings),
        ],
        json!({"review_lenses": ["correctness"]}),
    );
    let started = svc.start("w".into(), "u".into(), req).await.unwrap();
    let done = until(&svc, &started.run.id, RunStatus::Completed).await;
    assert_eq!(done.run.status, RunStatus::Completed);
    assert_eq!(seen_task_list.load(std::sync::atomic::Ordering::SeqCst), 2);
    assert_eq!(seen_review.load(std::sync::atomic::Ordering::SeqCst), 2);
    assert_eq!(seen_skeptic.load(std::sync::atomic::Ordering::SeqCst), 2);
}

#[tokio::test]
async fn continue_after_gate_failure_reruns_without_replaying_poisoned_checkpoint_and_readonly_non_git_completes()
 {
    let executor = MockFlowExecutor::new(|_, n| {
        if n == 1 {
            json!({"summary":"failed","checks":[{"command":"check","passed":false,"evidence":"exit 1"}]})
        } else {
            json!({"summary":"passed","checks":[{"command":"check","passed":true,"evidence":"exit 0"}]})
        }
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let started = svc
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
    let failed = until(&svc, &started.run.id, RunStatus::Failed).await;
    assert!(
        failed
            .run
            .error_message
            .as_deref()
            .unwrap_or_default()
            .contains("exit 1")
    );
    svc.control(
        &started.run.id,
        ControlFlowReq {
            action: ControlAction::Resume,
            step_key: None,
            reason: None,
            adopt_reply: false,
        },
    )
    .await
    .unwrap();
    let done = until(&svc, &started.run.id, RunStatus::Completed).await;
    assert_eq!(done.run.status, RunStatus::Completed);
    assert_eq!(executor.calls.lock().unwrap().len(), 2);

    // Read-only PR Review in a non-git directory skips the shell gate cleanly and completes.
    let ro_exec = MockFlowExecutor::new(|turn, _| match turn.role {
        AgentRole::LensReviewer => json!({"summary":"reviewed","findings":[]}),
        _ => json!({"summary":"ok"}),
    });
    let (ro_svc, _, ro_fs) = setup(ro_exec).await;
    let ro_req = StartThreadFlowReq {
        preset_id: "pr-review-readonly".into(),
        root_session_id: None,
        title: None,
        prompt: "Review non-git folder".into(),
        cwd: ro_fs.path().to_string_lossy().into_owned(),
        skills: Vec::new(),
        external_links: Vec::new(),
        instructions: String::new(),
        config_override: Some(json!({
            "min_free_disk_gb": 0,
            "max_ram_percent": 100,
            "review_lenses": ["correctness"]
        })),
        attachments: Vec::new(),
        branch: None,
        base: None,
    };
    let ro_start = ro_svc.start("w".into(), "u".into(), ro_req).await.unwrap();
    let ro_done = until(&ro_svc, &ro_start.run.id, RunStatus::Completed).await;
    assert_eq!(ro_done.run.status, RunStatus::Completed);
}

#[tokio::test]
async fn unlimited_step_budget_is_default_and_resume_lifts_legacy_time_cap() {
    for preset in crate::presets::builtins() {
        assert_eq!(
            preset.config.default_step_budget_secs, 0,
            "preset {} default_step_budget_secs should be unlimited (0)",
            preset.id
        );
        for s in &preset.config.steps {
            assert_eq!(
                s.budget_secs, 0,
                "preset {} step {} should have unlimited (0) budget",
                preset.id, s.key
            );
        }
    }

    let executor = MockFlowExecutor::new(|_, _| json!({"summary": "completed cleanly"}));
    let (svc, _, fs) = setup(executor).await;
    let mut s = step("scan", StepKind::Scan);
    s.budget_secs = 0;
    let req = request(fs.path(), vec![s], json!({"default_step_budget_secs": 0}));
    let started = svc.start("w".into(), "u".into(), req).await.unwrap();
    let done = until(&svc, &started.run.id, RunStatus::Completed).await;
    assert_eq!(done.run.status, RunStatus::Completed);
    assert_eq!(done.steps[0].budget_secs, 0);
    assert_eq!(done.run.metrics.budget_utilization_pct, 0.0);

    // Simulate a legacy run that failed due to the old 600s active-time budget:
    // Continue/Resume must clear the step's time cap to 0 (unlimited) and complete.
    svc.store
        .change(&done.run.id, |snap, _| {
            snap.run.status = RunStatus::Failed;
            snap.run.error_message = Some(
                "upstream: Baseline & Scope Scan · planner-0: agent or step exceeded its active-time budget"
                    .into(),
            );
            snap.run.current_step_id = Some(snap.steps[0].id.clone());
            snap.steps[0].status = StepStatus::Failed;
            snap.steps[0].budget_secs = 600;
            snap.steps[0].active_secs = 600;
            Ok(())
        })
        .await
        .unwrap();
    let resumed = svc
        .control(
            &done.run.id,
            ControlFlowReq {
                action: ControlAction::Resume,
                step_key: None,
                reason: None,
                adopt_reply: false,
            },
        )
        .await
        .unwrap();
    assert_eq!(resumed.steps[0].budget_secs, 0);
    assert_eq!(
        resumed.steps[0].active_secs, 600,
        "the time already worked stays"
    );
    let finished = until(&svc, &done.run.id, RunStatus::Completed).await;
    assert_eq!(finished.run.status, RunStatus::Completed);
}

fn extract_skeptic_findings(prompt: &str) -> Vec<Value> {
    let Some((_, after)) = prompt.split_once("Provide every id exactly once.\n") else {
        return Vec::new();
    };
    let line = after.lines().next().unwrap_or("");
    serde_json::from_str::<Vec<Value>>(line).unwrap_or_default()
}

type OutputScript = dyn Fn(&FlowTurn, usize) -> AgentOutput + Send + Sync;

/// Scripts whole agent outputs (errors, prose) and records root-thread notes.
struct OutputExecutor {
    calls: Mutex<Vec<FlowTurn>>,
    notices: Mutex<Vec<(Id, String)>>,
    script: Box<OutputScript>,
    /// The call that waits for `release` before it replies.
    hold: Mutex<Option<usize>>,
    release: tokio::sync::Notify,
}

impl OutputExecutor {
    fn new(script: impl Fn(&FlowTurn, usize) -> AgentOutput + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            notices: Mutex::new(Vec::new()),
            script: Box::new(script),
            hold: Mutex::new(None),
            release: tokio::sync::Notify::new(),
        })
    }

    /// The root-thread notes once `done` holds for them.
    async fn notices_until(&self, done: impl Fn(&[(Id, String)]) -> bool) -> Vec<(Id, String)> {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let notices = self.notices.lock().unwrap().clone();
                if done(notices.as_slice()) {
                    return notices;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("root-thread notices")
    }
}

/// A successful turn replying `text` in the turn's thread (or a new one).
fn turn_output(turn: &FlowTurn, n: usize, text: impl Into<String>) -> AgentOutput {
    AgentOutput {
        session_id: Some(turn.thread.clone().unwrap_or_else(|| format!("worker-{n}"))),
        model: turn.assignment.model.clone(),
        reply: text.into(),
        commands: ran(&["check"]),
        ..AgentOutput::default()
    }
}

#[async_trait]
impl FlowAgentExecutor for OutputExecutor {
    async fn resolve(&self, _: &str, a: &FlowRoleAssignment) -> Result<FlowRoleAssignment> {
        Ok(FlowRoleAssignment {
            provider: Some(a.provider.clone().unwrap_or_else(|| "fake".into())),
            model: Some(a.model.clone().unwrap_or_else(|| "flagship".into())),
            effort: a.effort.clone(),
            account_id: a.account_id.clone(),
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
        _: CancelSignal,
    ) -> Result<AgentOutput> {
        for path in context_paths(&turn.prompt) {
            let body = std::fs::read_to_string(path).unwrap();
            CONTEXTS.lock().unwrap().insert(path.to_string(), body);
        }
        let n = {
            let mut calls = self.calls.lock().unwrap();
            calls.push(turn.clone());
            calls.len()
        };
        if *self.hold.lock().unwrap() == Some(n) {
            self.release.notified().await;
        }
        let output = (self.script)(&turn, n);
        if let Some(session) = &output.session_id {
            let _ = progress.send(AgentProgress::Started(session.clone()));
        }
        tokio::task::yield_now().await;
        Ok(output)
    }

    async fn notify_thread(&self, id: &Id, message: &str) {
        self.notices
            .lock()
            .unwrap()
            .push((id.clone(), message.to_string()));
    }
}

/// Rewrite a stored preset row the way 0.7.9 wrote it: 600 s everywhere,
/// except `first` on the first step (a person's deliberate cap when not 600).
async fn write_legacy_budgets(
    svc: &FlowsService,
    id: &str,
    updated_at: &str,
    created_by: Option<&str>,
    first: u64,
) {
    let raw: String =
        sqlx::query_scalar("SELECT config_json FROM thread_flow_presets WHERE id = ?")
            .bind(id)
            .fetch_one(&svc.store.pool)
            .await
            .unwrap();
    let mut config: Value = serde_json::from_str(&raw).unwrap();
    config["default_step_budget_secs"] = json!(600);
    for (n, step) in config["steps"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .enumerate()
    {
        step["budget_secs"] = json!(if n == 0 { first } else { 600 });
    }
    sqlx::query(
        "UPDATE thread_flow_presets SET config_json = ?, updated_at = ?, created_by = ? WHERE id = ?",
    )
    .bind(config.to_string())
    .bind(updated_at)
    .bind(created_by)
    .bind(id)
    .execute(&svc.store.pool)
    .await
    .unwrap();
}

/// A stored preset row's default and per-step budgets.
async fn stored_budgets(svc: &FlowsService, id: &str) -> (u64, Vec<u64>) {
    let raw: String =
        sqlx::query_scalar("SELECT config_json FROM thread_flow_presets WHERE id = ?")
            .bind(id)
            .fetch_one(&svc.store.pool)
            .await
            .unwrap();
    let config: Value = serde_json::from_str(&raw).unwrap();
    let steps = config["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|step| step["budget_secs"].as_u64().unwrap())
        .collect();
    (config["default_step_budget_secs"].as_u64().unwrap(), steps)
}

#[tokio::test]
async fn a_preset_stored_before_checks_existed_still_sends_an_empty_list() {
    let (svc, _, _) = setup(MockFlowExecutor::new(|_, _| json!({}))).await;
    let stripped = sqlx::query(
        "UPDATE thread_flow_presets SET config_json = json_remove(config_json, '$.checks')",
    )
    .execute(&svc.store.pool)
    .await
    .unwrap();
    assert!(stripped.rows_affected() > 0);
    for preset in crate::presets::list(&svc.store, None).await.unwrap() {
        let wire = serde_json::to_value(&preset).unwrap();
        assert_eq!(wire["config"]["checks"], json!([]), "{}", preset.id);
    }
}

#[tokio::test]
async fn legacy_600s_builtin_budgets_are_lifted_on_seed_and_after_restore() {
    let (svc, _, _) = setup(MockFlowExecutor::new(|_, _| json!({}))).await;
    // A workspace override keeps `builtin = 1` under its `@one` storage id.
    let initial = crate::presets::resolve(&svc.store, Some("one"), "feature-implementation")
        .await
        .unwrap();
    crate::presets::update(
        &svc.store,
        initial,
        "u",
        UpdateFlowPresetReq {
            workspace_id: Some("one".into()),
            shortcut: Some(Some("/ship".into())),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    // An untouched factory row and the override still at the 0.7.9 factory
    // values (both lifted), and a person-edited built-in with its own cap:
    // a row that is not exactly the factory 600 s is the person's choice and
    // keeps every budget, its 600 s steps included.
    let edited = "2026-11-30T10:00:00Z";
    write_legacy_budgets(
        &svc,
        "feature-implementation",
        "1970-01-01T00:00:00Z",
        None,
        600,
    )
    .await;
    write_legacy_budgets(&svc, "feature-implementation@one", edited, Some("u"), 600).await;
    write_legacy_budgets(&svc, "bug-hunt-fix", edited, Some("u"), 900).await;
    svc.store
        .seed_presets(&crate::presets::builtins())
        .await
        .unwrap();
    for id in ["feature-implementation", "feature-implementation@one"] {
        let (default, steps) = stored_budgets(&svc, id).await;
        assert_eq!(default, 0, "{id}");
        assert!(steps.iter().all(|&b| b == 0), "{id}: {steps:?}");
    }
    let (default, steps) = stored_budgets(&svc, "bug-hunt-fix").await;
    assert_eq!(default, 600);
    assert_eq!(steps[0], 900);
    assert!(steps[1..].iter().all(|&b| b == 600), "{steps:?}");
    assert_eq!(
        crate::presets::resolve(&svc.store, Some("one"), "/ship")
            .await
            .unwrap()
            .id,
        "feature-implementation"
    );
    // A state archive restore can bring 0.7.9 rows back after boot.
    write_legacy_budgets(&svc, "feature-implementation@one", edited, Some("u"), 600).await;
    write_legacy_budgets(&svc, "review-fix-loop", edited, Some("u"), 900).await;
    svc.normalize_preset_budgets().await.unwrap();
    let (default, steps) = stored_budgets(&svc, "feature-implementation@one").await;
    assert_eq!(default, 0);
    assert!(steps.iter().all(|&b| b == 0), "{steps:?}");
    let (default, steps) = stored_budgets(&svc, "review-fix-loop").await;
    assert_eq!((default, steps[0]), (600, 900));
    assert!(steps[1..].iter().all(|&b| b == 600), "{steps:?}");
}

#[tokio::test]
async fn resuming_a_run_started_under_the_600s_default_lifts_its_legacy_caps() {
    let mut executor = MockFlowExecutor::new(|_, _| json!({"summary":"done"}));
    Arc::get_mut(&mut executor).unwrap().hold_call = Some(1);
    let (svc, _, fs) = setup(executor.clone()).await;
    // 0.7.9 stamped its 600 s default on every step left at 0.
    let mut plan = step("plan", StepKind::Plan);
    plan.budget_secs = 0;
    let mut last = step("final", StepKind::FinalSummary);
    last.budget_secs = 900;
    let started = svc
        .start(
            "w".into(),
            "u".into(),
            request(
                fs.path(),
                vec![plan, last],
                json!({"default_step_budget_secs": 600}),
            ),
        )
        .await
        .unwrap();
    let id = &started.run.id;
    assert_eq!(started.steps[0].budget_secs, 600);
    let control = |action| ControlFlowReq {
        action,
        step_key: None,
        reason: None,
        adopt_reply: false,
    };
    until(&svc, id, RunStatus::Running).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while executor.calls.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    svc.control(id, control(ControlAction::Pause))
        .await
        .unwrap();
    let resumed = svc
        .control(id, control(ControlAction::Resume))
        .await
        .unwrap();
    let budgets: Vec<_> = resumed.steps.iter().map(|s| s.budget_secs).collect();
    assert_eq!(budgets, [0, 900], "a deliberate non-legacy cap is kept");
    until(&svc, id, RunStatus::Completed).await;
}

#[tokio::test]
async fn oversized_audit_payloads_are_clipped_and_superseded_checkpoints_pruned() {
    let (svc, _, fs) = setup(MockFlowExecutor::new(|_, _| json!({"summary":"ok"}))).await;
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
    let huge = "x".repeat(200 * 1024);
    svc.store
        .change(id, |_, out| {
            out.push(("metrics", json!({"note": huge.as_str(), "round": 1})));
            checkpoint(out, "probe", json!({"text": huge.as_str()}));
            Ok(())
        })
        .await
        .unwrap();
    let audit: String = sqlx::query_scalar(
        "SELECT payload_json FROM thread_flow_events WHERE run_id = ? AND kind = 'metrics'
         ORDER BY seq DESC LIMIT 1",
    )
    .bind(id)
    .fetch_one(&svc.store.pool)
    .await
    .unwrap();
    assert!(audit.len() <= 64 * 1024, "{}", audit.len());
    let audit: Value = serde_json::from_str(&audit).unwrap();
    assert_eq!(audit["round"], 1);
    assert!(audit["note"].as_str().unwrap().ends_with('…'));
    let probe = svc.store.checkpoint(id, "probe").await.unwrap().unwrap();
    let text = probe["text"].as_str().unwrap();
    assert!(text.len() < 128 * 1024 && text.ends_with('…'));
    for n in 0..3 {
        svc.store
            .change(id, |_, out| {
                checkpoint(out, "probe", n);
                Ok(())
            })
            .await
            .unwrap();
    }
    // Only the newest checkpoint per key is kept.
    let rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM thread_flow_events WHERE run_id = ? AND kind = 'checkpoint'
         AND json_extract(payload_json, '$.key') = 'probe'",
    )
    .bind(id)
    .fetch_one(&svc.store.pool)
    .await
    .unwrap();
    assert_eq!(rows, 1);
    assert_eq!(
        svc.store.checkpoint(id, "probe").await.unwrap(),
        Some(json!(2))
    );
    assert!(svc.store.checkpoint(id, "repo").await.unwrap().is_some());
}

#[tokio::test]
async fn the_root_thread_hears_the_start_questions_steps_and_outcome() {
    let executor = OutputExecutor::new(|turn, n| {
        let reply = if n == 1 {
            json!({"questions":[{"question":"Which tolerance?"}]})
        } else {
            json!({"summary": format!("summary {n}")})
        };
        turn_output(turn, n, reply.to_string())
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let started = svc
        .start(
            "w".into(),
            "u".into(),
            request(
                fs.path(),
                vec![
                    step("plan", StepKind::Plan),
                    step("final", StepKind::FinalSummary),
                ],
                json!({}),
            ),
        )
        .await
        .unwrap();
    let id = &started.run.id;
    let waiting = until(&svc, id, RunStatus::WaitingInput).await;
    svc.answer(
        id,
        &waiting.questions[0].id,
        "u",
        AnswerFlowQuestionReq {
            answer: "strict".into(),
            dismiss: false,
        },
    )
    .await
    .unwrap();
    until(&svc, id, RunStatus::Completed).await;
    let notices = executor.notices_until(|n| n.len() >= 5).await;
    assert!(notices.iter().all(|(root, _)| root == "root-thread"));
    let texts: Vec<&str> = notices.iter().map(|(_, text)| text.as_str()).collect();
    assert!(texts[0].starts_with("▶ Thread Flow"), "{}", texts[0]);
    assert!(texts[0].contains("Objective: Implement and validate"));
    assert!(texts[1].starts_with("❓ Thread Flow needs your answer (plan)"));
    assert!(texts[1].contains("• Which tolerance?"));
    assert!(texts[2].starts_with("✓ plan done."));
    assert!(texts[2].contains("summary 2"));
    assert!(texts[3].starts_with("✓ final done."));
    assert_eq!(texts[4], "✓ Thread Flow completed.\n\nsummary 3");
    assert_eq!(texts.len(), 5);
}

#[tokio::test]
async fn transient_failures_retry_in_the_same_thread_and_others_fail_fast() {
    for (class, same_thread) in [("rate_limit", true), ("provider", true), ("spawn", false)] {
        let executor = OutputExecutor::new(move |turn, n| {
            if n == 1 {
                return AgentOutput {
                    error: Some(format!("{class} hiccup")),
                    error_class: Some(class.into()),
                    ..turn_output(turn, n, "")
                };
            }
            turn_output(turn, n, json!({"summary":"recovered"}).to_string())
        });
        let (svc, _, fs) = setup(executor.clone()).await;
        let run = svc
            .start(
                "w".into(),
                "u".into(),
                request(fs.path(), vec![step("plan", StepKind::Plan)], json!({})),
            )
            .await
            .unwrap();
        let done = until(&svc, &run.run.id, RunStatus::Completed).await;
        assert_eq!(done.steps[0].output_summary.as_deref(), Some("recovered"));
        let calls = executor.calls.lock().unwrap();
        assert_eq!(calls.len(), 2, "{class}");
        // A failed spawn has no thread to continue; the retry starts fresh.
        assert_eq!(
            calls[1].thread.as_deref(),
            same_thread.then_some("worker-1"),
            "{class}"
        );
        assert_eq!(
            calls[1].prompt.contains("transient provider error"),
            same_thread,
            "{class}"
        );
    }

    let executor = OutputExecutor::new(|turn, n| AgentOutput {
        error: Some("login expired".into()),
        error_class: Some("auth".into()),
        ..turn_output(turn, n, "")
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let run = svc
        .start(
            "w".into(),
            "u".into(),
            request(fs.path(), vec![step("plan", StepKind::Plan)], json!({})),
        )
        .await
        .unwrap();
    let failed = until(&svc, &run.run.id, RunStatus::Failed).await;
    assert!(
        failed
            .run
            .error_message
            .as_deref()
            .unwrap_or_default()
            .contains("plan · planner-0: login expired")
    );
    assert_eq!(executor.calls.lock().unwrap().len(), 1);
    executor
        .notices_until(|n| {
            n.iter()
                .any(|(_, text)| text.starts_with("✗ Thread Flow failed"))
        })
        .await;
}

#[tokio::test]
async fn a_repeated_answered_question_gets_the_answers_again() {
    let executor = MockFlowExecutor::new(|_, n| {
        if n <= 2 {
            json!({"questions":[{"question":"Which tolerance?"}]})
        } else {
            json!({"summary":"used the answer"})
        }
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let run = svc
        .start(
            "w".into(),
            "u".into(),
            request(fs.path(), vec![step("plan", StepKind::Plan)], json!({})),
        )
        .await
        .unwrap();
    let id = &run.run.id;
    let waiting = until(&svc, id, RunStatus::WaitingInput).await;
    svc.answer(
        id,
        &waiting.questions[0].id,
        "u",
        AnswerFlowQuestionReq {
            answer: "strict".into(),
            dismiss: false,
        },
    )
    .await
    .unwrap();
    let done = until(&svc, id, RunStatus::Completed).await;
    assert_eq!(done.questions.len(), 1);
    assert_eq!(
        done.steps[0].output_summary.as_deref(),
        Some("used the answer")
    );
    let calls = executor.calls.lock().unwrap();
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[2].thread.as_deref(), Some("worker-1"));
    assert!(
        calls[2]
            .prompt
            .starts_with("These questions were already answered.")
    );
    assert!(calls[2].prompt.contains("strict"));
}

#[tokio::test]
async fn a_summary_step_keeps_prose_after_one_format_retry() {
    let executor = OutputExecutor::new(|turn, n| turn_output(turn, n, format!("Plain plan {n}.")));
    let (svc, _, fs) = setup(executor.clone()).await;
    let run = svc
        .start(
            "w".into(),
            "u".into(),
            request(fs.path(), vec![step("plan", StepKind::Plan)], json!({})),
        )
        .await
        .unwrap();
    let done = until(&svc, &run.run.id, RunStatus::Completed).await;
    assert_eq!(
        done.steps[0].output_summary.as_deref(),
        Some("Plain plan 2.")
    );
    {
        let calls = executor.calls.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[1].thread.as_deref(), Some("worker-1"));
        assert!(calls[1].prompt.starts_with("FORMAT CORRECTION"));
    }

    // A step whose structured fields matter still fails on prose.
    let executor = OutputExecutor::new(|turn, n| turn_output(turn, n, "No JSON here."));
    let (svc, _, fs) = setup(executor.clone()).await;
    let run = svc
        .start(
            "w".into(),
            "u".into(),
            request(
                fs.path(),
                vec![step("security_scan", StepKind::Scan)],
                json!({}),
            ),
        )
        .await
        .unwrap();
    let failed = until(&svc, &run.run.id, RunStatus::Failed).await;
    assert!(
        failed
            .run
            .error_message
            .as_deref()
            .unwrap_or_default()
            .contains("did not return the requested JSON report")
    );
    assert_eq!(executor.calls.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn a_reply_to_a_persons_message_is_not_taken_as_the_report() {
    // Prose a summary step would otherwise keep as its summary.
    let executor = OutputExecutor::new(|turn, n| {
        if n == 1 {
            return AgentOutput {
                person_turn: true,
                ..turn_output(turn, n, "Sure, I renamed the button.")
            };
        }
        turn_output(
            turn,
            n,
            json!({"summary":"plan with the rename"}).to_string(),
        )
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let run = svc
        .start(
            "w".into(),
            "u".into(),
            request(fs.path(), vec![step("plan", StepKind::Plan)], json!({})),
        )
        .await
        .unwrap();
    let done = until(&svc, &run.run.id, RunStatus::Completed).await;
    assert_eq!(
        done.steps[0].output_summary.as_deref(),
        Some("plan with the rename")
    );
    let calls = executor.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1].thread.as_deref(), Some("worker-1"));
    assert!(calls[1].prompt.starts_with("A person wrote to you"));
}

#[tokio::test]
async fn a_task_whose_worker_answered_a_person_asks_for_its_report_and_counts_no_failure() {
    let executor = OutputExecutor::new(|turn, n| {
        let reply = match turn.role {
            AgentRole::Planner => json!({"checklist":[{"title":"Tests pass"}],"tasks":[
                {"title":"A","description":"update A","owned_files":["a.txt"]}
            ]}),
            AgentRole::Implementer if !turn.prompt.starts_with("A person wrote") => {
                // The reply to the person happens to be valid JSON.
                std::fs::write(turn.cwd.join("a.txt"), "worker change\n").unwrap();
                return AgentOutput {
                    person_turn: true,
                    ..turn_output(turn, n, json!({"summary":"the colour is blue"}).to_string())
                };
            }
            AgentRole::Implementer => json!({"summary":"updated A as asked"}),
            AgentRole::TaskReviewer => json!({"approved":true,"summary":"reviewed"}),
            _ => json!({"summary":"done"}),
        };
        turn_output(turn, n, reply.to_string())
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
                    step("list", StepKind::TaskList),
                    step("implement", StepKind::Implement),
                    step("review", StepKind::TaskReview),
                ],
                json!({}),
            ),
        )
        .await
        .unwrap();
    let end = until(&svc, &run.run.id, RunStatus::Completed).await;
    assert_eq!(end.tasks[0].status, TaskStatus::Done);
    assert_eq!(end.tasks[0].fix_attempts, 0);
    let implement = end
        .steps
        .iter()
        .find(|s| s.step_key == "implement")
        .unwrap();
    assert!(
        !implement
            .output_summary
            .as_deref()
            .unwrap_or_default()
            .contains("blue"),
        "{:?}",
        implement.output_summary
    );
    let calls = executor.calls.lock().unwrap();
    let workers: Vec<_> = calls
        .iter()
        .filter(|t| t.role == AgentRole::Implementer)
        .collect();
    assert_eq!(workers.len(), 2);
    let first = calls
        .iter()
        .position(|t| t.role == AgentRole::Implementer)
        .unwrap();
    let thread = (calls[first].thread.clone()).unwrap_or(format!("worker-{}", first + 1));
    assert_eq!(workers[1].thread.as_deref(), Some(thread.as_str()));
    assert!(workers[1].prompt.starts_with("A person wrote to you"));
    assert!(calls.iter().all(|t| !t.prompt.contains("colour is blue")));
}

#[test]
fn reports_accept_common_shape_slips() {
    let raw = json!({
        "summary": "ok",
        "tasks": [{"title": "A", "files": "a.txt"}],
        "questions": [
            {"question": "Which env?", "options": "staging"},
            {"question": "Proceed?", "options": null, "context": null}
        ],
        "findings": [
            {"lens": "correctness", "severity": "urgent", "title": "T", "file": "a.rs",
             "line": "12-15", "claim": "c", "evidence": "e"},
            {"lens": "correctness", "severity": "HIGH", "title": "U", "file_path": "b.rs",
             "line_start": "L7", "claim": "c", "evidence": "e"},
            {"lens": "correctness", "severity": "sev1", "title": "V", "file_path": "c.rs",
             "line_start": 3.0, "claim": "c", "evidence": "e"}
        ]
    })
    .to_string();
    let report = parse_report(&raw).unwrap();
    assert_eq!(report.tasks[0].task.owned_files, vec!["a.txt"]);
    assert_eq!(report.questions[0].options, vec!["staging"]);
    assert!(report.questions[1].options.is_empty());
    assert!(report.questions[1].context.is_empty());
    let lines: Vec<_> = report.findings.iter().map(|f| f.line_start).collect();
    assert_eq!(lines, [Some(12), Some(7), Some(3)]);
    let severities: Vec<_> = report.findings.iter().map(|f| f.severity).collect();
    assert_eq!(
        severities,
        [Severity::Minor, Severity::Major, Severity::Blocker]
    );
    assert_eq!(report.findings[0].file_path, "a.rs");
}

#[test]
fn reports_with_raw_newlines_or_trailing_commas_are_repaired() {
    let raw = "{\"summary\":\"line one\nline two\",\"tasks\":[{\"title\":\"A\",\"owned_files\":[\"a.txt\",],},],}";
    let report = parse_report(raw).unwrap();
    assert_eq!(report.summary, "line one\nline two");
    assert_eq!(report.tasks[0].task.owned_files, vec!["a.txt"]);
    let fenced = "Report:\n```json\n{\"summary\":\"a\tb\",}\n```";
    assert_eq!(parse_report(fenced).unwrap().summary, "a\tb");
    // Escaped quotes and backslashes pass through the repair untouched.
    let escaped = "{\"summary\":\"say \\\"hi\\\" \\\\ ok\n\",}";
    assert_eq!(parse_report(escaped).unwrap().summary, "say \"hi\" \\ ok\n");
    // A repaired object still needs report fields, and strict adoption
    // never reads prose as a report.
    assert!(parse_report("{\"foo\": 1,}").is_err());
    assert!(parse_report_strict("I fixed it, thanks,\n}").is_err());
    assert!(parse_report_strict("Done: {\"summary\":\"quoted\",}").is_err());
}

#[tokio::test]
async fn prior_phase_summaries_stay_in_order_with_the_first_pinned() {
    let executor = MockFlowExecutor::new(|turn, _| match turn.role {
        AgentRole::Planner => {
            json!({"summary": format!("PLAN-START {} PLAN-END", "§".repeat(40_000))})
        }
        AgentRole::Scanner => json!({"summary":"second phase notes"}),
        _ => json!({"summary":"wrapped up"}),
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let run = svc
        .start(
            "w".into(),
            "u".into(),
            request(
                fs.path(),
                vec![
                    step("plan", StepKind::Plan),
                    step("notes", StepKind::Scan),
                    step("wrap", StepKind::Summary),
                ],
                json!({}),
            ),
        )
        .await
        .unwrap();
    until(&svc, &run.run.id, RunStatus::Completed).await;
    let calls = executor.calls.lock().unwrap();
    let prompt = &calls[2].prompt;
    let plan = prompt.find("plan: PLAN-START").expect("the plan leads");
    let notes = prompt
        .find("notes: second phase notes")
        .expect("later phases follow in full");
    assert!(plan < notes);
    // Of two phases the first keeps half of the 60 000-byte budget.
    let kept = prompt.matches('§').count();
    assert!((14_900..=15_000).contains(&kept), "{kept}");
    assert!(!prompt.contains("PLAN-END"));
}

#[tokio::test]
async fn a_second_live_flow_in_the_same_thread_is_refused() {
    let executor = MockFlowExecutor::with_held_first_turn();
    let (svc, _, fs) = setup(executor).await;
    let in_thread = |thread: &str| {
        let mut req = request(
            fs.path(),
            vec![step("gate", StepKind::VerifyGate)],
            json!({}),
        );
        req.root_session_id = Some(thread.into());
        req
    };
    let first = svc
        .start("w".into(), "u".into(), in_thread("thread-1"))
        .await
        .unwrap();
    let Err(Error::Conflict(message)) = svc
        .start("w".into(), "u".into(), in_thread("thread-1"))
        .await
    else {
        panic!("a second live flow in one thread must be refused");
    };
    assert!(message.contains(&first.run.id));
    // Another thread is independent, and a settled flow frees its thread.
    svc.start("w".into(), "u".into(), in_thread("thread-2"))
        .await
        .unwrap();
    svc.control(
        &first.run.id,
        ControlFlowReq {
            action: ControlAction::Cancel,
            step_key: None,
            reason: None,
            adopt_reply: false,
        },
    )
    .await
    .unwrap();
    svc.start("w".into(), "u".into(), in_thread("thread-1"))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_gate_failing_on_the_untouched_working_copy_does_not_fail_the_flow() {
    let executor = MockFlowExecutor::new(|turn, _| match turn.role {
        AgentRole::Scanner => json!({"summary":"broken before","checks":[
            {"command":"check","passed":false,"evidence":"exit 1 in the caller's edit"}
        ]}),
        AgentRole::LensReviewer => json!({"summary":"clean","findings":[]}),
        _ => json!({"summary":"ok","verifications":[]}),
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
                    step("gate", StepKind::VerifyGate),
                    step("review", StepKind::FullReview),
                ],
                json!({"require_build_gate_before_review":true,"review_lenses":["correctness"]}),
            ),
        )
        .await
        .unwrap();
    let done = until(&svc, &run.run.id, RunStatus::Completed).await;
    assert!(
        done.steps[0]
            .output_summary
            .as_deref()
            .unwrap_or_default()
            .contains("checks already fail on the working copy this flow started from")
    );
    let calls = executor.calls.lock().unwrap();
    // The review reuses the recorded gate result instead of a second gate.
    assert_eq!(
        calls
            .iter()
            .filter(|t| t.role == AgentRole::Scanner)
            .count(),
        1
    );
    assert!(calls.iter().any(|t| t.role == AgentRole::LensReviewer));
}

#[test]
fn monorepo_task_paths_are_prefixed_once() {
    let files = ["src/app.ts", "ui/src/app.ts", "ui", ".", "uikit/x.ts"].map(String::from);
    assert_eq!(
        repo_paths("ui", &files),
        [
            "ui/src/app.ts",
            "ui/src/app.ts",
            "ui",
            "ui",
            "ui/uikit/x.ts"
        ]
    );
    assert_eq!(repo_paths("", &files[..2]), ["src/app.ts", "ui/src/app.ts"]);
}

#[tokio::test]
async fn a_package_flow_digest_lists_paths_relative_to_its_folder() {
    let fs = tempfile::tempdir().unwrap();
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    tokio::fs::create_dir_all(repo.join("ui")).await.unwrap();
    tokio::fs::write(repo.join("ui/app.ts"), "export {}\n")
        .await
        .unwrap();
    tokio::fs::write(repo.join("ui/package.json"), "{}\n")
        .await
        .unwrap();
    let (folder, root) = (repo.join("ui"), repo.to_str().unwrap().to_string());
    let digest = build_context_digest(folder.to_str().unwrap(), Some(root.as_str()))
        .await
        .unwrap();
    // No file list: agents list files themselves.
    assert!(digest.get("repo_tree").is_none());
    assert_eq!(digest["manifests"], json!(["package.json"]));
    assert!(digest["status"].as_str().unwrap().contains("app.ts"));
    assert!(!digest["status"].as_str().unwrap().contains("user.txt"));
    assert_eq!(digest["git_root"], json!(root));
}

#[tokio::test]
async fn a_ten_thousand_file_repo_digests_to_folders_two_levels_deep_under_8_kib() {
    let fs = tempfile::tempdir().unwrap();
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    for n in 0..10_000 {
        let dir = repo.join(format!("pkg{}/mod{}/deep{}", n % 40, n % 7, n % 3));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("file{n}.rs")), "").unwrap();
    }
    std::fs::write(repo.join("pkg0/Cargo.toml"), "").unwrap();
    let root = repo.to_str().unwrap();
    let digest = build_context_digest(root, Some(root)).await.unwrap();
    assert!(
        digest.to_string().len() <= 8 * 1024,
        "{}",
        digest.to_string().len()
    );
    assert!(digest.get("repo_tree").is_none());
    assert_eq!(digest["manifests"], json!(["pkg0/Cargo.toml"]));
    let dirs: Vec<_> = digest["dirs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d.as_str().unwrap())
        .collect();
    assert!(dirs.contains(&"pkg0/ (251 files)") && dirs.contains(&"pkg0/mod0/ (36 files)"));
    for dir in dirs {
        let (path, _) = dir.split_once("/ (").unwrap();
        assert!(path.split('/').count() <= 2, "{dir}");
    }
}

#[tokio::test]
async fn a_150_check_checklist_reaches_the_coverage_and_summary_agents_complete() {
    let executor = MockFlowExecutor::new(|turn, _| {
        if turn.role == AgentRole::Planner && !turn.prompt.contains(IS_COVERAGE) {
            let checks: Vec<_> = (0..150)
                .map(|i| json!({"title": format!("Check {i}"), "kind": "inspect", "detail": "d".repeat(300)}))
                .collect();
            json!({"summary":"blueprint","checklist":checks,"tasks":[{"title":"A","owned_files":["a.txt"]}]})
        } else {
            json!({"summary":"done"})
        }
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let req = request(
        &repo,
        vec![
            step("tasks", StepKind::TaskList),
            step("summary", StepKind::FinalSummary),
        ],
        json!({"max_checks_per_task":150}),
    );
    let id = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    until(&svc, &id, RunStatus::Completed).await;
    // The run's cleanup follows its completion.
    // The context folder lives in the run's own worktree, which goes too.
    let snap = svc.snapshot(&id).await.unwrap();
    let work = svc.worktrees.join(&id).join(INTEGRATION_DIR);
    let dir = crate::token_opt::context_dir(&work, &id);
    let _ = snap;
    for _ in 0..100 {
        if !dir.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let calls = executor.calls.lock().unwrap();
    let prompt = |needle: &str| {
        calls
            .iter()
            .find(|t| t.prompt.contains(needle))
            .unwrap()
            .prompt
            .clone()
    };
    let coverage = prompt(IS_COVERAGE);
    // In the agent's own folder (agy reads nothing outside it), gone with the run.
    let turn = calls
        .iter()
        .find(|t| t.prompt.contains(IS_COVERAGE))
        .unwrap();
    assert!(context_paths(&coverage).all(|p| Path::new(p).starts_with(&turn.cwd)));
    assert!(!crate::token_opt::context_dir(&turn.cwd, &id).exists());
    let checks = context_items(&coverage, "coverage-checklist.json");
    assert_eq!(checks.len(), 150);
    assert_eq!(checks[149]["title"], "Check 149");
    assert_eq!(checks[149]["detail"], "d".repeat(300));
    assert_eq!(
        context_items(&coverage, "coverage-tasks.json")[0]["title"],
        "A"
    );
    // The prompt names every check; their fields stay in the file.
    assert!(coverage.contains("\n0. Check 0") && coverage.contains("\n149. Check 149"));
    assert!(!coverage.contains(&"d".repeat(300)));
    let summary = context_items(&prompt("Write a final summary"), "summary-checklist.json");
    assert_eq!(summary.len(), 150);
}

#[tokio::test]
async fn a_reused_worktree_drops_an_abandoned_attempts_untracked_files() {
    let fs = tempfile::tempdir().unwrap();
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let base = tree(&repo).await.unwrap();
    let worktree = fs.path().join("wt");
    crate::token_opt::prepare_worktree(&repo, &worktree, &base)
        .await
        .unwrap();
    std::fs::write(worktree.join("stray.txt"), "half-done\n").unwrap();
    std::fs::write(worktree.join("a.txt"), "half-done\n").unwrap();
    crate::token_opt::prepare_worktree(&repo, &worktree, &base)
        .await
        .unwrap();
    assert!(!worktree.join("stray.txt").exists());
    assert_eq!(tree(&worktree).await.unwrap(), base);
}

#[tokio::test]
async fn a_lasting_rate_limit_pauses_the_flow_instead_of_failing_it() {
    let executor = OutputExecutor::new(|turn, n| AgentOutput {
        error: Some("429 too many requests".into()),
        error_class: Some("rate_limit".into()),
        ..turn_output(turn, n, "")
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let run = svc
        .start(
            "w".into(),
            "u".into(),
            request(fs.path(), vec![step("plan", StepKind::Plan)], json!({})),
        )
        .await
        .unwrap();
    let paused = until(&svc, &run.run.id, RunStatus::Paused).await;
    let reason = paused.run.error_message.unwrap_or_default();
    assert!(reason.contains("rate limit"), "{reason}");
    assert!(reason.contains("429 too many requests"), "{reason}");
    assert_eq!(paused.steps[0].status, StepStatus::Pending);
    // The first turn and its four backoff retries, then the pause.
    assert_eq!(executor.calls.lock().unwrap().len(), 5);
}

#[tokio::test]
async fn a_usage_limit_without_a_reset_pauses_the_flow_instead_of_failing_it() {
    let executor = OutputExecutor::new(|turn, n| AgentOutput {
        error: Some("weekly limit reached".into()),
        error_class: Some("usage_limit".into()),
        ..turn_output(turn, n, "")
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let run = svc
        .start(
            "w".into(),
            "u".into(),
            request(fs.path(), vec![step("plan", StepKind::Plan)], json!({})),
        )
        .await
        .unwrap();
    let paused = until(&svc, &run.run.id, RunStatus::Paused).await;
    let reason = paused.run.error_message.unwrap_or_default();
    assert!(reason.contains("usage limit"), "{reason}");
    assert!(reason.contains("weekly limit reached"), "{reason}");
    assert_eq!(paused.steps[0].status, StepStatus::Pending);
    // Not a transient class: no backoff retries before the pause.
    assert_eq!(executor.calls.lock().unwrap().len(), 1);
}

/// agy's quota notice is the turn's reply and its error (the ACP driver
/// fails the turn): the run pauses on the limit, not on a missing JSON
/// report, and spends no format-repair turn on an exhausted account.
#[tokio::test]
async fn a_quota_failure_with_a_prose_reply_pauses_without_a_repair_turn() {
    let quota = "Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 110h49m43s.";
    let executor = OutputExecutor::new(move |turn, n| AgentOutput {
        error: Some(quota.into()),
        error_class: Some("usage_limit".into()),
        ..turn_output(turn, n, format!("\n⚠ {quota}\n"))
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let run = svc
        .start(
            "w".into(),
            "u".into(),
            request(
                fs.path(),
                vec![step("security_scan", StepKind::Scan)],
                json!({}),
            ),
        )
        .await
        .unwrap();
    let paused = until(&svc, &run.run.id, RunStatus::Paused).await;
    let reason = paused.run.error_message.unwrap_or_default();
    assert!(reason.contains(quota), "{reason}");
    assert!(!reason.contains("JSON report"), "{reason}");
    assert_eq!(executor.calls.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn parallel_agents_waiting_for_resources_notify_the_thread_once() {
    let executor = OutputExecutor::new(|_, _| panic!("must wait before starting a worker"));
    let (svc, _, fs) = setup(executor.clone()).await;
    let run = svc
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
    let id = &run.run.id;
    let waits = || {
        executor
            .notices
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, text)| text.contains("waiting for resources"))
            .count()
    };
    // Three more agents join the engine's own wait on one shortage.
    let cancel = CancelSignal::new();
    let admits = futures_util::future::join_all((0..3).map(|_| svc.admit(id, &cancel)));
    assert!(
        tokio::time::timeout(Duration::from_millis(400), admits)
            .await
            .is_err()
    );
    assert_eq!(waits(), 1);
    // A clean sample ends the shortage; the next one is announced again.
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
    let floor = |gb: f64| {
        svc.store.change(id, move |snap, _| {
            snap.run.config.min_free_disk_gb = gb;
            Ok(())
        })
    };
    floor(0.0).await.unwrap();
    assert!(svc.record_resources(id).await.unwrap().warning.is_none());
    floor(1e9).await.unwrap();
    let again = tokio::time::timeout(Duration::from_millis(400), svc.admit(id, &cancel)).await;
    assert!(again.is_err());
    assert_eq!(waits(), 2);
}

#[tokio::test]
async fn clipped_live_events_are_marked_for_a_snapshot_refetch() {
    use tokio::sync::broadcast::error::RecvError;
    let (svc, mut rx, fs) = setup(MockFlowExecutor::with_held_first_turn()).await;
    let run = svc
        .start(
            "w".into(),
            "u".into(),
            request(fs.path(), vec![step("plan", StepKind::Plan)], json!({})),
        )
        .await
        .unwrap();
    let id = &run.run.id;
    svc.store
        .change(id, |snap, _| {
            snap.steps[0].output_summary = Some("x".repeat(100_000));
            Ok(())
        })
        .await
        .unwrap();
    let (clipped, plain) = tokio::time::timeout(Duration::from_secs(5), async {
        let mut plain = None;
        loop {
            match rx.recv().await {
                Ok(Event::ThreadFlowUpdated { kind, payload, .. }) if kind == "step" => {
                    if payload["output_summary"]
                        .as_str()
                        .is_some_and(|s| s.len() > 1_000)
                    {
                        return (payload, plain);
                    }
                    plain.get_or_insert(payload);
                }
                Err(RecvError::Lagged(_)) | Ok(_) => {}
                Err(RecvError::Closed) => panic!("event stream closed"),
            }
        }
    })
    .await
    .expect("the oversized step event");
    assert_eq!(clipped["_clipped"], json!(true));
    assert!(clipped.to_string().len() <= 64 * 1024);
    assert!(plain.is_some_and(|p| p.get("_clipped").is_none()));
    // The snapshot keeps the full text the client refetches.
    let snap = svc.snapshot(id).await.unwrap();
    assert_eq!(
        snap.steps[0].output_summary.as_ref().unwrap().len(),
        100_000
    );
}

/// The run event leaves the digest out, so a page open since before the
/// repositories were found refetches when the digest lands.
#[tokio::test]
async fn a_new_digest_marks_the_run_event_for_a_snapshot_refetch() {
    use tokio::sync::broadcast::error::RecvError;
    let (svc, mut rx, fs) = setup(MockFlowExecutor::with_held_first_turn()).await;
    let run = svc
        .start(
            "w".into(),
            "u".into(),
            request(fs.path(), vec![step("plan", StepKind::Plan)], json!({})),
        )
        .await
        .unwrap();
    let id = &run.run.id;
    let digest = json!({"repos": [{"folder": "svc-a"}, {"folder": "svc-b"}]});
    for change in [None, Some(digest)] {
        svc.store
            .change(id, |snap, _| {
                match change {
                    Some(digest) => snap.run.context_digest = Some(digest),
                    None => snap.run.title = "renamed".into(),
                }
                Ok(())
            })
            .await
            .unwrap();
    }
    let (renamed, digested) = tokio::time::timeout(Duration::from_secs(5), async {
        let mut renamed = None;
        loop {
            match rx.recv().await {
                Ok(Event::ThreadFlowUpdated { kind, payload, .. })
                    if kind == "run" && payload["title"] == "renamed" =>
                {
                    match renamed {
                        None => renamed = Some(payload),
                        Some(renamed) if payload.get("_clipped").is_some() => {
                            return (renamed, payload);
                        }
                        Some(_) => {}
                    }
                }
                Err(RecvError::Lagged(_)) | Ok(_) => {}
                Err(RecvError::Closed) => panic!("event stream closed"),
            }
        }
    })
    .await
    .expect("both run events");
    assert!(renamed.get("_clipped").is_none(), "{renamed}");
    assert_eq!(digested["_clipped"], json!(true), "{digested}");
    assert!(digested.get("context_digest").is_none());
}

/// Asks for an approval, reports late activity, then finishes once answered.
struct ApprovalExecutor {
    answered: tokio::sync::Notify,
}

#[async_trait]
impl FlowAgentExecutor for ApprovalExecutor {
    async fn resolve(&self, _: &str, a: &FlowRoleAssignment) -> Result<FlowRoleAssignment> {
        Ok(a.clone())
    }

    async fn root(&self, _: &ThreadFlowRun) -> Result<Option<Id>> {
        Ok(Some("root-thread".into()))
    }

    async fn execute(
        &self,
        turn: FlowTurn,
        progress: mpsc::UnboundedSender<AgentProgress>,
        _: CancelSignal,
    ) -> Result<AgentOutput> {
        let _ = progress.send(AgentProgress::Started("worker-1".into()));
        let _ = progress.send(AgentProgress::Waiting("Approve the edit?".into()));
        // Past the 250 ms activity throttle, so the late event is processed.
        tokio::time::sleep(Duration::from_millis(300)).await;
        let _ = progress.send(AgentProgress::Activity("late tool log".into()));
        self.answered.notified().await;
        let _ = progress.send(AgentProgress::Resumed);
        Ok(turn_output(
            &turn,
            1,
            json!({"summary":"approved"}).to_string(),
        ))
    }
}

#[tokio::test]
async fn late_activity_keeps_an_agent_waiting_on_its_approval() {
    let executor = Arc::new(ApprovalExecutor {
        answered: tokio::sync::Notify::new(),
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let run = svc
        .start(
            "w".into(),
            "u".into(),
            request(fs.path(), vec![step("plan", StepKind::Plan)], json!({})),
        )
        .await
        .unwrap();
    let id = &run.run.id;
    tokio::time::timeout(Duration::from_secs(5), async {
        while svc
            .snapshot(id)
            .await
            .unwrap()
            .agents
            .first()
            .is_none_or(|a| a.status != AgentStatus::WaitingInput)
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("an agent waiting on its approval");
    tokio::time::sleep(Duration::from_millis(700)).await;
    let waiting = svc.snapshot(id).await.unwrap().agents.remove(0);
    assert_eq!(waiting.status, AgentStatus::WaitingInput);
    assert_eq!(waiting.activity, "Approve the edit?");
    executor.answered.notify_one();
    let done = until(&svc, id, RunStatus::Completed).await;
    assert_eq!(done.agents[0].status, AgentStatus::Done);
}

#[tokio::test]
async fn reviving_a_flow_is_refused_while_another_is_live_in_its_thread() {
    // Every gate claims a command it never ran: the first flow fails.
    let mut executor = MockFlowExecutor::new(
        |_, _| json!({"checks":[{"command":"he","passed":true,"evidence":"exit 0"}]}),
    );
    Arc::get_mut(&mut executor).unwrap().hold_call = Some(2);
    let (svc, _, fs) = setup(executor).await;
    let in_thread = || {
        let mut req = request(
            fs.path(),
            vec![step("gate", StepKind::VerifyGate)],
            json!({}),
        );
        req.root_session_id = Some("thread-1".into());
        req
    };
    let control = |action| ControlFlowReq {
        action,
        step_key: None,
        reason: None,
        adopt_reply: false,
    };
    let first = svc
        .start("w".into(), "u".into(), in_thread())
        .await
        .unwrap();
    until(&svc, &first.run.id, RunStatus::Failed).await;
    // A failed flow frees its thread; the second one holds it.
    let second = svc
        .start("w".into(), "u".into(), in_thread())
        .await
        .unwrap();
    let Err(Error::Conflict(message)) = svc
        .control(&first.run.id, control(ControlAction::Resume))
        .await
    else {
        panic!("resuming next to a live flow in the same thread must be refused");
    };
    assert!(message.contains(&second.run.id), "{message}");
    // Skipping the failed step would restart the flow too.
    let Err(Error::Conflict(message)) = svc
        .control(&first.run.id, control(ControlAction::SkipStep))
        .await
    else {
        panic!("skipping a failed step next to a live flow must be refused");
    };
    assert!(message.contains(&second.run.id), "{message}");
    assert_eq!(
        svc.snapshot(&first.run.id).await.unwrap().run.status,
        RunStatus::Failed
    );
    svc.control(&second.run.id, control(ControlAction::Cancel))
        .await
        .unwrap();
    until(&svc, &second.run.id, RunStatus::Cancelled).await;
    svc.control(&first.run.id, control(ControlAction::Resume))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_skipped_verification_still_fixes_unverified_blockers() {
    let executor = MockFlowExecutor::new(|t, n| match t.role {
        AgentRole::LensReviewer if n == 1 => json!({"findings":[
            {"lens":"correctness","severity":"blocker","title":"Wrong total",
             "file_path":"src/a.rs","line_start":3,"claim":"sums twice","evidence":"line 3"},
            {"lens":"correctness","severity":"note","title":"Naming nit",
             "file_path":"src/b.rs","line_start":9,"claim":"unclear name","evidence":"line 9"}
        ]}),
        AgentRole::LensReviewer => json!({"summary":"clean","findings":[]}),
        AgentRole::Skeptic => {
            let verifications: Vec<_> = extract_skeptic_findings(&t.prompt)
                .iter()
                .map(|f| {
                    let status = if f["status"] == "fixed" {
                        "reverified"
                    } else {
                        "refuted"
                    };
                    json!({"id": f["id"], "status": status, "note": "checked src/a.rs"})
                })
                .collect();
            json!({"verifications": verifications})
        }
        _ => json!({"summary":"fixed"}),
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let mut verify = step("verify", StepKind::VerifyFindings);
    verify.enabled = false;
    let run = svc
        .start(
            "w".into(),
            "u".into(),
            request(
                fs.path(),
                vec![verify, step("fix", StepKind::FixLoop)],
                json!({"review_fix_iterations":1,"review_lenses":["correctness"]}),
            ),
        )
        .await
        .unwrap();
    let end = until(&svc, &run.run.id, RunStatus::Completed).await;
    assert_eq!(end.tasks.len(), 1);
    assert_eq!(end.tasks[0].title, "Fix review findings in src");
    assert_eq!(end.tasks[0].status, TaskStatus::Done);
    let status = |title: &str| {
        end.findings
            .iter()
            .find(|f| f.title == title)
            .map(|f| f.status)
    };
    assert_eq!(status("Wrong total"), Some(FindingStatus::Reverified));
    // A minor claim is never fixed unverified.
    assert_ne!(status("Naming nit"), Some(FindingStatus::Fixed));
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
            AgentRole::LensReviewer,
            AgentRole::Fixer,
            AgentRole::LensReviewer,
            AgentRole::Skeptic
        ]
    );
}

#[tokio::test]
async fn baseline_gate_failures_are_excused_later_but_new_failures_still_fail() {
    for new_failure in [false, true] {
        let executor = MockFlowExecutor::new(move |turn, n| match turn.role {
            AgentRole::Scanner => {
                let mut checks =
                    vec![json!({"command":"check","passed":false,"evidence":"exit 1 before"})];
                if n > 1 && new_failure {
                    checks.push(json!({"command":"lint","passed":false,"evidence":"exit 2"}));
                }
                json!({"summary":"gate","checks":checks})
            }
            // No checks: both gate steps run the build gate.
            AgentRole::Planner => json!({"tasks":[
                {"title":"A","description":"update A","owned_files":["a.txt"]}
            ]}),
            _ => {
                std::fs::write(turn.cwd.join("a.txt"), "changed by the flow\n").unwrap();
                json!({"summary":"done"})
            }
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
                        step("baseline", StepKind::VerifyGate),
                        step("tasks", StepKind::TaskList),
                        step("impl", StepKind::Implement),
                        step("gate", StepKind::VerifyGate),
                    ],
                    json!({}),
                ),
            )
            .await
            .unwrap();
        let id = &run.run.id;
        if new_failure {
            let failed = until(&svc, id, RunStatus::Failed).await;
            let reason = failed.run.error_message.unwrap_or_default();
            assert!(reason.contains("lint: exit 2"), "{reason}");
            assert!(!reason.contains("check: exit 1"), "{reason}");
        } else {
            let done = until(&svc, id, RunStatus::Completed).await;
            let summary = done.steps[3].output_summary.clone().unwrap_or_default();
            assert!(
                summary.contains("Still failing as on the starting working copy"),
                "{summary}"
            );
            assert!(summary.contains("check"), "{summary}");
        }
        let known = svc
            .store
            .checkpoint(id, "preexisting-gate-failures")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(known["commands"], json!(["check"]));
    }
}

fn check_row(run_id: &str, seq: usize, kind: CheckKind) -> ThreadFlowCheck {
    let now = Utc::now();
    ThreadFlowCheck {
        id: format!("check-{seq}"),
        run_id: run_id.into(),
        seq,
        title: format!("Check {seq}"),
        detail: "How to judge it".into(),
        kind,
        priority: CheckPriority::Medium,
        command: Some("cargo test".into()),
        how: "run it".into(),
        expect: "exit 0".into(),
        metric: None,
        requests: Vec::new(),
        method: CheckMethod::Test,
        source: "plan".into(),
        task_ids: Vec::new(),
        status: CheckStatus::Pending,
        attempts: 0,
        rounds_allowed: 3,
        preexisting: false,
        evidence: Vec::new(),
        triage: None,
        decision: None,
        expected_secs: None,
        expected_why: None,
        created_at: now,
        updated_at: now,
    }
}

fn add_req(title: &str, kind: CheckKind) -> AddFlowCheckReq {
    AddFlowCheckReq {
        title: title.into(),
        detail: String::new(),
        kind,
        priority: CheckPriority::Low,
        command: Some("cargo test".into()),
        how: String::new(),
        expect: String::new(),
        metric: None,
        requests: Vec::new(),
        method: None,
        task_ids: Vec::new(),
        by_agent: false,
    }
}

/// A running flow whose first agent turn never returns.
async fn held_run() -> (Arc<FlowsService>, Id, tempfile::TempDir) {
    let (svc, _, fs) = setup(MockFlowExecutor::with_held_first_turn()).await;
    let run = svc
        .start(
            "w".into(),
            "u".into(),
            request(fs.path(), vec![step("plan", StepKind::Plan)], json!({})),
        )
        .await
        .unwrap();
    (svc, run.run.id, fs)
}

#[tokio::test]
async fn checks_and_new_run_and_task_fields_round_trip_through_the_store() {
    let (svc, id, _fs) = held_run().await;
    let now = Utc::now();
    let mut check = check_row(&id, 1, CheckKind::Metric);
    check.metric = Some(CheckMetric {
        name: "p95_ms".into(),
        baseline: Some(61.0),
        target: 40.0,
        unit: "ms".into(),
        direction: MetricDirection::Lower,
        best: Some(52.5),
    });
    check.task_ids = vec!["task-1".into()];
    check.method = CheckMethod::Static;
    check.status = CheckStatus::NeedsDecision;
    check.attempts = 3;
    check.preexisting = true;
    check.evidence = vec![CheckEvidence {
        round: 3,
        kind: EvidenceKind::Metric,
        passed: false,
        summary: "52.5 ms".into(),
        command: Some("bench".into()),
        exit_code: Some(0),
        output_tail: "OTTO_METRIC p95_ms=52.5".into(),
        value: Some(52.5),
        files: vec!["chart.png".into()],
        session_id: Some("verifier-1".into()),
        at: now,
        api: None,
        run_by: CheckRunBy::Agent,
        duration_secs: None,
        lock_wait_secs: None,
        timed_out: false,
        blocked: None,
    }];
    check.triage = Some(CheckTriage {
        why: "a synchronous read".into(),
        to_fix: "cache it".into(),
        effort: CheckEffort::Large,
        risk: "medium".into(),
    });
    check.decision = Some(CheckDecision {
        decision: CheckDecisionKind::Fix,
        note: "try once more".into(),
        by: "u".into(),
        at: now,
    });
    let expected = check.clone();
    let task_id = svc
        .store
        .change(&id, move |snap, _| {
            snap.run.goal = Some("p95 under 40 ms".into());
            snap.run.pull_requests = vec![FlowPullRequest {
                repo: String::new(),
                repo_id: "repo".into(),
                number: 7,
                url: "https://example.test/pr/7".into(),
                branch: "flow/p95".into(),
                title: "Cache the ledger read".into(),
                draft: false,
                created_at: now,
            }];
            let task = ThreadFlowTask {
                id: "task-1".into(),
                run_id: snap.run.id.clone(),
                seq: 1,
                title: "Bet".into(),
                description: String::new(),
                owned_files: Vec::new(),
                status: TaskStatus::Pending,
                assigned_provider: None,
                assigned_model: None,
                assigned_session_id: None,
                worktree_path: None,
                required_skills: Vec::new(),
                skill_checks: Vec::new(),
                review_notes: None,
                fix_attempts: 0,
                tokens_used: 0,
                created_at: now,
                updated_at: now,
                context: "read src/ledger.rs first".into(),
                bet: Some(TaskBet {
                    hypothesis: "the read dominates".into(),
                    expected: "2x".into(),
                    cost: "small".into(),
                    kill_if: "under 5%".into(),
                    measured: Some(1.4),
                    kept: Some(false),
                    note: "discarded".into(),
                }),
                group: "ledger".into(),
            };
            snap.tasks = vec![task.clone()];
            snap.checks.push(check);
            Ok(task.id)
        })
        .await
        .unwrap();
    let snap = svc.snapshot(&id).await.unwrap();
    assert_eq!(snap.checks, vec![expected]);
    assert_eq!(snap.run.goal.as_deref(), Some("p95 under 40 ms"));
    assert_eq!(snap.run.pull_requests[0].number, 7);
    let task = snap.tasks.iter().find(|t| t.id == task_id).unwrap();
    assert_eq!(task.context, "read src/ledger.rs first");
    assert_eq!(task.bet.as_ref().unwrap().measured, Some(1.4));
    assert_eq!(task.group, "ledger");
}

#[tokio::test]
async fn a_run_holds_at_most_200_checks() {
    let (svc, id, _fs) = held_run().await;
    for n in 0..200 {
        let check = svc
            .add_check(&id, add_req(&format!("c{n}"), CheckKind::Inspect))
            .await
            .unwrap();
        assert_eq!(
            (check.seq, check.source.as_str(), check.rounds_allowed),
            (n + 1, "user", 3)
        );
    }
    let refused = svc
        .add_check(&id, add_req("one more", CheckKind::Inspect))
        .await;
    assert!(matches!(refused, Err(Error::Conflict(_))), "{refused:?}");
    assert_eq!(svc.snapshot(&id).await.unwrap().checks.len(), 200);
}

#[tokio::test]
async fn check_edits_and_status_follow_the_rules() {
    let (svc, id, _fs) = held_run().await;
    let check = svc
        .add_check(&id, add_req("Builds", CheckKind::Command))
        .await
        .unwrap();
    let mut bad = add_req("Fast", CheckKind::Metric);
    assert!(matches!(
        svc.add_check(&id, bad).await,
        Err(Error::Invalid(_))
    ));
    bad = add_req("Linked", CheckKind::Command);
    bad.task_ids = vec!["no-such-task".into()];
    assert!(matches!(
        svc.add_check(&id, bad).await,
        Err(Error::Invalid(_))
    ));
    // A command, api or metric check needs the command that decides it.
    bad = add_req("Lint passes", CheckKind::Api);
    bad.command = Some("  ".into());
    assert!(matches!(
        svc.add_check(&id, bad).await,
        Err(Error::Invalid(_))
    ));
    let cleared = UpdateFlowCheckReq {
        command: Some(None),
        ..Default::default()
    };
    assert!(matches!(
        svc.update_check(&id, &check.id, "u", cleared).await,
        Err(Error::Invalid(_))
    ));
    // A check stored before the command rule still takes a status.
    let set_command = |command: Option<String>| {
        svc.store.change(&id, move |snap, _| {
            snap.checks[0].command = command;
            Ok(())
        })
    };
    set_command(None).await.unwrap();
    for to in [CheckStatus::NotRelevant, CheckStatus::Pending] {
        let req = UpdateFlowCheckReq {
            status: Some(to),
            ..Default::default()
        };
        svc.update_check(&id, &check.id, "u", req).await.unwrap();
    }
    set_command(check.command.clone()).await.unwrap();
    // A stuck check with triage and a decision.
    svc.store
        .change(&id, |snap, _| {
            let c = &mut snap.checks[0];
            c.status = CheckStatus::Failed;
            c.triage = Some(CheckTriage {
                why: "x".into(),
                to_fix: "y".into(),
                effort: CheckEffort::Small,
                risk: "low".into(),
            });
            c.decision = Some(CheckDecision {
                decision: CheckDecisionKind::Fix,
                note: String::new(),
                by: "u".into(),
                at: Utc::now(),
            });
            Ok(())
        })
        .await
        .unwrap();
    // Priority alone does not change what is verified: nothing resets.
    let reprioritized = svc
        .update_check(
            &id,
            &check.id,
            "u",
            UpdateFlowCheckReq {
                priority: Some(CheckPriority::High),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(reprioritized.status, CheckStatus::Failed);
    assert!(reprioritized.triage.is_some());
    // Editing what it verifies resets it to pending and clears triage and decision.
    let edited = svc
        .update_check(
            &id,
            &check.id,
            "u",
            UpdateFlowCheckReq {
                command: Some(Some("cargo build".into())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(edited.status, CheckStatus::Pending);
    assert_eq!(edited.command.as_deref(), Some("cargo build"));
    assert!(edited.triage.is_none() && edited.decision.is_none());
    let status = |status| UpdateFlowCheckReq {
        status: Some(status),
        ..Default::default()
    };
    let dropped = svc
        .update_check(&id, &check.id, "u", status(CheckStatus::NotRelevant))
        .await;
    assert_eq!(dropped.unwrap().status, CheckStatus::NotRelevant);
    let reopened = svc
        .update_check(&id, &check.id, "u", status(CheckStatus::Pending))
        .await;
    assert_eq!(reopened.unwrap().status, CheckStatus::Pending);
    let forged = svc
        .update_check(&id, &check.id, "u", status(CheckStatus::Passed))
        .await;
    assert!(matches!(forged, Err(Error::Invalid(_))), "{forged:?}");
    let missing = svc
        .update_check(&id, "nope", "u", status(CheckStatus::Pending))
        .await;
    assert!(matches!(missing, Err(Error::NotFound(_))));
    // A finished run refuses both.
    svc.control(
        &id,
        ControlFlowReq {
            action: ControlAction::Cancel,
            step_key: None,
            reason: None,
            adopt_reply: false,
        },
    )
    .await
    .unwrap();
    let late = svc
        .update_check(&id, &check.id, "u", status(CheckStatus::NotRelevant))
        .await;
    assert!(matches!(late, Err(Error::Conflict(_))), "{late:?}");
    let late = svc
        .add_check(&id, add_req("Late", CheckKind::Command))
        .await;
    assert!(matches!(late, Err(Error::Conflict(_))), "{late:?}");
}

#[tokio::test]
async fn check_decisions_apply_only_where_allowed() {
    let (svc, id, _fs) = held_run().await;
    let decide = |decision, note: &str| UpdateFlowCheckReq {
        decision: Some(decision),
        note: Some(note.into()),
        ..Default::default()
    };
    let command = svc
        .add_check(&id, add_req("Builds", CheckKind::Command))
        .await
        .unwrap();
    let human = svc
        .add_check(&id, add_req("Looks right", CheckKind::Human))
        .await
        .unwrap();
    // A pending agent check takes no decision.
    let early = svc
        .update_check(&id, &command.id, "u", decide(CheckDecisionKind::Skip, ""))
        .await;
    assert!(matches!(early, Err(Error::Conflict(_))), "{early:?}");
    let stuck = |svc: Arc<FlowsService>, id: Id, cid: Id| async move {
        svc.store
            .change(&id, move |snap, _| {
                let c = snap.checks.iter_mut().find(|c| c.id == cid).unwrap();
                c.status = CheckStatus::NeedsDecision;
                c.attempts = 3;
                Ok(())
            })
            .await
            .unwrap();
    };
    stuck(svc.clone(), id.clone(), command.id.clone()).await;
    let passed = svc
        .update_check(&id, &command.id, "u", decide(CheckDecisionKind::Passed, ""))
        .await;
    assert!(
        matches!(passed, Err(Error::Invalid(_))),
        "an agent check is never passed by decision"
    );
    let fixed = svc
        .update_check(
            &id,
            &command.id,
            "u",
            decide(CheckDecisionKind::Fix, "worth it"),
        )
        .await
        .unwrap();
    assert_eq!(
        (fixed.status, fixed.rounds_allowed),
        (CheckStatus::Failed, 6)
    );
    let decision = fixed.decision.unwrap();
    assert_eq!(
        (
            decision.decision,
            decision.by.as_str(),
            decision.note.as_str()
        ),
        (CheckDecisionKind::Fix, "u", "worth it")
    );
    for (kind, status) in [
        (CheckDecisionKind::Skip, CheckStatus::Skipped),
        (CheckDecisionKind::NotRelevant, CheckStatus::NotRelevant),
    ] {
        stuck(svc.clone(), id.clone(), command.id.clone()).await;
        let decided = svc
            .update_check(&id, &command.id, "u", decide(kind, ""))
            .await
            .unwrap();
        assert_eq!(decided.status, status);
    }
    // A human check is answered in any open state.
    let blank = svc
        .update_check(&id, &human.id, "u", decide(CheckDecisionKind::Fails, " "))
        .await;
    assert!(
        matches!(blank, Err(Error::Invalid(_))),
        "a failing human check needs a note"
    );
    let fails = svc
        .update_check(
            &id,
            &human.id,
            "u",
            decide(CheckDecisionKind::Fails, "the toggle is missing"),
        )
        .await
        .unwrap();
    assert_eq!(fails.status, CheckStatus::Failed);
    assert_eq!(fails.evidence.len(), 1);
    assert!(!fails.evidence[0].passed);
    assert_eq!(fails.evidence[0].summary, "the toggle is missing");
    let ok = svc
        .update_check(&id, &human.id, "u", decide(CheckDecisionKind::Passed, ""))
        .await
        .unwrap();
    assert_eq!(ok.status, CheckStatus::Passed);
    assert!(ok.evidence.last().unwrap().passed);
    assert_eq!(ok.evidence[1].kind, EvidenceKind::Note);
    let again = svc
        .update_check(&id, &human.id, "u", decide(CheckDecisionKind::Skip, ""))
        .await;
    assert!(
        matches!(again, Err(Error::Conflict(_))),
        "a passed human check is settled"
    );
}

#[tokio::test]
async fn the_last_check_decision_or_edit_resumes_a_waiting_run() {
    let skip = UpdateFlowCheckReq {
        decision: Some(CheckDecisionKind::Skip),
        ..Default::default()
    };
    let done = resume_with(skip).await;
    assert_eq!(done.checks[0].status, CheckStatus::Skipped);
    // An edit reopens the check: nothing needs the person any more.
    let edit = UpdateFlowCheckReq {
        command: Some(Some("cargo test --all".into())),
        ..Default::default()
    };
    let done = resume_with(edit).await;
    assert_eq!(done.checks[0].status, CheckStatus::Pending);
}

/// A run held by a question and one check that needs a decision: answer
/// the question, then apply `req` to the check and wait for completion.
async fn resume_with(req: UpdateFlowCheckReq) -> FlowRunSnapshot {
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
    let mut stuck = check_row(id, 1, CheckKind::Command);
    stuck.status = CheckStatus::NeedsDecision;
    let cid = stuck.id.clone();
    svc.store
        .change(id, move |snap, _| {
            snap.checks.push(stuck);
            Ok(())
        })
        .await
        .unwrap();
    svc.answer(
        id,
        &waiting.questions[0].id,
        "u",
        AnswerFlowQuestionReq {
            answer: "main".into(),
            dismiss: false,
        },
    )
    .await
    .unwrap();
    let held = svc.snapshot(id).await.unwrap();
    assert_eq!(
        held.run.status,
        RunStatus::WaitingInput,
        "a check still needs the person"
    );
    svc.update_check(id, &cid, "u", req).await.unwrap();
    until(&svc, id, RunStatus::Completed).await
}

#[tokio::test]
async fn rows_written_before_the_checklist_load_with_defaults() {
    let (svc, _, _fs) = setup(MockFlowExecutor::new(|_, _| json!({}))).await;
    let config = json!({"steps":[step("plan", StepKind::Plan)], "review_fix_iterations": 1});
    // Exactly the columns the 0.7.11 daemon writes.
    sqlx::query(
        "INSERT INTO thread_flow_runs (id, workspace_id, preset_id, preset_name, title, prompt, cwd,
             status, config_json, created_by, created_at, updated_at)
         VALUES ('old', 'w', '/feat', 'Feature', 'Old', 'Old', '/tmp', 'completed', ?,
             'u', '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z')",
    )
    .bind(config.to_string())
    .execute(&svc.store.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO thread_flow_tasks (id, run_id, seq, title, status, created_at, updated_at)
         VALUES ('t', 'old', 1, 'Task', 'done', '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z')",
    )
    .execute(&svc.store.pool)
    .await
    .unwrap();
    let snap = svc.snapshot("old").await.unwrap();
    assert_eq!(snap.run.goal, None);
    assert!(snap.run.pull_requests.is_empty() && snap.checks.is_empty());
    assert_eq!(snap.run.config.verify_fix_rounds, 3);
    assert_eq!(snap.run.config.min_gain_pct, 5.0);
    assert_eq!(
        snap.run.config.roles.verifier,
        FlowRoleAssignment::default()
    );
    let task = &snap.tasks[0];
    assert!(task.context.is_empty() && task.bet.is_none());
}

#[test]
fn builtin_presets_share_the_goal_loop_pipeline() {
    let tail = [
        "task_list",
        "implement",
        "verify",
        "review",
        "final_summary",
    ];
    for preset in crate::presets::builtins() {
        let keys: Vec<_> = preset.config.steps.iter().map(|s| s.key.as_str()).collect();
        assert_eq!(keys[keys.len() - 5..], tail, "{}", preset.id);
        assert!(preset.config.review_fix_iterations > 0, "{}", preset.id);
        let head = &keys[..keys.len() - 5];
        match preset.id.as_str() {
            "feature-implementation" => assert_eq!(head, [FACTS_STEP, "plan", "plan_review"]),
            "refactor-migration" | "port-language" => {
                assert_eq!(head, [FACTS_STEP, "plan", "plan_review", RECORD_STEP])
            }
            "performance-optimization" => {
                assert_eq!(head, [FACTS_STEP, "perf_scan", RECORD_STEP])
            }
            "bug-hunt-fix" => assert_eq!(head, [FACTS_STEP, "repro_scan", "plan_review"]),
            "moonshot" => assert_eq!(head, [FACTS_STEP, "moonshot_scan"]),
            // Findings are verified before they become tasks.
            "security-audit" => assert_eq!(head, ["security_scan", "verify_findings"]),
            id => assert_eq!(head.len(), 1, "{id}"),
        }
    }
}

/// A planner reply with a goal, one task and the given checklist and stages.
fn blueprint(checklist: Value, stages: Value) -> Value {
    json!({"summary":"blueprint","goal":"Balance keeps its currency","checklist":checklist,"stages":stages,
        "tasks":[{"title":"Update A","owned_files":["a.txt"],"read_first":["b.txt"],
            "notes":"Keep the response format","checks":[0, 1, 9]}]})
}

#[tokio::test]
async fn a_blueprint_records_goal_tasks_checks_links_and_stage_choices() {
    let request_text = format!("{}END-OF-REQUEST", "r".repeat(20_000));
    let expected = request_text.clone();
    let executor = MockFlowExecutor::new(move |turn, _| match turn.role {
        AgentRole::Planner => blueprint(
            json!([
                {"title":"Tests pass","kind":"command","priority":"high","command":"check"},
                {"title":"The skill rule holds","kind":"unheard-of","priority":"urgent","skill":"skill-a"},
                {"title":"","kind":"command"},
                {"title":"p95 is fast","kind":"metric"},
            ]),
            json!({"build":true,"task_review":{"run":true},"review":{"run":false,"reason":"Docs only"},
                "lenses":["tests","bogus"]}),
        ),
        AgentRole::Implementer => {
            assert!(turn.prompt.contains(&expected), "the whole request");
            assert!(turn.prompt.contains("Read first: b.txt"));
            assert!(turn.prompt.contains("Plan notes: Keep the response format"));
            assert!(
                turn.prompt.contains("Tests pass") && turn.prompt.contains("The skill rule holds")
            );
            assert!(turn.prompt.contains("Method: Read the listed files"));
            std::fs::write(turn.cwd.join("a.txt"), "worker change\n").unwrap();
            json!({"summary":"implemented","skill_checks":[
                {"skill":"skill-a","kind":"skill","passed":true,"detail":"read the skill"},
                {"skill":"skill-a","kind":"eval","passed":true,"detail":"ran its eval"},
            ]})
        }
        AgentRole::TaskReviewer => {
            assert!(
                turn.prompt
                    .contains("the ones to review (git diff --stat):\n a.txt | 2"),
                "{}",
                turn.prompt
            );
            json!({"approved":true,"summary":"fine"})
        }
        _ => json!({"summary":"done"}),
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let mut req = request(
        &repo,
        vec![
            step("tasks", StepKind::TaskList),
            step("implement", StepKind::Implement),
            step("review", StepKind::FullReview),
            step("skeptic", StepKind::VerifyFindings),
            step("fix", StepKind::FixLoop),
            step("summary", StepKind::FinalSummary),
        ],
        json!({"review_lenses":["correctness","tests"]}),
    );
    req.prompt = request_text;
    req.skills = vec!["skill-a".into()];
    let run = svc.start("w".into(), "u".into(), req).await.unwrap();
    let done = until(&svc, &run.run.id, RunStatus::Completed).await;
    assert_eq!(done.run.goal.as_deref(), Some("Balance keeps its currency"));
    let task = &done.tasks[0];
    assert_eq!(task.status, TaskStatus::Done);
    assert_eq!(
        task.context,
        "Read first: b.txt\nPlan notes: Keep the response format"
    );
    // The untitled check and the metric check without a metric are dropped;
    // the link to check 9 does not exist and is dropped too.
    assert_eq!(done.checks.len(), 2);
    let (tests, skill) = (&done.checks[0], &done.checks[1]);
    assert_eq!(
        (tests.seq, tests.kind, tests.priority),
        (1, CheckKind::Command, CheckPriority::High)
    );
    assert_eq!(tests.command.as_deref(), Some("check"));
    assert_eq!(tests.source, "plan");
    assert_eq!(
        (skill.kind, skill.priority),
        (CheckKind::Inspect, CheckPriority::Medium)
    );
    assert_eq!(skill.source, "skill:skill-a");
    // Summary verified them first (Verify was dropped with Build).
    for check in &done.checks {
        assert_eq!(check.task_ids, vec![task.id.clone()]);
        assert_eq!(
            (check.status, check.attempts, check.rounds_allowed),
            (CheckStatus::Passed, 1, 3)
        );
    }
    for index in 2..5 {
        assert_eq!(done.steps[index].status, StepStatus::Skipped);
        assert_eq!(
            done.steps[index].output_summary.as_deref(),
            Some("Docs only")
        );
    }
    let board = done.steps[0].output_summary.as_deref().unwrap();
    assert!(
        board.starts_with("1 task and 2 checks recorded."),
        "{board}"
    );
    assert!(board.contains("Not needed: review (Docs only)"), "{board}");
    assert_eq!(done.run.config.review_lenses, ["tests"]);
    let calls = executor.calls.lock().unwrap();
    // Per-task review ran inside Build because the plan asked for it.
    assert!(calls.iter().any(|t| t.role == AgentRole::TaskReviewer));
    assert!(calls.iter().all(|t| t.role != AgentRole::LensReviewer));
    let planner = calls.iter().find(|t| t.role == AgentRole::Planner).unwrap();
    assert_eq!(planner.assignment.effort.as_deref(), Some("high"));
    assert!(
        planner
            .prompt
            .contains("would this check fail if the work were broken?")
    );
    let worker = calls
        .iter()
        .find(|t| t.role == AgentRole::Implementer)
        .unwrap();
    assert_eq!(worker.assignment.effort, None);
}

#[tokio::test]
async fn a_blueprint_without_checks_gets_one_repair_then_falls_back_to_the_gate() {
    let executor = MockFlowExecutor::new(|turn, _| match turn.role {
        AgentRole::Planner => json!({"summary":"no checks","tasks":[]}),
        _ => json!({"summary":"done"}),
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let req = request(
        fs.path(),
        vec![
            step("tasks", StepKind::TaskList),
            step("summary", StepKind::FinalSummary),
        ],
        json!({}),
    );
    let run = svc.start("w".into(), "u".into(), req).await.unwrap();
    let done = until(&svc, &run.run.id, RunStatus::Completed).await;
    assert!(done.checks.is_empty());
    let board = done.steps[0].output_summary.as_deref().unwrap();
    assert!(board.contains("so Verify runs the build gate"), "{board}");
    let calls = executor.calls.lock().unwrap();
    let planner: Vec<_> = calls
        .iter()
        .filter(|t| t.role == AgentRole::Planner)
        .collect();
    assert_eq!(planner.len(), 2);
    assert!(planner[1].prompt.contains("VALIDATION CORRECTION"));
    assert!(planner[1].prompt.contains("the checklist has no checks"));
}

#[tokio::test]
async fn blueprint_checks_over_the_run_limit_are_refused() {
    let executor = MockFlowExecutor::new(|turn, _| match turn.role {
        AgentRole::Planner => {
            let checks: Vec<_> = (0..201)
                .map(|n| json!({"title": format!("Check {n}")}))
                .collect();
            json!({"summary":"many","tasks":[],"checklist":checks})
        }
        _ => json!({"summary":"done"}),
    });
    let (svc, _, fs) = setup(executor).await;
    let req = request(
        fs.path(),
        vec![
            step("tasks", StepKind::TaskList),
            step("summary", StepKind::FinalSummary),
        ],
        json!({"max_checks_per_task":300}),
    );
    let run = svc.start("w".into(), "u".into(), req).await.unwrap();
    let done = until(&svc, &run.run.id, RunStatus::Completed).await;
    assert_eq!(done.checks.len(), 200);
    assert_eq!(done.checks[199].title, "Check 199");
    let board = done.steps[0].output_summary.as_deref().unwrap();
    assert!(
        board.contains("1 checks over the limit of 200 were refused"),
        "{board}"
    );
}

#[tokio::test]
async fn a_read_only_flow_never_builds_whatever_the_plan_says() {
    let executor = MockFlowExecutor::new(|turn, _| match turn.role {
        AgentRole::Planner => blueprint(
            json!([{"title":"Report lists the risks"}]),
            json!({"build":true}),
        ),
        AgentRole::Implementer => panic!("a read-only flow must not build"),
        _ => json!({"summary":"done"}),
    });
    let (svc, _, fs) = setup(executor).await;
    let req = request(
        fs.path(),
        vec![
            step("tasks", StepKind::TaskList),
            step("implement", StepKind::Implement),
            step("summary", StepKind::FinalSummary),
        ],
        json!({"read_only":true}),
    );
    let run = svc.start("w".into(), "u".into(), req).await.unwrap();
    let done = until(&svc, &run.run.id, RunStatus::Completed).await;
    assert_eq!(done.steps[1].status, StepStatus::Skipped);
    assert_eq!(
        done.steps[1].output_summary.as_deref(),
        Some("Read-only flow: nothing is built.")
    );
    assert_eq!(done.tasks[0].status, TaskStatus::Skipped);
}

#[tokio::test]
async fn pause_after_planning_waits_for_the_person_then_resumes() {
    let executor = MockFlowExecutor::new(|turn, _| match turn.role {
        AgentRole::Planner => blueprint(json!([{"title":"Tests pass"}]), json!({"build":false})),
        _ => json!({"summary":"wrapped up"}),
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let req = request(
        fs.path(),
        vec![
            step("tasks", StepKind::TaskList),
            step("implement", StepKind::Implement),
            step("summary", StepKind::FinalSummary),
        ],
        json!({"pause_after_planning":true}),
    );
    let run = svc.start("w".into(), "u".into(), req).await.unwrap();
    let id = &run.run.id;
    let waiting = until(&svc, id, RunStatus::WaitingInput).await;
    assert_eq!(waiting.steps[0].status, StepStatus::WaitingInput);
    assert_eq!(waiting.checks.len(), 1);
    let question = &waiting.questions[0];
    assert_eq!(question.question, "Review the checklist, then continue");
    assert!(question.blocking);
    // The blueprint and its coverage turn.
    assert_eq!(executor.calls.lock().unwrap().len(), 2);
    svc.answer(
        id,
        &question.id,
        "u",
        AnswerFlowQuestionReq {
            answer: "Continue".into(),
            dismiss: false,
        },
    )
    .await
    .unwrap();
    let done = until(&svc, id, RunStatus::Completed).await;
    assert_eq!(done.steps[0].status, StepStatus::Completed);
    assert_eq!(done.questions.len(), 1);
    // The blueprint and coverage, then the check's verification before Summary.
    assert_eq!(executor.calls.lock().unwrap().len(), 4);
}

const IS_COVERAGE: &str = "CHECKLIST COVERAGE REVIEW";

/// A blueprint of three checks, and a coverage turn that adds one, replaces
/// the unfalsifiable one, flags one for a revert and offers one without its command.
fn coverage_script(turn: &FlowTurn, _: usize) -> Value {
    if turn.prompt.contains(IS_COVERAGE) {
        json!({"summary":"two gaps","revert":["0"],"checklist":[
            {"title":"Empty input is refused","kind":"command","command":"check","tasks":[0]},
            {"title":"Lint passes","kind":"command","command":"check","method":"static","replaces":1},
            {"title":"Has no command","kind":"command"},
        ]})
    } else if turn.role == AgentRole::Planner {
        json!({"summary":"blueprint","checklist":[
            {"title":"Tests pass","kind":"command","command":"check"},
            {"title":"The code reads well","kind":"inspect"},
            {"title":"Names are clear","kind":"inspect","detail":"Read the new names"},
        ],"tasks":[{"title":"A","owned_files":["a.txt"],"group":"ledger","checks":[0]}]})
    } else {
        json!({"summary":"done"})
    }
}

#[tokio::test]
async fn the_coverage_turn_adds_replaces_and_flags_checks_once_across_a_restart() {
    let before = Arc::new(MockFlowExecutor {
        calls: Mutex::new(Vec::new()),
        script: Box::new(coverage_script),
        // The coverage turn never returns before the restart.
        hold_call: Some(2),
        auto_verify: true,
    });
    let (svc, _, fs) = setup(before.clone()).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let req = request(
        &repo,
        vec![
            step("tasks", StepKind::TaskList),
            step("summary", StepKind::FinalSummary),
        ],
        json!({}),
    );
    let id = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    tokio::time::timeout(Duration::from_secs(10), async {
        while before.calls.lock().unwrap().len() < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    {
        let calls = before.calls.lock().unwrap();
        assert!(
            calls[0]
                .prompt
                .contains("quoting the requirement in the check's detail")
        );
        assert!(
            calls[0]
                .prompt
                .contains("checks that share a command name the same command verbatim")
        );
        assert!(calls[0].prompt.contains("Walk the verification ladder"));
        // Asked of the planner and of the coverage turn alike.
        for call in calls.iter().take(2) {
            for rule in [
                "about 3 to 8 checks for each task's worth of request",
                "No mutation tests",
                "No check that a file is unchanged",
            ] {
                assert!(call.prompt.contains(rule), "{rule}");
            }
            assert!(!call.prompt.contains("mutation testing"));
        }
        assert!(
            calls[0]
                .prompt
                .contains("no task may depend on another task's work")
        );
        assert!(
            calls[0]
                .prompt
                .contains("value: a literal, never a {{var}}")
        );
        assert_eq!(calls[1].role, AgentRole::PlanReviewer);
        assert!(
            calls[1].prompt.contains(IS_COVERAGE)
                && calls[1].prompt.contains("The code reads well")
        );
        // The coverage turn sees and can write an api check's requests.
        assert!(calls[1].prompt.contains("url on {{base_url}}"));
        assert!(calls[1].prompt.contains("never one that starts a service"));
        let checks = context_items(&calls[1].prompt, "coverage-checklist.json");
        assert_eq!(checks.len(), 3);
        assert!(checks.iter().all(|c| c["requests"].is_null()));
    }
    let after = MockFlowExecutor::new(coverage_script);
    let (events, _) = broadcast::channel(512);
    let restarted = FlowsService::with_executor(
        svc.store.pool.clone(),
        events,
        after.clone(),
        fs.path().join("worktrees"),
    );
    restarted.initialize().await.unwrap();
    let resume = ControlFlowReq {
        action: ControlAction::Resume,
        step_key: None,
        reason: None,
        adopt_reply: false,
    };
    restarted.control(&id, resume).await.unwrap();
    let done = until(&restarted, &id, RunStatus::Completed).await;
    {
        // The blueprint was not asked again; the interrupted coverage turn ran once.
        let calls = after.calls.lock().unwrap();
        assert_eq!(
            calls
                .iter()
                .filter(|t| t.role == AgentRole::Planner)
                .count(),
            0
        );
        assert_eq!(
            calls
                .iter()
                .filter(|t| t.prompt.contains(IS_COVERAGE))
                .count(),
            1
        );
    }
    let task = &done.tasks[0];
    assert_eq!(task.group, "ledger");
    let titles: Vec<_> = done.checks.iter().map(|c| c.title.as_str()).collect();
    assert_eq!(
        titles,
        [
            "Tests pass",
            "Lint passes",
            "Names are clear",
            "Empty input is refused"
        ]
    );
    let (tests, lint, names, empty) = (
        &done.checks[0],
        &done.checks[1],
        &done.checks[2],
        &done.checks[3],
    );
    assert!(tests.how.contains("Revert check"), "{}", tests.how);
    assert_eq!(tests.method, CheckMethod::Test);
    assert_eq!(tests.task_ids, vec![task.id.clone()]);
    assert_eq!(lint.method, CheckMethod::Static);
    // A judgment check without its reason is kept, with a note.
    assert_eq!(names.method, CheckMethod::Judgment);
    assert_eq!(
        names.detail,
        "Read the new names\nWhy judgment: not stated by the plan"
    );
    assert_eq!(empty.task_ids, vec![task.id.clone()]);
    // A second run of the same step replays the board, not the turns.
    let board = done.steps[0].output_summary.as_deref().unwrap();
    assert!(
        board.starts_with("1 task and 4 checks recorded."),
        "{board}"
    );
}

/// The preset check ids a blueprint prompt lists.
fn preset_ids(prompt: &str) -> Vec<String> {
    let at = prompt.find("does not apply to this change: ").unwrap() + 31;
    let rows: Vec<Value> = serde_json::Deserializer::from_str(&prompt[at..])
        .into_iter()
        .next()
        .unwrap()
        .unwrap();
    rows.iter()
        .map(|r| r["id"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn preset_checks_join_the_run_and_the_plan_links_or_sets_them_aside() {
    let executor = MockFlowExecutor::new(|turn, _| match turn.role {
        AgentRole::Planner => {
            let ids = preset_ids(&turn.prompt);
            json!({"summary":"blueprint","checklist":[{"title":"Tests pass","kind":"command","command":"check"}],
            "tasks":[{"title":"A","owned_files":["a.txt"],"checks":[0]}],
            "preset_checks":[
                {"id":ids[0],"tasks":[0, 7],"relevant":true,"title":"Rewritten by the plan","command":"true"},
                {"id":ids[1],"relevant":false,"reason":"The repository has no docs"},
                {"id":"not-a-check","relevant":false},
            ]})
        }
        _ => json!({"summary":"done"}),
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let req = request(
        fs.path(),
        vec![
            step("tasks", StepKind::TaskList),
            step("summary", StepKind::FinalSummary),
        ],
        json!({"pause_after_planning":true,"checks":[
            {"title":"Lint passes","kind":"command","priority":"high","command":"check"},
            {"title":"Docs mention it","kind":"inspect","priority":"low"},
        ]}),
    );
    let started = svc.start("w".into(), "u".into(), req).await.unwrap();
    // On the run from its start, whatever its steps.
    assert_eq!(started.checks.len(), 2);
    let id = &started.run.id;
    let waiting = until(&svc, id, RunStatus::WaitingInput).await;
    assert_eq!(waiting.checks.len(), 3);
    let (lint, docs) = (&waiting.checks[0], &waiting.checks[1]);
    assert_eq!(
        (lint.source.as_str(), docs.source.as_str()),
        ("preset", "preset")
    );
    assert_eq!(
        (lint.method, docs.method),
        (CheckMethod::Test, CheckMethod::Judgment)
    );
    // Linked, but not edited.
    assert_eq!(lint.task_ids, vec![waiting.tasks[0].id.clone()]);
    assert_eq!(
        (lint.title.as_str(), lint.command.as_deref()),
        ("Lint passes", Some("check"))
    );
    assert_eq!(lint.status, CheckStatus::Pending);
    assert_eq!(docs.status, CheckStatus::NotRelevant);
    let decision = docs.decision.as_ref().unwrap();
    assert_eq!(decision.decision, CheckDecisionKind::NotRelevant);
    assert_eq!(
        (decision.note.as_str(), decision.by.as_str()),
        ("The repository has no docs", "plan")
    );
    let reopen = UpdateFlowCheckReq {
        status: Some(CheckStatus::Pending),
        ..UpdateFlowCheckReq::default()
    };
    let reopened = svc.update_check(id, &docs.id, "u", reopen).await.unwrap();
    assert_eq!(
        (reopened.status, reopened.decision),
        (CheckStatus::Pending, None)
    );
}

#[test]
fn preset_checks_are_validated_like_a_persons_check() {
    let mut config = crate::presets::builtins()[0].config.clone();
    let check = |kind: &str, command: Option<&str>| -> PresetCheck {
        serde_json::from_value(
            json!({"title":"Lint passes","kind":kind,"priority":"high","command":command}),
        )
        .unwrap()
    };
    config.checks = vec![
        check("command", Some("cargo clippy")),
        check("inspect", None),
    ];
    crate::presets::validate(&config).unwrap();
    config.checks = vec![check("command", None)];
    assert!(crate::presets::validate(&config).is_err());
    config.checks = vec![check("api", Some("  "))];
    assert!(crate::presets::validate(&config).is_err());
    // An api check with requests needs no command, but each request needs
    // an assertion: with none, any answer (a 500 too) would pass.
    let mut planned = check("api", None);
    planned.requests =
        vec![serde_json::from_value(json!({"name":"health","url":"{{base_url}}/health"})).unwrap()];
    config.checks = vec![planned.clone()];
    assert!(crate::presets::validate(&config).is_err());
    planned.requests[0].assertions =
        serde_json::from_value(json!([{"kind":"status","op":"eq","value":200}])).unwrap();
    // Only on {{base_url}}: the port the daemon chose for the turn.
    let mut elsewhere = planned.clone();
    elsewhere.requests[0].url = "http://127.0.0.1:3000/health".into();
    config.checks = vec![elsewhere];
    assert!(crate::presets::validate(&config).is_err());
    config.checks = vec![planned];
    crate::presets::validate(&config).unwrap();
    config.checks = vec![check("inspect", None); 101];
    assert!(crate::presets::validate(&config).is_err());
    let mut untitled = check("inspect", None);
    untitled.title = " ".into();
    config.checks = vec![untitled];
    assert!(crate::presets::validate(&config).is_err());
}

// ---- Verify loop -------------------------------------------------------

const IS_VERIFY: &str = "VERIFY THESE CHECKS";
const IS_TRIAGE: &str = "still fail after their fix rounds";

fn observed(command: &str, exit: i32, output: &str) -> ObservedCommand {
    ObservedCommand {
        command: command.into(),
        exit_code: Some(exit),
        passed: exit == 0,
        output_tail: Some(output.into()),
    }
}

/// A verifier reply with `rows` and the commands its thread ran.
fn verifier_output(
    turn: &FlowTurn,
    n: usize,
    rows: Vec<Value>,
    commands: Vec<ObservedCommand>,
) -> AgentOutput {
    AgentOutput {
        commands,
        ..turn_output(
            turn,
            n,
            json!({"summary":"verified","checks":rows}).to_string(),
        )
    }
}

/// A blueprint with one task on a.txt and `checklist`, linked to the task
/// when `linked`.
fn plan(checklist: Value, linked: bool, stages: Value) -> Value {
    let links: Vec<String> = if linked {
        (0..checklist.as_array().unwrap().len())
            .map(|i| i.to_string())
            .collect()
    } else {
        Vec::new()
    };
    json!({"summary":"blueprint","goal":"a.txt is right","checklist":checklist,"stages":stages,
        "tasks":[{"title":"A","description":"update a.txt","owned_files":["a.txt"],"checks":links}]})
}

type VerifyScript = dyn Fn(&FlowTurn, usize, &[String], usize) -> AgentOutput + Send + Sync;

/// Every role but the verifier, scripted: the planner returns `blueprint`,
/// builders and fixers append to a.txt, triage explains every stuck check.
/// `verify` answers verifier turns with the check ids and the turn's count.
fn checklist_executor(blueprint: Value, verify: Arc<VerifyScript>) -> Arc<OutputExecutor> {
    let verifies = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    OutputExecutor::new(move |turn, n| {
        let ids = verifier_ids(&turn.prompt);
        if turn.prompt.contains(IS_VERIFY) {
            let count = verifies.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            return verify(turn, n, &ids, count);
        }
        if turn.prompt.contains(IS_TRIAGE) {
            let rows: Vec<_> = ids
                .iter()
                .map(|id| json!({"id":id,"why":"one synchronous ledger read","to_fix":"move it behind the cache","effort":"Large","risk":"medium"}))
                .collect();
            return turn_output(
                turn,
                n,
                json!({"summary":"triaged","triage":rows}).to_string(),
            );
        }
        match turn.role {
            AgentRole::Planner => turn_output(turn, n, blueprint.to_string()),
            AgentRole::Implementer | AgentRole::Fixer => {
                let own_b = turn.prompt.contains("b.txt") && !turn.prompt.contains("a.txt");
                let path = turn.cwd.join(if own_b { "b.txt" } else { "a.txt" });
                let mut text = std::fs::read_to_string(&path).unwrap_or_default();
                text.push_str(&format!("work {n}\n"));
                std::fs::write(&path, text).unwrap();
                turn_output(turn, n, json!({"summary":"done"}).to_string())
            }
            _ => turn_output(turn, n, json!({"summary":"final report"}).to_string()),
        }
    })
}

/// Start Blueprint, Build, Verify and Summary on a fixture repository.
async fn start_checklist_run(
    executor: Arc<OutputExecutor>,
    patch: Value,
) -> (Arc<FlowsService>, Id, tempfile::TempDir) {
    let (svc, _, fs) = setup(executor).await;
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
                    step("verify", StepKind::VerifyGate),
                    step("summary", StepKind::FinalSummary),
                ],
                patch,
            ),
        )
        .await
        .unwrap();
    (svc, run.run.id, fs)
}

fn decide(decision: CheckDecisionKind, note: &str) -> UpdateFlowCheckReq {
    UpdateFlowCheckReq {
        decision: Some(decision),
        note: Some(note.into()),
        ..UpdateFlowCheckReq::default()
    }
}

#[tokio::test]
async fn a_failing_check_passes_after_one_fix_round() {
    let checklist =
        json!([{"title":"Tests pass","kind":"command","priority":"high","command":"cargo test"}]);
    let executor = checklist_executor(
        plan(checklist, false, json!({})),
        Arc::new(|turn, n, ids, count| {
            let rows =
                vec![json!({"id":ids[0],"passed":true,"command":"cargo test","evidence":"ran"})];
            let ran = if count == 1 {
                observed("cargo test", 1, "test a ... FAILED\n1 failed")
            } else {
                observed("cargo test", 0, "test result: ok")
            };
            verifier_output(turn, n, rows, vec![ran])
        }),
    );
    let (svc, id, _fs) = start_checklist_run(executor.clone(), json!({})).await;
    let done = until(&svc, &id, RunStatus::Completed).await;
    let check = &done.checks[0];
    assert_eq!((check.status, check.attempts), (CheckStatus::Passed, 2));
    let rounds: Vec<_> = check
        .evidence
        .iter()
        .map(|e| (e.round, e.passed, e.exit_code))
        .collect();
    assert_eq!(rounds, [(1, false, Some(1)), (2, true, Some(0))]);
    assert_eq!(check.evidence[0].output_tail, "test a ... FAILED\n1 failed");
    let fix = done
        .tasks
        .iter()
        .find(|t| t.title.starts_with("Fix the failing checks"))
        .unwrap();
    assert_eq!(fix.owned_files, ["."]);
    assert_eq!(fix.status, TaskStatus::Done);
    assert!(check.task_ids.contains(&fix.id));
    assert_eq!(
        done.steps[2].output_summary.as_deref(),
        Some("Checklist: 1 of 1 passed.")
    );
    let calls = executor.calls.lock().unwrap();
    let fixer = calls.iter().find(|t| t.role == AgentRole::Fixer).unwrap();
    assert!(fixer.prompt.contains("Failing evidence (round 1)"));
    assert!(fixer.prompt.contains("1 failed"));
    // The verifier is a fresh, detached skeptic at high effort that may run commands.
    let verifiers: Vec<_> = calls
        .iter()
        .filter(|t| t.prompt.contains(IS_VERIFY))
        .collect();
    assert_eq!(verifiers.len(), 2);
    for v in verifiers {
        assert_eq!(v.role, AgentRole::Skeptic);
        assert_eq!(v.assignment.effort.as_deref(), Some("high"));
        assert!(v.detached && !v.read_only && v.thread.is_none());
    }
}

#[tokio::test]
async fn verifier_claims_pass_only_on_observed_commands_and_measurements() {
    let metric = |name: &str, target: f64, direction: &str, command: &str| {
        json!({"title":format!("{name} meets its target"),"kind":"metric","command":command,
            "metric":{"name":name,"target":target,"unit":"ms","direction":direction}})
    };
    let checklist = json!([
        {"title":"Tests pass","kind":"command","command":"cargo test"},
        metric("p95", 40.0, "lower", "bench p95"),
        metric("rps", 100.0, "higher", "bench rps"),
        metric("mem", 10.0, "lower", "bench mem"),
        metric("x", 1.0, "lower", "bench x"),
    ]);
    let executor = checklist_executor(
        plan(checklist, true, json!({})),
        Arc::new(|turn, n, ids, _| {
            let rows = ids
                .iter()
                .map(|id| json!({"id":id,"passed":true,"evidence":"claimed: all fast"}))
                .collect();
            // `cargo test` was never run; the metrics ran but only p95 measures in range.
            let ran = vec![
                observed("bench p95", 0, "warmup\nOTTO_METRIC p95=35.5\n"),
                observed("bench rps", 0, "OTTO_METRIC rps=80"),
                observed("bench mem", 0, "done, no number"),
                observed("bench x", 0, "OTTO_METRIC x=inf"),
            ];
            verifier_output(turn, n, rows, ran)
        }),
    );
    let (svc, id, _fs) = start_checklist_run(
        executor.clone(),
        json!({"verify_fix_rounds":1,"max_checks_per_task":20}),
    )
    .await;
    let waiting = until(&svc, &id, RunStatus::WaitingInput).await;
    let by = |seq: usize| waiting.checks.iter().find(|c| c.seq == seq).unwrap();
    let last = |seq: usize| by(seq).evidence.last().unwrap().clone();
    assert_eq!(by(1).status, CheckStatus::NeedsDecision);
    assert!(
        last(1)
            .summary
            .contains("No command this thread ran matches"),
        "{}",
        last(1).summary
    );
    assert!(!last(1).passed);
    assert_eq!(by(2).status, CheckStatus::Passed);
    assert_eq!(last(2).value, Some(35.5));
    assert_eq!(last(2).kind, EvidenceKind::Metric);
    assert_eq!(by(2).metric.as_ref().unwrap().best, Some(35.5));
    assert_eq!(by(3).status, CheckStatus::NeedsDecision);
    assert_eq!(last(3).value, Some(80.0));
    for seq in [4, 5] {
        assert_eq!(by(seq).status, CheckStatus::NeedsDecision);
        assert!(
            last(seq).summary.starts_with("No measurement"),
            "{}",
            last(seq).summary
        );
        assert_eq!(last(seq).value, None);
    }
    // Stuck checks were triaged in one turn and the person was told once.
    let triage = by(1).triage.clone().unwrap();
    assert_eq!(
        (triage.effort, triage.why.as_str()),
        (CheckEffort::Large, "one synchronous ledger read")
    );
    let notes = executor.notices.lock().unwrap().clone();
    assert_eq!(
        notes
            .iter()
            .filter(|(_, n)| n.contains("needs your decision on 4 check(s)"))
            .count(),
        1
    );
    let calls = executor.calls.lock().unwrap();
    assert_eq!(
        calls
            .iter()
            .filter(|t| t.prompt.contains(IS_TRIAGE))
            .count(),
        1
    );
    assert_eq!(
        calls.iter().filter(|t| t.role == AgentRole::Fixer).count(),
        0
    );
}

#[tokio::test]
async fn a_check_passes_only_on_its_own_command_and_a_failed_measurement_counts_nothing() {
    let checklist = json!([
        {"title":"Balance API holds","kind":"api","command":"assert-balance"},
        {"title":"p95 meets its target","kind":"metric","command":"bench p95",
            "metric":{"name":"p95","target":40.0,"unit":"ms","direction":"lower"}},
    ]);
    let executor = checklist_executor(
        plan(checklist, true, json!({})),
        Arc::new(|turn, n, ids, _| {
            let rows = ids
                .iter()
                .map(|id| json!({"id":id,"passed":true,"command":"true","evidence":"ok"}))
                .collect();
            // The verifier ran a command of its own choosing, and the harness
            // printed a number before it failed.
            let ran = vec![
                observed("true", 0, ""),
                observed(
                    "bench p95",
                    1,
                    "OTTO_METRIC p95=10
panicked",
                ),
            ];
            verifier_output(turn, n, rows, ran)
        }),
    );
    let (svc, id, _fs) = start_checklist_run(executor, json!({"verify_fix_rounds":1})).await;
    let waiting = until(&svc, &id, RunStatus::WaitingInput).await;
    let (api, metric) = (&waiting.checks[0], &waiting.checks[1]);
    let last = |c: &ThreadFlowCheck| c.evidence.last().unwrap().clone();
    assert_eq!(api.status, CheckStatus::NeedsDecision);
    assert!(
        last(api).summary.contains("matches `assert-balance`"),
        "{}",
        last(api).summary
    );
    assert_eq!(metric.status, CheckStatus::NeedsDecision);
    assert_eq!(last(metric).value, None);
    assert_eq!(metric.metric.as_ref().unwrap().best, None);
    assert_eq!(
        last(metric).summary,
        "No measurement: the measuring command failed."
    );
}

#[tokio::test]
async fn checks_without_their_command_get_a_repair_then_are_read_or_dropped() {
    let executor = MockFlowExecutor::new(|turn, _| match turn.role {
        AgentRole::Planner => json!({"summary":"plan","tasks":[],"checklist":[
            {"title":"Tests pass","kind":"command"},
            {"title":"API holds","kind":"api","command":"  "},
            {"title":"p95 is fast","kind":"metric","command":"bench",
                "metric":{"name":"p95","target":"40ms","unit":"ms","direction":"lower"}},
            {"title":"Docs say so","kind":"inspect"},
        ]}),
        _ => json!({"summary":"done"}),
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let req = request(
        fs.path(),
        vec![
            step("tasks", StepKind::TaskList),
            step("summary", StepKind::FinalSummary),
        ],
        json!({}),
    );
    let run = svc.start("w".into(), "u".into(), req).await.unwrap();
    let done = until(&svc, &run.run.id, RunStatus::Completed).await;
    let kinds: Vec<_> = done
        .checks
        .iter()
        .map(|c| (c.title.as_str(), c.kind))
        .collect();
    assert_eq!(
        kinds,
        [
            ("Tests pass", CheckKind::Inspect),
            ("API holds", CheckKind::Inspect),
            ("Docs say so", CheckKind::Inspect),
        ]
    );
    let board = done.steps[0].output_summary.as_deref().unwrap();
    assert!(
        board.contains("1 metric checks without a measuring command"),
        "{board}"
    );
    let calls = executor.calls.lock().unwrap();
    let planner: Vec<_> = calls
        .iter()
        .filter(|t| t.role == AgentRole::Planner)
        .collect();
    assert_eq!(planner.len(), 2);
    for lack in [
        "'Tests pass' (command) lacks a command",
        "'API holds' (api) lacks a command",
        "'p95 is fast' (metric) lacks a measuring command",
    ] {
        assert!(planner[1].prompt.contains(lack), "{lack}");
    }
}

/// A check command whose exit code the daemon cannot attest as one command
/// (a heredoc, a chain) never passes: the plan is asked to rewrite it.
#[tokio::test]
async fn unattestable_check_commands_get_a_repair_with_the_reason() {
    let executor = MockFlowExecutor::new(|turn, _| match turn.role {
        AgentRole::Planner => json!({"summary":"plan","tasks":[],"checklist":[
            {"title":"Prints totals","kind":"command","command":"python3 -B - <<'PY'\nprint(1)\nPY"},
            {"title":"Builds","kind":"command","command":"go build -o w . && test -x ./w"},
            {"title":"p95 is fast","kind":"metric","command":"bench | tail -1",
                "metric":{"name":"p95","target":40,"unit":"ms","direction":"lower"}},
            {"title":"UI tests pass","kind":"command","command":"cd ui && npm test"},
        ]}),
        _ => json!({"summary":"done"}),
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let req = request(
        fs.path(),
        vec![step("tasks", StepKind::TaskList)],
        json!({}),
    );
    let run = svc.start("w".into(), "u".into(), req).await.unwrap();
    until(&svc, &run.run.id, RunStatus::Completed).await;
    let calls = executor.calls.lock().unwrap();
    let planner: Vec<_> = (calls.iter())
        .filter(|t| t.role == AgentRole::Planner)
        .collect();
    assert_eq!(planner.len(), 2);
    // The first turn is told the form that passes, so most plans need no repair.
    assert!(planner[0].prompt.contains(tasks::ONE_COMMAND));
    let form = tasks::ONE_COMMAND.split('`').nth(1).unwrap();
    let form = form.replace("<folder>", "api");
    assert!(review::attestable(&form), "{form}");
    assert!(!review::attestable("cd api && export A=b && go test ./..."));
    let repair = &planner[1].prompt;
    for lack in [
        "'Prints totals' (command) lacks one command Otto can attest",
        "'Builds' (command) lacks one command Otto can attest",
        "'p95 is fast' (metric) lacks one command Otto can attest",
    ] {
        assert!(repair.contains(lack), "{lack}: {repair}");
    }
    assert!(
        !repair.contains("'UI tests pass'"),
        "one leading cd is attested"
    );
}

#[tokio::test]
async fn a_moonshot_without_a_measurable_target_fails_its_blueprint() {
    let executor = MockFlowExecutor::new(|turn, _| match turn.role {
        AgentRole::Planner => json!({"summary":"plan","tasks":[],"checklist":[
            {"title":"p95 is fast","kind":"metric","command":"bench",
                "metric":{"name":"p95","target":"40ms","unit":"ms","direction":"lower"}},
        ]}),
        _ => json!({"summary":"done"}),
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let req = request(
        fs.path(),
        vec![
            step("tasks", StepKind::TaskList),
            step("summary", StepKind::FinalSummary),
        ],
        json!({"explore_on_miss":true,"keep_only_measured_wins":true}),
    );
    let run = svc.start("w".into(), "u".into(), req).await.unwrap();
    let failed = until(&svc, &run.run.id, RunStatus::Failed).await;
    let error = failed.run.error_message.unwrap_or_default();
    assert!(error.contains("no metric check"), "{error}");
}

/// A plan accepted at once but with no metric check is asked for again on
/// Resume instead of being replayed.
#[tokio::test]
async fn a_moonshot_resumed_after_a_plan_with_no_metric_check_plans_again() {
    let executor = MockFlowExecutor::new(|turn, _| match turn.role {
        AgentRole::Planner => json!({"summary":"plan","tasks":[],"checklist":[
            {"title":"Reads well","kind":"inspect"}]}),
        _ => json!({"summary":"done"}),
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let req = request(
        fs.path(),
        vec![
            step("tasks", StepKind::TaskList),
            step("summary", StepKind::FinalSummary),
        ],
        json!({"explore_on_miss":true,"keep_only_measured_wins":true}),
    );
    let run = svc.start("w".into(), "u".into(), req).await.unwrap();
    until(&svc, &run.run.id, RunStatus::Failed).await;
    // Resume asks for the repair again instead of replaying the rejected one.
    let planned = || {
        let calls = executor.calls.lock().unwrap();
        calls
            .iter()
            .filter(|t| t.prompt.contains("VALIDATION CORRECTION"))
            .count()
    };
    let before = planned();
    let resume = ControlFlowReq {
        action: ControlAction::Resume,
        step_key: None,
        reason: None,
        adopt_reply: false,
    };
    let resumed = svc.control(&run.run.id, resume).await.unwrap();
    assert_ne!(resumed.run.status, RunStatus::Failed);
    until(&svc, &run.run.id, RunStatus::Failed).await;
    assert!(planned() > before);
}

#[tokio::test]
async fn a_repair_returns_only_the_wrong_parts_in_the_planners_thread() {
    let executor = MockFlowExecutor::new(|turn, n| match turn.role {
        AgentRole::Planner if n == 1 => json!({"summary":"The plan","goal":"Faster",
            "tasks":[
                {"title":"A","description":"do a","owned_files":["src"],"checks":[0]},
                {"title":"B","description":"do b","owned_files":["src/b.rs"],"checks":[1]},
                {"title":"C","description":"do c","owned_files":["/etc/c"],"checks":[1]}],
            "checklist":[
                {"title":"Lint passes","kind":"command","command":"lint"},
                {"title":"Tests pass","kind":"command","command":"tests | tail"}]}),
        AgentRole::Planner => json!({
            "tasks":[{"replaces":0,"owned_files":["src/a.rs"]},{"replaces":2,"owned_files":["c.rs"]}],
            "checklist":[{"replaces":1,"command":"tests"}]}),
        _ => json!({"summary":"done"}),
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let req = request(
        fs.path(),
        vec![step("tasks", StepKind::TaskList)],
        json!({}),
    );
    let run = svc.start("w".into(), "u".into(), req).await.unwrap();
    let done = until(&svc, &run.run.id, RunStatus::Completed).await;
    let tasks: Vec<_> = (done.tasks.iter())
        .map(|t| {
            (
                t.title.as_str(),
                t.description.as_str(),
                t.owned_files[0].as_str(),
            )
        })
        .collect();
    assert_eq!(
        tasks,
        [
            ("A", "do a", "src/a.rs"),
            ("B", "do b", "src/b.rs"),
            ("C", "do c", "c.rs")
        ]
    );
    assert_eq!(done.checks[1].command.as_deref(), Some("tests"));
    assert_eq!(
        done.checks[1].task_ids,
        [done.tasks[1].id.clone(), done.tasks[2].id.clone()]
    );
    assert_eq!(done.run.goal.as_deref(), Some("Faster"));
    let calls = executor.calls.lock().unwrap();
    let planner: Vec<_> = (calls.iter())
        .filter(|t| t.role == AgentRole::Planner)
        .collect();
    let [whole, repair] = planner.as_slice() else {
        panic!("one repair");
    };
    // Every problem at once, in the thread that knows the plan.
    for problem in ["overlaps at 'src/b.rs'", "'/etc/c'", "'Tests pass'"] {
        assert!(repair.prompt.contains(problem), "{}", repair.prompt);
    }
    assert!(repair.thread.is_some());
    assert!(!repair.prompt.contains("Write the blueprint for this run"));
    assert!(whole.prompt.contains("Write the blueprint for this run"));
}

#[tokio::test]
async fn a_repair_with_invalid_tasks_keeps_the_first_blueprint() {
    let executor = MockFlowExecutor::new(|turn, n| match turn.role {
        // The first blueprint has valid tasks and no checks; its repair
        // returns overlapping tasks.
        AgentRole::Planner if n == 1 => json!({"summary":"plan","checklist":[],
            "stages":{"build":false},"tasks":[{"title":"A","owned_files":["a.txt"]}]}),
        AgentRole::Planner => json!({"summary":"plan","checklist":[{"title":"Docs say so"}],
            "tasks":[{"title":"A","owned_files":["src"]},{"title":"B","owned_files":["src/b.rs"]}]}),
        _ => json!({"summary":"done"}),
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let req = request(
        fs.path(),
        vec![
            step("tasks", StepKind::TaskList),
            step("summary", StepKind::FinalSummary),
        ],
        json!({}),
    );
    let run = svc.start("w".into(), "u".into(), req).await.unwrap();
    let done = until(&svc, &run.run.id, RunStatus::Completed).await;
    let titles: Vec<_> = done.tasks.iter().map(|t| t.title.as_str()).collect();
    assert_eq!(titles, ["A"]);
    assert!(done.checks.is_empty());
}

#[tokio::test]
async fn stuck_checks_resume_on_fix_skip_and_not_relevant() {
    let checklist = json!([
        {"title":"Lint passes","kind":"command","command":"lint"},
        {"title":"Docs build","kind":"command","command":"docs"},
        {"title":"Tests pass","kind":"command","command":"tests"},
    ]);
    let executor = checklist_executor(
        plan(checklist, false, json!({})),
        Arc::new(|turn, n, ids, count| {
            let rows = ids
                .iter()
                .map(|id| json!({"id":id,"passed":true}))
                .collect();
            // Everything fails until the person grants "tests" another round.
            let exit = i32::from(count < 2);
            let ran = ["lint", "docs", "tests"]
                .map(|c| observed(c, exit, "out"))
                .to_vec();
            verifier_output(turn, n, rows, ran)
        }),
    );
    let (svc, id, _fs) =
        start_checklist_run(executor.clone(), json!({"verify_fix_rounds":1})).await;
    let waiting = until(&svc, &id, RunStatus::WaitingInput).await;
    assert!(
        waiting
            .checks
            .iter()
            .all(|c| c.status == CheckStatus::NeedsDecision && c.triage.is_some())
    );
    let [lint, docs, tests] = [0, 1, 2].map(|i| waiting.checks[i].id.clone());
    svc.update_check(&id, &lint, "u", decide(CheckDecisionKind::Skip, "later"))
        .await
        .unwrap();
    svc.update_check(&id, &docs, "u", decide(CheckDecisionKind::NotRelevant, ""))
        .await
        .unwrap();
    // A check still needs a decision: the run keeps waiting.
    assert_eq!(
        svc.snapshot(&id).await.unwrap().run.status,
        RunStatus::WaitingInput
    );
    svc.update_check(&id, &tests, "u", decide(CheckDecisionKind::Fix, ""))
        .await
        .unwrap();
    let done = until(&svc, &id, RunStatus::Completed).await;
    let status = |cid: &Id| done.checks.iter().find(|c| &c.id == cid).unwrap().status;
    assert_eq!(
        [status(&lint), status(&docs), status(&tests)],
        [
            CheckStatus::Skipped,
            CheckStatus::NotRelevant,
            CheckStatus::Passed
        ]
    );
    let fixed = done.checks.iter().find(|c| c.id == tests).unwrap();
    assert_eq!((fixed.attempts, fixed.rounds_allowed), (2, 2));
    let calls = executor.calls.lock().unwrap();
    // Only "tests" went back to a fixer, then to the verifier alone.
    assert_eq!(
        calls.iter().filter(|t| t.role == AgentRole::Fixer).count(),
        1
    );
    let last_verify = calls
        .iter()
        .rfind(|t| t.prompt.contains(IS_VERIFY))
        .unwrap();
    assert_eq!(
        verifier_ids(&last_verify.prompt),
        std::slice::from_ref(&tests)
    );
}

#[tokio::test]
async fn a_ui_check_passes_only_on_a_copied_image() {
    let checklist = json!([
        {"title":"Settings shows the toggle","kind":"ui","how":"npx playwright screenshot"},
        {"title":"Banner shows the warning","kind":"ui"},
        {"title":"Many captures","kind":"ui"},
    ]);
    let executor = checklist_executor(
        plan(checklist, true, json!({})),
        Arc::new(|turn, n, ids, _| {
            let dir = |id: &str| {
                let dir = turn.cwd.join(".otto-flow-evidence").join(id);
                std::fs::create_dir_all(&dir).unwrap();
                dir
            };
            std::fs::write(dir(&ids[0]).join("shot.png"), b"png").unwrap();
            // Outside the folder, a symlink, and an oversized file: none count.
            let bad = dir(&ids[1]);
            std::fs::write(turn.cwd.join("escape.png"), b"x").unwrap();
            std::os::unix::fs::symlink(turn.cwd.join("escape.png"), bad.join("link.png")).unwrap();
            std::fs::write(bad.join("big.png"), vec![0u8; 5 * 1024 * 1024 + 1]).unwrap();
            let many = dir(&ids[2]);
            let names: Vec<String> = (0..11).map(|i| format!("f{i:02}.png")).collect();
            for name in &names {
                std::fs::write(many.join(name), b"png").unwrap();
            }
            let rows = vec![
                json!({"id":ids[0],"passed":true,"files":[".otto-flow-evidence/".to_string() + &ids[0] + "/shot.png"]}),
                json!({"id":ids[1],"passed":true,"files":["../../escape.png","link.png","big.png"]}),
                json!({"id":ids[2],"passed":true,"files":names}),
            ];
            verifier_output(turn, n, rows, Vec::new())
        }),
    );
    let (svc, id, _fs) = start_checklist_run(executor, json!({"verify_fix_rounds":1})).await;
    let waiting = until(&svc, &id, RunStatus::WaitingInput).await;
    let [good, bad, many] = [0, 1, 2].map(|i| waiting.checks[i].clone());
    assert_eq!(good.status, CheckStatus::Passed);
    // The task's own verification (round 0) keeps its files in a folder of its own.
    assert!(good.evidence[0].files[0].ends_with("/shot.png"));
    assert_eq!(good.evidence.last().unwrap().files, ["shot.png"]);
    assert_eq!(good.evidence[0].kind, EvidenceKind::Image);
    let (bytes, kind) = svc
        .evidence_file(&id, &good.id, 1, "shot.png")
        .await
        .unwrap();
    assert_eq!((bytes.as_slice(), kind), (b"png".as_slice(), "image/png"));
    assert_eq!(bad.status, CheckStatus::NeedsDecision);
    assert!(bad.evidence[0].files.is_empty());
    assert!(bad.evidence[0].summary.contains("No captured image"));
    assert!(!svc.evidence_dir(&id, &bad.id, 1).exists());
    assert_eq!(many.status, CheckStatus::Passed);
    assert_eq!(many.evidence[0].files.len(), 10);
    assert!(!many.evidence[0].files.contains(&"f10.png".to_string()));
    assert!(matches!(
        svc.evidence_file(&id, &many.id, 1, "f10.png").await,
        Err(Error::NotFound(_))
    ));
    assert!(matches!(
        svc.evidence_file(&id, &good.id, 1, "../shot.png").await,
        Err(Error::NotFound(_))
    ));
}

/// An HTML snapshot alone passes a ui check, within 2 MB and only from the
/// check's own folder, and is served with a sandbox policy.
#[tokio::test]
async fn a_ui_check_passes_on_an_html_snapshot_alone() {
    use axum::body::{Body, to_bytes};
    use tower::ServiceExt;
    let checklist = json!([
        {"title":"Settings shows the toggle","kind":"ui"},
        {"title":"Banner shows the warning","kind":"ui"},
        {"title":"Footer shows the link","kind":"ui"},
    ]);
    let executor = checklist_executor(
        plan(checklist, true, json!({})),
        Arc::new(|turn, n, ids, _| {
            let dir = |id: &str| {
                let dir = turn.cwd.join(".otto-flow-evidence").join(id);
                std::fs::create_dir_all(&dir).unwrap();
                dir
            };
            std::fs::write(dir(&ids[0]).join("page.html"), "<p>toggle</p>").unwrap();
            std::fs::write(
                dir(&ids[1]).join("big.html"),
                vec![b'a'; 2 * 1024 * 1024 + 1],
            )
            .unwrap();
            dir(&ids[2]);
            std::fs::write(turn.cwd.join("outside.html"), "<p>x</p>").unwrap();
            let rows = vec![
                json!({"id":ids[0],"passed":true,"files":["page.html"]}),
                json!({"id":ids[1],"passed":true,"files":["big.html"]}),
                json!({"id":ids[2],"passed":true,"files":["../../outside.html"]}),
            ];
            verifier_output(turn, n, rows, Vec::new())
        }),
    );
    let (svc, id, _fs) = start_checklist_run(executor, json!({"verify_fix_rounds":1})).await;
    let waiting = until(&svc, &id, RunStatus::WaitingInput).await;
    let [good, big, outside] = [0, 1, 2].map(|i| waiting.checks[i].clone());
    assert_eq!(good.status, CheckStatus::Passed);
    assert_eq!(good.evidence.last().unwrap().files, ["page.html"]);
    let own = good.evidence[0].files[0].clone();
    assert!(own.ends_with("/page.html"), "{own}");
    for refused in [&big, &outside] {
        assert_eq!(refused.status, CheckStatus::NeedsDecision);
        assert!(refused.evidence[0].files.is_empty());
    }
    let ctx = Arc::new(PrCtx(
        svc,
        Arc::new(AnyRole),
        Mutex::default(),
        std::sync::atomic::AtomicBool::new(false),
    ));
    let user = otto_core::domain::User {
        id: "u".into(),
        username: "u".into(),
        display_name: "U".into(),
        is_root: false,
        disabled: false,
        created_at: Utc::now(),
    };
    let res = crate::api_router(ctx.clone())
        .layer(axum::Extension(otto_core::auth::AuthUser(user.clone())))
        .oneshot(
            axum::http::Request::get(format!(
                "/thread-flows/{id}/checks/{}/evidence/1/page.html",
                good.id
            ))
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), axum::http::StatusCode::OK);
    let header = |name| res.headers()[name].to_str().unwrap().to_string();
    assert_eq!(header("content-type"), "text/html; charset=utf-8");
    assert_eq!(
        header("content-security-policy"),
        "sandbox; default-src 'none'; style-src 'unsafe-inline'; img-src data:"
    );
    assert_eq!(header("x-content-type-options"), "nosniff");
    let body = to_bytes(res.into_body(), 1024).await.unwrap();
    assert_eq!(&body[..], b"<p>toggle</p>");
    // A task verification's file is served by its encoded `folder/name`.
    let res = crate::api_router(ctx)
        .layer(axum::Extension(otto_core::auth::AuthUser(user)))
        .oneshot(
            axum::http::Request::get(format!(
                "/thread-flows/{id}/checks/{}/evidence/0/{}",
                good.id,
                own.replace('/', "%2F")
            ))
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), axum::http::StatusCode::OK);
}

/// A check the regression pass reopens gets fresh fix rounds: it failed
/// only after its own rounds were spent, and is fixed instead of stuck.
#[tokio::test]
async fn a_regression_pass_grants_fresh_rounds() {
    let checklist = json!([
        {"title":"Tests pass","kind":"command","command":"cargo test"},
        {"title":"a.txt keeps its header","kind":"inspect"},
    ]);
    let counts: Arc<Mutex<std::collections::HashMap<String, usize>>> = Arc::default();
    let executor = checklist_executor(
        plan(checklist, false, json!({})),
        Arc::new(move |turn, n, _, _| {
            let mut counts = counts.lock().unwrap();
            let (mut rows, mut ran) = (Vec::new(), Vec::new());
            for (id, kind) in verifier_rows(&turn.prompt) {
                let count = {
                    let c = counts.entry(kind.clone()).or_default();
                    *c += 1;
                    *c
                };
                if kind == "command" {
                    // Fails once, so a fix changes the tree.
                    ran.push(observed("cargo test", i32::from(count == 1), "out"));
                    rows.push(json!({"id":id,"passed":true,"command":"cargo test"}));
                } else {
                    // The regression pass finds it broken once.
                    rows.push(json!({"id":id,"passed":count != 2,"evidence":"a.txt:1 holds it"}));
                }
            }
            verifier_output(turn, n, rows, ran)
        }),
    );
    let (svc, id, _fs) = start_checklist_run(executor, json!({"verify_fix_rounds":2})).await;
    let done = until(&svc, &id, RunStatus::Completed).await;
    let inspect = &done.checks[1];
    let rounds: Vec<_> = inspect.evidence.iter().map(|e| e.passed).collect();
    assert_eq!(rounds, [true, false, true]);
    assert_eq!(
        (inspect.status, inspect.rounds_allowed),
        (CheckStatus::Passed, 3)
    );
}

/// Without a Git checkout the verifier writes into the flow folder; its
/// evidence folder is gone once the round is recorded.
#[tokio::test]
async fn a_run_without_git_removes_the_evidence_folder_from_the_flow_folder() {
    let checklist = json!([{"title":"Settings shows the toggle","kind":"ui"}]);
    let executor = checklist_executor(
        plan(checklist, true, json!({})),
        Arc::new(|turn, n, ids, _| {
            let dir = turn.cwd.join(".otto-flow-evidence").join(&ids[0]);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("shot.png"), b"png").unwrap();
            let rows = vec![json!({"id":ids[0],"passed":true,"files":["shot.png"]})];
            verifier_output(turn, n, rows, Vec::new())
        }),
    );
    let (svc, _, fs) = setup(executor).await;
    let folder = fs.path().join("plain");
    std::fs::create_dir_all(&folder).unwrap();
    let req = request(
        &folder,
        vec![
            step("tasks", StepKind::TaskList),
            step("implement", StepKind::Implement),
            step("verify", StepKind::VerifyGate),
            step("summary", StepKind::FinalSummary),
        ],
        json!({}),
    );
    let id = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    let done = until(&svc, &id, RunStatus::Completed).await;
    assert_eq!(done.checks[0].status, CheckStatus::Passed);
    assert_eq!(done.checks[0].evidence.last().unwrap().files, ["shot.png"]);
    assert!(!folder.join(".otto-flow-evidence").exists());
}

#[tokio::test]
async fn an_inspect_pass_needs_a_citation_from_a_thread_that_did_not_build() {
    let checklist = json!([{"title":"Guard is in place","kind":"inspect"}]);
    for builder_thread in [true, false] {
        let executor = checklist_executor(
            plan(checklist.clone(), true, json!({})),
            Arc::new(move |turn, n, ids, _| {
                let rows =
                    vec![json!({"id":ids[0],"passed":true,"evidence":"See a.txt:1 for the guard"})];
                let mut out = verifier_output(turn, n, rows, Vec::new());
                if builder_thread {
                    // The thread that built task 1 (the third call, after the coverage turn).
                    out.session_id = Some("worker-3".into());
                }
                out
            }),
        );
        let (svc, id, _fs) = start_checklist_run(executor, json!({"verify_fix_rounds":1})).await;
        let check = if builder_thread {
            until(&svc, &id, RunStatus::WaitingInput).await.checks[0].clone()
        } else {
            until(&svc, &id, RunStatus::Completed).await.checks[0].clone()
        };
        if builder_thread {
            assert_eq!(check.status, CheckStatus::NeedsDecision);
            assert!(
                check.evidence[0]
                    .summary
                    .contains("thread that built the change")
            );
        } else {
            assert_eq!(check.status, CheckStatus::Passed);
            assert_eq!(check.evidence[0].kind, EvidenceKind::Note);
        }
    }
}

#[tokio::test]
async fn a_check_failing_before_any_change_goes_to_the_person() {
    let checklist = json!([{"title":"Tests pass","kind":"command","command":"cargo test"}]);
    let executor = checklist_executor(
        plan(
            checklist,
            false,
            json!({"build":{"run":false,"reason":"Audit only"}}),
        ),
        Arc::new(|turn, n, ids, _| {
            let rows = vec![json!({"id":ids[0],"passed":false,"command":"cargo test"})];
            verifier_output(turn, n, rows, vec![observed("cargo test", 101, "2 failed")])
        }),
    );
    let (svc, id, _fs) = start_checklist_run(executor.clone(), json!({})).await;
    let waiting = until(&svc, &id, RunStatus::WaitingInput).await;
    let check = &waiting.checks[0];
    assert_eq!(check.status, CheckStatus::NeedsDecision);
    assert!(check.preexisting && check.triage.is_none());
    assert!(
        check.evidence[0]
            .summary
            .starts_with("Already failed before the flow changed anything")
    );
    let calls = executor.calls.lock().unwrap();
    assert!(
        !calls
            .iter()
            .any(|t| t.role == AgentRole::Fixer || t.prompt.contains(IS_TRIAGE))
    );
}

#[tokio::test]
async fn a_human_check_does_not_stop_verify_and_holds_summary() {
    let checklist = json!([
        {"title":"Tests pass","kind":"command","command":"cargo test"},
        {"title":"The toggle looks right","kind":"human","how":"Open Settings"},
    ]);
    let executor = checklist_executor(
        plan(checklist, false, json!({})),
        Arc::new(|turn, n, ids, _| {
            let rows = ids
                .iter()
                .map(|id| json!({"id":id,"passed":true}))
                .collect();
            verifier_output(turn, n, rows, vec![observed("cargo test", 0, "ok")])
        }),
    );
    let (svc, id, _fs) = start_checklist_run(executor.clone(), json!({})).await;
    let waiting = until(&svc, &id, RunStatus::WaitingInput).await;
    // Verify finished; Summary waits for the person's verdict.
    assert_eq!(waiting.steps[2].status, StepStatus::Completed);
    assert_eq!(waiting.steps[3].status, StepStatus::WaitingInput);
    let human = waiting.checks[1].id.clone();
    assert_eq!(waiting.checks[1].status, CheckStatus::Pending);
    let summarized = |e: &OutputExecutor| {
        e.calls
            .lock()
            .unwrap()
            .iter()
            .any(|t| t.role == AgentRole::Summarizer)
    };
    assert!(!summarized(&executor));
    // "Fails" sends it to a fixer with the note, then back to the person.
    svc.update_check(
        &id,
        &human,
        "u",
        decide(CheckDecisionKind::Fails, "The toggle is cut off"),
    )
    .await
    .unwrap();
    let again = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let snap = svc.snapshot(&id).await.unwrap();
            let check = snap.checks.iter().find(|c| c.id == human).unwrap();
            if snap.run.status == RunStatus::WaitingInput && check.status == CheckStatus::Pending {
                return snap;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(again.checks[1].decision.is_none());
    {
        let calls = executor.calls.lock().unwrap();
        let fixer = calls.iter().find(|t| t.role == AgentRole::Fixer).unwrap();
        assert!(fixer.prompt.contains("The toggle is cut off"));
    }
    svc.update_check(&id, &human, "u", decide(CheckDecisionKind::Passed, ""))
        .await
        .unwrap();
    let done = until(&svc, &id, RunStatus::Completed).await;
    assert_eq!(done.checks[1].status, CheckStatus::Passed);
    assert!(summarized(&executor));
}

#[tokio::test]
async fn a_result_for_a_check_edited_during_its_turn_is_dropped() {
    let checklist = json!([
        {"title":"Tests pass","kind":"command","command":"cargo test"},
        {"title":"Docs build","kind":"command","command":"docs"},
    ]);
    let executor = checklist_executor(
        plan(checklist, true, json!({})),
        Arc::new(|turn, n, ids, _| {
            let rows = ids
                .iter()
                .map(|id| json!({"id":id,"passed":true}))
                .collect();
            verifier_output(
                turn,
                n,
                rows,
                vec![observed("cargo test", 0, "ok"), observed("docs", 0, "ok")],
            )
        }),
    );
    // Blueprint, coverage, Build, then the first verifier turn is held.
    *executor.hold.lock().unwrap() = Some(4);
    let (svc, id, _fs) = start_checklist_run(executor.clone(), json!({})).await;
    tokio::time::timeout(Duration::from_secs(10), async {
        while executor.calls.lock().unwrap().len() < 4 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let snap = svc.snapshot(&id).await.unwrap();
    let (tests, docs) = (snap.checks[0].id.clone(), snap.checks[1].id.clone());
    let edit = UpdateFlowCheckReq {
        title: Some("All tests pass".into()),
        ..UpdateFlowCheckReq::default()
    };
    svc.update_check(&id, &tests, "u", edit).await.unwrap();
    let drop = UpdateFlowCheckReq {
        status: Some(CheckStatus::NotRelevant),
        ..UpdateFlowCheckReq::default()
    };
    svc.update_check(&id, &docs, "u", drop).await.unwrap();
    executor.release.notify_one();
    let done = until(&svc, &id, RunStatus::Completed).await;
    let (tests, docs) = (&done.checks[0], &done.checks[1]);
    // The edited check was verified again in a new turn; the dropped one never counted.
    assert_eq!(
        (tests.status, tests.attempts, tests.evidence.len()),
        (CheckStatus::Passed, 1, 1)
    );
    assert_eq!((docs.status, docs.attempts), (CheckStatus::NotRelevant, 0));
    let calls = executor.calls.lock().unwrap();
    let verifies: Vec<_> = calls
        .iter()
        .filter(|t| t.prompt.contains(IS_VERIFY))
        .collect();
    assert_eq!(verifies.len(), 2);
    assert_eq!(
        verifier_ids(&verifies[1].prompt),
        std::slice::from_ref(&tests.id)
    );
}

// ---- A task's own checks ----------------------------------------------

const IS_OWN_FIX: &str = "OWN CHECKS FAILED";

fn rounds(check: &ThreadFlowCheck) -> Vec<(u32, bool)> {
    check.evidence.iter().map(|e| (e.round, e.passed)).collect()
}

/// A verifier that sees `cargo test` fail on its first `fails` turns.
fn failing_first(fails: usize) -> Arc<VerifyScript> {
    Arc::new(move |turn, n, ids, count| {
        let rows = ids
            .iter()
            .map(|id| json!({"id":id,"passed":true}))
            .collect();
        let exit = i32::from(count <= fails);
        verifier_output(turn, n, rows, vec![observed("cargo test", exit, "out")])
    })
}

#[tokio::test]
async fn a_tasks_own_failing_check_goes_back_to_its_thread_then_integrates() {
    let checklist = json!([{"title":"Tests pass","kind":"command","command":"cargo test"}]);
    let executor = checklist_executor(plan(checklist, true, json!({})), failing_first(1));
    let (svc, id, fs) = start_checklist_run(executor.clone(), json!({})).await;
    let done = until(&svc, &id, RunStatus::Completed).await;
    let check = &done.checks[0];
    // Failed, then passed on the task's copy; then verified again on the integrated tree.
    assert_eq!(rounds(check), [(0, false), (0, true), (1, true)]);
    assert_eq!((check.status, check.attempts), (CheckStatus::Passed, 1));
    assert_eq!(done.tasks.len(), 1, "no fix task was needed");
    assert_eq!(done.tasks[0].status, TaskStatus::Done);
    let calls = executor.calls.lock().unwrap();
    let build = calls
        .iter()
        .find(|t| t.role == AgentRole::Implementer)
        .unwrap();
    let fix = calls
        .iter()
        .find(|t| t.prompt.contains(IS_OWN_FIX))
        .unwrap();
    assert_eq!(fix.role, AgentRole::Implementer);
    assert_eq!(fix.cwd, build.cwd, "the same worktree");
    assert!(fix.thread.is_some(), "the same thread");
    assert!(fix.prompt.contains("Tests pass") && fix.prompt.contains("exit 1"));
    // Both turns' work was integrated once, after the checks passed.
    let text = landed(fs.path().join("repo/a.txt")).unwrap();
    assert_eq!(text.matches("work").count(), 2, "{text}");
}

#[tokio::test]
async fn a_skip_during_the_tasks_own_fix_turn_holds() {
    let checklist = json!([{"title":"Tests pass","kind":"command","command":"cargo test"}]);
    let executor = checklist_executor(plan(checklist, true, json!({})), failing_first(1));
    // Blueprint, coverage, Build, verification, then the own-check fix waits.
    *executor.hold.lock().unwrap() = Some(5);
    let (svc, id, fs) = start_checklist_run(executor.clone(), json!({})).await;
    let task = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let snap = svc.snapshot(&id).await.unwrap();
            if executor.calls.lock().unwrap().len() >= 5
                && snap.tasks.first().map(|t| t.status) == Some(TaskStatus::NeedsFixes)
            {
                return snap.tasks[0].id.clone();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        executor.calls.lock().unwrap()[4]
            .prompt
            .contains(IS_OWN_FIX)
    );
    svc.update_task(
        &id,
        &task,
        UpdateFlowTaskReq {
            status: Some(TaskStatus::Skipped),
            review_notes: None,
            skill_checks: None,
        },
    )
    .await
    .unwrap();
    executor.release.notify_one();
    let done = until(&svc, &id, RunStatus::Completed).await;
    assert_eq!(done.tasks[0].status, TaskStatus::Skipped);
    let text = std::fs::read_to_string(fs.path().join("repo/a.txt")).unwrap();
    assert!(
        !text.contains("work"),
        "the skipped work was integrated: {text}"
    );
}

#[tokio::test]
async fn a_retry_after_an_unowned_write_verifies_the_new_attempt() {
    let checklist = json!([{"title":"Tests pass","kind":"command","command":"cargo test"}]);
    let inner = checklist_executor(plan(checklist, true, json!({})), failing_first(1));
    let strayed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let script = inner.clone();
    let executor = OutputExecutor::new(move |turn, n| {
        // The first own-check fix also edits a file the task does not own.
        if turn.prompt.contains(IS_OWN_FIX)
            && !strayed.swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            std::fs::write(turn.cwd.join(".npmrc"), "stray\n").unwrap();
        }
        (script.script)(turn, n)
    });
    let (svc, id, _fs) = start_checklist_run(executor.clone(), json!({})).await;
    let verifies = || {
        let calls = executor.calls.lock().unwrap();
        calls
            .iter()
            .filter(|t| t.prompt.contains(IS_VERIFY))
            .count()
    };
    let question = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if let Some(q) = svc.snapshot(&id).await.unwrap().questions.first() {
                return q.id.clone();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let before = verifies();
    let retry = AnswerFlowQuestionReq {
        answer: "Retry the task without it".into(),
        dismiss: false,
    };
    svc.answer(&id, &question, "u", retry).await.unwrap();
    let done = until(&svc, &id, RunStatus::Completed).await;
    assert_eq!(done.tasks[0].status, TaskStatus::Done);
    // The new attempt was verified on its own copy (a third round-0 entry),
    // not passed on the discarded attempt's records.
    assert_eq!(
        rounds(&done.checks[0]),
        [(0, false), (0, true), (0, true), (1, true)]
    );
    assert!(verifies() > before);
}

#[tokio::test]
async fn each_task_verification_keeps_its_own_evidence_files() {
    let checklist = json!([{"title":"Settings shows the toggle","kind":"ui"}]);
    // The same file name each time: failed, then passed on the task's copy,
    // then passed again in Verify.
    let executor = checklist_executor(
        plan(checklist, true, json!({})),
        Arc::new(|turn, n, ids, count| {
            let dir = turn.cwd.join(".otto-flow-evidence").join(&ids[0]);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("shot.png"), format!("shot {count}")).unwrap();
            let rows = vec![json!({"id":ids[0],"passed":count > 1,"files":["shot.png"]})];
            verifier_output(turn, n, rows, Vec::new())
        }),
    );
    let (svc, id, _fs) = start_checklist_run(executor, json!({})).await;
    let done = until(&svc, &id, RunStatus::Completed).await;
    let check = &done.checks[0];
    assert_eq!(rounds(check), [(0, false), (0, true), (1, true)]);
    for (e, want) in check.evidence.iter().zip(["shot 1", "shot 2", "shot 3"]) {
        let name = &e.files[0];
        let (bytes, _) = svc
            .evidence_file(&id, &check.id, e.round, name)
            .await
            .unwrap();
        assert_eq!(bytes, want.as_bytes(), "{name}");
    }
    assert_ne!(check.evidence[0].files, check.evidence[1].files);
    assert_eq!(check.evidence[2].files, ["shot.png"]);
}

#[tokio::test]
async fn a_task_out_of_attempts_integrates_and_verify_takes_over() {
    let checklist = json!([{"title":"Tests pass","kind":"command","command":"cargo test"}]);
    let executor = checklist_executor(plan(checklist, true, json!({})), failing_first(3));
    let (svc, id, fs) = start_checklist_run(executor.clone(), json!({})).await;
    let done = until(&svc, &id, RunStatus::Completed).await;
    let check = &done.checks[0];
    assert_eq!(
        rounds(check),
        [(0, false), (0, false), (0, false), (1, true)]
    );
    assert_eq!(check.attempts, 1);
    // Integrated as it stood; Verify checked the integrated tree before any fix task.
    assert_eq!(done.tasks.len(), 1);
    assert_eq!(done.tasks[0].status, TaskStatus::Done);
    let notes = done.tasks[0].review_notes.as_deref().unwrap();
    assert!(
        notes.contains("still failed when it was merged: Tests pass"),
        "{notes}"
    );
    let text = landed(fs.path().join("repo/a.txt")).unwrap();
    assert_eq!(text.matches("work").count(), 3, "{text}");
    let calls = executor.calls.lock().unwrap();
    let fixes = calls
        .iter()
        .filter(|t| t.prompt.contains(IS_OWN_FIX))
        .count();
    assert_eq!(fixes, 2);
}

#[tokio::test]
async fn a_check_linked_to_two_tasks_waits_for_verify() {
    let blueprint = json!({"summary":"blueprint","checklist":[
            {"title":"Tests pass","kind":"command","command":"cargo test"}],
        "tasks":[{"title":"A","owned_files":["a.txt"],"checks":["0"]},
            {"title":"B","owned_files":["b.txt"],"checks":["0"]}]});
    let executor = checklist_executor(blueprint, failing_first(0));
    let (svc, id, _fs) = start_checklist_run(executor.clone(), json!({})).await;
    let done = until(&svc, &id, RunStatus::Completed).await;
    assert_eq!(done.checks[0].task_ids.len(), 2);
    assert_eq!(rounds(&done.checks[0]), [(1, true)]);
}

#[tokio::test]
async fn checks_sharing_a_command_are_verified_in_one_turn() {
    // 13 checks name `cargo test` between two `docs` checks: over one batch.
    let mut checks = vec![json!({"title":"Docs build","kind":"command","command":"docs"})];
    for i in 0..13 {
        checks.push(json!({"title":format!("Case {i}"),"kind":"command","command":"cargo test"}));
    }
    checks.push(json!({"title":"Docs link","kind":"command","command":" docs "}));
    let executor = checklist_executor(
        plan(json!(checks), false, json!({})),
        Arc::new(|turn, n, ids, _| {
            let rows = ids
                .iter()
                .map(|id| json!({"id":id,"passed":true}))
                .collect();
            let ran = vec![observed("cargo test", 0, "ok"), observed("docs", 0, "ok")];
            verifier_output(turn, n, rows, ran)
        }),
    );
    let (svc, id, _fs) = start_checklist_run(executor.clone(), json!({})).await;
    let done = until(&svc, &id, RunStatus::Completed).await;
    assert!(done.checks.iter().all(|c| c.status == CheckStatus::Passed));
    let calls = executor.calls.lock().unwrap();
    let turns: Vec<Vec<String>> = calls
        .iter()
        .filter(|t| t.prompt.contains(IS_VERIFY))
        .map(|t| verifier_ids(&t.prompt))
        .collect();
    let named = |command: &str| -> Vec<&String> {
        done.checks
            .iter()
            .filter(|c| c.command.as_deref().map(str::trim) == Some(command))
            .map(|c| &c.id)
            .collect()
    };
    for command in ["cargo test", "docs"] {
        let ids = named(command);
        let with: Vec<_> = turns
            .iter()
            .filter(|t| ids.iter().any(|id| t.contains(id)))
            .collect();
        assert_eq!(with.len(), 1, "{command} ran in {} turns", with.len());
        assert!(ids.iter().all(|id| with[0].contains(id)));
    }
}

#[tokio::test]
async fn a_flagged_test_the_task_added_is_not_run_with_the_change_reverted() {
    let how = format!("Run it. {}", super::tasks::REVERT_CHECK);
    let checklist = json!([{"title":"New case passes","kind":"command","priority":"high",
        "command":"pytest tests/test_new.py","how":how}]);
    // Run on the base tree, the missing file would fail it: a false "yes".
    let executor = checklist_executor(
        plan(checklist, true, json!({})),
        Arc::new(|turn, n, ids, count| {
            let rows = ids
                .iter()
                .map(|id| json!({"id":id,"passed":true}))
                .collect();
            let exit = i32::from(count == 2);
            let ran = observed("pytest tests/test_new.py", exit, "out");
            verifier_output(turn, n, rows, vec![ran])
        }),
    );
    let (svc, id, _fs) = start_checklist_run(executor.clone(), json!({})).await;
    let done = until(&svc, &id, RunStatus::Completed).await;
    let summary = &done.checks[0].evidence[1].summary;
    assert!(summary.contains("Not applicable"), "{summary}");
    assert!(!summary.contains(": yes"), "{summary}");
}

#[tokio::test]
async fn a_flagged_test_is_confirmed_to_fail_with_the_change_reverted() {
    let how = format!("Run it. {}", super::tasks::REVERT_CHECK);
    let checklist = json!([{"title":"Tests pass","kind":"command","priority":"high",
        "command":"cargo test","how":how}]);
    // The task's copy passes; the reverted copy fails; Verify passes.
    let executor = checklist_executor(
        plan(checklist, true, json!({})),
        Arc::new(|turn, n, ids, count| {
            let rows = ids
                .iter()
                .map(|id| json!({"id":id,"passed":true}))
                .collect();
            let exit = i32::from(count == 2);
            verifier_output(turn, n, rows, vec![observed("cargo test", exit, "out")])
        }),
    );
    let (svc, id, _fs) = start_checklist_run(executor.clone(), json!({})).await;
    let done = until(&svc, &id, RunStatus::Completed).await;
    let check = &done.checks[0];
    assert_eq!(rounds(check), [(0, true), (0, true), (1, true)]);
    assert!(
        check.evidence[1]
            .summary
            .starts_with("Fails without the change: yes"),
        "{}",
        check.evidence[1].summary
    );
    // The reverted copy was the task's base: the build's line is not there.
    let calls = executor.calls.lock().unwrap();
    let verifies: Vec<_> = calls
        .iter()
        .filter(|t| t.prompt.contains(IS_VERIFY))
        .collect();
    let base = std::fs::read_to_string(verifies[1].cwd.join("a.txt")).ok();
    assert!(base.is_none_or(|t| !t.contains("work")));
}

#[tokio::test]
async fn a_restart_mid_task_verification_counts_it_once() {
    let checklist = json!([{"title":"Tests pass","kind":"command","command":"cargo test"}]);
    let blueprint = plan(checklist, true, json!({}));
    let before = checklist_executor(blueprint.clone(), failing_first(0));
    // Blueprint, coverage, Build, then the task's verification never returns.
    *before.hold.lock().unwrap() = Some(4);
    let (svc, id, fs) = start_checklist_run(before.clone(), json!({})).await;
    tokio::time::timeout(Duration::from_secs(10), async {
        while before.calls.lock().unwrap().len() < 4 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(before.calls.lock().unwrap()[3].prompt.contains(IS_VERIFY));
    let (events, _) = broadcast::channel(512);
    let after = checklist_executor(blueprint, failing_first(0));
    let restarted = FlowsService::with_executor(
        svc.store.pool.clone(),
        events,
        after.clone(),
        fs.path().join("worktrees"),
    );
    restarted.initialize().await.unwrap();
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
    let done = until(&restarted, &id, RunStatus::Completed).await;
    let check = &done.checks[0];
    assert_eq!(rounds(check), [(0, true), (1, true)]);
    assert_eq!(check.attempts, 1);
    let calls = after.calls.lock().unwrap();
    assert!(
        calls.iter().all(|t| t.role != AgentRole::Implementer),
        "the build was not redone"
    );
}

#[tokio::test]
async fn a_restart_mid_round_keeps_evidence_and_counts_the_round_once() {
    let checklist = json!([{"title":"Tests pass","kind":"command","command":"cargo test"}]);
    let script: Arc<VerifyScript> = Arc::new(|turn, n, ids, count| {
        let rows = vec![json!({"id":ids[0],"passed":true,"command":"cargo test"})];
        let exit = i32::from(count == 1);
        verifier_output(turn, n, rows, vec![observed("cargo test", exit, "out")])
    });
    let blueprint = plan(checklist, false, json!({}));
    let before = checklist_executor(blueprint.clone(), script.clone());
    // Blueprint, coverage, Build, round 1 (fails), the fix, then round 2 never returns.
    *before.hold.lock().unwrap() = Some(6);
    let (svc, id, fs) = start_checklist_run(before.clone(), json!({})).await;
    tokio::time::timeout(Duration::from_secs(10), async {
        while before.calls.lock().unwrap().len() < 6 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(before.calls.lock().unwrap()[5].prompt.contains(IS_VERIFY));
    // A new daemon on the same database and folders.
    let (events, _) = broadcast::channel(512);
    let after = checklist_executor(
        blueprint,
        Arc::new(move |turn, n, ids, _| script(turn, n, ids, 2)),
    );
    let restarted = FlowsService::with_executor(
        svc.store.pool.clone(),
        events,
        after.clone(),
        fs.path().join("worktrees"),
    );
    restarted.initialize().await.unwrap();
    let parked = restarted.snapshot(&id).await.unwrap();
    assert_eq!(parked.run.status, RunStatus::Paused);
    assert_eq!(parked.checks[0].attempts, 1);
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
    let done = until(&restarted, &id, RunStatus::Completed).await;
    let check = &done.checks[0];
    assert_eq!((check.status, check.attempts), (CheckStatus::Passed, 2));
    let rounds: Vec<_> = check.evidence.iter().map(|e| (e.round, e.passed)).collect();
    assert_eq!(rounds, [(1, false), (2, true)]);
    assert_eq!(
        done.tasks
            .iter()
            .filter(|t| t.title.starts_with("Fix the failing"))
            .count(),
        1
    );
    // Round 1 was not verified again, and its fix not rebuilt.
    let calls = after.calls.lock().unwrap();
    assert_eq!(
        calls
            .iter()
            .filter(|t| t.prompt.contains(IS_VERIFY))
            .count(),
        1
    );
    assert_eq!(
        calls.iter().filter(|t| t.role == AgentRole::Fixer).count(),
        0
    );
}

/// The checks a verifier turn was asked about, with their kinds.
fn verifier_rows(prompt: &str) -> Vec<(String, String)> {
    let Some(at) = prompt.find("Checks: [") else {
        return Vec::new();
    };
    let rows: Vec<Value> = serde_json::Deserializer::from_str(&prompt[at + 8..])
        .into_iter()
        .next()
        .and_then(|row: serde_json::Result<Vec<Value>>| row.ok())
        .unwrap_or_default();
    rows.iter()
        .map(|r| {
            (
                r["id"].as_str().unwrap_or_default().into(),
                r["kind"].as_str().unwrap_or_default().into(),
            )
        })
        .collect()
}

/// Blueprint, Build, Verify, Review, Fix loop and Summary on a fixture
/// repository, under `executor`.
async fn start_review_run(
    executor: Arc<OutputExecutor>,
    patch: Value,
) -> (Arc<FlowsService>, Id, tempfile::TempDir) {
    let (svc, _, fs) = setup(executor).await;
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
                    step("verify", StepKind::VerifyGate),
                    step("review", StepKind::FullReview),
                    step("fix", StepKind::FixLoop),
                    step("summary", StepKind::FinalSummary),
                ],
                patch,
            ),
        )
        .await
        .unwrap();
    (svc, run.run.id, fs)
}

/// Lens reviewers report `finding` in round 1 only; skeptics confirm new
/// claims and, after a fix, `after_fix` (`reverified` or `verified`).
fn reviewer_reply(
    turn: &FlowTurn,
    n: usize,
    finding: &Value,
    after_fix: &str,
) -> Option<AgentOutput> {
    let reply = match turn.role {
        AgentRole::LensReviewer if turn.label.contains("lens-1-") => json!({"findings":[finding]}),
        AgentRole::LensReviewer => json!({"summary":"delta checked","findings":[]}),
        AgentRole::Skeptic if turn.prompt.contains("Independently validate") => {
            let rows: Vec<_> = extract_skeptic_findings(&turn.prompt)
                .iter()
                .map(|f| {
                    let status = if f["status"] == "fixed" {
                        after_fix
                    } else {
                        "verified"
                    };
                    json!({"id":f["id"],"status":status,"note":"a.txt:1 shows it"})
                })
                .collect();
            json!({"verifications":rows})
        }
        AgentRole::TaskReviewer => json!({"approved":true,"summary":"looks right"}),
        _ => return None,
    };
    Some(turn_output(turn, n, reply.to_string()))
}

#[tokio::test]
async fn review_on_a_checklist_run_uses_the_chosen_lenses_and_rechecks_fixes() {
    let checklist = json!([
        {"title":"Tests pass","kind":"command","priority":"high","command":"cargo test"},
        {"title":"a.txt keeps its header","kind":"inspect","priority":"low"},
    ]);
    let blueprint = plan(checklist, false, json!({"lenses":["security"]}));
    let finding = json!({"lens":"security","severity":"major","title":"Unsafe write","file_path":"a.txt",
        "line_start":1,"claim":"Writes without a check","evidence":"a.txt:1"});
    // Per check kind: the verifications that fail.
    let calls: Arc<Mutex<std::collections::HashMap<String, usize>>> = Arc::default();
    let seen = calls.clone();
    let executor = checklist_executor(
        blueprint,
        Arc::new(move |turn, n, _, _| {
            let mut counts = seen.lock().unwrap();
            let mut rows = Vec::new();
            let mut ran = Vec::new();
            for (id, kind) in verifier_rows(&turn.prompt) {
                let count = {
                    let c = counts.entry(kind.clone()).or_default();
                    *c += 1;
                    *c
                };
                if kind == "command" {
                    // The review fix breaks the tests once (its 2nd verification).
                    ran.push(observed("cargo test", i32::from(count == 2), "test output"));
                    rows.push(json!({"id":id,"passed":true,"command":"cargo test"}));
                } else {
                    // The closing verification finds a regression once.
                    rows.push(json!({"id":id,"passed":count != 3,"evidence":"a.txt:1 holds it"}));
                }
            }
            verifier_output(turn, n, rows, ran)
        }),
    );
    let reviewer = OutputExecutor::new({
        let inner = executor.clone();
        let finding = finding.clone();
        move |turn, n| {
            reviewer_reply(turn, n, &finding, "reverified")
                .unwrap_or_else(|| (inner.script)(turn, n))
        }
    });
    let (svc, id, _fs) = start_review_run(
        reviewer.clone(),
        json!({"review_fix_iterations":1,"require_build_gate_before_review":true,
            "review_lenses":["correctness","security","usability"]}),
    )
    .await;
    let done = until(&svc, &id, RunStatus::Completed).await;
    let turns = reviewer.calls.lock().unwrap().clone();
    // The plan's lenses replace the preset's, and no old build gate runs.
    let lenses: Vec<_> = turns.iter().filter_map(|t| t.lens.clone()).collect();
    assert_eq!(lenses, ["security", "security"]);
    assert!(!turns.iter().any(|t| t.prompt.contains("BUILD & TEST GATE")));
    // The broken command check is verified and fixed before the delta review.
    let at = |pred: &dyn Fn(&FlowTurn) -> bool| turns.iter().position(pred).unwrap();
    let review_fix = at(&|t| t.role == AgentRole::Fixer);
    let check_fix = at(&|t| {
        t.role == AgentRole::Fixer && t.prompt.contains("Make this check pass: Tests pass")
    });
    let delta = at(&|t| t.label.contains("lens-2-"));
    assert!(
        review_fix < check_fix && check_fix < delta,
        "{review_fix} {check_fix} {delta}"
    );
    // The review's fixer is told which approved checks it must not break.
    let told = &turns[review_fix].prompt;
    assert!(
        told.contains("they must still pass after your fix")
            && told.contains("- Tests pass: `cargo test`")
            && told.contains("- a.txt keeps its header"),
        "{told}"
    );
    let command = &done.checks[0];
    let rounds: Vec<_> = command.evidence.iter().map(|e| e.passed).collect();
    assert_eq!(command.status, CheckStatus::Passed);
    assert!(rounds.ends_with(&[false, true, true]), "{rounds:?}");
    // The closing verification caught the inspect regression; its fix got a
    // per-task review and the check passed again.
    let inspect = &done.checks[1];
    assert_eq!(inspect.status, CheckStatus::Passed);
    assert_eq!(
        inspect
            .evidence
            .iter()
            .map(|e| e.passed)
            .collect::<Vec<_>>(),
        [true, false, true]
    );
    let closing_fix = done
        .tasks
        .iter()
        .find(|t| {
            t.description
                .contains("Make this check pass: a.txt keeps its header")
        })
        .unwrap();
    assert_eq!(closing_fix.status, TaskStatus::Done);
    assert!(
        turns
            .iter()
            .any(|t| t.role == AgentRole::TaskReviewer
                && t.task_id.as_ref() == Some(&closing_fix.id))
    );
    assert!(
        done.findings
            .iter()
            .any(|f| f.status == FindingStatus::Reverified)
    );
    assert!(done.questions.is_empty());
}

#[tokio::test]
async fn a_blocker_left_after_the_rounds_asks_the_person_fix_more_or_accept() {
    let finding = json!({"lens":"correctness","severity":"blocker","title":"Lost update",
        "file_path":"a.txt","line_start":2,"claim":"Overwrites the value","evidence":"a.txt:2"});
    let executor = OutputExecutor::new(move |turn, n| {
        reviewer_reply(turn, n, &finding, "verified").unwrap_or_else(|| match turn.role {
            AgentRole::Fixer => {
                std::fs::write(turn.cwd.join("a.txt"), format!("fix {n}\n")).unwrap();
                turn_output(turn, n, json!({"summary":"fixed"}).to_string())
            }
            _ => turn_output(turn, n, json!({"summary":"report"}).to_string()),
        })
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let id = svc
        .start(
            "w".into(),
            "u".into(),
            request(
                &repo,
                vec![
                    step("review", StepKind::FullReview),
                    step("fix", StepKind::FixLoop),
                    step("summary", StepKind::FinalSummary),
                ],
                json!({"review_fix_iterations":1,"review_lenses":["correctness"]}),
            ),
        )
        .await
        .unwrap()
        .run
        .id;
    let fixers = || {
        executor
            .calls
            .lock()
            .unwrap()
            .iter()
            .filter(|t| t.role == AgentRole::Fixer)
            .count()
    };
    let answer = |snap: &FlowRunSnapshot, text: &str| {
        let q = snap
            .questions
            .iter()
            .find(|q| q.status == QuestionStatus::Open)
            .unwrap()
            .clone();
        assert!(
            q.blocking
                && q.question.contains("Still blocker")
                && q.question.contains("Lost update")
        );
        assert_eq!(q.options, ["Fix more", "Accept as known issue"]);
        assert!(q.context.contains("a.txt:2"));
        assert!(q.context.ends_with("\nSkeptic: a.txt:1 shows it"));
        let svc = svc.clone();
        let (id, text) = (id.clone(), text.to_string());
        async move {
            svc.answer(
                &id,
                &q.id,
                "u",
                AnswerFlowQuestionReq {
                    answer: text,
                    dismiss: false,
                },
            )
            .await
            .unwrap();
        }
    };
    let asked = until(&svc, &id, RunStatus::WaitingInput).await;
    assert_eq!((asked.questions.len(), fixers()), (1, 1));
    answer(&asked, "Fix more").await;
    // One more fix round, then the person is asked again.
    let again = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let snap = svc.snapshot(&id).await.unwrap();
            if snap.run.status == RunStatus::WaitingInput && snap.questions.len() == 2 {
                return snap;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(fixers(), 2);
    answer(&again, "Accept as known issue").await;
    let done = until(&svc, &id, RunStatus::Completed).await;
    let accepted: Vec<_> = done.findings.iter().filter(|f| f.accepted()).collect();
    assert_eq!(accepted.len(), 1);
    assert_eq!(accepted[0].meta["accepted"]["by"], "u");
    assert_eq!(fixers(), 2);
    let calls = executor.calls.lock().unwrap();
    let summary = calls
        .iter()
        .find(|t| t.role == AgentRole::Summarizer)
        .unwrap();
    assert!(
        summary.prompt.contains("\"known_issue\":true"),
        "{}",
        summary.prompt
    );
    assert!(summary.prompt.contains("Open risks"));
    assert!(
        done.findings
            .iter()
            .any(|f| f.status == FindingStatus::Verified)
    );
}

/// Review fixes own the flow folder and run one after the other: a fix in
/// src/ writes its regression test in test/, the next fix starts from that
/// tree, and the run records exactly the paths the fixers wrote.
#[tokio::test]
async fn review_fixes_run_one_at_a_time_and_may_write_their_tests() {
    let findings = json!([
        {"lens":"correctness","severity":"major","title":"Wrong total","file_path":"src/a.rs",
         "line_start":1,"claim":"sums twice","evidence":"src/a.rs:1"},
        {"lens":"correctness","severity":"major","title":"Weak test","file_path":"test/a_test.rs",
         "line_start":1,"claim":"asserts nothing","evidence":"test/a_test.rs:1"},
    ]);
    let live: Arc<Mutex<Option<PathBuf>>> = Arc::default();
    // What the second fixer found in test/a_test.rs.
    let seen: Arc<Mutex<Option<String>>> = Arc::default();
    let executor = OutputExecutor::new({
        let (live, seen) = (live.clone(), seen.clone());
        move |turn, n| {
            let write = |file: &str, text: &str| {
                let path = turn.cwd.join(file);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, text).unwrap();
            };
            let reply = match turn.role {
                AgentRole::LensReviewer if turn.label.contains("lens-1-") => {
                    json!({"findings":findings})
                }
                AgentRole::Skeptic if turn.prompt.contains("Independently validate") => {
                    let rows: Vec<_> = extract_skeptic_findings(&turn.prompt)
                        .iter()
                        .map(|f| {
                            let status = if f["status"] == "fixed" {
                                "reverified"
                            } else {
                                "verified"
                            };
                            json!({"id":f["id"],"status":status,"note":"checked"})
                        })
                        .collect();
                    json!({"verifications":rows})
                }
                AgentRole::Fixer if turn.prompt.contains("Wrong total") => {
                    assert!(
                        turn.prompt.contains("including its tests"),
                        "{}",
                        turn.prompt
                    );
                    write("src/a.rs", "fn total() {}\n");
                    write("test/a_test.rs", "#[test] fn total() {}\n");
                    // The person edits another file of the checkout meanwhile.
                    let repo = live.lock().unwrap().clone().unwrap();
                    std::fs::write(repo.join("b.txt"), "person edit\n").unwrap();
                    json!({"summary":"Changed src/a.rs and test/a_test.rs."})
                }
                AgentRole::Fixer => {
                    let before = landed(turn.cwd.join("test/a_test.rs")).ok();
                    *seen.lock().unwrap() = before.clone();
                    write(
                        "test/a_test.rs",
                        &format!("{}assert!(true);\n", before.unwrap_or_default()),
                    );
                    // It builds on the person's edit of b.txt.
                    let theirs = landed(turn.cwd.join("b.txt")).unwrap();
                    write("b.txt", &format!("{theirs}fixed\n"));
                    json!({"summary":"Changed test/a_test.rs."})
                }
                _ => json!({"summary":"report","findings":[]}),
            };
            turn_output(turn, n, reply.to_string())
        }
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    *live.lock().unwrap() = Some(repo.clone());
    let id = svc
        .start(
            "w".into(),
            "u".into(),
            request(
                &repo,
                vec![
                    step("review", StepKind::FullReview),
                    step("fix", StepKind::FixLoop),
                    step("summary", StepKind::FinalSummary),
                ],
                json!({"review_fix_iterations":1,"review_lenses":["correctness"],
                    "max_worktrees":2,"max_parallel_agents":2}),
            ),
        )
        .await
        .unwrap()
        .run
        .id;
    let done = until(&svc, &id, RunStatus::Completed).await;
    let fixes: Vec<_> = done
        .tasks
        .iter()
        .map(|t| (t.title.as_str(), t.owned_files.clone(), t.status))
        .collect();
    assert_eq!(
        fixes,
        [
            (
                "Fix review findings in src",
                vec![".".to_string()],
                TaskStatus::Done
            ),
            (
                "Fix review findings in test",
                vec![".".to_string()],
                TaskStatus::Done
            ),
        ]
    );
    assert_eq!(
        seen.lock().unwrap().as_deref(),
        Some("#[test] fn total() {}\n"),
        "the second fix starts from the first one's tree"
    );
    assert_eq!(
        landed(repo.join("test/a_test.rs")).unwrap(),
        "#[test] fn total() {}\nassert!(true);\n"
    );
    assert_eq!(
        landed(repo.join("b.txt")).unwrap(),
        "base\nfixed\n",
        "the branch starts from the last commit, not the person's edit"
    );
    let written: BTreeMap<String, String> = serde_json::from_value(
        svc.store
            .checkpoint(&id, WRITTEN_BLOBS)
            .await
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        written.keys().collect::<Vec<_>>(),
        ["b.txt", "src/a.rs", "test/a_test.rs"]
    );
    // The person edited b.txt in their checkout meanwhile; the branch did not see it.
    let ctx = Arc::new(PrCtx(
        svc,
        Arc::new(AnyRole),
        Mutex::default(),
        Default::default(),
    ));
    let (_, preview) = post_pr(ctx, &id, json!({"dry_run":true})).await;
    assert_eq!(
        preview["files"],
        json!(["b.txt", "src/a.rs", "test/a_test.rs"])
    );
    // The run's own branch never holds the person's edit: nothing blocked.
    assert_eq!(preview["blocked_files"], json!([]));
}

#[tokio::test]
async fn the_summary_compares_measured_metric_checks() {
    let checklist = json!([{"title":"p95 under 40 ms","kind":"metric","command":"bench",
        "metric":{"name":"p95","baseline":61,"target":40,"unit":"ms","direction":"lower"}}]);
    let executor = checklist_executor(
        plan(checklist, true, json!({})),
        Arc::new(|turn, n, ids, _| {
            let rows = vec![json!({"id":ids[0],"passed":true,"command":"bench"})];
            verifier_output(
                turn,
                n,
                rows,
                vec![observed("bench", 0, "OTTO_METRIC p95=38")],
            )
        }),
    );
    let (svc, id, _fs) = start_checklist_run(executor.clone(), json!({})).await;
    let done = until(&svc, &id, RunStatus::Completed).await;
    let rows = done.run.comparison.unwrap();
    assert_eq!(
        json!(rows),
        json!([{"metric":"p95","baseline":61.0,"after":38.0,"delta":-23.0,"improved":true,"unit":"ms"}])
    );
    let calls = executor.calls.lock().unwrap();
    let summary = calls
        .iter()
        .find(|t| t.role == AgentRole::Summarizer)
        .unwrap();
    assert!(
        summary.prompt.contains("p95 under 40 ms")
            && summary.prompt.contains("Skipped or not relevant")
    );
}

async fn git_out(path: &Path, args: &[&str]) -> String {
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
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// A finished run on a fixture repository with a bare `origin` and one
/// local commit the remote lacks; its tasks update `files`.
async fn finished_run_with_remote(
    files: &[&str],
) -> (Arc<FlowsService>, Id, tempfile::TempDir, PathBuf) {
    let tasks: Vec<_> = files
        .iter()
        // A nested file's task owns its folder.
        .map(|f| {
            json!({"title":format!("Update {f}"),"description":format!("update {f}"),
            "owned_files":[f.split('/').next().unwrap()]})
        })
        .collect();
    let blueprint = json!({"summary":"blueprint","goal":"The files say done",
        "checklist":[{"title":"Reads well","kind":"inspect"}],"tasks":tasks});
    let executor = MockFlowExecutor::new(move |turn, _| {
        if turn.role == AgentRole::Planner {
            return blueprint.clone();
        }
        for f in ["a.txt", "user.txt", "docs/a.md"] {
            if turn.role == AgentRole::Implementer && turn.prompt.contains(&format!("update {f}")) {
                let path = turn.cwd.join(f);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, "done by the flow\n").unwrap();
            }
        }
        json!({"summary":"## Goal\nThe files say done."})
    });
    let (svc, _, fs) = setup(executor).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let remote = fs.path().join("remote.git");
    git_out(
        fs.path(),
        &["init", "-q", "--bare", remote.to_str().unwrap()],
    )
    .await;
    for args in [
        vec!["config", "user.name", "Flow Test"],
        vec!["config", "user.email", "flow@example.invalid"],
        vec!["branch", "-M", "main"],
        vec!["remote", "add", "origin", remote.to_str().unwrap()],
        vec!["push", "-q", "origin", "main"],
    ] {
        git_out(&repo, &args).await;
    }
    std::fs::write(repo.join("c.txt"), "ahead\n").unwrap();
    git_out(&repo, &["add", "c.txt"]).await;
    git_out(
        &repo,
        &["commit", "-q", "-m", "Ahead of main", "--only", "c.txt"],
    )
    .await;
    let id = svc
        .start(
            "w".into(),
            "u".into(),
            request(
                &repo,
                vec![
                    step("tasks", StepKind::TaskList),
                    step("implement", StepKind::Implement),
                    step("verify", StepKind::VerifyGate),
                    step("summary", StepKind::FinalSummary),
                ],
                json!({}),
            ),
        )
        .await
        .unwrap()
        .run
        .id;
    until(&svc, &id, RunStatus::Completed).await;
    (svc, id, fs, repo)
}

/// Thread Flows routes whose forge pushes to the fixture's remote; while
/// the flag is set, opening the pull request fails after the push.
struct PrCtx(
    Arc<FlowsService>,
    Arc<dyn otto_core::auth::RoleChecker>,
    Mutex<Vec<otto_core::api::CreatePrReq>>,
    std::sync::atomic::AtomicBool,
);

#[async_trait]
impl crate::FlowsCtx for PrCtx {
    fn flows(&self) -> &Arc<FlowsService> {
        &self.0
    }
    fn roles(&self) -> &Arc<dyn otto_core::auth::RoleChecker> {
        &self.1
    }
    async fn flow_repo(
        &self,
        _: &otto_core::domain::User,
        _: &Path,
    ) -> Result<Option<crate::FlowRepo>> {
        Ok(Some(crate::FlowRepo {
            id: "repo-1".into(),
            name: "fixture".into(),
            default_branch: "main".into(),
        }))
    }
    async fn open_flow_pr(
        &self,
        _: &otto_core::domain::User,
        _: &Id,
        checkout: &Path,
        req: &otto_core::api::CreatePrReq,
        replace: bool,
    ) -> Result<(u64, String)> {
        let lease = if replace { "--force-with-lease" } else { "-q" };
        git_out(
            checkout,
            &["push", "-q", lease, "origin", &req.source_branch],
        )
        .await;
        if self.3.swap(false, std::sync::atomic::Ordering::SeqCst) {
            return Err(Error::Internal("the forge is down".into()));
        }
        self.2.lock().unwrap().push(req.clone());
        Ok((7, "https://forge.invalid/pr/7".into()))
    }
}

struct AnyRole;
impl otto_core::auth::RoleChecker for AnyRole {
    fn check<'a>(
        &'a self,
        _: &'a otto_core::domain::User,
        _: &'a Id,
        _: otto_core::domain::WorkspaceRole,
    ) -> otto_core::auth::BoxFuture<'a, Result<()>> {
        Box::pin(async { Ok(()) })
    }
}

async fn post_pr(ctx: Arc<PrCtx>, id: &str, body: Value) -> (axum::http::StatusCode, Value) {
    use axum::body::{Body, to_bytes};
    use tower::ServiceExt;
    let user = otto_core::domain::User {
        id: "u".into(),
        username: "u".into(),
        display_name: "U".into(),
        is_root: false,
        disabled: false,
        created_at: Utc::now(),
    };
    let person = otto_core::auth::AuthContext::automation(&user, "test");
    let router = crate::api_router(ctx)
        .layer(axum::Extension(otto_core::auth::AuthUser(user)))
        .layer(axum::Extension(person));
    let res = router
        .oneshot(
            axum::http::Request::post(format!("/thread-flows/{id}/pull-request"))
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = res.status();
    let body = to_bytes(res.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

#[tokio::test]
async fn a_pull_request_carries_only_the_runs_changes_and_leaves_the_checkout_alone() {
    let (svc, id, _fs, repo) = finished_run_with_remote(&["a.txt"]).await;
    let ctx = Arc::new(PrCtx(
        svc.clone(),
        Arc::new(AnyRole),
        Mutex::default(),
        Default::default(),
    ));
    let (head, branch, index) = (
        git_out(&repo, &["rev-parse", "HEAD"]).await,
        git_out(&repo, &["rev-parse", "--abbrev-ref", "HEAD"]).await,
        git_out(&repo, &["diff", "--cached", "--name-only"]).await,
    );
    let (status, preview) = post_pr(ctx.clone(), &id, json!({"dry_run":true})).await;
    assert_eq!(status, axum::http::StatusCode::OK, "{preview}");
    assert_eq!(preview["repository"], "fixture");
    assert_eq!(preview["target_branch"], "main");
    assert_eq!(preview["files"], json!(["a.txt"]));
    assert_eq!(preview["blocked_files"], json!([]));
    let ahead = preview["commits_ahead"].as_array().unwrap();
    // The run's own commit(s), then the checkout's commit it started from.
    assert!(
        ahead.len() >= 2
            && ahead
                .last()
                .unwrap()
                .as_str()
                .unwrap()
                .ends_with("Ahead of main")
    );
    let pr_branch = preview["branch"].as_str().unwrap().to_string();
    assert!(pr_branch.starts_with("otto/flow-"), "{pr_branch}");
    // The pull request's head is the run's branch tip.
    assert_eq!(
        preview["head"].as_str().unwrap(),
        git_out(&repo, &["rev-parse", &format!("refs/heads/{pr_branch}")]).await
    );
    // Nothing was sent by the preview.
    assert!(ctx.2.lock().unwrap().is_empty());
    let (status, pr) = post_pr(ctx.clone(), &id, json!({"title":"Say done","draft":true})).await;
    assert_eq!(status, axum::http::StatusCode::CREATED, "{pr}");
    assert_eq!(
        (pr["number"].as_u64(), pr["branch"].as_str()),
        (Some(7), Some(pr_branch.as_str()))
    );
    let sent = ctx.2.lock().unwrap()[0].clone();
    assert_eq!(
        (sent.title.as_str(), sent.target_branch.as_str(), sent.draft),
        ("Say done", "main", Some(true))
    );
    assert!(
        sent.description.contains("The files say done") && !sent.description.contains("Claude")
    );
    // The remote branch is the run's branch: HEAD plus only the run's file.
    let remote = repo.parent().unwrap().join("remote.git");
    let tip = format!("refs/heads/{pr_branch}");
    assert_eq!(
        git_out(&remote, &["rev-parse", &tip]).await,
        preview["head"].as_str().unwrap()
    );
    assert_eq!(
        git_out(&remote, &["diff", "--name-only", &head, &tip]).await,
        "a.txt"
    );
    assert_eq!(
        git_out(&remote, &["show", &format!("{tip}:a.txt")]).await,
        "done by the flow"
    );
    // The person's checkout: same HEAD, branch and index; the run's change
    // still uncommitted; the temporary worktree gone.
    assert_eq!(git_out(&repo, &["rev-parse", "HEAD"]).await, head);
    assert_eq!(
        git_out(&repo, &["rev-parse", "--abbrev-ref", "HEAD"]).await,
        branch
    );
    assert_eq!(
        git_out(&repo, &["diff", "--cached", "--name-only"]).await,
        index
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("a.txt")).unwrap(),
        "base\n"
    );
    for _ in 0..100 {
        if git_out(&repo, &["worktree", "list"]).await.lines().count() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        git_out(&repo, &["worktree", "list"]).await.lines().count(),
        1
    );
    let run = svc.snapshot(&id).await.unwrap().run;
    assert_eq!(run.pull_requests.len(), 1);
    assert_eq!(run.pull_requests[0].url, "https://forge.invalid/pr/7");
    // One pull request per run.
    let (status, _) = post_pr(ctx, &id, json!({})).await;
    assert_eq!(status, axum::http::StatusCode::CONFLICT);
}

/// G-438: two presses at once open one pull request; the other is refused.
#[tokio::test]
async fn two_presses_at_once_open_one_pull_request() {
    let (svc, id, _fs, _repo) = finished_run_with_remote(&["a.txt"]).await;
    let ctx = Arc::new(PrCtx(
        svc.clone(),
        Arc::new(AnyRole),
        Mutex::default(),
        Default::default(),
    ));
    let (a, b) = tokio::join!(
        post_pr(ctx.clone(), &id, json!({"title":"One"})),
        post_pr(ctx.clone(), &id, json!({"title":"One"})),
    );
    let mut results = [a, b];
    results.sort_by_key(|r| r.0);
    assert_eq!(results[0].0, axum::http::StatusCode::CREATED, "{results:?}");
    assert_eq!(
        results[1].0,
        axum::http::StatusCode::CONFLICT,
        "{results:?}"
    );
    assert!(
        results[1]
            .1
            .to_string()
            .contains("already has a pull request"),
        "{results:?}"
    );
    assert_eq!(ctx.2.lock().unwrap().len(), 1, "one forge request");
    assert_eq!(svc.snapshot(&id).await.unwrap().run.pull_requests.len(), 1);
}

#[tokio::test]
async fn a_retry_after_a_failed_pull_request_replaces_the_pushed_branch() {
    let (svc, id, _fs, repo) = finished_run_with_remote(&["a.txt"]).await;
    let fails = std::sync::atomic::AtomicBool::new(true);
    let ctx = Arc::new(PrCtx(
        svc.clone(),
        Arc::new(AnyRole),
        Mutex::default(),
        fails,
    ));
    let (status, _) = post_pr(ctx.clone(), &id, json!({})).await;
    assert_eq!(status, axum::http::StatusCode::INTERNAL_SERVER_ERROR);
    let (status, pr) = post_pr(ctx.clone(), &id, json!({"title":"Second try"})).await;
    assert_eq!(status, axum::http::StatusCode::CREATED, "{pr}");
    let remote = repo.parent().unwrap().join("remote.git");
    let tip = format!("refs/heads/{}", pr["branch"].as_str().unwrap());
    assert_eq!(
        git_out(&remote, &["rev-parse", &tip]).await,
        git_out(&repo, &["rev-parse", &tip]).await
    );
}

#[tokio::test]
async fn a_pull_request_needs_the_previewed_head_and_a_known_target() {
    let (svc, id, _fs, repo) = finished_run_with_remote(&["a.txt"]).await;
    let ctx = Arc::new(PrCtx(
        svc,
        Arc::new(AnyRole),
        Mutex::default(),
        Default::default(),
    ));
    let nope = json!({"dry_run":true,"target_branch":"nope"});
    let (_, missing) = post_pr(ctx.clone(), &id, nope).await;
    assert_eq!(missing["target_missing"], json!(true));
    let (status, _) = post_pr(ctx.clone(), &id, json!({"target_branch":"nope"})).await;
    assert_eq!(status, axum::http::StatusCode::CONFLICT);
    let (_, preview) = post_pr(ctx.clone(), &id, json!({"dry_run":true})).await;
    assert_eq!(preview["target_missing"], json!(false));
    // Someone moves the run's branch after the preview.
    let tip = format!("refs/heads/{}", preview["branch"].as_str().unwrap());
    let tree = git_out(&repo, &["rev-parse", &format!("{tip}^{{tree}}")]).await;
    let moved = git_out(&repo, &["commit-tree", &tree, "-p", &tip, "-m", "Later"]).await;
    git_out(&repo, &["update-ref", &tip, &moved]).await;
    let (status, error) = post_pr(ctx.clone(), &id, json!({"head":preview["head"]})).await;
    assert_eq!(status, axum::http::StatusCode::CONFLICT);
    assert!(
        error["message"].as_str().unwrap().contains("HEAD moved"),
        "{error}"
    );
    assert!(ctx.2.lock().unwrap().is_empty());
}

// ---- Moonshot ------------------------------------------------------------

const IS_REPLAN: &str = "MOONSHOT REPLAN";

/// p95 as the harness measures a checkout: nothing without the harness,
/// 100 ms, 60 with bet A, 70 with bet B, 65 with both, 98 with bet C.
fn p95(cwd: &Path) -> Option<f64> {
    let fast =
        |file: &str| std::fs::read_to_string(cwd.join(file)).is_ok_and(|t| t.contains("fast"));
    cwd.join("bench.txt")
        .exists()
        .then(|| match (fast("a.txt"), fast("b.txt")) {
            (true, true) => 65.0,
            (true, false) => 60.0,
            (false, true) => 70.0,
            _ if fast("c.txt") => 98.0,
            _ => 100.0,
        })
}

fn bet(title: &str, file: &str) -> Value {
    json!({"title":title,"description":"try it","owned_files":[file],
        "bet":{"hypothesis":format!("{file} is the cost"),"expected":2,"cost":"small","kill_if":"under 5%"}})
}

fn moonshot_plan(target: f64, tasks: Value) -> Value {
    json!({"summary":"blueprint","goal":"p95 down","stages":{"review":false},"tasks":tasks,
        "checklist":[{"title":"p95 meets its target","kind":"metric","priority":"high","command":"bench",
            "metric":{"name":"p95","target":target,"unit":"ms","direction":"lower"}}]})
}

/// The verifier measures its checkout with `p95`; builders write "fast"
/// (or the harness) into the file their task title names; replans answer
/// from `replans` in turn, then with no bets.
fn moonshot_executor(blueprint: Value, replans: Vec<Value>) -> Arc<OutputExecutor> {
    let replans = Mutex::new(replans.into_iter());
    OutputExecutor::new(move |turn, n| {
        let ids = verifier_ids(&turn.prompt);
        if turn.prompt.contains(IS_VERIFY) {
            let ran = match p95(&turn.cwd) {
                Some(v) => observed("bench", 0, &format!("OTTO_METRIC p95={v}\n")),
                None => observed("bench", 1, "no harness"),
            };
            let rows = ids
                .iter()
                .map(|id| json!({"id":id,"passed":true,"command":"bench"}))
                .collect();
            return verifier_output(turn, n, rows, vec![ran]);
        }
        if turn.prompt.contains(IS_TRIAGE) {
            let rows: Vec<_> = ids
                .iter()
                .map(|id| json!({"id":id,"why":"the rest is one ledger read","to_fix":"Bet F: cache the read (cost large)","effort":"large","risk":"medium"}))
                .collect();
            return turn_output(
                turn,
                n,
                json!({"summary":"triaged","triage":rows}).to_string(),
            );
        }
        if turn.prompt.contains(IS_REPLAN) {
            let next = replans.lock().unwrap().next().unwrap_or_else(|| json!([]));
            return turn_output(
                turn,
                n,
                json!({"summary":"next bets","tasks":next}).to_string(),
            );
        }
        match turn.role {
            AgentRole::Planner => turn_output(turn, n, blueprint.to_string()),
            AgentRole::Implementer | AgentRole::Fixer => {
                for (title, file) in [
                    ("Harness", "bench.txt"),
                    ("Bet A", "a.txt"),
                    ("Bet B", "b.txt"),
                    ("Bet C", "c.txt"),
                    ("Bet D", "d.txt"),
                    ("Bet E", "e.txt"),
                ] {
                    if turn.prompt.contains(&format!(": {title}\n")) {
                        std::fs::write(turn.cwd.join(file), "fast\n").unwrap();
                    }
                }
                turn_output(turn, n, json!({"summary":"built"}).to_string())
            }
            _ => turn_output(turn, n, json!({"summary":"final report"}).to_string()),
        }
    })
}

async fn start_moonshot(
    executor: Arc<OutputExecutor>,
    harness: bool,
) -> (Arc<FlowsService>, Id, PathBuf, tempfile::TempDir) {
    let (svc, _, fs) = setup(executor).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    if harness {
        tokio::fs::write(repo.join("bench.txt"), "harness\n")
            .await
            .unwrap();
        // Committed: the run's branch starts from the last commit.
        git_out(&repo, &["add", "bench.txt"]).await;
        git_out(
            &repo,
            &[
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@example.invalid",
                "commit",
                "-qm",
                "harness",
                "--only",
                "bench.txt",
            ],
        )
        .await;
    }
    let run = svc
        .start(
            "w".into(),
            "u".into(),
            request(
                &repo,
                vec![
                    step("tasks", StepKind::TaskList),
                    step("implement", StepKind::Implement),
                    step("verify", StepKind::VerifyGate),
                    step("summary", StepKind::FinalSummary),
                ],
                json!({"explore_on_miss":true,"keep_only_measured_wins":true}),
            ),
        )
        .await
        .unwrap();
    (svc, run.run.id, repo, fs)
}

#[test]
fn the_moonshot_preset_explores_and_keeps_only_measured_wins() {
    let preset = crate::presets::builtins()
        .into_iter()
        .find(|p| p.id == "moonshot")
        .unwrap();
    assert_eq!(preset.shortcut.as_deref(), Some("/moonshot"));
    let c = &preset.config;
    assert!(c.explore_on_miss && c.keep_only_measured_wins && !c.read_only);
    assert_eq!((c.min_gain_pct, c.explore_rounds), (5.0, 4));
    assert_eq!(c.steps[1].key, "moonshot_scan");
}

#[tokio::test]
async fn moonshot_bets_are_measured_and_only_combined_wins_are_kept() {
    let blueprint = moonshot_plan(
        50.0,
        json!([{"title":"Harness","owned_files":["bench.txt"]},
            bet("Bet B", "b.txt"), bet("Bet A", "a.txt"), bet("Bet C", "c.txt")]),
    );
    let executor = moonshot_executor(blueprint, Vec::new());
    let (svc, id, repo, _fs) = start_moonshot(executor.clone(), false).await;
    let waiting = until(&svc, &id, RunStatus::WaitingInput).await;
    let task = |title: &str| waiting.tasks.iter().find(|t| t.title == title).unwrap();
    let outcome = |title: &str| {
        let b = task(title).bet.clone().unwrap();
        (task(title).status, b.measured, b.kept)
    };
    assert_eq!(task("Harness").status, TaskStatus::Done);
    assert!(task("Harness").bet.is_none());
    assert_eq!(outcome("Bet A"), (TaskStatus::Done, Some(60.0), Some(true)));
    // B beat the baseline alone, but not the best once applied on top of A.
    assert_eq!(
        outcome("Bet B"),
        (TaskStatus::Skipped, Some(70.0), Some(false))
    );
    let note = &task("Bet B").bet.as_ref().unwrap().note;
    assert!(note.contains("65ms on top of the earlier wins"), "{note}");
    // C is under the minimum gain; its number is kept.
    assert_eq!(
        outcome("Bet C"),
        (TaskStatus::Skipped, Some(98.0), Some(false))
    );
    assert_eq!(task("Bet B").bet.as_ref().unwrap().expected, "2");
    // Only the winner reached the checkout.
    let text = |f: &str| landed(repo.join(f)).unwrap_or_default();
    assert_eq!(
        (text("a.txt"), text("b.txt"), text("c.txt")),
        ("fast\n".into(), "base\n".into(), String::new())
    );
    // The harness ran alone first; the baseline was measured after it, before any bet.
    let calls = executor.calls.lock().unwrap().clone();
    let at = |pred: &dyn Fn(&FlowTurn) -> bool| calls.iter().position(pred).unwrap();
    let harness = at(&|t| t.prompt.contains(": Harness\n"));
    let baseline = at(&|t| t.prompt.contains(IS_VERIFY));
    let first_bet = at(&|t| t.role == AgentRole::Implementer && t.prompt.contains(": Bet "));
    assert!(
        harness < baseline && baseline < first_bet,
        "{harness} {baseline} {first_bet}"
    );
    let target = &waiting.checks[0];
    let m = target.metric.as_ref().unwrap();
    assert_eq!((m.baseline, m.best), (Some(100.0), Some(60.0)));
    assert_eq!(
        (target.status, target.rounds_allowed),
        (CheckStatus::NeedsDecision, 4)
    );
    // The miss went to the planner with the ledger, which offered no more bets.
    let replan = calls.iter().find(|t| t.prompt.contains(IS_REPLAN)).unwrap();
    assert_eq!(replan.role, AgentRole::Planner);
    for part in ["Bet B", "\"measured\":70.0", "Bet C", "\"kept\":false"] {
        assert!(replan.prompt.contains(part), "{part}: {}", replan.prompt);
    }
    let why = &target.triage.as_ref().unwrap().why;
    assert!(
        why.starts_with("Reached 1.67x of the baseline (best 60ms, target 50ms)."),
        "{why}"
    );
}

#[tokio::test]
async fn a_winning_bet_that_cannot_land_is_discarded_not_fatal() {
    // Bet A owns b.txt but writes a.txt: it wins alone and cannot be applied.
    let executor = moonshot_executor(
        moonshot_plan(50.0, json!([bet("Bet A", "b.txt")])),
        Vec::new(),
    );
    let (svc, id, repo, _fs) = start_moonshot(executor, true).await;
    let waiting = until(&svc, &id, RunStatus::WaitingInput).await;
    let task = waiting.tasks.iter().find(|t| t.title == "Bet A").unwrap();
    let bet = task.bet.as_ref().unwrap();
    assert_eq!((task.status, bet.kept), (TaskStatus::Skipped, Some(false)));
    assert!(
        bet.note.starts_with("Discarded: it could not be applied"),
        "{}",
        bet.note
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("a.txt")).unwrap(),
        "base\n"
    );
}

#[tokio::test]
async fn a_moonshot_stops_after_two_flat_rounds_and_the_person_decides() {
    let executor = moonshot_executor(
        moonshot_plan(30.0, json!([bet("Bet A", "a.txt")])),
        vec![
            json!([bet("Bet D", "d.txt")]),
            json!([bet("Bet E", "e.txt")]),
        ],
    );
    let (svc, id, repo, _fs) = start_moonshot(executor.clone(), true).await;
    let replans = || {
        executor
            .calls
            .lock()
            .unwrap()
            .iter()
            .filter(|t| t.prompt.contains(IS_REPLAN))
            .count()
    };
    let waiting = until(&svc, &id, RunStatus::WaitingInput).await;
    let target = &waiting.checks[0];
    // 100 → 60, then two rounds at 60: stopped before its four explore rounds.
    assert_eq!(
        (target.status, target.attempts),
        (CheckStatus::NeedsDecision, 3)
    );
    assert_eq!(replans(), 2);
    for title in ["Bet D", "Bet E"] {
        let t = waiting.tasks.iter().find(|t| t.title == title).unwrap();
        assert_eq!(t.bet.as_ref().unwrap().kept, Some(false));
    }
    assert!(!repo.join("d.txt").exists());
    let triage = target.triage.as_ref().unwrap();
    assert!(triage.why.starts_with("Reached 1.67x"), "{}", triage.why);
    assert!(triage.to_fix.contains("Bet F"));
    let triage_call = executor
        .calls
        .lock()
        .unwrap()
        .iter()
        .find(|t| t.prompt.contains(IS_TRIAGE))
        .unwrap()
        .prompt
        .clone();
    assert!(triage_call.contains("next bets with their costs") && triage_call.contains("Bet E"));
    // Continue: another set of explore rounds, and the planner is asked again.
    let target_id = target.id.clone();
    let check = svc
        .update_check(&id, &target_id, "u", decide(CheckDecisionKind::Fix, ""))
        .await
        .unwrap();
    assert_eq!(check.rounds_allowed, 8);
    tokio::time::timeout(Duration::from_secs(10), async {
        while replans() < 3 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let again = until(&svc, &id, RunStatus::WaitingInput).await;
    assert_eq!(again.checks[0].status, CheckStatus::NeedsDecision);
    // Keep what was won: the summary reports the ledger.
    svc.update_check(
        &id,
        &target_id,
        "u",
        decide(CheckDecisionKind::Skip, "keep the win"),
    )
    .await
    .unwrap();
    let done = until(&svc, &id, RunStatus::Completed).await;
    assert_eq!(done.checks[0].status, CheckStatus::Skipped);
    assert_eq!(landed(repo.join("a.txt")).unwrap(), "fast\n");
    let calls = executor.calls.lock().unwrap();
    let summary = calls
        .iter()
        .find(|t| t.role == AgentRole::Summarizer)
        .unwrap();
    assert!(summary.prompt.contains("Ledger (Moonshot bets"));
    assert!(summary.prompt.contains("Bet D") && summary.prompt.contains("\"multiplier\""));
}

/// Round-1 lens replies: `first` for correctness, a clean scored one for
/// tests; later rounds are clean and unscored. The skeptic confirms every
/// claim and re-verifies every fix.
async fn review_stop_run(first: Value) -> (FlowRunSnapshot, Vec<FlowTurn>) {
    let executor = review_executor(first, None);
    let (svc, _, fs) = setup(executor.clone()).await;
    let run = start_stop_run(&svc, fs.path()).await;
    let end = until(&svc, &run, RunStatus::Completed).await;
    let calls = executor.calls.lock().unwrap().clone();
    (end, calls)
}

async fn start_stop_run(svc: &Arc<FlowsService>, dir: &Path) -> Id {
    let steps = vec![
        step("fix", StepKind::FixLoop),
        step("summary", StepKind::FinalSummary),
    ];
    let config = json!({"review_fix_iterations":3,"review_lenses":["correctness","tests"]});
    svc.start("w".into(), "u".into(), request(dir, steps, config))
        .await
        .unwrap()
        .run
        .id
}

fn review_executor(first: Value, hold_call: Option<usize>) -> Arc<MockFlowExecutor> {
    let mut executor = MockFlowExecutor::new(move |t, _| match t.role {
        AgentRole::LensReviewer if t.label.contains("lens-1-correctness") => first.clone(),
        AgentRole::LensReviewer if t.label.contains("lens-1-") => {
            json!({"findings":[],"score":"9/10","score_note":"tests cover it"})
        }
        AgentRole::LensReviewer => json!({"summary":"delta clean","findings":[]}),
        AgentRole::Skeptic => {
            let verifications: Vec<_> = extract_skeptic_findings(&t.prompt)
                .iter()
                .map(|f| {
                    let status = if f["status"] == "fixed" {
                        "reverified"
                    } else {
                        "verified"
                    };
                    json!({"id": f["id"], "status": status, "note": "checked src/a.rs"})
                })
                .collect();
            json!({"verifications": verifications})
        }
        _ => json!({"summary":"fixed"}),
    });
    Arc::get_mut(&mut executor).unwrap().hold_call = hold_call;
    executor
}

fn roles(calls: &[FlowTurn]) -> Vec<AgentRole> {
    calls.iter().map(|t| t.role).collect()
}

fn one_finding(severity: &str) -> Value {
    json!({"findings":[{"lens":"correctness","severity":severity,"title":"Wrong total",
        "file_path":"src/a.rs","line_start":3,"claim":"sums twice","evidence":"line 3"}]})
}

#[tokio::test]
async fn a_clean_first_review_round_ends_the_review_and_keeps_its_scores() {
    let (end, calls) =
        review_stop_run(json!({"findings":[],"score":9.46,"score_note":"reads right"})).await;
    use AgentRole::*;
    assert_eq!(roles(&calls), [LensReviewer, LensReviewer, Summarizer]);
    assert_eq!(
        end.steps[0].output_summary.as_deref(),
        Some("Stopped after review round 1: no confirmed blocker or major findings.")
    );
    let scores: Vec<_> = end
        .run
        .review_scores
        .iter()
        .map(|s| (s.round, s.lens.as_str(), s.score, s.note.as_str()))
        .collect();
    assert_eq!(
        scores,
        [
            (1, "correctness", Some(9.5), "reads right"),
            (1, "tests", Some(9.0), "tests cover it")
        ]
    );
    let summary = calls.iter().find(|t| t.role == Summarizer).unwrap();
    assert!(summary.prompt.contains("\"note\":\"reads right\""));
}

#[tokio::test]
async fn confirmed_minor_findings_get_one_fix_pass_and_no_second_lens_round() {
    let (end, calls) = review_stop_run(one_finding("minor")).await;
    use AgentRole::*;
    assert_eq!(
        roles(&calls),
        [LensReviewer, LensReviewer, Skeptic, Fixer, Summarizer]
    );
    assert_eq!(end.findings[0].status, FindingStatus::Fixed);
    assert_eq!(
        end.steps[0].output_summary.as_deref(),
        Some(
            "Stopped after review round 1: no confirmed blocker or major findings; minor ones fixed without another round."
        )
    );
}

/// A note, outside what was asked, was once "fixed" and broke 5 approved
/// checks: it is shown to the person and left as it is.
#[tokio::test]
async fn a_confirmed_note_is_never_fixed_by_itself() {
    let (end, calls) = review_stop_run(one_finding("note")).await;
    use AgentRole::*;
    assert_eq!(
        roles(&calls),
        [LensReviewer, LensReviewer, Skeptic, Summarizer]
    );
    assert_eq!(end.findings[0].status, FindingStatus::Verified);
    assert!(end.tasks.is_empty());
}

#[tokio::test]
async fn two_reviewers_saying_the_same_of_one_line_report_one_finding() {
    let said = |lens: &str, severity: &str, title: &str| {
        json!({"findings":[{"lens":lens,"severity":severity,"title":title,"file_path":"README.md",
            "line_start":8,"symbol":format!("README, {lens}"),"claim":title,"evidence":"line 8"}]})
    };
    let executor = MockFlowExecutor::new(move |t, _| match t.role {
        AgentRole::LensReviewer if t.label.contains("lens-1-correctness") => said(
            "correctness",
            "note",
            "README applies the top.js word rule to both commands",
        ),
        AgentRole::LensReviewer if t.label.contains("lens-1-") => said(
            "usability",
            "minor",
            "README word-matching rule reads as covering both commands but is wrong for cli.js",
        ),
        AgentRole::Skeptic => {
            let rows: Vec<_> = (extract_skeptic_findings(&t.prompt).iter())
                .map(|f| json!({"id": f["id"], "status": "verified", "note": "README.md:8"}))
                .collect();
            json!({"verifications": rows})
        }
        _ => json!({"summary":"fixed"}),
    });
    let (svc, _, fs) = setup(executor).await;
    let steps = vec![step("fix", StepKind::FixLoop)];
    let config = json!({"review_fix_iterations":1,"review_lenses":["correctness","usability"]});
    let run = svc
        .start("w".into(), "u".into(), request(fs.path(), steps, config))
        .await
        .unwrap();
    let end = until(&svc, &run.run.id, RunStatus::Completed).await;
    let rows: Vec<_> = (end.findings.iter())
        .map(|f| (f.status, f.severity, f.duplicate_of.is_some()))
        .collect();
    let of = |dup: bool| rows.iter().filter(|r| r.2 == dup).collect::<Vec<_>>();
    assert_eq!((of(true).len(), of(false).len()), (1, 1), "{rows:?}");
    // The one that stands has the graver severity, so it is fixed.
    assert_eq!(
        *of(false)[0],
        (FindingStatus::Fixed, Severity::Minor, false)
    );
}

#[tokio::test]
async fn an_unverified_blocker_left_open_is_asked_about() {
    // No skeptic step and no fix rounds: the blocker stands as reported.
    let executor = review_executor(one_finding("blocker"), None);
    let (svc, _, fs) = setup(executor.clone()).await;
    let mut verify = step("verify", StepKind::VerifyFindings);
    verify.enabled = false;
    let steps = vec![
        verify,
        step("fix", StepKind::FixLoop),
        step("summary", StepKind::FinalSummary),
    ];
    let config = json!({"review_fix_iterations":0,"review_lenses":["correctness"]});
    let run = svc
        .start("w".into(), "u".into(), request(fs.path(), steps, config))
        .await
        .unwrap();
    let asked = until(&svc, &run.run.id, RunStatus::WaitingInput).await;
    assert!(
        asked
            .questions
            .iter()
            .any(|q| q.question.contains("Wrong total")),
        "{:?}",
        asked.questions
    );
}

#[tokio::test]
async fn a_restart_at_the_major_fix_still_runs_the_delta_round() {
    // Lens, lens, skeptic, then the fixer never returns before the restart.
    let before = review_executor(one_finding("major"), Some(4));
    let (svc, _, fs) = setup(before.clone()).await;
    let id = start_stop_run(&svc, fs.path()).await;
    tokio::time::timeout(Duration::from_secs(10), async {
        while before.calls.lock().unwrap().len() < 4 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(before.calls.lock().unwrap()[3].role, AgentRole::Fixer);
    let (events, _) = broadcast::channel(512);
    let after = review_executor(one_finding("major"), None);
    let restarted = FlowsService::with_executor(
        svc.store.pool.clone(),
        events,
        after.clone(),
        fs.path().join("worktrees"),
    );
    restarted.initialize().await.unwrap();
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
    let end = until(&restarted, &id, RunStatus::Completed).await;
    assert_eq!(
        end.steps[0].output_summary.as_deref(),
        Some("Stopped after review round 2: no confirmed blocker or major findings.")
    );
    let calls = after.calls.lock().unwrap();
    assert!(
        calls
            .iter()
            .any(|t| t.role == AgentRole::LensReviewer && t.label.contains("lens-2-")),
        "the delta round ran"
    );
}

#[tokio::test]
async fn a_confirmed_major_gets_a_fix_and_one_delta_round_then_stops() {
    let (end, calls) = review_stop_run(one_finding("major")).await;
    use AgentRole::*;
    assert_eq!(
        roles(&calls),
        [
            LensReviewer,
            LensReviewer,
            Skeptic,
            Fixer,
            LensReviewer,
            LensReviewer,
            Skeptic,
            Summarizer
        ]
    );
    assert_eq!(end.findings[0].status, FindingStatus::Reverified);
    assert_eq!(
        end.steps[0].output_summary.as_deref(),
        Some("Stopped after review round 2: no confirmed blocker or major findings.")
    );
    // The round-1 correctness reply gave no score: none, never invented.
    let scores: Vec<_> = end
        .run
        .review_scores
        .iter()
        .map(|s| (s.round, s.lens.as_str(), s.score))
        .collect();
    assert_eq!(
        scores,
        [
            (1, "correctness", None),
            (1, "tests", Some(9.0)),
            (2, "correctness", None),
            (2, "tests", None)
        ]
    );
}

#[test]
fn review_scores_parse_leniently_and_are_never_invented() {
    use super::review::review_score;
    let score = |v: Value| review_score(Some(&v));
    assert_eq!(score(json!(9.34)), Some(9.3));
    assert_eq!(score(json!("8.5/10")), Some(8.5));
    assert_eq!(score(json!(" 7 ")), Some(7.0));
    for none in [
        json!(11),
        json!(-1),
        json!("great"),
        json!(null),
        json!([9]),
    ] {
        assert_eq!(score(none), None);
    }
    assert_eq!(review_score(None), None);
}

/// The verifier's `otto_run_flow_api_check` call, made by the daemon itself:
/// wraps the scripted executor and, after a verifier turn, runs the api
/// check through `FlowsService::run_api_check` with a stubbed API client.
struct ApiToolExecutor {
    inner: Arc<OutputExecutor>,
    svc: std::sync::OnceLock<Arc<FlowsService>>,
    /// Whether the verifier asks for the run at all.
    calls_tool: bool,
}

#[async_trait]
impl FlowAgentExecutor for ApiToolExecutor {
    async fn resolve(&self, w: &str, a: &FlowRoleAssignment) -> Result<FlowRoleAssignment> {
        self.inner.resolve(w, a).await
    }
    async fn root(&self, run: &ThreadFlowRun) -> Result<Option<Id>> {
        self.inner.root(run).await
    }
    async fn execute(
        &self,
        turn: FlowTurn,
        progress: mpsc::UnboundedSender<AgentProgress>,
        cancel: CancelSignal,
    ) -> Result<AgentOutput> {
        let verify = turn.prompt.contains(IS_VERIFY);
        let output = self.inner.execute(turn.clone(), progress, cancel).await?;
        if verify && self.calls_tool {
            // On its own task, as the tool's HTTP call is: the engine's
            // bookkeeping runs while this turn is still in flight.
            let svc = self.svc.get().unwrap().clone();
            let session = output.session_id.clone();
            let ids = verifier_ids(&turn.prompt);
            tokio::spawn(async move {
                let ctx = ApiCtx::new(svc.clone());
                for id in ids {
                    // The port the daemon chose for this turn.
                    let run = svc.store.run_for_check(&id).await.unwrap();
                    let key = crate::api_checks::api_port_key(&id);
                    let port = svc.store.checkpoint(&run, &key).await.unwrap().unwrap();
                    svc.run_api_check(
                        &*ctx,
                        &flow_user(),
                        session.as_ref(),
                        &id,
                        &format!("http://127.0.0.1:{port}"),
                    )
                    .await
                    .unwrap();
                }
            })
            .await
            .unwrap();
        }
        Ok(output)
    }
    /// Every thread this executor opened belongs to the one run under test.
    async fn flow_run_of(&self, _: &Id) -> Option<Id> {
        let svc = self.svc.get()?;
        Some(
            svc.store
                .runs("w", ListRuns::default())
                .await
                .ok()?
                .first()?
                .id
                .clone(),
        )
    }
}

fn flow_user() -> otto_core::domain::User {
    otto_core::domain::User {
        id: "u".into(),
        username: "u".into(),
        display_name: "U".into(),
        is_root: false,
        disabled: false,
        created_at: Utc::now(),
    }
}

/// A stub API client: a step fails when its request is named `broken`.
/// Each call's collection and the automation id it was handed.
struct ApiCtx(
    Arc<FlowsService>,
    Arc<dyn otto_core::auth::RoleChecker>,
    Mutex<Vec<(String, Option<Id>)>>,
);

impl ApiCtx {
    fn new(svc: Arc<FlowsService>) -> Arc<Self> {
        Arc::new(Self(svc, Arc::new(AnyRole), Mutex::default()))
    }
}

#[async_trait]
impl crate::FlowsCtx for ApiCtx {
    fn flows(&self) -> &Arc<FlowsService> {
        &self.0
    }
    fn roles(&self) -> &Arc<dyn otto_core::auth::RoleChecker> {
        &self.1
    }
    async fn run_api_check(
        &self,
        user: &otto_core::domain::User,
        wid: &Id,
        _: &Id,
        collection: &str,
        _: &str,
        automation_id: Option<&Id>,
        requests: &[CheckRequest],
        _: &str,
    ) -> Result<otto_core::api::ApiAutomationRun> {
        (self.2.lock().unwrap()).push((collection.to_string(), automation_id.cloned()));
        let steps: Vec<_> = requests
            .iter()
            .map(|r| otto_core::api::ApiRunStepResult {
                request_id: format!("req-{}", r.name),
                name: r.name.clone(),
                status: Some(if r.name == "broken" { 500 } else { 200 }),
                duration_ms: 12,
                ok: r.name != "broken",
                assertions: json!([{"desc":"status eq 200","passed":r.name != "broken","actual":200}]),
                error: None,
                response_excerpt: Some("{\"ok\":true}".into()),
            })
            .collect();
        let passed = steps.iter().all(|s| s.ok);
        Ok(otto_core::api::ApiAutomationRun {
            id: "api-run-1".into(),
            workspace_id: wid.clone(),
            automation_id: "automation-1".into(),
            environment_id: None,
            created_by: user.id.clone(),
            status: if passed { "passed" } else { "failed" }.into(),
            created_at: Utc::now().to_rfc3339(),
            finished_at: Some(Utc::now().to_rfc3339()),
            stop_on_failure: false,
            dataset_rows: 1,
            snapshot: json!([]),
            report: otto_core::api::ApiRunResult {
                automation_id: "automation-1".into(),
                steps,
                passed,
            },
            result_rows: vec![0],
            result_ids: vec![],
            error: None,
            steps_total: None,
            steps_passed: None,
        })
    }
}

/// A Blueprint, Build, Verify and Summary run with one api check whose
/// requests are `names`; the verifier claims a pass either way.
async fn api_check_run(names: &[&str], calls_tool: bool) -> (FlowRunSnapshot, tempfile::TempDir) {
    let requests: Vec<_> = names
        .iter()
        .map(|name| {
            json!({"name":name,"url":"{{base_url}}/health",
            "assertions":[{"kind":"status","op":"eq","value":200}]})
        })
        .collect();
    let checklist = json!([{"title":"Health answers","kind":"api","priority":"high",
        "how":"cargo run","requests":requests}]);
    let inner = checklist_executor(
        plan(checklist, true, json!({})),
        Arc::new(|turn, n, ids, _| {
            let rows = ids
                .iter()
                .map(|id| json!({"id":id,"passed":true,"evidence":"all green"}))
                .collect();
            verifier_output(turn, n, rows, Vec::new())
        }),
    );
    let executor = Arc::new(ApiToolExecutor {
        inner,
        svc: std::sync::OnceLock::new(),
        calls_tool,
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    executor.svc.set(svc.clone()).ok();
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let steps = vec![
        step("tasks", StepKind::TaskList),
        step("implement", StepKind::Implement),
        step("verify", StepKind::VerifyGate),
        step("summary", StepKind::FinalSummary),
    ];
    let run = svc
        .start(
            "w".into(),
            "u".into(),
            request(&repo, steps, json!({"verify_fix_rounds":1})),
        )
        .await
        .unwrap();
    let id = run.run.id;
    let snap = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let snap = svc.snapshot(&id).await.unwrap();
            if snap.run.status.terminal() || snap.run.status == RunStatus::WaitingInput {
                return snap;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the run settles");
    (snap, fs)
}

#[tokio::test]
async fn an_api_check_passes_only_on_the_daemons_own_run_of_this_round() {
    let (snap, _fs) = api_check_run(&["health"], true).await;
    let check = &snap.checks[0];
    assert_eq!(check.status, CheckStatus::Passed, "{:?}", check.evidence);
    let evidence = &check.evidence[0];
    assert_eq!(evidence.kind, EvidenceKind::Http);
    let api = evidence
        .api
        .as_ref()
        .expect("the daemon's run is the evidence");
    assert_eq!(
        (api.run_id.as_str(), api.automation_id.as_str()),
        ("api-run-1", "automation-1")
    );
    let port = api.steps[0].url.trim_start_matches("http://127.0.0.1:");
    assert!(port.ends_with("/health") && port != "8080/health", "{port}");
    assert_eq!(api.steps[0].status, Some(200));
    assert_eq!(
        api.steps[0].response_excerpt.as_deref(),
        Some("{\"ok\":true}")
    );
}

#[tokio::test]
async fn an_api_check_claimed_without_a_run_fails() {
    let (snap, _fs) = api_check_run(&["health"], false).await;
    let check = &snap.checks[0];
    assert_ne!(check.status, CheckStatus::Passed);
    assert!(
        check.evidence[0].summary.contains("No API client run"),
        "{}",
        check.evidence[0].summary
    );
    assert!(check.evidence[0].api.is_none());
}

#[tokio::test]
async fn a_failing_assertion_fails_the_api_check_with_its_steps() {
    let (snap, _fs) = api_check_run(&["health", "broken"], true).await;
    assert_eq!(
        snap.run.status,
        RunStatus::WaitingInput,
        "{:?}",
        snap.run.error_message
    );
    let check = &snap.checks[0];
    assert_ne!(check.status, CheckStatus::Passed);
    let evidence = &check.evidence[0];
    assert!(
        evidence.summary.contains("Failed: broken"),
        "{}",
        evidence.summary
    );
    let steps = &evidence.api.as_ref().unwrap().steps;
    assert_eq!((steps[0].ok, steps[1].ok), (true, false));
    assert_eq!(steps[1].assertions[0]["passed"], false);
}

#[tokio::test]
async fn the_api_check_tool_serves_only_the_runs_own_workers_on_loopback() {
    let (svc, id, _fs) = held_run().await;
    let mut req = add_req("Health answers", CheckKind::Api);
    req.command = None;
    req.requests = vec![
        serde_json::from_value(json!({"name":"health","url":"{{base_url}}/health",
            "assertions":[{"kind":"status","op":"eq","value":200}]}))
        .unwrap(),
    ];
    let check = svc.add_check(&id, req).await.unwrap();
    let ctx = ApiCtx::new(svc.clone());
    let call = |session: Option<&'static str>, cid: String, url: &'static str| {
        let (svc, ctx) = (svc.clone(), ctx.clone());
        async move {
            let session = session.map(Id::from);
            svc.run_api_check(&*ctx, &flow_user(), session.as_ref(), &cid, url)
                .await
        }
    };
    // Not a session, and a session that is not one of this run's workers.
    assert!(matches!(
        call(None, check.id.clone(), "http://127.0.0.1:8080").await,
        Err(Error::Forbidden(_))
    ));
    assert!(matches!(
        call(Some("stranger"), check.id.clone(), "http://127.0.0.1:8080").await,
        Err(Error::Forbidden(_))
    ));
    // A worker of another run asking for this run's check.
    let held = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(agent) = svc.snapshot(&id).await.unwrap().agents.first().cloned() {
                return agent;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the held agent");
    let foreign = svc
        .start(
            "w".into(),
            "u".into(),
            request(_fs.path(), vec![step("plan", StepKind::Plan)], json!({})),
        )
        .await
        .unwrap();
    let worker = |run: &Id, session: &str| {
        let mut agent = held.clone();
        agent.id = format!("agent-{session}");
        agent.run_id = run.clone();
        agent.session_id = Some(session.into());
        agent
    };
    let stranger = worker(&foreign.run.id, "foreign-worker");
    svc.store
        .change(&foreign.run.id, |snap, _| {
            snap.agents.push(stranger);
            Ok(())
        })
        .await
        .unwrap();
    assert!(matches!(
        call(
            Some("foreign-worker"),
            check.id.clone(),
            "http://127.0.0.1:8080"
        )
        .await,
        Err(Error::Forbidden(_))
    ));
    // This run's worker: loopback only.
    let own = worker(&id, "own-worker");
    svc.store
        .change(&id, |snap, _| {
            snap.agents.push(own);
            Ok(())
        })
        .await
        .unwrap();
    let remote = call(Some("own-worker"), check.id.clone(), "http://10.0.0.5:8080").await;
    assert!(
        matches!(remote, Err(Error::Invalid(ref m)) if m.contains("loopback")),
        "{remote:?}"
    );
    // Only on the port the daemon chose for the check's verifier turn.
    let unassigned = call(
        Some("own-worker"),
        check.id.clone(),
        "http://127.0.0.1:8080",
    )
    .await;
    assert!(
        matches!(unassigned, Err(Error::Conflict(_))),
        "{unassigned:?}"
    );
    let port_key = crate::api_checks::api_port_key(&check.id);
    svc.store
        .change(&id, |_, out| {
            checkpoint(out, &port_key, 8080);
            Ok(())
        })
        .await
        .unwrap();
    let elsewhere = call(
        Some("own-worker"),
        check.id.clone(),
        "http://127.0.0.1:3000",
    )
    .await;
    assert!(
        matches!(elsewhere, Err(Error::Invalid(ref m)) if m.contains("port 8080")),
        "{elsewhere:?}"
    );
    let ran = call(
        Some("own-worker"),
        check.id.clone(),
        "http://127.0.0.1:8080/",
    )
    .await
    .unwrap();
    assert!(ran.passed);
    assert_eq!(ran.session_id, "own-worker");
    let key = crate::api_checks::api_run_key(&check.id);
    assert!(svc.store.checkpoint(&id, &key).await.unwrap().is_some());
    // Again: the check's own automation by id, in a collection of this run.
    call(
        Some("own-worker"),
        check.id.clone(),
        "http://127.0.0.1:8080",
    )
    .await
    .unwrap();
    let calls = ctx.2.lock().unwrap().clone();
    assert!(calls[0].0.ends_with(&id[id.len() - 6..]), "{calls:?}");
    assert_eq!(calls[0].1, None);
    assert_eq!(calls[1].1.as_deref(), Some("automation-1"));
}

/// Review4 #3: a planned request can't re-aim `{{base_url}}` with userinfo
/// (`{{base_url}}@host`) or by gluing anything but a path, query or
/// fragment onto it.
#[tokio::test]
async fn an_api_check_url_stays_on_base_url() {
    let (svc, id, _fs) = held_run().await;
    let with_url = |url: &str| {
        let mut req = add_req("Health answers", CheckKind::Api);
        req.command = None;
        req.requests = vec![
            serde_json::from_value(json!({"name":"health","url":url,
                "assertions":[{"kind":"status","op":"eq","value":200}]}))
            .unwrap(),
        ];
        req
    };
    for bad in [
        "{{base_url}}@attacker.example/ok",
        "{{base_url}}@127.0.0.1:1/x",
        "{{base_url}}{{next}}/x",
        "{{base_url}}.attacker.example/",
        "{{base_url}}\\@attacker.example/",
    ] {
        assert!(
            matches!(
                svc.add_check(&id, with_url(bad)).await,
                Err(Error::Invalid(_))
            ),
            "{bad}"
        );
    }
    for ok in ["{{base_url}}/path?x=1", "{{base_url}}", "{{base_url}}?q=1"] {
        svc.add_check(&id, with_url(ok)).await.unwrap();
    }
}

/// What a finished own-branch run left at checkout path `path`: the file as
/// committed on the newest `otto/flow-*` branch of its repository (the run
/// never writes the checkout itself). `NotFound` when the branch lacks it.
// Sync on purpose: called inside sync mock scripts and assertions.
#[allow(clippy::disallowed_methods)]
fn landed(path: impl AsRef<Path>) -> std::io::Result<String> {
    let path = path.as_ref();
    let mut root = path.parent().unwrap_or(path);
    while !root.join(".git").exists() {
        root = root.parent().ok_or(std::io::ErrorKind::NotFound)?;
    }
    let git = |args: &[&str]| {
        otto_git_cmd::hardened_std_command()
            .current_dir(root)
            .args(args)
            .output()
    };
    let out = git(&[
        "for-each-ref",
        "--sort=-committerdate",
        "--format=%(refname:short)",
        "--count=1",
        "refs/heads/otto/",
    ])?;
    let branch = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let rel = path
        .strip_prefix(root)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let out = git(&["show", &format!("{branch}:{rel}")])?;
    if !out.status.success() {
        return Err(std::io::ErrorKind::NotFound.into());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[tokio::test]
async fn a_run_from_before_own_branches_parks_when_its_checkout_moves() {
    // Legacy runs integrate into the person's checkout: a moved branch is a
    // pause (Resume once it is back), with the message saying why.
    let fs = tempfile::tempdir().unwrap();
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let head = crate::token_opt::head_ref(&repo).await.unwrap();
    let legacy = Repo {
        root: repo.to_string_lossy().into_owned(),
        baseline: String::new(),
        clean_head: None,
        head_ref: Some(format!("{}\nsomewhere-else", "0".repeat(40))),
        checkout: None,
        branch: None,
        base_branch: None,
        base_sha: None,
        reason: None,
    };
    let error = legacy.check_branch().await.unwrap_err();
    let message = error.public_message();
    assert!(
        message.contains("started before flows worked on their own branch"),
        "{message}"
    );
    assert!(message.contains("somewhere-else"), "{message}");
    let stop = outcome::classify(&error);
    assert_eq!(stop.status, RunStatus::Paused, "{}", stop.reason);
    assert!(
        stop.resume.contains("Switch the checkout back"),
        "{}",
        stop.resume
    );
    // Unmoved, it goes on.
    let same = Repo {
        head_ref: Some(head),
        ..legacy
    };
    same.check_branch().await.unwrap();
}
