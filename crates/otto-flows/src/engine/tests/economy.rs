//! What agents start from: the common start of their prompts, copies of one
//! shared context, and their own earlier conversation.

use super::*;
use otto_core::economy;

/// The mock with conversations of `peak` tokens, on a provider that copies.
struct Sized {
    inner: Arc<MockFlowExecutor>,
    peak: u64,
    /// A turn that starts as a copy does not come up.
    refuses: bool,
    /// Nor does one that goes on in a thread.
    forgets: bool,
    /// Loses the tree the first attempt started from, once it was reviewed.
    prunes: std::sync::OnceLock<Arc<FlowsService>>,
    mine: &'static str,
}

impl Sized {
    fn new(peak: u64, script: impl Fn(&FlowTurn, usize) -> Value + Send + Sync + 'static) -> Self {
        Self {
            inner: MockFlowExecutor::new(script),
            peak,
            refuses: false,
            forgets: false,
            prunes: std::sync::OnceLock::new(),
            mine: "work",
        }
    }

    fn calls(&self) -> Vec<FlowTurn> {
        self.inner.calls.lock().unwrap().clone()
    }

    fn of(&self, role: AgentRole) -> Vec<FlowTurn> {
        let mut calls = self.calls();
        calls.retain(|t| t.role == role);
        calls
    }
}

#[async_trait]
impl FlowAgentExecutor for Sized {
    async fn resolve(&self, ws: &str, a: &FlowRoleAssignment) -> Result<FlowRoleAssignment> {
        self.inner.resolve(ws, a).await
    }

    async fn check_account(&self, owner: &Id, role: &FlowRoleAssignment) -> Result<()> {
        match role.account() {
            Some(id) if id != self.mine || owner != "u" => {
                Err(Error::Invalid("not one of yours".into()))
            }
            _ => Ok(()),
        }
    }

    async fn root(&self, run: &ThreadFlowRun) -> Result<Option<Id>> {
        self.inner.root(run).await
    }

    async fn copies(&self, _: &FlowRoleAssignment) -> bool {
        true
    }

    async fn execute(
        &self,
        turn: FlowTurn,
        progress: mpsc::UnboundedSender<AgentProgress>,
        cancel: CancelSignal,
    ) -> Result<AgentOutput> {
        let copy = turn.copy_of.is_some();
        let went_on = turn.thread.is_some();
        if let Some(svc) = self
            .prunes
            .get()
            .filter(|_| turn.role == AgentRole::TaskReviewer)
        {
            let write = |snap: &mut FlowRunSnapshot, out: &mut _| {
                for step in &snap.steps {
                    let key = format!("{}:task-{}-0-base", step.id, snap.tasks[0].id);
                    crate::service::checkpoint(out, &key, json!("0".repeat(39) + "1"));
                }
                Ok(())
            };
            svc.store.change(&turn.run.id, write).await?;
        }
        let mut out = self.inner.execute(turn, progress, cancel).await?;
        out.usage.peak_context_tokens = Some(self.peak);
        if (copy && self.refuses) || (went_on && self.forgets) {
            out.error = Some("no such conversation".into());
            out.error_class = Some("spawn".into());
            out.session_id = None;
        }
        Ok(out)
    }
}

fn shared(turn: &FlowTurn) -> (&str, &str) {
    turn.prompt.split_at(turn.shared_len)
}

fn review_steps() -> Vec<FlowStepSpec> {
    vec![step("review", StepKind::FullReview)]
}

async fn reviewed(executor: Arc<Sized>, lenses: &[&str]) -> (Vec<FlowTurn>, FlowRunSnapshot) {
    let (svc, _, fs) = setup(executor.clone()).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let req = request(&repo, review_steps(), json!({"review_lenses": lenses}));
    let run = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    let end = until(&svc, &run, RunStatus::Completed).await;
    (executor.calls(), end)
}

