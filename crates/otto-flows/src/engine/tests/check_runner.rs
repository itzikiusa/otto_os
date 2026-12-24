//! Otto's own command checks end to end on the fake agent: a pass costs no
//! verifier turn, a failure goes to the builder and is run again, and a
//! failure from before the flow is not charged to the change; what the person
//! approved is what runs, once per tree.

use super::*;
use crate::engine::tasks::MAX_TASK_FIXES;

/// Unconfined, as sessions are with the process sandbox off.
pub(super) struct TestHost;

#[async_trait]
impl crate::engine::CheckHost for TestHost {
    async fn sandbox(&self, _: &str, _: &Path) -> Option<otto_sandbox::SandboxPolicy> {
        None
    }
    fn login_path(&self) -> Option<String> {
        std::env::var("PATH").ok()
    }
}

/// Blueprint, Build, Verify and Summary with Otto running command checks.
async fn start(executor: Arc<OutputExecutor>) -> (Arc<FlowsService>, Id, tempfile::TempDir) {
    start_with(
        executor,
        Some(pipeline()),
        json!({"checks_run_by_daemon": true}),
    )
    .await
}

/// The checklist executor whose verifier must never be asked.
fn no_verifier(checklist: Value, linked: bool) -> Arc<OutputExecutor> {
    checklist_executor(
        plan(checklist, linked, json!({})),
        Arc::new(|_, _, ids, _| panic!("a verifier turn for {ids:?}")),
    )
}

fn verifier_turns(executor: &OutputExecutor) -> usize {
    let calls = executor.calls.lock().unwrap();
    calls
        .iter()
        .filter(|t| t.prompt.contains(IS_VERIFY))
        .count()
}

#[tokio::test]
async fn a_passing_command_check_takes_no_verifier_turn() {
    let checklist = json!([{"title":"A changed","kind":"command","priority":"high","command":"grep -q work a.txt"}]);
    let executor = no_verifier(checklist, false);
    let (svc, id, _fs) = start(executor.clone()).await;
    let done = until(&svc, &id, RunStatus::Completed).await;
    let check = &done.checks[0];
    assert_eq!(check.status, CheckStatus::Passed);
    let e = check.evidence.last().unwrap();
    assert_eq!(
        (e.run_by, e.exit_code, e.timed_out),
        (CheckRunBy::Otto, Some(0), false)
    );
    assert!(e.duration_secs.is_some() && e.session_id.is_none());
    assert!(e.summary.contains("run by Otto"), "{}", e.summary);
    assert_eq!(verifier_turns(&executor), 0);
}

#[tokio::test]
async fn a_failing_check_goes_to_the_builder_and_is_run_again() {
    // The build writes one `work` line; the check wants two.
    let command = "test $(grep -c work a.txt) -ge 2";
    let checklist =
        json!([{"title":"A twice","kind":"command","priority":"high","command":command}]);
    let executor = no_verifier(checklist, true);
    let (svc, id, _fs) = start(executor.clone()).await;
    let done = until(&svc, &id, RunStatus::Completed).await;
    let check = &done.checks[0];
    assert_eq!(check.status, CheckStatus::Passed);
    assert!(check.evidence.iter().all(|e| e.run_by == CheckRunBy::Otto));
    assert!(
        check
            .evidence
            .iter()
            .any(|e| !e.passed && e.exit_code == Some(1))
    );
    let calls = executor.calls.lock().unwrap();
    let fix = calls
        .iter()
        .find(|t| t.prompt.contains("YOUR TASK'S OWN CHECKS FAILED"))
        .expect("the failure went back to the builder");
    assert!(
        fix.prompt.contains("run by Otto in the sandbox"),
        "{}",
        fix.prompt
    );
    assert!(fix.prompt.contains(command));
    assert_eq!(
        calls
            .iter()
            .filter(|t| t.prompt.contains(IS_VERIFY))
            .count(),
        0
    );
}

