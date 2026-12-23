//! A task is not stopped by errors that were there before it.

use super::*;

/// Lists every error of the tree and fails while there is one.
const LINT: &str = "sh lint.sh";
const SCRIPT: &str = "echo 'old.go:3:1: unused x'\ngrep -n bad a.txt | sed 's/^/a.txt:/'\necho 'errors found'\nexit 1\n";

struct Run {
    svc: Arc<FlowsService>,
    id: Id,
    executor: Arc<OutputExecutor>,
    _fs: tempfile::TempDir,
}

const JUDGES: &str = "SAME FAILURE OR A NEW ONE";

async fn start(checklist: Value, writes: &'static str, skill: bool) -> Run {
    start_with(checklist, writes, skill, SCRIPT, json!({"summary": "ok"})).await
}

/// Build and Verify one task whose worker leaves `writes` in a.txt, on a
/// repository whose lint, `script`, already fails. `judged`: what the model
/// says that compares the lines that look new.
async fn start_with(
    checklist: Value,
    writes: &'static str,
    skill: bool,
    script: &str,
    judged: Value,
) -> Run {
    let executor = OutputExecutor::new(move |turn, n| {
        assert!(!turn.prompt.contains(IS_VERIFY), "Otto ran them itself");
        if turn.prompt.contains(JUDGES) {
            assert!(turn.read_only && turn.prompt.contains(LINT));
            return turn_output(turn, n, judged.to_string());
        }
        match turn.role {
            AgentRole::Planner => turn_output(
                turn,
                n,
                plan(checklist.clone(), true, json!({})).to_string(),
            ),
            AgentRole::Implementer | AgentRole::Fixer => {
                let text = writes;
                std::fs::write(turn.cwd.join("a.txt"), format!("base\n{text}\n")).unwrap();
                let reply = json!({"summary": "built", "skill_checks": [
                    {"skill": "go-lint", "kind": "skill", "passed": true, "detail": "followed"},
                    {"skill": "go-lint", "kind": "eval", "passed": false, "detail": "lint fails", "command": LINT},
                ]});
                let mut out = turn_output(turn, n, reply.to_string());
                out.commands = vec![observed(LINT, 1, "errors found")];
                out
            }
            _ => turn_output(turn, n, json!({"summary": "ok"}).to_string()),
        }
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    svc.set_check_host(Arc::new(check_runner::TestHost));
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    std::fs::write(repo.join("lint.sh"), script).unwrap();
    for args in [
        &["add", "lint.sh"][..],
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.invalid",
            "commit",
            "-qm",
            "Lint",
            "--",
            "lint.sh",
        ],
    ] {
        crate::token_opt::git(&repo, args).await.unwrap();
    }
    let steps = vec![
        step("tasks", StepKind::TaskList),
        step("implement", StepKind::Implement),
        step("verify", StepKind::VerifyGate),
    ];
    let patch =
        json!({"checks_run_by_daemon": true, "enforce_skill_evals": true, "verify_fix_rounds": 1});
    let mut req = request(&repo, steps, patch);
    if skill {
        req.skills = vec!["go-lint".into()];
    }
    let id = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    Run {
        svc,
        id,
        executor,
        _fs: fs,
    }
}

impl Run {
    fn prompts(&self, with: &str) -> Vec<String> {
        let calls = self.executor.calls.lock().unwrap();
        (calls.iter().map(|t| t.prompt.clone()))
            .filter(|p| p.contains(with))
            .collect()
    }
}

fn passes() -> Value {
    json!([{"title": "A is there", "kind": "command", "priority": "high", "command": "test -f a.txt"}])
}

#[tokio::test]
async fn an_evaluation_with_only_old_errors_goes_to_verify_with_both_counts() {
    let r = start(passes(), "work", true).await;
    let done = until(&r.svc, &r.id, RunStatus::Completed).await;
    assert!(r.prompts("SKILL CHECK CORRECTION").is_empty());
    let eval = &done.tasks[0].skill_checks[1];
    let detail = eval.detail.as_deref().unwrap();
    assert_eq!(eval.passed, Some(true));
    assert!(
        detail.contains("2 error line(s) before, 2 now, none new"),
        "{detail}"
    );
    let old = &done.checks[1];
    assert_eq!(
        (old.command.as_deref(), old.status),
        (Some(LINT), CheckStatus::Passed)
    );
    let e = old.evidence.last().unwrap();
    assert!(
        e.exit_code == Some(1) && e.summary.contains("none new"),
        "{e:?}"
    );
}

#[tokio::test]
async fn an_evaluation_with_a_new_error_still_stops_the_task() {
    let r = start(passes(), "bad", true).await;
    until(&r.svc, &r.id, RunStatus::Failed).await;
    let asked = r.prompts("SKILL CHECK CORRECTION");
    assert_eq!(asked.len(), 1);
    assert!(
        asked[0].contains("a.txt:2:bad") && asked[0].contains("1 new"),
        "{}",
        asked[0]
    );
    // The model gave no usable answer.
    assert!(asked[0].contains("nobody judged it"), "{}", asked[0]);
    assert!(!asked[0].contains("\nold.go:3:1"), "{}", asked[0]);
    let end = r.svc.snapshot(&r.id).await.unwrap();
    assert_eq!(end.tasks[0].status, TaskStatus::NeedsFixes);
    assert_eq!(end.checks.len(), 1);
}

#[tokio::test]
async fn a_tasks_own_check_with_old_errors_elsewhere_costs_no_fix() {
    let lint =
        json!([{"title": "Lint is clean", "kind": "command", "priority": "high", "command": LINT}]);
    let r = start(lint.clone(), "work", false).await;
    let seen = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let snap = r.svc.snapshot(&r.id).await.unwrap();
            if snap
                .checks
                .first()
                .is_some_and(|c| c.evidence.iter().any(|e| e.round > 0))
            {
                return snap;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });
    let Ok(mut seen) = seen.await else {
        panic!(
            "Verify looks at it: {:#?}",
            r.svc.snapshot(&r.id).await.unwrap().checks
        );
    };
    let check = seen.checks.remove(0);
    assert!(r.prompts("YOUR TASK'S OWN CHECKS FAILED").is_empty());
    let own = &check.evidence[0];
    assert!(
        own.round == 0 && own.summary.contains("Against the task's base"),
        "{own:?}"
    );
    let again = check.evidence.iter().find(|e| e.round > 0).unwrap();
    assert!(!again.passed, "Verify does not let it through: {again:?}");
    // An error in its own file is the task's to mend.
    let r = start(lint, "bad", false).await;
    tokio::time::timeout(Duration::from_secs(60), async {
        while r.prompts("YOUR TASK'S OWN CHECKS FAILED").is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("it goes back to the builder");
}

/// A log line has a time and a process id in it, which differ in every run.
#[tokio::test]
async fn what_looks_new_is_judged_once_before_it_counts() {
    let logs = "echo \"{\\\"time\\\":\\\"2026-12-23T19:58:42.$$+02:00\\\",\\\"level\\\":\\\"ERROR\\\",\\\"msg\\\":\\\"no such row\\\"}\"\necho '--- FAIL: TestRow (0.01s)'\nexit 1\n";
    let same = json!({"summary": "The same test fails", "new": []});
    let r = start_with(passes(), "work", true, logs, same).await;
    let done = until(&r.svc, &r.id, RunStatus::Completed).await;
    assert!(!r.prompts(JUDGES).is_empty());
    assert!(r.prompts("SKILL CHECK CORRECTION").is_empty());
    let detail = done.tasks[0].skill_checks[1].detail.as_deref().unwrap();
    assert!(detail.contains("a model compared"), "{detail}");
    assert_eq!(done.checks[1].status, CheckStatus::Passed);

    let other = json!({"summary": "Another one", "new": [{"line": "a.txt:2:bad", "why": "it is in no output before"}]});
    let r = start_with(passes(), "bad", true, SCRIPT, other).await;
    until(&r.svc, &r.id, RunStatus::Failed).await;
    let asked = r.prompts("SKILL CHECK CORRECTION");
    assert!(
        asked[0].contains("a.txt:2:bad (it is in no output before)")
            && !asked[0].contains("nobody judged"),
        "{}",
        asked[0]
    );
    // The repair left the same tree: the same outputs are judged once.
    assert_eq!(r.prompts(JUDGES).len(), 1);
}