#[tokio::test]
async fn agents_of_a_role_start_with_the_same_bytes_and_what_differs_comes_after() {
    let files = ["user.txt", "b.txt"];
    let executor = Arc::new(Sized::new(6, move |t, _| match t.role {
        AgentRole::Planner => build_review::plan(&files),
        AgentRole::TaskReviewer => json!({"summary": "ok", "approved": true}),
        _ => json!({"summary": "done"}),
    }));
    let (svc, _, fs) = setup(executor.clone()).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let mut steps = build_review::steps();
    steps.push(step("lenses", StepKind::FullReview));
    let req = request(
        &repo,
        steps,
        json!({"review_lenses": ["correctness", "tests"]}),
    );
    let run = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    until(&svc, &run, RunStatus::Completed).await;
    for role in [
        AgentRole::Implementer,
        AgentRole::TaskReviewer,
        AgentRole::LensReviewer,
    ] {
        let turns = executor.of(role);
        assert_eq!(turns.len(), 2, "{role:?}");
        let ((start, own), (other, theirs)) = (shared(&turns[0]), shared(&turns[1]));
        assert_eq!(start, other, "{role:?}");
        assert_ne!(own, theirs);
        assert!(start.starts_with("Otto Thread Flow | "), "{start}");
        assert_eq!(
            start.contains(economy::OUTPUT_RULES),
            role == AgentRole::Implementer
        );
        // A task, a lens or a step would make every start its own.
        for differs in ["update user.txt", "correctness", " | lenses"] {
            assert!(!start.contains(differs), "{role:?}: {differs}");
        }
        assert!(own.trim_start().starts_with("Otto Thread Flow | "), "{own}");
    }
}

#[tokio::test]
async fn every_agent_is_told_from_the_start_how_good_the_work_must_be() {
    // The only task of a repository would have no review of its own.
    let files = ["user.txt", "b.txt"];
    let executor = Arc::new(Sized::new(6, move |t, _| match t.role {
        AgentRole::Planner => build_review::plan(&files),
        AgentRole::TaskReviewer => json!({"summary": "ok", "approved": true}),
        _ => json!({"summary": "done"}),
    }));
    let (svc, _, fs) = setup(executor.clone()).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let mut steps = build_review::steps();
    steps.push(step("lenses", StepKind::FullReview));
    let req = request(&repo, steps, json!({"review_lenses": ["correctness"]}));
    let run = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    until(&svc, &run, RunStatus::Completed).await;
    for role in [
        AgentRole::Planner,
        AgentRole::Implementer,
        AgentRole::TaskReviewer,
        AgentRole::LensReviewer,
    ] {
        let turns = executor.of(role);
        assert!(!turns.is_empty(), "{role:?}");
        for turn in &turns {
            let (start, _) = shared(turn);
            assert!(start.contains(agents::QUALITY), "{role:?}: {start}");
        }
    }
    // A mockup is there to understand the feature: no reviewer asks more of it.
    assert!(agents::QUALITY.contains("never a finding on a mockup"));
    assert!(tasks::MOCKUPS.contains("one check and no more"));
    // It goes deeper only when the screen itself is built.
    assert!(tasks::MOCKUPS.contains("How deep it goes follows the request"));
    // The tasks are cut with it in mind: a mockup starts from the product.
    let planned = executor.of(AgentRole::Planner);
    assert!(
        (planned.iter()).any(|t| t.prompt.contains(tasks::MOCKUPS)),
        "no blueprint turn has the mockup rule"
    );
}