#[tokio::test]
async fn a_check_failing_on_the_starting_tree_is_preexisting() {
    let checklist = json!([{"title":"Never","kind":"command","priority":"high","command":"grep -q never a.txt"}]);
    let executor = no_verifier(checklist, false);
    let (svc, id, _fs) = start(executor.clone()).await;
    let waiting = until(&svc, &id, RunStatus::WaitingInput).await;
    let check = &waiting.checks[0];
    assert!(check.preexisting);
    assert_eq!(check.status, CheckStatus::NeedsDecision);
    let e = check.evidence.last().unwrap();
    assert_eq!(e.run_by, CheckRunBy::Otto);
    assert!(
        e.summary.starts_with("Already failed before"),
        "{}",
        e.summary
    );
    assert_eq!(verifier_turns(&executor), 0);
}

/// Start the run `patch` describes; `steps` unset is the built-in's own.
async fn start_with(
    executor: Arc<OutputExecutor>,
    steps: Option<Vec<FlowStepSpec>>,
    patch: Value,
) -> (Arc<FlowsService>, Id, tempfile::TempDir) {
    let (svc, _, fs) = setup(executor).await;
    svc.set_check_host(Arc::new(TestHost));
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let mut req = request(&repo, steps.clone().unwrap_or_default(), patch);
    if steps.is_none() {
        req.preset_id = "feature-implementation".into();
        let config = req.config_override.as_mut().unwrap();
        config.as_object_mut().unwrap().remove("steps");
    }
    let run = svc.start("w".into(), "u".into(), req).await.unwrap();
    (svc, run.run.id, fs)
}

fn pipeline() -> Vec<FlowStepSpec> {
    vec![
        step("tasks", StepKind::TaskList),
        step("implement", StepKind::Implement),
        step("verify", StepKind::VerifyGate),
        step("summary", StepKind::FinalSummary),
    ]
}

/// A verifier that finds every check it is handed in order.
fn passing_verifier() -> Arc<VerifyScript> {
    Arc::new(|turn, n, ids, _| {
        let rows = (ids.iter())
            .map(|id| json!({"id":id,"passed":true,"evidence":"a.txt:1 holds it"}))
            .collect();
        verifier_output(turn, n, rows, Vec::new())
    })
}

/// Approve the plan the run waits on.
async fn approve(svc: &Arc<FlowsService>, id: &Id) -> FlowRunSnapshot {
    let waiting = until(svc, id, RunStatus::WaitingInput).await;
    let q = &waiting.questions[0];
    assert_eq!(q.question, "Review the checklist, then continue");
    let answer = AnswerFlowQuestionReq {
        answer: "approved".into(),
        dismiss: false,
    };
    svc.answer(id, &q.id, "u", answer).await.unwrap();
    waiting
}

fn runs(log: &Path) -> usize {
    std::fs::read_to_string(log).map_or(0, |text| text.lines().count())
}

