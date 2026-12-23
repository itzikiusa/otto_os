//! A stopped run's result, recoverable stops, turn and run budgets, and the
//! question deadline, against a scripted executor with real (short) time.
use super::*;

#[derive(Clone)]
enum Turn {
    Reply(Value),
    /// Work this long, then reply.
    Slow(u64, Value),
    /// Work until the session is stopped, then report the interruption.
    UntilStopped,
    Fail(&'static str),
}

type Script = Box<dyn Fn(&FlowTurn, usize) -> Turn + Send + Sync>;

struct Scripted {
    script: Script,
    calls: Mutex<usize>,
    notes: Mutex<Vec<String>>,
    stopped: tokio::sync::Notify,
}

impl Scripted {
    fn new(script: impl Fn(&FlowTurn, usize) -> Turn + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            script: Box::new(script),
            calls: Mutex::new(0),
            notes: Mutex::new(Vec::new()),
            stopped: tokio::sync::Notify::new(),
        })
    }
}

#[async_trait]
impl FlowAgentExecutor for Scripted {
    async fn resolve(&self, _: &str, a: &FlowRoleAssignment) -> Result<FlowRoleAssignment> {
        Ok(FlowRoleAssignment {
            provider: Some(a.provider.clone().unwrap_or_else(|| "fake".into())),
            model: Some(a.model.clone().unwrap_or_else(|| "flagship".into())),
            effort: a.effort.clone(),
        })
    }

