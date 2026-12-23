//! What a plan does not know: looked up once more, then an open risk.

use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::engine::facts::FACTS_STEP;

const IS_PLAN: &str = "Write the blueprint for this run";
const IS_CHANGE: &str = "VALIDATION CORRECTION";

fn blueprint(extra: Value) -> Value {
    let mut plan = json!({"summary": "s", "goal": "g",
        "tasks": [{"title": "Cap it", "description": "d", "owned_files": ["a.txt"], "checks": [0]}],
        "checklist": [{"title": "Reads well", "kind": "inspect"}]});
    for (key, value) in extra.as_object().unwrap() {
        plan[key] = value.clone();
    }
    plan
}

fn steps() -> Vec<FlowStepSpec> {
    vec![
        step(FACTS_STEP, StepKind::Scan),
        step("tasks", StepKind::TaskList),
        step("summary", StepKind::FinalSummary),
    ]
}

/// A run of [`steps`] to its end, `first` changing the snapshot before it.
async fn finished(executor: &Arc<MockFlowExecutor>, steps: Vec<FlowStepSpec>) -> FlowRunSnapshot {
    let (svc, _, fs) = setup(executor.clone()).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let run = svc
        .start("w".into(), "u".into(), request(&repo, steps, json!({})))
        .await
        .unwrap();
    until(&svc, &run.run.id, RunStatus::Completed).await
}

fn count_of(executor: &MockFlowExecutor, words: &str) -> usize {
    let calls = executor.calls.lock().unwrap();
    calls.iter().filter(|t| t.prompt.contains(words)).count()
}

#[tokio::test]
async fn an_unknown_is_looked_up_again_and_what_stays_open_is_a_risk() {
    let executor = MockFlowExecutor::new(|turn, _| {
        if turn.prompt.contains("# Collector: production settings") {
            assert!(turn.prompt.contains("save.limit in production?"));
            assert!(turn.prompt.contains("Look in another place"));
            assert!(turn.otto_tools && turn.read_only);
            return json!({"answers": [
                {"q": 1, "facts": [{"fact": "save.limit is 50", "proof": "SELECT v FROM c WHERE k='save.limit' LIMIT 1", "quote": "50"}]},
                {"q": 2, "facts": [], "not_found": ["pool.size, looked in both tables"]}]});
        }
        if turn.prompt.contains("FACT QUESTIONS") {
            return json!({"collect": []});
        }
        if turn.prompt.contains(IS_CHANGE) {
            assert!(turn.prompt.contains("save.limit is 50"));
            return json!({"tasks": [{"replaces": 0, "title": "Cap it at 50"}]});
        }
        if turn.prompt.contains(IS_PLAN) {
            assert!(turn.prompt.contains("unknowns: every value"));
            return blueprint(json!({"unknowns": [
                {"what": "The save limit", "needed_by": "Cap it", "collector": "settings", "question": "save.limit in production?"},
                {"what": "The pool size", "needed_by": "Cap it", "collector": "settings", "question": "pool.size in production?"},
                {"what": "Whether two sites share it", "needed_by": "Cap it"}]}));
        }
        json!({"summary": "done"})
    });
    let done = finished(&executor, steps()).await;
    assert_eq!(done.tasks[0].title, "Cap it at 50");
    assert_eq!(count_of(&executor, "# Rules for every fact collector"), 1);
    let board = done.steps[1].output_summary.as_deref().unwrap();
    let end = done.run.summary_markdown.as_deref().unwrap();
    for text in [board, end] {
        assert!(text.contains("## Open risks"), "{text}");
        assert!(text.contains("The pool size (needed by: Cap it)"), "{text}");
        assert!(text.contains("Whether two sites share it"), "{text}");
        assert!(!text.contains("The save limit"), "{text}");
    }
}

#[tokio::test]
async fn a_plan_without_unknowns_costs_no_extra_turn() {
    let executor = MockFlowExecutor::new(|turn, _| {
        if turn.prompt.contains("FACT QUESTIONS") {
            return json!({"collect": []});
        }
        if turn.prompt.contains(IS_PLAN) {
            return blueprint(json!({}));
        }
        json!({"summary": "done"})
    });
    let done = finished(&executor, steps()).await;
    assert_eq!(count_of(&executor, "# Rules for every fact collector"), 0);
    assert_eq!(count_of(&executor, IS_CHANGE), 0);
    let end = done.run.summary_markdown.unwrap();
    assert!(!end.contains("Open risks"), "{end}");
}

/// Without the facts step nobody looks, and the risk is still told.
#[tokio::test]
async fn an_unknown_nobody_can_look_up_is_a_risk() {
    let executor = MockFlowExecutor::new(|turn, _| match turn.prompt.contains(IS_PLAN) {
        true => blueprint(json!({"unknowns": [
            {"what": "The limit", "collector": "settings", "question": "limit?"}]})),
        false => json!({"summary": "done"}),
    });
    let done = finished(&executor, steps()[1..].to_vec()).await;
    assert_eq!(count_of(&executor, "# Rules for every fact collector"), 0);
    let end = done.run.summary_markdown.unwrap();
    assert!(end.contains("- The limit"), "{end}");
}