#[tokio::test]
async fn readers_of_the_same_code_start_as_copies_of_one_neutral_context() {
    let lenses = ["correctness", "tests", "performance"];
    let executor = Arc::new(Sized::new(90_000, |_, _| json!({"summary": "read"})));
    let (calls, end) = reviewed(executor, &lenses).await;
    assert_eq!(calls.len(), 4);
    let base = &calls[0];
    assert_eq!((base.role, base.read_only), (AgentRole::Conductor, true));
    assert!(base.prompt.contains("SHARED CONTEXT") && base.prompt.contains("Do not judge"));
    assert!(base.copy_of.is_none());
    for turn in &calls[1..] {
        assert_eq!(turn.copy_of.as_deref(), Some("worker-1"));
        assert!(turn.thread.is_none() && turn.read_only);
        assert_eq!(shared(turn).0, shared(base).0, "the copy holds it already");
    }
    let began: Vec<_> = end.agents.iter().map(|a| a.began.unwrap()).collect();
    assert_eq!(began[0], AgentStart::Fresh);
    assert!(began[1..].iter().all(|b| *b == AgentStart::Forked));
}

/// Asked again for its report, the reader answers from what it has read: a
/// fresh agent would have read nothing, and nobody could start as its copy.
#[tokio::test]
async fn the_reader_of_a_shared_context_corrects_its_report_in_the_same_conversation() {
    let lenses = ["correctness", "tests", "performance"];
    let executor = Arc::new(Sized::new(90_000, |_, n| match n {
        1 => json!("read, but no report"),
        _ => json!({"summary": "read"}),
    }));
    let (calls, _) = reviewed(executor, &lenses).await;
    assert_eq!(calls.len(), 5);
    assert_eq!(calls[1].role, AgentRole::Conductor);
    assert!(calls[1].prompt.contains("FORMAT CORRECTION"));
    assert_eq!(calls[1].thread.as_deref(), Some("worker-1"));
    for turn in &calls[2..] {
        assert_eq!(turn.copy_of.as_deref(), Some("worker-1"));
    }
}

#[tokio::test]
async fn a_shared_context_is_used_only_where_it_saves_something() {
    let read = |_: &FlowTurn, _| json!({"summary": "read"});
    // Two readers do not pay for a third agent.
    let few = Arc::new(Sized::new(90_000, read));
    let (calls, _) = reviewed(few, &["correctness", "tests"]).await;
    assert!(calls.len() == 2 && calls.iter().all(|t| t.copy_of.is_none()));
    // Too little read, and too much.
    for peak in [6, 400_000] {
        let executor = Arc::new(Sized::new(peak, read));
        let (calls, _) = reviewed(executor, &["correctness", "tests", "performance"]).await;
        assert_eq!(calls.len(), 4, "asked for once");
        assert!(calls.iter().all(|t| t.copy_of.is_none()), "{peak}");
    }
}

#[tokio::test]
async fn a_copy_that_does_not_come_up_starts_fresh_with_the_whole_prompt() {
    let mut executor = Sized::new(90_000, |_, _| json!({"summary": "read"}));
    executor.refuses = true;
    let (calls, end) = reviewed(Arc::new(executor), &["correctness", "tests", "performance"]).await;
    assert_eq!(calls.len(), 1 + 3 + 3);
    let (copies, rest): (Vec<_>, Vec<_>) = calls[1..].iter().partition(|t| t.copy_of.is_some());
    assert_eq!((copies.len(), rest.len()), (3, 3));
    for turn in rest {
        assert!(turn.thread.is_none() && turn.shared_len > 0);
        assert!(
            turn.prompt
                .contains("Implement and validate the requested behavior")
        );
    }
    assert_eq!(end.run.review_scores.len(), 3, "every lens reported");
}

/// One task whose review asks for a change once.
async fn fixed(peak: u64) -> (Vec<FlowTurn>, FlowRunSnapshot) {
    fixed_on(peak, json!({}), |_| {}, false).await
}

