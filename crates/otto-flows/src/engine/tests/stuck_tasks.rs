//! A task whose review does not settle goes to the lead; the others go on.

use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

use super::build_review::{Paced, about, plan, start_on, steps};
use super::*;

fn deciding(turn: &FlowTurn) -> bool {
    turn.prompt.contains("PLAN CHANGE, DECIDE ONLY")
}

fn count(executor: &Paced, which: impl Fn(&FlowTurn) -> bool) -> usize {
    executor.calls().iter().filter(|t| which(t)).count()
}

/// The board's task over `file` and the open request, as the lead reads them.
fn asked(turn: &FlowTurn, file: &str) -> (Value, String) {
    let row = (context_items(&turn.prompt, "change-tasks").into_iter())
        .find(|r| r["description"] == format!("update {file}"))
        .unwrap();
    let requests = turn.prompt.split("Requests: ").nth(1).unwrap();
    let requests: Vec<Value> = serde_json::Deserializer::from_str(requests)
        .into_iter()
        .next()
        .unwrap()
        .unwrap();
    assert_eq!(requests[0]["waiting_tasks"], json!([row["id"]]));
    (row, requests[0]["id"].as_str().unwrap().to_string())
}

/// Writes the first of the files the task may change; a fixer all of them.
fn write(turn: &FlowTurn) -> Value {
    let owned = turn.prompt.split("may be changed): ").nth(1).unwrap();
    let owned: Vec<String> = serde_json::Deserializer::from_str(owned)
        .into_iter()
        .next()
        .unwrap()
        .unwrap();
    for file in owned {
        std::fs::write(turn.cwd.join(file), format!("{}\n", turn.label)).unwrap();
    }
    json!({"summary": "built"})
}

fn limits(n: usize) -> Value {
    json!({"max_worktrees": n, "max_parallel_agents": n})
}

#[tokio::test]
async fn a_review_that_needs_another_file_widens_the_task_not_the_fix_attempts() {
    let mock = MockFlowExecutor::new(|turn, _| match turn.role {
        _ if deciding(turn) => {
            let (task, _) = asked(turn, "a.txt");
            assert_eq!(task["can_be_edited"], true);
            assert!(turn.prompt.contains("Change new.txt: say it there, too"));
            json!({"summary": "the note belongs to it", "change": {"edit_tasks":
                [{"id": task["id"], "owned_files": ["new.txt"], "description": "write the note"}]}})
        }
        AgentRole::Planner => plan(&["a.txt"]),
        AgentRole::Implementer => write(turn),
        AgentRole::Fixer => {
            assert!(
                turn.prompt.contains("the note belongs to it"),
                "{}",
                turn.prompt
            );
            write(turn)
        }
        AgentRole::TaskReviewer => {
            assert!(turn.prompt.contains("outside: [{file"));
            let there = turn.prompt.contains("write the note");
            json!({"approved": there, "summary": "a note is missing", "outside":
                [{"file": "./new.txt", "change": "say it there, too"}, {"file": "a.txt", "change": "x"}]})
        }
        _ => json!({"summary": "covered"}),
    });
    let executor = Paced::new(mock, |_| false);
    let (svc, id, fs) = start_on(executor.clone(), steps(), limits(1)).await;
    let end = until(&svc, &id, RunStatus::Completed).await;
    assert_eq!(end.tasks.len(), 1);
    assert_eq!(end.tasks[0].owned_files, ["a.txt", "new.txt"]);
    assert_eq!(end.tasks[0].status, TaskStatus::Done);
    let change = &end.run.plan_changes[0];
    assert_eq!(change.status, PlanChangeStatus::Applied);
    assert_eq!(change.wants, ["Change new.txt: say it there, too"]);
    assert_eq!(count(&executor, |t| t.role == AgentRole::Fixer), 1);
    assert!(end.questions.is_empty(), "no person is asked");
    assert!(landed(fs.path().join("repo/new.txt")).is_ok());
}

/// Rejects a.txt until `fixed`; b.txt is built slowly and c.txt after both.
fn stuck(lead: impl Fn(&FlowTurn) -> Value + Send + Sync + 'static) -> Arc<MockFlowExecutor> {
    MockFlowExecutor::new(move |turn, _| match turn.role {
        _ if deciding(turn) => lead(turn),
        AgentRole::Planner => plan(&["a.txt", "b.txt", "c.txt"]),
        AgentRole::Implementer | AgentRole::Fixer => write(turn),
        AgentRole::TaskReviewer => {
            let ok = !about(turn, "a.txt") || turn.prompt.contains("sort it first");
            json!({"approved": ok, "summary": "the order is wrong"})
        }
        _ => json!({"summary": "covered"}),
    })
}

fn slow(turn: &FlowTurn) -> bool {
    turn.role == AgentRole::Implementer && about(turn, "b.txt")
}