/// A scan with four confirmed findings, then `plan` for the blueprint and
/// `change` for its repair; `judge`: what the plan reviewer refuses.
async fn planned_over_findings(
    plan: impl Fn(&dyn Fn(&str) -> String) -> Value + Send + Sync + 'static,
    judge: impl Fn(&str, usize) -> Value + Send + Sync + 'static,
    change: impl Fn(&dyn Fn(&str) -> String) -> Value + Send + Sync + 'static,
) -> (FlowRunSnapshot, Arc<MockFlowExecutor>) {
    let judged = AtomicUsize::new(0);
    let ids: Mutex<HashMap<String, String>> = Mutex::default();
    let executor = MockFlowExecutor::new(move |turn, _| {
        let id = |title: &str| ids.lock().unwrap()[title].clone();
        if turn.prompt.contains("LEFT OUT: the plan") {
            return judge(&turn.prompt, judged.fetch_add(1, Ordering::SeqCst));
        }
        if turn.prompt.contains(IS_CHANGE) {
            assert!(turn.prompt.contains(&id("Loud")), "{}", turn.prompt);
            assert!(!turn.prompt.contains("Quiet\" (it has no task"));
            return change(&id);
        }
        if turn.prompt.contains(IS_PLAN) {
            assert!(
                turn.prompt
                    .contains("Every confirmed finding of severity blocker")
            );
            return plan(&id);
        }
        match turn.role {
            AgentRole::Scanner => {
                let lead = |title: &str, line: u32, severity: &str| {
                    json!({"title": title, "severity": severity, "file_path": "a.txt", "line_start": 1,
                    "claim": format!("{title} costs {line} ms; production value unknown: x{line}"), "evidence": "a.txt"})
                };
                json!({"findings": [lead("Done", 1, "high"), lead("Loud", 2, "critical"), lead("Quiet", 3, "low")]})
            }
            AgentRole::Skeptic => {
                let rows = extract_skeptic_findings(&turn.prompt);
                let mut ids = ids.lock().unwrap();
                for r in &rows {
                    let text = |key: &str| r[key].as_str().unwrap().to_string();
                    ids.insert(text("title"), text("id"));
                }
                json!({"verifications": rows.iter().map(|r| json!({"id": r["id"], "status": "verified", "note": "a.txt:1"})).collect::<Vec<_>>()})
            }
            _ => json!({"summary": "done"}),
        }
    });
    let steps = vec![
        step("perf_scan", StepKind::Scan),
        step("tasks", StepKind::TaskList),
        step("verify_findings", StepKind::VerifyFindings),
        step("summary", StepKind::FinalSummary),
    ];
    let (svc, _, fs) = setup(executor.clone()).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let patch = json!({"finding_target": 3, "max_parallel_agents": 1});
    let run = svc
        .start("w".into(), "u".into(), request(&repo, steps, patch))
        .await
        .unwrap();
    let done = until(&svc, &run.run.id, RunStatus::Completed).await;
    (done, executor)
}

fn fixing(id: &str) -> Value {
    json!([{"title": "Fix", "description": "d", "owned_files": ["a.txt"], "checks": [0], "findings": [id]}])
}

#[tokio::test]
async fn a_serious_finding_without_task_or_reason_goes_back_to_the_planner() {
    let (done, executor) = planned_over_findings(
        |id| blueprint(json!({"tasks": fixing(&id("Done"))})),
        |prompt, _| {
            assert!(prompt.contains("another team owns it"));
            json!({"refused": []})
        },
        |id| json!({"left_out": [{"finding": id("Loud"), "reason": "another team owns it", "gain": "2 ms per call"}]}),
    )
    .await;
    assert_eq!(count_of(&executor, IS_CHANGE), 1);
    assert_eq!(count_of(&executor, "LEFT OUT: the plan"), 1);
    let end = done.run.summary_markdown.unwrap();
    assert!(
        end.contains("- Loud: another team owns it Expected gain: 2 ms per call."),
        "{end}"
    );
    assert!(
        end.contains("1 smaller finding that no task names"),
        "{end}"
    );
    assert!(!end.contains("Done: "), "{end}");
    // Confirmed on a value nobody read, and nothing in the plan says so.
    assert!(end.contains("needed by: Loud"), "{end}");
}

#[tokio::test]
async fn a_refused_reason_is_asked_again_once_and_then_told() {
    let (done, executor) = planned_over_findings(
        |id| {
            blueprint(json!({"tasks": fixing(&id("Done")),
                "left_out": [{"finding": id("Loud"), "reason": "later", "gain": null}]}))
        },
        |prompt, n| {
            assert_eq!(prompt.contains("no time"), n == 1);
            let id = prompt.split("\"finding\":\"").nth(1).unwrap();
            let id = id.split('"').next().unwrap();
            json!({"refused": [{"finding": id, "why": format!("vague {n}")}]})
        },
        |id| json!({"left_out": [{"finding": id("Loud"), "reason": "no time"}]}),
    )
    .await;
    assert_eq!(count_of(&executor, "LEFT OUT: the plan"), 2);
    let end = done.run.summary_markdown.unwrap();
    assert!(
        end.contains("- Loud: no time The plan reviewer did not accept this: vague 1 Expected gain: not estimated."),
        "{end}"
    );
}

#[tokio::test]
async fn a_plan_that_fixes_every_serious_finding_is_not_asked_again() {
    let (_, executor) = planned_over_findings(
        |id| {
            let mut tasks = fixing(&id("Done"));
            tasks[0]["findings"] = json!([id("Done"), id("Loud")]);
            blueprint(json!({ "tasks": tasks }))
        },
        |_, _| unreachable!(),
        |_| unreachable!(),
    )
    .await;
    assert_eq!(count_of(&executor, IS_CHANGE), 0);
}