async fn fixed_on(
    peak: u64,
    patch: Value,
    set: impl Fn(&mut Sized),
    prunes: bool,
) -> (Vec<FlowTurn>, FlowRunSnapshot) {
    let mut executor = Sized::new(peak, |t, n| match t.role {
        AgentRole::Planner => build_review::plan(&["user.txt"]),
        AgentRole::Implementer | AgentRole::Fixer => {
            std::fs::write(t.cwd.join("user.txt"), format!("one\ntwo {n}\n")).unwrap();
            json!({"summary": "I changed the greeting"})
        }
        AgentRole::TaskReviewer => {
            json!({"summary": "name it", "approved": t.label.ends_with("-1")})
        }
        _ => json!({"summary": "done"}),
    });
    set(&mut executor);
    let executor = Arc::new(executor);
    let (svc, _, fs) = setup(executor.clone()).await;
    if prunes {
        let _ = executor.prunes.set(svc.clone());
    }
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let req = request(&repo, build_review::steps(), patch);
    let run = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    let end = until(&svc, &run, RunStatus::Completed).await;
    let mut calls = executor.calls();
    calls.retain(|t| !matches!(t.role, AgentRole::Planner | AgentRole::PlanReviewer));
    (calls, end)
}

#[tokio::test]
async fn a_fix_and_its_review_go_on_in_their_own_conversations() {
    let (calls, end) = fixed(90_000).await;
    let roles: Vec<_> = calls.iter().map(|t| t.role).collect();
    let expected = [
        AgentRole::Implementer,
        AgentRole::TaskReviewer,
        AgentRole::Fixer,
        AgentRole::TaskReviewer,
    ];
    assert_eq!(roles, expected);
    let (built, review, fix, again) = (&calls[0], &calls[1], &calls[2], &calls[3]);
    assert_eq!(fix.thread.as_deref(), Some("worker-2"));
    assert_eq!(fix.cwd, built.cwd, "the folder its conversation knows");
    assert_eq!(again.thread.as_deref(), Some("worker-3"));
    assert!(
        review.thread.is_none() && review.copy_of.is_none(),
        "never the worker's"
    );
    assert!(fix.prompt.contains("You worked on this before") && fix.prompt.contains("name it"));
    assert!(!fix.prompt.contains("What the worker before you did"));
    assert_eq!(end.tasks[0].status, TaskStatus::Done);
    let began: Vec<_> = end.agents.iter().filter_map(|a| a.began).collect();
    assert!(began.ends_with(&[AgentStart::Continued, AgentStart::Continued]));
}

#[tokio::test]
async fn a_conversation_that_grew_too_large_hands_over_what_it_did() {
    let (calls, end) = fixed(300_000).await;
    let (fix, again) = (&calls[2], &calls[3]);
    assert!(fix.thread.is_none() && again.thread.is_none());
    assert!(!fix.prompt.contains("You worked on this before"));
    for told in ["I changed the greeting", "user.txt: ", "name it"] {
        assert!(fix.prompt.contains(told), "{told}: {}", fix.prompt);
    }
    assert_eq!(end.tasks[0].status, TaskStatus::Done);
}