/// The reviewer's run: 14 of 16 approved checks were waived after the
/// approval, the full suite among them, with a reason that was not true.
#[tokio::test]
async fn what_the_person_approves_is_what_runs() {
    let marks = tempfile::tempdir().unwrap();
    let log = |name: &str| marks.path().join(name);
    let command = |title: &str, priority: &str, log: &Path| {
        json!({"title":title,"kind":"command","priority":priority,
            "command":format!("echo ran >> {}", log.display())})
    };
    let checklist = json!([
        command("`--json` prints one line of JSON", "high", &log("json")),
        command("The text output is unchanged", "high", &log("text")),
        command("The full test suite passes", "low", &log("suite")),
        {"title":"The new tests run the real command","kind":"inspect","priority":"low"},
        {"title":"The new tests run the real command itself","kind":"inspect","priority":"medium"},
        {"title":"The names are clear","kind":"inspect","priority":"high"},
        {"title":"The README reads well","kind":"inspect","priority":"low"},
    ]);
    let executor = checklist_executor(plan(checklist, true, json!({})), passing_verifier());
    let patch =
        json!({"checks_run_by_daemon":true,"max_checks_per_task":2,"pause_after_planning":true});
    let (svc, id, _fs) = start_with(executor.clone(), Some(pipeline()), patch).await;
    let shown = approve(&svc, &id).await;
    let planner = executor.calls.lock().unwrap()[0].prompt.clone();
    assert!(planner.contains("at most 2 per task"), "{planner}");
    let titles =
        |s: &FlowRunSnapshot| -> Vec<String> { s.checks.iter().map(|c| c.title.clone()).collect() };
    // Commands are not capped; of the three an agent judges, two that say the
    // same are one, and the plan's limit holds without dropping another.
    assert_eq!(
        titles(&shown),
        [
            "--json prints one line of JSON",
            "The text output is unchanged",
            "The full test suite passes",
            "The new tests run the real command itself",
            "The names are clear",
        ]
    );
    let board = shown.steps[0].output_summary.clone().unwrap();
    assert!(
        board.starts_with("1 task and 5 checks recorded."),
        "{board}"
    );
    assert!(board.contains("Merged 1 check that repeated"), "{board}");
    assert!(board.contains(": The README reads well."), "{board}");

    let done = until(&svc, &id, RunStatus::Completed).await;
    assert_eq!(titles(&done), titles(&shown));
    for check in &done.checks {
        assert_eq!(check.status, CheckStatus::Passed, "{}", check.title);
        assert!(check.decision.is_none() && !check.evidence.is_empty());
    }
    for name in ["json", "text", "suite"] {
        assert_eq!(runs(&log(name)), 1, "{name}");
    }
    let verify = done.steps[2].output_summary.clone().unwrap();
    assert!(verify.starts_with("Checklist: 5 of 5 passed"), "{verify}");
}

#[tokio::test]
async fn quick_plans_in_one_step_and_verify_checks_a_single_task() {
    let marks = tempfile::tempdir().unwrap();
    let log = marks.path().join("suite");
    let checklist = json!([{"title":"The full test suite passes","kind":"command","priority":"high",
        "command":format!("echo ran >> {}", log.display())}]);
    let mut blueprint = plan(checklist, true, json!({}));
    blueprint["summary"] = json!("Add the flag in a.txt.");
    let executor = checklist_executor(blueprint, passing_verifier());
    let patch = json!({"depth":"quick","checks_run_by_daemon":true,"pause_after_planning":true});
    let (svc, id, _fs) = start_with(executor.clone(), None, patch).await;
    let shown = approve(&svc, &id).await;
    let of = |s: &FlowRunSnapshot, kind: StepKind| {
        let at = (s.run.config.steps.iter()).position(|s| s.kind == kind);
        s.steps[at.unwrap()].clone()
    };
    let spec = of(&shown, StepKind::Plan);
    assert_eq!(spec.status, StepStatus::Completed);
    let text = spec.output_summary.unwrap();
    assert!(
        text.starts_with("Spec and Plan are done together"),
        "{text}"
    );
    assert!(text.ends_with("Add the flag in a.txt."), "{text}");

    let done = until(&svc, &id, RunStatus::Completed).await;
    let calls = executor.calls.lock().unwrap();
    let planners: Vec<_> = (calls.iter())
        .filter(|t| t.role == AgentRole::Planner)
        .collect();
    assert_eq!(planners.len(), 1, "one planning step");
    assert!(planners[0].prompt.contains("QUICK: this is a small change"));
    assert!(planners[0].prompt.contains("never a terminal capture"));
    assert!(
        !planners[0]
            .prompt
            .contains("Spec and Plan are done together")
    );
    assert_eq!(planners[0].assignment.effort.as_deref(), Some("medium"));
    // No checker after the build: the integrated Verify is the one that ran it.
    let check = &done.checks[0];
    assert_eq!((check.status, runs(&log)), (CheckStatus::Passed, 1));
    assert_eq!(check.evidence.len(), 1);
    assert_eq!(check.evidence[0].round, 1);
    // The review stays.
    assert!(calls.iter().any(|t| t.lens.is_some()));
}

