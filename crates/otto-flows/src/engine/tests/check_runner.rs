//! Otto's own command checks end to end on the fake agent: a pass costs no
//! verifier turn, a failure goes to the builder and is run again, and a
//! failure from before the flow is not charged to the change; a check the
//! depth cap set aside is never run.

use super::*;

/// Unconfined, as sessions are with the process sandbox off.
struct TestHost;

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
    let (svc, _, fs) = setup(executor.clone()).await;
    svc.set_check_host(Arc::new(TestHost));
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let steps = vec![
        step("tasks", StepKind::TaskList),
        step("implement", StepKind::Implement),
        step("verify", StepKind::VerifyGate),
        step("summary", StepKind::FinalSummary),
    ];
    let req = request(&repo, steps, json!({"checks_run_by_daemon": true}));
    let run = svc.start("w".into(), "u".into(), req).await.unwrap();
    (svc, run.run.id, fs)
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

#[tokio::test]
async fn a_check_set_aside_by_the_depth_cap_is_never_run_by_otto() {
    // One task, two command checks, a cap of one: the low-priority one is
    // marked not relevant at the blueprint and Otto must not run it.
    let marks = tempfile::tempdir().unwrap();
    let marker = marks.path().join("capped-ran");
    let capped = format!("touch {}", marker.display());
    let checklist = json!([
        {"title":"A changed","kind":"command","priority":"high","command":"grep -q work a.txt"},
        {"title":"Set aside","kind":"command","priority":"low","command":capped},
    ]);
    let executor = no_verifier(checklist, true);
    let (svc, _, fs) = setup(executor.clone()).await;
    svc.set_check_host(Arc::new(TestHost));
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let steps = vec![
        step("tasks", StepKind::TaskList),
        step("implement", StepKind::Implement),
        step("verify", StepKind::VerifyGate),
        step("summary", StepKind::FinalSummary),
    ];
    let config = json!({"checks_run_by_daemon": true, "max_checks_per_task": 1});
    let run = svc
        .start("w".into(), "u".into(), request(&repo, steps, config))
        .await
        .unwrap();
    let done = until(&svc, &run.run.id, RunStatus::Completed).await;
    let set_aside = done.checks.iter().find(|c| c.title == "Set aside").unwrap();
    assert_eq!(set_aside.status, CheckStatus::NotRelevant);
    assert!(set_aside.evidence.is_empty(), "{:?}", set_aside.evidence);
    let kept = done.checks.iter().find(|c| c.title == "A changed").unwrap();
    assert_eq!(kept.status, CheckStatus::Passed);
    assert!(!marker.exists(), "Otto ran a check the cap set aside");
    assert_eq!(verifier_turns(&executor), 0);
}