/// What the lenses find during Build is fixed by the one who wrote that code,
/// not by the last one who built something.
#[tokio::test]
async fn the_fix_of_a_review_goes_on_in_the_conversation_of_the_builder() {
    let files = ["a.txt", "b.txt"];
    let executor = Arc::new(Sized::new(90_000, move |t, n| match t.role {
        AgentRole::Planner => build_review::plan(&files),
        AgentRole::Implementer => {
            let file = files.iter().find(|f| build_review::about(t, f)).unwrap();
            std::fs::write(t.cwd.join(file), format!("built {n}\n")).unwrap();
            json!({"summary": "built"})
        }
        AgentRole::Fixer => {
            std::fs::write(t.cwd.join("a.txt"), "fixed\n").unwrap();
            json!({"summary": "fixed"})
        }
        AgentRole::LensReviewer if t.label.contains("lens-1-") => json!({"findings": [{
            "lens": "correctness", "severity": "major", "title": "Wrong state update",
            "file_path": "a.txt", "line_start": 1, "claim": "Uses old value", "evidence": "a.txt line 1",
        }]}),
        AgentRole::Skeptic if t.prompt.contains("Independently validate") => {
            let rows = extract_skeptic_findings(&t.prompt);
            let verdict = |r: &Value| match r["status"] == "fixed" {
                true => "reverified",
                false => "verified",
            };
            json!({"verifications": rows.iter().map(|r| json!({"id": r["id"], "status": verdict(r), "note": "read a.txt line 1"})).collect::<Vec<_>>()})
        }
        _ => json!({"summary": "done", "approved": true}),
    }));
    let (svc, _, fs) = setup(executor.clone()).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let steps = vec![
        step("tasks", StepKind::TaskList),
        step("implement", StepKind::Implement),
        step("review", StepKind::FullReview),
        step("fix", StepKind::FixLoop),
    ];
    let req = request(&repo, steps, json!({"review_lenses": ["correctness"]}));
    let run = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    let end = until(&svc, &run, RunStatus::Completed).await;
    let calls = executor.calls();
    let built = (calls.iter())
        .position(|t| t.role == AgentRole::Implementer && build_review::about(t, "a.txt"))
        .unwrap();
    let fixes = executor.of(AgentRole::Fixer);
    assert_eq!(fixes.len(), 1);
    let fix = &fixes[0];
    assert!(fix.label.starts_with("implement"), "{}", fix.label);
    assert_eq!(fix.thread, Some(format!("worker-{}", built + 1)));
    assert_eq!(
        fix.cwd, calls[built].cwd,
        "the folder its conversation knows"
    );
    assert!(fix.prompt.contains("You worked on this before"));
    assert!(fix.prompt.contains("Wrong state update"));
    assert_eq!(end.findings[0].status, FindingStatus::Reverified);
}

/// The provider lost the worker's conversation: the work goes on with a new
/// worker who is told what the first one did.
#[tokio::test]
async fn a_conversation_that_is_gone_never_fails_the_run() {
    for mode in ["new", "reuse"] {
        let patch = json!({"session_mode": mode});
        let (calls, end) = fixed_on(90_000, patch, |e| e.forgets = true, false).await;
        let fixers: Vec<_> = (calls.iter())
            .filter(|t| t.role == AgentRole::Fixer)
            .collect();
        assert_eq!(fixers.len(), 2, "{mode}");
        assert_eq!(fixers[0].thread.as_deref(), Some("worker-2"));
        assert!(fixers[1].thread.is_none(), "{mode}");
        let prompt = &fixers[1].prompt;
        for told in [
            "What the worker before you did",
            "I changed the greeting",
            "name it",
        ] {
            assert!(prompt.contains(told), "{told}: {prompt}");
        }
        assert!(!prompt.contains("You worked on this before"));
        assert_eq!(end.tasks[0].status, TaskStatus::Done);
    }
}

/// The blueprint goes on where the plan was made; when that conversation is
/// lost, a new planner reads the plan.
#[tokio::test]
async fn a_blueprint_whose_planner_is_gone_is_told_the_plan() {
    let mut executor = Sized::new(90_000, |t, _| {
        if t.label.ends_with("· task-list") {
            return build_review::plan(&["user.txt"]);
        }
        json!({"summary": "THEPLAN"})
    });
    executor.forgets = true;
    let executor = Arc::new(executor);
    let (svc, _, fs) = setup(executor.clone()).await;
    let steps = vec![
        step("plan", StepKind::Plan),
        step("tasks", StepKind::TaskList),
    ];
    let req = request(fs.path(), steps, json!({}));
    let run = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    let end = until(&svc, &run, RunStatus::Completed).await;
    let calls = executor.of(AgentRole::Planner);
    let threads: Vec<_> = calls.iter().map(|t| t.thread.as_deref()).collect();
    assert_eq!(threads, [None, Some("worker-1"), None]);
    let knows: Vec<_> = (calls.iter())
        .map(|t| t.prompt.contains("THEPLAN"))
        .collect();
    assert_eq!(knows, [false, false, true]);
    assert_eq!(end.tasks.len(), 1);
}