#[tokio::test]
async fn quick_runs_a_plan_step_the_person_changed() {
    let checklist = json!([{"title":"A changed","kind":"command","priority":"high","command":"grep -q work a.txt"}]);
    let executor = checklist_executor(plan(checklist, true, json!({})), passing_verifier());
    let mut steps = (crate::presets::builtins().into_iter())
        .find(|p| p.id == "feature-implementation")
        .unwrap()
        .config
        .steps;
    let plan_step = steps.iter().position(|s| s.kind == StepKind::Plan).unwrap();
    steps[plan_step].description = "Read our design rules first.".into();
    let patch = json!({"depth":"quick","checks_run_by_daemon":true});
    let (svc, id, _fs) = start_with(executor.clone(), Some(steps), patch).await;
    let done = until(&svc, &id, RunStatus::Completed).await;
    assert_eq!(
        done.steps[plan_step].output_summary.as_deref(),
        Some("blueprint")
    );
    let calls = executor.calls.lock().unwrap();
    let planners = calls.iter().filter(|t| t.role == AgentRole::Planner);
    assert_eq!(planners.count(), 2);
}

/// Standard keeps the task's own check before the merge; the merged tree is
/// the same one, so Verify answers with that run. A person who asks for the
/// check again gets a new one.
#[tokio::test]
async fn a_command_runs_once_per_tree_until_a_person_asks_again() {
    let marks = tempfile::tempdir().unwrap();
    let log = marks.path().join("suite");
    let suite = json!({"title":"The full test suite passes","kind":"command","priority":"high",
        "command":format!("echo ran >> {}", log.display())});
    let look = json!({"title":"It looks right","kind":"human","priority":"high"});
    let mut blueprint = plan(json!([suite, look]), false, json!({}));
    blueprint["tasks"][0]["checks"] = json!(["0"]);
    let executor = checklist_executor(blueprint, passing_verifier());
    let patch = json!({"checks_run_by_daemon":true});
    let (svc, id, _fs) = start_with(executor.clone(), Some(pipeline()), patch).await;
    // The person's own check holds the run once Verify has done the rest.
    let held = until(&svc, &id, RunStatus::WaitingInput).await;
    let check = &held.checks[0];
    assert_eq!((check.status, runs(&log)), (CheckStatus::Passed, 1));
    let said: Vec<_> = check.evidence.iter().map(|e| &e.summary).collect();
    assert_eq!(said.len(), 2, "before the merge and in Verify: {said:?}");
    assert!(!said[0].contains("earlier"), "{said:?}");
    assert!(said[1].contains("earlier on this same code"), "{said:?}");

    let reopen = UpdateFlowCheckReq {
        status: Some(CheckStatus::Pending),
        ..Default::default()
    };
    svc.update_check(&id, &check.id, "u", reopen).await.unwrap();
    let looks = UpdateFlowCheckReq {
        decision: Some(CheckDecisionKind::Passed),
        ..Default::default()
    };
    svc.update_check(&id, &held.checks[1].id, "u", looks)
        .await
        .unwrap();
    let done = until(&svc, &id, RunStatus::Completed).await;
    let last = done.checks[0].evidence.last().unwrap();
    assert_eq!((last.passed, runs(&log)), (true, 2), "{last:?}");
    // Verify's own line counts the checks as they ended, not as it left them.
    let verify = done.steps[2].output_summary.as_deref();
    assert_eq!(verify, Some("Checklist: 2 of 2 passed."));
    assert!(!last.summary.contains("earlier"), "{}", last.summary);
    assert_eq!(verifier_turns(&executor), 0);
}

