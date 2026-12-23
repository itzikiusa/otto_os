//! What a plan does not know: looked up once more, then an open risk.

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