#[tokio::test]
async fn a_task_out_of_attempts_is_reported_while_the_others_are_built() {
    let mock = stuck(|turn| {
        let (task, _) = asked(turn, "a.txt");
        json!({"summary": "sort first", "change": {"edit_tasks":
            [{"id": task["id"], "description": "sort it first"}]}})
    });
    let seen = Arc::new(AtomicBool::new(false));
    let executor = Paced::gated(mock, slow, seen.clone());
    let (svc, id, _fs) = start_on(executor.clone(), steps(), limits(2)).await;
    let wait = async {
        loop {
            let snap = svc.snapshot(&id).await.unwrap();
            if let Some(change) = snap.run.plan_changes.first() {
                return (change.clone(), snap);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    let (change, snap) = (tokio::time::timeout(Duration::from_secs(60), wait).await).unwrap();
    assert_eq!(snap.run.status, RunStatus::Running);
    assert_eq!(
        change.reason,
        "Task 1 (Update a.txt) still needs fixes after 2 attempts"
    );
    assert_eq!(change.waiting, std::slice::from_ref(&snap.tasks[0].id));
    let b = snap
        .tasks
        .iter()
        .find(|t| t.owned_files == ["b.txt"])
        .unwrap();
    assert_eq!(b.status, TaskStatus::InProgress, "it is not interrupted");
    seen.store(true, SeqCst);
    let end = until(&svc, &id, RunStatus::Completed).await;
    assert!(end.tasks.iter().all(|t| t.status == TaskStatus::Done));
    assert!(executor.in_time.load(SeqCst));
    assert_eq!(count(&executor, deciding), 1);
    let a = |t: &FlowTurn| t.role == AgentRole::Fixer && about(t, "a.txt");
    assert_eq!(
        count(&executor, a),
        3,
        "two attempts, then one the lead gave"
    );
    assert_eq!(count(&executor, slow), 1);
}

#[tokio::test]
async fn a_refused_stuck_task_ends_the_run_after_the_others() {
    let mock = stuck(|turn| {
        let (_, request) = asked(turn, "a.txt");
        json!({"summary": "no", "change": {"refused": [{"id": request, "reason": "the order matters"}]}})
    });
    let executor = Paced::new(mock, |_| false);
    let (svc, id, _fs) = start_on(executor.clone(), steps(), limits(1)).await;
    let end = until(&svc, &id, RunStatus::Failed).await;
    let error = end.run.error_message.unwrap();
    assert!(
        error.contains("task 1 still needs fixes after 2 attempts"),
        "{error}"
    );
    let status: Vec<_> = end.tasks.iter().map(|t| t.status).collect();
    assert_eq!(
        status,
        [TaskStatus::NeedsFixes, TaskStatus::Done, TaskStatus::Done]
    );
    assert_eq!(
        count(&executor, deciding),
        1,
        "a refusal is not asked again"
    );
}

#[tokio::test]
async fn a_stuck_task_goes_on_after_the_one_the_lead_adds() {
    let mock = MockFlowExecutor::new(|turn, _| match turn.role {
        _ if deciding(turn) => {
            json!({"summary": "a helper first", "change": {"tasks": [{"title": "Helper",
                "description": "update new.txt", "owned_files": ["new.txt"], "checks": [0]}],
                "checklist": [{"title": "The helper works"}]}})
        }
        AgentRole::Planner => plan(&["a.txt"]),
        AgentRole::Implementer => write(turn),
        AgentRole::Fixer => {
            assert!(
                turn.cwd.join("new.txt").exists(),
                "it is built on the helper"
            );
            write(turn)
        }
        AgentRole::TaskReviewer => {
            let ok = !about(turn, "a.txt") || turn.prompt.contains("a helper first");
            json!({"approved": ok, "summary": "needs a helper", "outside": ["new.txt"]})
        }
        _ => json!({"summary": "covered"}),
    });
    let executor = Paced::new(mock, |_| false);
    let (svc, id, _fs) = start_on(executor.clone(), steps(), limits(2)).await;
    let end = until(&svc, &id, RunStatus::Completed).await;
    assert_eq!(end.tasks.len(), 2);
    assert!(end.tasks.iter().all(|t| t.status == TaskStatus::Done));
    assert_eq!(count(&executor, |t| t.role == AgentRole::Fixer), 1);
}

/// The closing verification of the review runs out of attempts: what the lead
/// asks for then is built, not answered with the reply that was rejected.
#[tokio::test]
async fn a_rejected_fix_the_lead_edits_is_worked_on_again_in_build() {
    // The reviewer's verdict can come with its first reply or a repaired one.
    for forgets in [false, true] {
        rejected_fix_is_worked_on_again(forgets).await;
    }
}

async fn rejected_fix_is_worked_on_again(forgets: bool) {
    let checklist =
        json!([{"title": "a.txt keeps its header", "kind": "inspect", "priority": "high"}]);
    let finding = json!({"lens": "correctness", "severity": "major", "title": "Unsafe write",
        "file_path": "a.txt", "line_start": 1, "claim": "c", "evidence": "a.txt:1"});
    let closing = |t: &Value| {
        let text = t["description"].as_str().unwrap();
        text.contains("Make this check pass")
    };
    let inner = checklist_executor(
        super::plan(checklist, false, json!({})),
        Arc::new(|turn, n, ids, count| {
            let rows = (ids.iter())
                .map(|id| json!({"id": id, "passed": count != 2, "evidence": "a.txt:1"}))
                .collect();
            verifier_output(turn, n, rows, Vec::new())
        }),
    );
    let executor = OutputExecutor::new(move |turn, n| {
        if deciding(turn) {
            let rows = context_items(&turn.prompt, "change-tasks");
            let task = rows.into_iter().find(|t| closing(t)).unwrap();
            let change =
                json!({"edit_tasks": [{"id": task["id"], "description": "sort it first"}]});
            let reply = json!({"summary": "sort first", "change": change});
            return turn_output(turn, n, reply.to_string());
        }
        if turn.role == AgentRole::TaskReviewer {
            let ok = turn.prompt.contains("sort it first");
            let mut reply = json!({"approved": ok, "summary": "the order is wrong"});
            if forgets && !turn.prompt.contains("VALIDATION CORRECTION") {
                reply["approved"] = Value::Null;
            }
            return turn_output(turn, n, reply.to_string());
        }
        found_by_the_review_step(turn, n, &finding)
            .or_else(|| reviewer_reply(turn, n, &finding, "reverified"))
            .unwrap_or_else(|| (inner.script)(turn, n))
    });
    let patch = json!({"review_fix_iterations": 1, "review_lenses": ["correctness"],
        "delta_only_rereviews": false});
    let (svc, id, _fs) = start_review_run(executor.clone(), patch).await;
    let end = until(&svc, &id, RunStatus::Completed).await;
    let turns = executor.calls.lock().unwrap().clone();
    let decided = turns.iter().position(deciding).unwrap();
    let worked = (turns[decided..].iter())
        .filter(|t| matches!(t.role, AgentRole::Implementer | AgentRole::Fixer))
        .filter(|t| t.prompt.contains("sort it first"));
    assert_eq!(worked.count(), 1);
    let last = end.tasks.last().unwrap();
    assert_eq!(last.status, TaskStatus::Done);
    assert_eq!(last.fix_attempts, 2);
}

/// Skipping a second Build while the review's fix is being made leaves it alone.
#[tokio::test]
async fn skipping_a_later_build_does_not_skip_a_running_fix() {
    let finding = json!({"lens": "correctness", "severity": "major", "title": "Unsafe write",
        "file_path": "a.txt", "line_start": 1, "claim": "c", "evidence": "a.txt:1"});
    let mock = MockFlowExecutor::new(move |turn, _| match turn.role {
        AgentRole::Planner => super::build_review::plan(&["a.txt"]),
        AgentRole::Implementer | AgentRole::Fixer => {
            std::fs::write(turn.cwd.join("a.txt"), format!("{:?}\n", turn.role)).unwrap();
            json!({"summary": "built"})
        }
        // What Build has read is fine: the Review step finds it.
        AgentRole::LensReviewer if turn.label.starts_with("review") => {
            json!({"summary": "read", "findings": [finding]})
        }
        AgentRole::Skeptic if !turn.prompt.contains("Independently validate") => {
            json!({"summary": "checked"})
        }
        AgentRole::Skeptic => {
            let rows = extract_skeptic_findings(&turn.prompt);
            let verdict = |r: &Value| match r["status"] == "fixed" {
                true => "reverified",
                false => "verified",
            };
            json!({"verifications": rows.iter().map(|r| json!({"id": r["id"], "status": verdict(r), "note": "a.txt:1"})).collect::<Vec<_>>()})
        }
        _ => json!({"summary": "done", "approved": true}),
    });
    let gate = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let fixes = |turn: &FlowTurn| turn.role == AgentRole::Fixer;
    let paced = super::build_review::Paced::gated(mock, fixes, gate.clone());
    let (svc, _, fs) = setup(paced).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let steps = vec![
        step("tasks", StepKind::TaskList),
        step("implement", StepKind::Implement),
        step("review", StepKind::FullReview),
        step("claims", StepKind::VerifyFindings),
        step("fix", StepKind::FixLoop),
        step("again", StepKind::Implement),
    ];
    let patch = json!({"review_lenses": ["correctness"], "review_fix_iterations": 1,
        "delta_only_rereviews": false});
    let req = request(&repo, steps, patch);
    let id = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    let fixing = async {
        loop {
            let snap = svc.snapshot(&id).await.unwrap();
            if (snap.findings.iter()).any(|f| f.status == FindingStatus::Assigned) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), fixing)
        .await
        .expect("a fix runs");
    let skip = ControlFlowReq {
        action: ControlAction::SkipStep,
        step_key: Some("again".into()),
        reason: None,
        adopt_reply: false,
    };
    svc.control(&id, skip).await.unwrap();
    let snap = svc.snapshot(&id).await.unwrap();
    assert_eq!(snap.findings[0].status, FindingStatus::Assigned);
    assert!((snap.tasks.iter()).all(|t| t.status != TaskStatus::Skipped));
    gate.store(true, std::sync::atomic::Ordering::SeqCst);
    let end = until(&svc, &id, RunStatus::Completed).await;
    assert_eq!(end.findings[0].status, FindingStatus::Reverified);
}