/// Otto runs what a person approved or wrote, never a command an agent added
/// afterwards: that one is its verifier's.
#[tokio::test]
async fn an_agents_later_command_is_left_to_the_verifier() {
    let marks = tempfile::tempdir().unwrap();
    let (own, theirs) = (marks.path().join("own"), marks.path().join("theirs"));
    let checklist = json!([{"title":"A changed","kind":"command","priority":"high","command":"grep -q work a.txt"}]);
    let command = format!("echo ran >> {}", theirs.display());
    let seen = command.clone();
    let executor = checklist_executor(
        plan(checklist, false, json!({})),
        Arc::new(move |turn, n, ids, _| {
            let rows = (ids.iter())
                .map(|id| json!({"id":id,"passed":true,"command":seen}))
                .collect();
            verifier_output(turn, n, rows, vec![observed(&seen, 0, "")])
        }),
    );
    let patch = json!({"checks_run_by_daemon":true,"pause_after_planning":true});
    let (svc, id, _fs) = start_with(executor.clone(), Some(pipeline()), patch).await;
    until(&svc, &id, RunStatus::WaitingInput).await;
    let add = |title: &str, command: String, by_agent| AddFlowCheckReq {
        command: Some(command),
        by_agent,
        ..add_req(title, CheckKind::Command)
    };
    let person = format!("echo ran >> {}", own.display());
    svc.add_check(&id, add("Mine", person, false))
        .await
        .unwrap();
    svc.add_check(&id, add("Theirs", command, true))
        .await
        .unwrap();
    approve(&svc, &id).await;
    let done = until(&svc, &id, RunStatus::Completed).await;
    let by = |title: &str| {
        let check = done.checks.iter().find(|c| c.title == title).unwrap();
        (check.source.clone(), check.evidence.last().unwrap().run_by)
    };
    assert_eq!(by("Mine"), ("user".into(), CheckRunBy::Otto));
    assert_eq!(by("Theirs"), ("agent".into(), CheckRunBy::Agent));
    assert_eq!((runs(&own), runs(&theirs)), (1, 0));
    assert_eq!(verifier_turns(&executor), 1);
}

/// A fresh checkout has no installed packages: that says nothing about the
/// change, so the verifier decides and nobody is sent to fix it.
#[tokio::test]
async fn a_command_that_needs_the_dependencies_goes_to_the_verifier() {
    let missing = "a-test-runner-nobody-installed run";
    let checklist =
        json!([{"title":"The suite passes","kind":"command","priority":"high","command":missing}]);
    let executor = checklist_executor(
        plan(checklist, false, json!({})),
        Arc::new(move |turn, n, ids, _| {
            let rows = (ids.iter())
                .map(|id| json!({"id":id,"passed":true,"command":missing}))
                .collect();
            verifier_output(turn, n, rows, vec![observed(missing, 0, "ok")])
        }),
    );
    let (svc, id, _fs) = start(executor.clone()).await;
    let done = until(&svc, &id, RunStatus::Completed).await;
    let check = &done.checks[0];
    assert_eq!(check.status, CheckStatus::Passed);
    assert_eq!(check.evidence.len(), 1, "{:?}", check.evidence);
    assert_eq!(verifier_turns(&executor), 1);
}