/// The lead answers in its earlier conversation when threads are reused. When
/// that one is lost, a new one reads the question; nobody answers unread.
#[tokio::test]
async fn a_lost_conversation_still_gets_a_clarification_answered() {
    let mut executor = Sized::new(6, |t, _| {
        if t.role == AgentRole::Conductor {
            return json!({"answer": "use the default"});
        }
        if t.prompt.contains("use the default") {
            return json!({"summary": "ok"});
        }
        json!({"questions": [{"question": "Which option?"}, {"question": "Which name?"}]})
    });
    executor.forgets = true;
    let executor = Arc::new(executor);
    let (svc, _, fs) = setup(executor.clone()).await;
    let patch = json!({"delegate_questions_to_ai": true, "session_mode": "reuse"});
    let req = request(fs.path(), vec![step("plan", StepKind::Plan)], patch);
    let run = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    let end = until(&svc, &run, RunStatus::Completed).await;
    let answers: Vec<_> = (end.questions.iter())
        .map(|q| q.answer.as_deref())
        .collect();
    assert_eq!(answers, [Some("use the default"); 2]);
    let calls = executor.calls();
    let lead: Vec<_> = (calls.iter())
        .filter(|t| t.role == AgentRole::Conductor)
        .map(|t| t.thread.as_deref())
        .collect();
    assert_eq!(lead, [None, Some("worker-2"), None]);
}

/// After a long pause Git may have dropped the trees of the attempt before.
#[tokio::test]
async fn a_handoff_without_its_lines_still_hands_over_the_report() {
    let (calls, end) = fixed_on(300_000, json!({}), |_| {}, true).await;
    let fix = &calls[2];
    assert!(
        fix.prompt.contains("I changed the greeting"),
        "{}",
        fix.prompt
    );
    assert!(
        !fix.prompt.contains("The lines it changed"),
        "{}",
        fix.prompt
    );
    assert_eq!(end.tasks[0].status, TaskStatus::Done);
}