    async fn root(&self, run: &ThreadFlowRun) -> Result<Option<Id>> {
        Ok(Some(
            run.root_session_id.clone().unwrap_or_else(|| "root".into()),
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
            *calls += 1;
            *calls
        };
        let session = format!("worker-{n}");
        let _ = progress.send(AgentProgress::Started(session.clone()));
        let out = |reply: Value| AgentOutput {
            session_id: Some(session.clone()),
            reply: reply.to_string(),
            ..AgentOutput::default()
        };
        match (self.script)(&turn, n) {
            Turn::Reply(v) => Ok(out(v)),
            Turn::Slow(ms, v) => {
                tokio::select! {
                    () = cancel.cancelled() => {}
                    () = tokio::time::sleep(Duration::from_millis(ms)) => {}
                }
                Ok(out(v))
            }
            Turn::UntilStopped => {
                tokio::select! {
                    () = cancel.cancelled() => {}
                    () = self.stopped.notified() => {}
                }
                Ok(AgentOutput {
                    error: Some("canceled".into()),
                    error_class: Some("canceled".into()),
                    ..out(json!({}))
                })
            }
            Turn::Fail(msg) => Ok(AgentOutput {
                error: Some(msg.into()),
                ..out(json!({}))
            }),
        }
    }

    async fn stop(&self, _id: &Id) -> Result<()> {
        self.stopped.notify_waiters();
        Ok(())
    }

    async fn notify_thread(&self, _id: &Id, message: &str) {
        self.notes.lock().unwrap().push(message.into());
    }
}

/// Wait for any of `statuses` (terminal ones included).
async fn settled(svc: &FlowsService, id: &Id, statuses: &[RunStatus]) -> FlowRunSnapshot {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let snap = svc.snapshot(id).await.unwrap();
            if statuses.contains(&snap.run.status) {
                return snap;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("expected flow state")
}

async fn start(
    svc: &Arc<FlowsService>,
    fs: &tempfile::TempDir,
    steps: Vec<FlowStepSpec>,
    patch: Value,
) -> Id {
    svc.start("w".into(), "u".into(), request(fs.path(), steps, patch))
        .await
        .unwrap()
        .run
        .id
}

#[tokio::test]
async fn a_failed_run_always_has_a_result() {
    let exec = Scripted::new(|_, _| Turn::Fail("the provider rejected the request"));
    let (svc, _, fs) = setup(exec).await;
    let id = start(&svc, &fs, vec![step("plan", StepKind::Plan)], json!({})).await;
    let snap = settled(&svc, &id, &[RunStatus::Failed]).await;
    let snap = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let s = svc.snapshot(&id).await.unwrap();
            if s.run.outcome.is_some() {
                return s;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or(snap);
    let outcome = snap.run.outcome.expect("a failed run has a result");
    assert_eq!(outcome.kind, "failed");
    assert!(outcome.reason.contains("provider rejected"));
    assert!(!outcome.next_action.is_empty());
    let summary = snap.run.summary_markdown.expect("never an empty summary");
    assert!(summary.contains("Run failed"), "{summary}");
    assert!(summary.contains("Why it stopped"));
    assert!(summary.contains("Not done"));
}

#[tokio::test]
async fn a_cancelled_run_has_a_result() {
    let exec = Scripted::new(|_, _| Turn::Slow(5_000, json!({"summary": "late"})));
    let (svc, _, fs) = setup(exec).await;
    let id = start(&svc, &fs, vec![step("plan", StepKind::Plan)], json!({})).await;
    until(&svc, &id, RunStatus::Running).await;
    svc.control(
        &id,
        ControlFlowReq {
            action: ControlAction::Cancel,
            reason: None,
            step_key: None,
            adopt_reply: false,
        },
    )
    .await
    .unwrap();
    let snap = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let s = svc.snapshot(&id).await.unwrap();
            if s.run.outcome.is_some() {
                return s;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("a cancelled run gets a result");
    assert_eq!(snap.run.status, RunStatus::Cancelled);
    assert_eq!(snap.run.outcome.unwrap().kind, "cancelled");
    assert!(snap.run.summary_markdown.unwrap().contains("Run cancelled"));
}

#[tokio::test]
async fn a_recoverable_stop_parks_with_what_resume_does() {
    let exec = Scripted::new(|_, _| Turn::Fail("agent stalled after a progress check"));
    let (svc, _, fs) = setup(exec).await;
    let id = start(&svc, &fs, vec![step("plan", StepKind::Plan)], json!({})).await;
    let snap = settled(&svc, &id, &[RunStatus::Paused, RunStatus::Failed]).await;
    assert_eq!(
        snap.run.status,
        RunStatus::Paused,
        "{:?}",
        snap.run.error_message
    );
    let reason = snap.run.error_message.unwrap();
    assert!(reason.contains("Resume"), "{reason}");
}

#[test]
fn stops_are_classified_park_or_fail() {
    use crate::engine::outcome::classify;
    let moved = classify(&Error::Conflict(
        "the caller's Git branch or HEAD changed during this flow".into(),
    ));
    assert_eq!(moved.status, RunStatus::Paused);
    assert!(moved.resume.contains("branch"));
    for parked in [
        "Provider rate limit (Build · x): slow down",
        "agent stalled after a progress check",
        "heavy lock wait timed out",
        "Thread Flow token budget reached",
        "sh: cargo: command not found",
    ] {
        assert_eq!(
            classify(&Error::Upstream(parked.into())).status,
            RunStatus::Paused,
            "{parked}"
        );
    }
    for failed in [
        Error::Invalid("the plan has no metric check".into()),
        Error::NotFound("flow task".into()),
        Error::Internal("Thread Flow worker panicked".into()),
        Error::Conflict("stored steps do not match the flow configuration".into()),
    ] {
        let stop = classify(&failed);
        assert_eq!(stop.status, RunStatus::Failed);
        assert!(stop.resume.is_empty());
    }
    // A missing program is a PATH problem; a missing file or folder is not.
    for tool in [
        "sh: cargo: command not found",
        "failed to spawn `cargo`: No such file or directory (os error 2)",
    ] {
        let stop = classify(&Error::Upstream(tool.into()));
        assert!(stop.resume.contains("PATH"), "{tool}: {}", stop.resume);
    }
    let gone = classify(&Error::Upstream(
        "cd /data/flows/r1/work: No such file or directory".into(),
    ));
    assert_eq!(gone.status, RunStatus::Paused);
    assert!(!gone.resume.contains("PATH"), "{}", gone.resume);
    assert!(gone.resume.contains("missing"), "{}", gone.resume);
}

#[tokio::test]
async fn a_blocking_question_is_auto_answered_after_its_deadline() {
    let exec = Scripted::new(|t, n| {
        if n == 1 {
            Turn::Reply(
                json!({"questions":[{"question":"Which cache size?","options":["64 MiB","128 MiB"]}]}),
            )
        } else {
            assert!(
                t.prompt.contains("64 MiB"),
                "the recommendation is the answer"
            );
            Turn::Reply(json!({"summary":"done"}))
        }
    });
    let (svc, _, fs) = setup(exec).await;
    let id = start(
        &svc,
        &fs,
        vec![step("plan", StepKind::Plan)],
        json!({"question_auto_answer_secs": 1}),
    )
    .await;
    let waiting = until(&svc, &id, RunStatus::WaitingInput).await;
    assert_eq!(waiting.questions[0].recommended.as_deref(), Some("64 MiB"));
    let done = until(&svc, &id, RunStatus::Completed).await;
    let q = &done.questions[0];
    assert_eq!(q.status, QuestionStatus::AnsweredAi);
    assert_eq!(q.answered_by.as_deref(), Some("ai"));
    assert!(q.auto_answer_at.is_some());
    assert!(
        q.answer
            .as_deref()
            .unwrap()
            .contains("you did not answer in 1 min")
    );
}

#[tokio::test]
async fn a_question_that_waives_a_check_waits_for_the_person() {
    let exec = Scripted::new(|_, n| {
        if n == 1 {
            Turn::Reply(
                json!({"questions":[{"question":"Waive the failing unit test check?","options":["yes"]}]}),
            )
        } else {
            Turn::Reply(json!({"summary":"done"}))
        }
    });
    let (svc, _, fs) = setup(exec).await;
    let id = start(
        &svc,
        &fs,
        vec![step("plan", StepKind::Plan)],
        json!({"question_auto_answer_secs": 1}),
    )
    .await;
    until(&svc, &id, RunStatus::WaitingInput).await;
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    let snap = svc.snapshot(&id).await.unwrap();
    assert_eq!(snap.run.status, RunStatus::WaitingInput);
    let q = &snap.questions[0];
    assert_eq!(q.status, QuestionStatus::Open);
    assert!(q.auto_answer_at.is_none());
    assert!(q.context.contains("Waits for you"));
}

#[tokio::test]
async fn a_long_turn_is_told_to_wrap_up_then_to_stop() {
    let exec = Scripted::new(|_, _| Turn::Slow(1_300, json!({"summary":"planned"})));
    let (svc, _, fs) = setup(exec.clone()).await;
    let id = start(
        &svc,
        &fs,
        vec![step("plan", StepKind::Plan)],
        json!({"turn_budgets": {"planner": 1}}),
    )
    .await;
    let done = until(&svc, &id, RunStatus::Completed).await;
    let notes = exec.notes.lock().unwrap().clone();
    assert!(notes.iter().any(|n| n.contains("80%")), "{notes:?}");
    assert!(notes.iter().any(|n| n.contains("Stop now")), "{notes:?}");
    assert_eq!(done.run.metrics.budget_exhausted_agents.len(), 1);
}

#[tokio::test]
async fn an_overrunning_plan_reviewer_is_cut_and_the_plan_proceeds() {
    let exec = Scripted::new(|t, _| match t.role {
        AgentRole::PlanReviewer => Turn::UntilStopped,
        _ => Turn::Reply(json!({"summary":"ok"})),
    });
    let (svc, _, fs) = setup(exec).await;
    let id = start(
        &svc,
        &fs,
        vec![
            step("plan", StepKind::Plan),
            step("plan_review", StepKind::PlanReview),
            step("final", StepKind::FinalSummary),
        ],
        json!({"turn_budgets": {"plan_reviewer": 1}}),
    )
    .await;
    let done = settled(
        &svc,
        &id,
        &[RunStatus::Completed, RunStatus::Failed, RunStatus::Paused],
    )
    .await;
    assert_eq!(
        done.run.status,
        RunStatus::Completed,
        "{:?}",
        done.run.error_message
    );
    let review = done
        .steps
        .iter()
        .find(|s| s.step_key == "plan_review")
        .unwrap();
    assert!(
        review
            .output_summary
            .as_deref()
            .unwrap()
            .contains("plan proceeds without it"),
        "{:?}",
        review.output_summary
    );
}

#[tokio::test]
async fn the_run_budget_parks_the_run_with_its_result() {
    let exec = Scripted::new(|_, _| Turn::Slow(4_000, json!({"summary":"late"})));
    let (svc, _, fs) = setup(exec).await;
    let id = start(
        &svc,
        &fs,
        vec![step("plan", StepKind::Plan)],
        json!({"run_budget_secs": 1}),
    )
    .await;
    let snap = settled(
        &svc,
        &id,
        &[RunStatus::Paused, RunStatus::Failed, RunStatus::Completed],
    )
    .await;
    assert_eq!(snap.run.status, RunStatus::Paused);
    assert!(
        snap.run
            .error_message
            .unwrap()
            .starts_with("Budget reached")
    );
    assert_eq!(snap.run.metrics.budget_hits, 1);
    let snap = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let s = svc.snapshot(&id).await.unwrap();
            if s.run.outcome.is_some() {
                return s;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("a parked run gets a result");
    assert_eq!(snap.run.outcome.unwrap().kind, "budget");
}

/// Waiting on a person is not spent budget: a run that waits many times its
/// wall-time budget on a question finishes once answered.
#[tokio::test]
async fn waiting_on_a_question_does_not_spend_the_run_budget() {
    let exec = Scripted::new(|_, n| {
        if n == 1 {
            Turn::Reply(
                json!({"questions":[{"question":"Which buffer size?","options":["64 MiB","1 GiB"]}]}),
            )
        } else {
            Turn::Reply(json!({"summary":"done"}))
        }
    });
    let (svc, _, fs) = setup(exec).await;
    let id = start(
        &svc,
        &fs,
        vec![step("plan", StepKind::Plan)],
        json!({"run_budget_secs": 1}),
    )
    .await;
    let waiting = until(&svc, &id, RunStatus::WaitingInput).await;
    let q = &waiting.questions[0];
    assert!(q.auto_answer_at.is_none(), "no deadline by default");
    // Ten budgets of waiting.
    tokio::time::sleep(Duration::from_millis(10_200)).await;
    let snap = svc.snapshot(&id).await.unwrap();
    assert_eq!(snap.run.status, RunStatus::WaitingInput);
    assert_eq!(snap.run.metrics.budget_hits, 0);
    assert_eq!(snap.questions[0].status, QuestionStatus::Open);
    svc.answer(
        &id,
        &q.id,
        "u",
        AnswerFlowQuestionReq {
            answer: "64 MiB".into(),
            dismiss: false,
        },
    )
    .await
    .unwrap();
    let done = until(&svc, &id, RunStatus::Completed).await;
    assert_eq!(done.run.metrics.budget_hits, 0);
    assert!(done.run.metrics.wall_secs < 5, "{:?}", done.run.metrics);
}

/// Resume after "Budget reached" grants a full budget from the usage at the
/// hit, however far past the cap the run was.
#[test]
fn each_budget_hit_grants_a_full_budget_from_its_usage() {
    use crate::engine::governor::budget_limits;
    let mut m = FlowRunMetrics::default();
    assert_eq!(budget_limits(&m, 60, 1_000), (60, 1_000));
    // A hit recorded at 600 s and 5 000 tokens.
    m.budget_hits = 1;
    m.budget_base_wall_secs = Some(600);
    m.budget_base_tokens = Some(5_000);
    assert_eq!(budget_limits(&m, 60, 1_000), (660, 6_000));
    // A row parked before the base was recorded keeps "one more per hit".
    let legacy = FlowRunMetrics {
        budget_hits: 2,
        ..FlowRunMetrics::default()
    };
    assert_eq!(budget_limits(&legacy, 60, 1_000), (180, 3_000));
}

#[test]
fn questions_that_weaken_checks_or_reach_outward_wait_for_the_person() {
    use crate::engine::governor::needs_person;
    let q = |question: &str, options: &[&str], recommended: Option<&str>| {
        ThreadFlowQuestion {
        question: question.into(),
        options: options.iter().map(|o| o.to_string()).collect(),
        recommended: recommended.map(Into::into),
        ..serde_json::from_value(json!({
            "id":"q","run_id":"r","question":"","context":"","options":[],"blocking":true,"status":"open",
            "created_at":"2026-01-01T00:00:00Z"
        }))
        .unwrap()
    }
    };
    for (question, options, rec) in [
        (
            "The integration test is flaky. Should I skip it for now?",
            &["Skip it", "Fix it"][..],
            Some("Skip it"),
        ),
        (
            "How do we handle the flaky test?",
            &["Mark it xfail", "Retry"][..],
            None,
        ),
        (
            "How should the failing lint go?",
            &["Fix it", "Disable the rule"][..],
            Some("Fix it"),
        ),
        (
            "The check is noisy.",
            &["Remove the check", "Keep it"][..],
            None,
        ),
        ("Lower the coverage threshold to 70%?", &[][..], None),
        ("Mute the alert?", &[][..], None),
        (
            "Which branch?",
            &["Force-push over it", "New branch"][..],
            None,
        ),
        ("Ship it?", &["Release now"][..], None),
        ("Drop the old table?", &[][..], None),
        ("Use the prod database?", &[][..], None),
        ("Where does the API token go?", &[][..], None),
        ("Delete the snapshot tests?", &[][..], None),
    ] {
        assert!(
            needs_person(&q(question, options, rec)),
            "{question} {options:?}"
        );
    }
    for question in [
        "Which buffer size?",
        "Name the product page component?",
        "Use a dropdown or radio buttons?",
        "Wrap it in a mutex?",
    ] {
        assert!(!needs_person(&q(question, &["A", "B"], None)), "{question}");
    }
}

#[test]
fn depth_defaults_and_quick_shape() {
    use crate::presets::{depth_defaults, shape_for_depth};
    let standard = depth_defaults(FlowDepth::Standard);
    assert_eq!(
        (
            standard.planner,
            standard.plan_reviewer,
            standard.builder,
            standard.verifier,
            standard.reviewer,
            standard.summary
        ),
        (600, 300, 1200, 480, 480, 180)
    );
    assert_eq!(standard.run_secs, 3 * 3600);
    let quick = depth_defaults(FlowDepth::Quick);
    assert_eq!(quick.plan_reviewer, 0);
    assert!(quick.checks_per_task < standard.checks_per_task);
    let mut config = crate::presets::builtins()
        .into_iter()
        .find(|p| p.id == "feature-implementation")
        .unwrap()
        .config;
    assert_eq!(config.turn_budget(AgentRole::Implementer), 1200);
    assert_eq!(
        config.question_deadline_secs(),
        None,
        "a question waits for the person unless the run sets a deadline"
    );
    config.question_auto_answer_secs = Some(0);
    assert_eq!(config.question_deadline_secs(), None);
    config.question_auto_answer_secs = Some(600);
    assert_eq!(config.question_deadline_secs(), Some(600));
    config.question_auto_answer_secs = None;
    config.depth = FlowDepth::Quick;
    config.extra_planners.push(FlowRoleAssignment::default());
    shape_for_depth(&mut config);
    assert!(config.extra_planners.is_empty());
    assert!(config.steps.iter().all(|s| !s.multi_model));
    assert!(
        config
            .steps
            .iter()
            .filter(|s| s.kind == StepKind::PlanReview)
            .all(|s| !s.enabled)
    );
    assert_eq!(config.verify_fix_rounds, 1);
    assert_eq!(config.review_fix_iterations, 1);
    config.delegate_questions_to_ai = true;
    assert_eq!(config.question_deadline_secs(), Some(0));
}

/// A verifier turn's reply passing every check it was handed.
fn pass_all(turn: &FlowTurn) -> Value {
    let checks: Vec<_> = verifier_ids(&turn.prompt)
        .into_iter()
        .map(|id| json!({"id": id, "passed": true, "command": "check", "evidence": "a.txt:1 holds it"}))
        .collect();
    json!({"summary": "verified", "checks": checks})
}

fn two_tasks() -> Value {
    json!({"checklist":[{"title":"Tests pass"}],"tasks":[
        {"title":"A","description":"update A","owned_files":["a.txt"]},
        {"title":"B","description":"update B","owned_files":["b.txt"]}
    ]})
}

#[tokio::test]
async fn a_task_question_holds_only_its_task() {
    let asked = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = asked.clone();
    let exec = Scripted::new(move |turn, _| match turn.role {
        AgentRole::Planner => Turn::Reply(two_tasks()),
        AgentRole::Skeptic => Turn::Reply(pass_all(turn)),
        // The answered turn continues A's thread with only the answer.
        AgentRole::Implementer if turn.prompt.contains("short") => {
            std::fs::write(turn.cwd.join("a.txt"), "worker change\n").unwrap();
            Turn::Reply(json!({"summary":"A done"}))
        }
        AgentRole::Implementer if turn.prompt.contains("a.txt") => {
            if !flag.swap(true, std::sync::atomic::Ordering::SeqCst) {
                return Turn::Reply(
                    json!({"questions":[{"question":"Which wording for A?","options":["short","long"]}]}),
                );
            }
            std::fs::write(turn.cwd.join("a.txt"), "worker change\n").unwrap();
            Turn::Reply(json!({"summary":"A done"}))
        }
        AgentRole::Implementer => {
            std::fs::write(turn.cwd.join("b.txt"), "worker change\n").unwrap();
            Turn::Reply(json!({"summary":"B done"}))
        }
        _ => Turn::Reply(json!({"summary":"done"})),
    });
    let (svc, _, fs) = setup(exec).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let req = request(
        &repo,
        vec![
            step("list", StepKind::TaskList),
            step("implement", StepKind::Implement),
        ],
        json!({"max_worktrees":2,"max_parallel_agents":2}),
    );
    let id = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    // B finishes while A waits on its question; the run never stops for it.
    let snap = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let s = svc.snapshot(&id).await.unwrap();
            let b_done = s
                .tasks
                .iter()
                .any(|t| t.title == "B" && t.status == TaskStatus::Done);
            let a_waits = s
                .tasks
                .iter()
                .any(|t| t.title == "A" && t.status == TaskStatus::NeedsInput);
            if b_done && a_waits {
                return s;
            }
            assert!(!s.run.status.terminal(), "{:?}", s.run.error_message);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("independent work goes on while a task's question is open");
    assert_eq!(snap.run.status, RunStatus::Running);
    let q = snap
        .questions
        .iter()
        .find(|q| q.status == QuestionStatus::Open)
        .unwrap();
    svc.answer(
        &id,
        &q.id,
        "u",
        AnswerFlowQuestionReq {
            answer: "short".into(),
            dismiss: false,
        },
    )
    .await
    .unwrap();
    let done = until(&svc, &id, RunStatus::Completed).await;
    assert!(done.tasks.iter().all(|t| t.status == TaskStatus::Done));
}

#[tokio::test]
async fn an_out_of_budget_builder_is_cut_keeps_its_work_and_gets_a_follow_up() {
    let exec = Scripted::new(|turn, _| match turn.role {
        AgentRole::Planner => Turn::Reply(json!({"checklist":[{"title":"Tests pass"}],"tasks":[
            {"title":"A","description":"update A","owned_files":["a.txt"]}
        ]})),
        AgentRole::Skeptic => Turn::Reply(pass_all(turn)),
        AgentRole::Implementer if turn.prompt.contains("ran out of its turn budget") => {
            Turn::Reply(json!({"summary":"follow-up done"}))
        }
        AgentRole::Implementer => {
            // Works past its budget: the change is on disk, the report never comes.
            std::fs::write(turn.cwd.join("a.txt"), "partial change\n").unwrap();
            Turn::UntilStopped
        }
        _ => Turn::Reply(json!({"summary":"done"})),
    });
    let (svc, _, fs) = setup(exec.clone()).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let req = request(
        &repo,
        vec![
            step("list", StepKind::TaskList),
            step("implement", StepKind::Implement),
        ],
        json!({"turn_budgets": {"builder": 1}}),
    );
    let id = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    let done = settled(
        &svc,
        &id,
        &[RunStatus::Completed, RunStatus::Failed, RunStatus::Paused],
    )
    .await;
    assert_eq!(
        done.run.status,
        RunStatus::Completed,
        "{:?}",
        done.run.error_message
    );
    assert_eq!(
        landed(repo.join("a.txt")).unwrap(),
        "partial change\n",
        "the cut turn's work was kept and integrated on the run's branch"
    );
    assert_eq!(done.tasks.len(), 2, "one follow-up task");
    assert!(done.tasks[1].title.starts_with("Follow-up: "));
    assert_eq!(done.tasks[1].status, TaskStatus::Done);
    assert!(!done.run.metrics.budget_exhausted_agents.is_empty());
    let notes = exec.notes.lock().unwrap().clone();
    assert!(notes.iter().any(|n| n.contains("80%")));
}

#[tokio::test]
async fn an_out_of_budget_fixer_has_its_fix_integrated_before_the_next_review() {
    let reviews = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = reviews.clone();
    let exec = Scripted::new(move |turn, _| match turn.role {
        AgentRole::Planner => Turn::Reply(json!({"checklist":[{"title":"Tests pass"}],"tasks":[
            {"title":"A","description":"update A","owned_files":["a.txt"]}
        ]})),
        AgentRole::Implementer if turn.prompt.contains("ran out of its turn budget") => {
            Turn::Reply(json!({"summary":"nothing left"}))
        }
        AgentRole::Implementer => {
            std::fs::write(turn.cwd.join("a.txt"), "first\n").unwrap();
            Turn::Reply(json!({"summary":"built"}))
        }
        AgentRole::Fixer => {
            std::fs::write(turn.cwd.join("a.txt"), "first\nfixed\n").unwrap();
            Turn::UntilStopped
        }
        AgentRole::TaskReviewer => {
            let mut seen = seen.lock().unwrap();
            seen.push(turn.prompt.clone());
            Turn::Reply(json!({"approved": seen.len() > 1, "summary": "say more"}))
        }
        AgentRole::Skeptic => Turn::Reply(pass_all(turn)),
        _ => Turn::Reply(json!({"summary":"done"})),
    });
    let (svc, _, fs) = setup(exec.clone()).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let req = request(
        &repo,
        vec![
            step("list", StepKind::TaskList),
            step("implement", StepKind::Implement),
            step("review", StepKind::TaskReview),
        ],
        json!({"turn_budgets": {"builder": 1}}),
    );
    let id = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    let ends = [RunStatus::Completed, RunStatus::Failed, RunStatus::Paused];
    let done = settled(&svc, &id, &ends).await;
    let error = &done.run.error_message;
    assert_eq!(done.run.status, RunStatus::Completed, "{error:?}");
    assert_eq!(landed(repo.join("a.txt")).unwrap(), "first\nfixed\n");
    let reviews = reviews.lock().unwrap().clone();
    let changed = reviews[1].split("(git diff --stat):\n").nth(1).unwrap();
    assert!(changed.trim_start().starts_with("a.txt"), "{changed}");
}