/// The first evidence of a failure in Verify itself (a round over 0).
async fn failed_in_verify(svc: &Arc<FlowsService>, id: &Id) -> (ThreadFlowCheck, CheckEvidence) {
    let wait = async {
        loop {
            let snap = svc.snapshot(id).await.unwrap();
            for check in snap.checks.into_iter().take(1) {
                let failed = (check.evidence.iter()).find(|e| e.round > 0 && !e.passed);
                if let Some(e) = failed.cloned() {
                    return (check, e);
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    (tokio::time::timeout(std::time::Duration::from_secs(60), wait).await).expect("a failure")
}

/// A failure can be chance: on the same tree it is run again, not repeated.
#[tokio::test]
async fn a_failed_check_is_always_run_again() {
    let marks = tempfile::tempdir().unwrap();
    let log = marks.path().join("suite");
    // The task's own tries all fail; the tree they leave is the one Verify gets.
    let tries = MAX_TASK_FIXES + 1;
    let command = format!(
        "echo ran >> {0}; test $(wc -l < {0}) -gt {tries}",
        log.display()
    );
    let checklist =
        json!([{"title":"Flaky once","kind":"command","priority":"high","command":command}]);
    let executor = no_verifier(checklist, true);
    let (svc, id, _fs) = start(executor.clone()).await;
    let done = until(&svc, &id, RunStatus::Completed).await;
    let last = done.checks[0].evidence.last().unwrap();
    assert!(last.passed && last.round == 1, "{last:?}");
    assert_eq!(runs(&log), tries as usize + 1);
}

/// "Already failed before the flow changed anything" is not said of a check
/// that passed in this run, nor of one that asks for what a task adds.
#[tokio::test]
async fn already_failed_is_said_only_when_it_is_true() {
    let marks = tempfile::tempdir().unwrap();
    let log = marks.path().join("suite");
    let broken = format!(
        "echo ran >> {0}; echo broken; test $(wc -l < {0}) -lt 2",
        log.display()
    );
    let suite =
        json!({"title":"The suite passes","kind":"command","priority":"high","command":broken});
    let look = json!({"title":"It looks right","kind":"human","priority":"high"});
    let executor = checklist_executor(
        plan(json!([suite, look]), true, json!({})),
        passing_verifier(),
    );
    let (svc, id, _fs) = start(executor).await;
    let held = until(&svc, &id, RunStatus::WaitingInput).await;
    assert_eq!(held.checks[0].status, CheckStatus::Passed);
    let reopen = UpdateFlowCheckReq {
        status: Some(CheckStatus::Pending),
        ..Default::default()
    };
    svc.update_check(&id, &held.checks[0].id, "u", reopen)
        .await
        .unwrap();
    let looks = UpdateFlowCheckReq {
        decision: Some(CheckDecisionKind::Passed),
        ..Default::default()
    };
    svc.update_check(&id, &held.checks[1].id, "u", looks)
        .await
        .unwrap();
    let (check, e) = failed_in_verify(&svc, &id).await;
    assert!(!check.preexisting, "{check:?}");
    assert!(!e.summary.contains("Already failed"), "{}", e.summary);

    // Nothing is said by a command that only looks for the new behaviour.
    let checklist = json!([{"title":"A has the flag","kind":"command","priority":"high","command":"grep -q flag a.txt"}]);
    let executor = checklist_executor(plan(checklist, true, json!({})), passing_verifier());
    let (svc, id, _fs) = start(executor).await;
    let (check, e) = failed_in_verify(&svc, &id).await;
    assert!(!check.preexisting, "{check:?}");
    assert!(!e.summary.contains("Already failed"), "{}", e.summary);
}

/// Another builder once deleted a shared temp folder under a running check.
#[tokio::test]
async fn every_command_gets_its_own_temp_folder() {
    let marks = tempfile::tempdir().unwrap();
    let log = marks.path().join("temps");
    let command = |n: u32| {
        json!({"title":format!("Check {n}"),"kind":"command","priority":"high",
            "command":format!("touch \"$TMPDIR/{n}\" && echo \"$TMPDIR\" >> {}", log.display())})
    };
    let executor = no_verifier(json!([command(1), command(2)]), false);
    let (svc, id, _fs) = start(executor).await;
    until(&svc, &id, RunStatus::Completed).await;
    let text = std::fs::read_to_string(&log).unwrap();
    let mut temps: Vec<&str> = text.lines().collect();
    temps.sort_unstable();
    temps.dedup();
    assert_eq!(temps.len(), 2, "{text}");
    for temp in temps {
        assert_ne!(Path::new(temp), std::env::temp_dir());
        assert!(!Path::new(temp).exists(), "{temp} was left behind");
    }
}

/// The sandbox lets a command write there even when it allows nothing else.
/// Another command may take a hanging one's place in the sandbox, but its pass
/// does not pass the check, and one that reaches out is not run.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn another_command_in_a_checks_place_decides_only_a_failure() {
    use crate::engine::Ended;
    use crate::engine::check_runner::{Runner, Watched};
    use otto_automation::verify_command::Pulse;

    struct Lead(&'static str);
    impl Watched for Lead {
        fn watch<'a>(
            &'a self,
            _: &'a Id,
            _: &'a str,
            running: &'a str,
            _: &'a Pulse,
            other: bool,
        ) -> futures_util::future::BoxFuture<'a, Ended> {
            assert!(other);
            Box::pin(async move {
                if running != "sleep 1.5" {
                    return std::future::pending().await;
                }
                Ended {
                    kind: WaitKind::Command,
                    what: running.into(),
                    after: Duration::ZERO,
                    word: WaitWord::Again,
                    why: "it hangs".into(),
                    how: self.0.into(),
                    by: BY_AI.into(),
                }
            })
        }
        fn over<'a>(&'a self, _: &'a Id) -> futures_util::future::BoxFuture<'a, ()> {
            Box::pin(async {})
        }
    }
    let cwd = tempfile::tempdir().unwrap();
    let policy = otto_sandbox::SandboxPolicy {
        writable_roots: Vec::new(),
        deny_read: Vec::new(),
        network: otto_sandbox::NetworkPolicy::None,
        mach_services: None,
        trailing_rules: Vec::new(),
    };
    for (how, passed, given_up, code) in [
        ("true", false, true, Some(0)),
        ("exit 3", false, false, Some(3)),
    ] {
        let lead = Lead(how);
        let runner = Runner {
            cwd: cwd.path(),
            sandbox: Some(&policy),
            path: std::env::var("PATH").ok(),
            run_id: "run",
            lock: None,
            watch: Some(&lead),
        };
        let jobs = [("sleep 1.5".to_string(), false)];
        let ran = (runner.run(jobs, std::future::pending::<()>).await).unwrap();
        let ran = &ran["sleep 1.5"];
        assert_eq!(
            (ran.passed, ran.given_up.is_some(), ran.exit_code),
            (passed, given_up, code)
        );
        assert_eq!(ran.ran_as.as_deref(), Some(how));
    }
    assert!(!crate::command_rules::repeatable("git push origin main"));
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn the_sandbox_allows_the_commands_own_temp_folder() {
    let cwd = tempfile::tempdir().unwrap();
    let policy = otto_sandbox::SandboxPolicy {
        writable_roots: Vec::new(),
        deny_read: Vec::new(),
        network: otto_sandbox::NetworkPolicy::None,
        mach_services: None,
        trailing_rules: Vec::new(),
    };
    let runner = crate::engine::check_runner::Runner {
        cwd: cwd.path(),
        sandbox: Some(&policy),
        path: std::env::var("PATH").ok(),
        run_id: "run",
        lock: None,
        watch: None,
    };
    let own = "touch \"$TMPDIR/x\"";
    let other = format!("touch {}/x", cwd.path().canonicalize().unwrap().display());
    let jobs = [(own.to_string(), false), (other.clone(), false)];
    let ran = (runner.run(jobs, std::future::pending::<()>).await).unwrap();
    assert!(ran[own].passed, "{:?}", ran[own]);
    assert!(!ran[&other].passed, "{:?}", ran[&other]);
}

/// The run once `seen` holds.
async fn when(
    svc: &Arc<FlowsService>,
    id: &Id,
    what: &str,
    seen: impl Fn(&FlowRunSnapshot) -> bool,
) -> FlowRunSnapshot {
    for _ in 0..1_000 {
        let snap = svc.snapshot(id).await.unwrap();
        if seen(&snap) {
            return snap;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("never: {what}");
}

/// A command that passes once `mark` is there, and fails after a while without.
fn waits_for(mark: &Path) -> String {
    let mark = mark.display();
    format!(
        "i=0; while [ ! -e '{mark}' ] && [ $i -lt 300 ]; do sleep 0.05; i=$((i+1)); done; test -e '{mark}'"
    )
}

#[tokio::test]
async fn a_slow_command_holds_back_only_its_own_result() {
    let marks = tempfile::tempdir().unwrap();
    let mark = marks.path().join("go");
    let checklist = json!([
        {"title":"Quick","kind":"command","priority":"high","command":"grep -q work a.txt"},
        {"title":"Slow","kind":"command","priority":"high","command":waits_for(&mark)},
    ]);
    let (svc, id, _fs) = start(no_verifier(checklist, false)).await;
    let mid = when(&svc, &id, "the quick one is recorded", |s| {
        s.checks
            .first()
            .is_some_and(|c| c.status == CheckStatus::Passed)
    })
    .await;
    assert_eq!(mid.checks[1].status, CheckStatus::Pending);
    assert!(mid.checks[1].evidence.is_empty());
    std::fs::write(&mark, "").unwrap();
    let done = until(&svc, &id, RunStatus::Completed).await;
    for check in &done.checks {
        assert_eq!(rounds(check), [(1, true)], "{}", check.title);
    }
}

#[tokio::test]
async fn an_agent_judges_its_checks_while_ottos_command_still_runs() {
    let marks = tempfile::tempdir().unwrap();
    let mark = marks.path().join("judged");
    let checklist = json!([
        {"title":"The suite","kind":"command","priority":"high","command":waits_for(&mark)},
        {"title":"The names are clear","kind":"inspect","priority":"high"},
    ]);
    let executor = checklist_executor(
        plan(checklist, false, json!({})),
        Arc::new(move |turn, n, ids, _| {
            std::fs::write(&mark, "").unwrap();
            let rows = (ids.iter())
                .map(|id| json!({"id":id,"passed":true,"evidence":"a.txt:1 holds it"}))
                .collect();
            verifier_output(turn, n, rows, Vec::new())
        }),
    );
    let patch = json!({"checks_run_by_daemon":true,"max_worktrees":2,"max_parallel_agents":2});
    let (svc, id, _fs) = start_with(executor.clone(), Some(pipeline()), patch).await;
    let done = until(&svc, &id, RunStatus::Completed).await;
    for check in &done.checks {
        assert_eq!(rounds(check), [(1, true)], "{}", check.title);
    }
    assert_eq!(verifier_turns(&executor), 1);
}

/// [`TestHost`] with a folder of programs of its own before the others.
struct Programs(PathBuf);

#[async_trait]
impl crate::engine::CheckHost for Programs {
    async fn sandbox(&self, _: &str, _: &Path) -> Option<otto_sandbox::SandboxPolicy> {
        None
    }
    fn login_path(&self) -> Option<String> {
        Some(format!("{}:/usr/bin:/bin", self.0.display()))
    }
}

/// The install passed in the first round: the next one has a new checkout,
/// where only the suite is left to verify.
#[tokio::test]
async fn a_later_round_installs_before_the_suite_that_needs_it() {
    use std::os::unix::fs::PermissionsExt;
    let programs = tempfile::tempdir().unwrap();
    let npm = programs.path().join("npm");
    let script = "#!/bin/sh\nif [ \"$1\" = ci ]; then touch installed; exit 0; fi\n\
        test -f installed || { echo nothing is installed; exit 1; }\n\
        test $(grep -c work a.txt) -ge 2 || { echo too short; exit 1; }\n";
    std::fs::write(&npm, script).unwrap();
    std::fs::set_permissions(&npm, std::fs::Permissions::from_mode(0o755)).unwrap();
    let checklist = json!([
        {"title":"It installs","kind":"command","priority":"high","command":"npm ci"},
        {"title":"The suite passes","kind":"command","priority":"high","command":"npm test"},
    ]);
    let executor = no_verifier(checklist, false);
    let (svc, _, fs) = setup(executor.clone()).await;
    svc.set_check_host(Arc::new(Programs(programs.path().to_path_buf())));
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let req = request(&repo, pipeline(), json!({"checks_run_by_daemon":true}));
    let id = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    let done = until(&svc, &id, RunStatus::Completed).await;
    assert_eq!(rounds(&done.checks[1]), [(1, false), (2, true)]);
    let first = &done.checks[1].evidence[0];
    assert_eq!(first.output_tail.trim(), "too short");
}