/// Every full round reads the code as it is now, not as it was before the fix.
#[tokio::test]
async fn a_shared_context_is_read_again_once_the_code_changed() {
    for mode in ["new", "reuse"] {
        let executor = Arc::new(Sized::new(90_000, |t, n| match t.role {
            AgentRole::LensReviewer => json!({"score": 5, "findings": [{
                "lens": "correctness", "severity": "major", "title": "Wrong state update",
                "file_path": "a.txt", "line_start": 1, "claim": "Uses old value", "evidence": "a.txt line 1",
            }]}),
            AgentRole::Skeptic => {
                let rows = t
                    .prompt
                    .split_once("Provide every id exactly once.\n")
                    .unwrap()
                    .1;
                let rows: Vec<Value> = serde_json::from_str(rows.lines().next().unwrap()).unwrap();
                let judged: Vec<_> = (rows.iter())
                    .map(|r| json!({"id": r["id"], "status": "verified", "note": "read a.txt line 1"}))
                    .collect();
                json!({"verifications": judged})
            }
            AgentRole::Fixer => {
                std::fs::write(t.cwd.join("a.txt"), format!("try {n}\n")).unwrap();
                json!({"summary": "fixed"})
            }
            _ => json!({"summary": "read"}),
        }));
        let (svc, _, fs) = setup(executor.clone()).await;
        let repo = fs.path().join("repo");
        fixture_repo(&repo).await;
        let mut steps = review_steps();
        steps.push(step("fix", StepKind::FixLoop));
        let patch = json!({"review_lenses": ["correctness", "tests", "performance"],
            "review_fix_iterations": 2, "delta_only_rereviews": false, "session_mode": mode});
        let run = svc
            .start("w".into(), "u".into(), request(&repo, steps, patch))
            .await
            .unwrap()
            .run
            .id;
        let rounds = || {
            let calls = executor.calls();
            (calls.iter().filter(|t| t.role == AgentRole::LensReviewer)).count() / 3
        };
        for _ in 0..400 {
            let status = svc.snapshot(&run).await.unwrap().run.status;
            if status != RunStatus::Running && status != RunStatus::Queued {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert_eq!(rounds(), 3);
        let mut newest = None;
        let mut contexts = 0;
        for (i, turn) in executor.calls().iter().enumerate() {
            if turn.prompt.contains("SHARED CONTEXT. ") {
                contexts += 1;
                assert_eq!(turn.thread, None, "{mode}: it read the code before");
                newest = Some(format!("worker-{}", i + 1));
            } else if turn.role == AgentRole::LensReviewer {
                assert_eq!(turn.copy_of, newest, "round of {}", turn.label);
            }
        }
        assert_eq!(contexts, 3, "one per state of the code");
    }
}

#[tokio::test]
async fn a_run_uses_only_accounts_of_the_person_who_starts_it() {
    let executor = Arc::new(Sized::new(6, |_, _| json!({"summary": "done"})));
    let (svc, _, fs) = setup(executor.clone()).await;
    let start = |account: Value, user: &str| {
        let role = json!({"provider": "claude", "account_id": account});
        let steps = vec![step("summary", StepKind::FinalSummary)];
        let req = request(fs.path(), steps, json!({"roles": {"summarizer": role}}));
        svc.start("w".into(), user.into(), req)
    };
    for (account, user) in [("someone-elses", "u"), ("work", "another")] {
        let refused = start(json!(account), user).await.unwrap_err();
        assert!(
            refused.public_message().contains("not one of yours"),
            "{refused}"
        );
    }
    assert!(executor.calls().is_empty());
    for (account, used) in [
        (json!("work"), Some("work")),
        (Value::Null, None),
        (json!(""), None),
    ] {
        let run = start(account, "u").await.unwrap().run.id;
        until(&svc, &run, RunStatus::Completed).await;
        let turn = executor.calls().pop().unwrap();
        assert_eq!(turn.assignment.account().map(String::as_str), used);
    }
}

/// A round after which the code is what the lenses already read.
#[tokio::test]
async fn code_that_did_not_change_is_not_read_by_the_lenses_again() {
    let executor = Arc::new(Sized::new(6, |t, _| match t.role {
        AgentRole::LensReviewer => json!({"findings": [{
            "lens": "correctness", "severity": "major", "title": "Wrong state update",
            "file_path": "a.txt", "line_start": 1, "claim": "Uses old value", "evidence": "a.txt line 1",
        }]}),
        AgentRole::Skeptic => {
            let rows = t
                .prompt
                .split_once("Provide every id exactly once.\n")
                .unwrap()
                .1;
            let rows: Vec<Value> = serde_json::from_str(rows.lines().next().unwrap()).unwrap();
            let row = &rows[0];
            // Everything a judge needs, and no bookkeeping.
            for told in [
                "id",
                "status",
                "severity",
                "title",
                "file_path",
                "claim",
                "evidence",
            ] {
                assert!(!row[told].is_null(), "{told}: {row}");
            }
            for kept in ["run_id", "created_at", "updated_at"] {
                assert!(row.get(kept).is_none(), "{kept}: {row}");
            }
            let status = if row["status"] == "fixed" {
                "reverified"
            } else {
                "verified"
            };
            json!({"verifications": [{"id": row["id"], "status": status, "note": "read a.txt line 1"}]})
        }
        AgentRole::Fixer => {
            json!({"summary": "the value is right: a.txt line 1 reads the new one"})
        }
        _ => json!({"checks": [{"command": "check", "passed": true, "evidence": "exit 0"}]}),
    }));
    let (svc, _, fs) = setup(executor.clone()).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let mut steps = review_steps();
    steps.push(step("fix", StepKind::FixLoop));
    let patch = json!({"review_lenses": ["correctness"], "review_fix_iterations": 1, "delta_only_rereviews": true});
    let req = request(&repo, steps, patch);
    let run = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    let end = until(&svc, &run, RunStatus::Completed).await;
    assert_eq!(executor.of(AgentRole::Fixer).len(), 1);
    assert_eq!(
        executor.of(AgentRole::LensReviewer).len(),
        1,
        "nothing new to read"
    );
    assert_eq!(
        executor.of(AgentRole::Skeptic).len(),
        2,
        "the finding is judged again"
    );
    assert_eq!(end.findings[0].status, FindingStatus::Reverified);
}

#[tokio::test]
async fn a_saved_flow_names_only_accounts_of_the_person_who_saves_it() {
    use tower::ServiceExt;
    let executor = Arc::new(Sized::new(6, |_, _| json!({})));
    let (svc, _, _fs) = setup(executor).await;
    let router = crate::api_router(ApiCtx::new(svc))
        .layer(axum::Extension(otto_core::auth::AuthUser(flow_user())));
    let send = |method: &str, path: String, body: Value| {
        let req = axum::http::Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", "application/json")
            .body(axum::body::Body::from(body.to_string()))
            .unwrap();
        let router = router.clone();
        async move {
            let res = router.oneshot(req).await.unwrap();
            let status = res.status().as_u16();
            let body = axum::body::to_bytes(res.into_body(), 1 << 20)
                .await
                .unwrap();
            (
                status,
                serde_json::from_slice::<Value>(&body).unwrap_or_default(),
            )
        }
    };
    let config = |account: &str| {
        let mut config = json!(FlowPresetConfig::default());
        config["roles"]["fixer"] = json!({"provider": "claude", "account_id": account});
        config["steps"] = json!([step("summary", StepKind::FinalSummary)]);
        config
    };
    let make =
        |account: &str| json!({"workspace_id": "w", "name": "Mine", "config": config(account)});
    let path = "/thread-flows/presets".to_string();
    assert_eq!(send("POST", path.clone(), make("foreign")).await.0, 400);
    let (status, made) = send("POST", path.clone(), make("work")).await;
    assert_eq!(status, 201, "{made}");
    let one = format!("{path}/{}", made["id"].as_str().unwrap());
    let to = |account: &str| json!({"config": {"roles": {"fixer": {"account_id": account}}}});
    assert_eq!(send("PUT", one.clone(), to("foreign")).await.0, 400);
    let (status, kept) = send("PUT", one, to("work")).await;
    assert_eq!(
        (status, &kept["config"]["roles"]["fixer"]["account_id"]),
        (200, &json!("work"))
    );
}

/// A pause or a restart cuts a turn off: its agent goes on where it was, and
/// does not read and work everything out a second time.
#[tokio::test]
async fn a_turn_that_was_cut_off_goes_on_in_its_conversation() {
    let executor = MockFlowExecutor::with_held_first_turn();
    let (svc, _, fs) = setup(executor.clone()).await;
    let steps = vec![step("summary", StepKind::FinalSummary)];
    let req = request(fs.path(), steps, json!({}));
    let id = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    for _ in 0..200 {
        let snap = svc.snapshot(&id).await.unwrap();
        if snap.agents.iter().any(|a| a.session_id.is_some()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let control = |action| ControlFlowReq {
        action,
        step_key: None,
        reason: None,
        adopt_reply: false,
    };
    svc.control(&id, control(ControlAction::Pause))
        .await
        .unwrap();
    until(&svc, &id, RunStatus::Paused).await;
    svc.control(&id, control(ControlAction::Resume))
        .await
        .unwrap();
    until(&svc, &id, RunStatus::Completed).await;
    let calls = executor.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1].thread.as_deref(), Some("worker-1"));
    assert!(calls[1].prompt.contains("cut off"), "{}", calls[1].prompt);
}
