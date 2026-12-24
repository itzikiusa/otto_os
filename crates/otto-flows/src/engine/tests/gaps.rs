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
    then: &[StepKind],
    plan: impl Fn(&dyn Fn(&str) -> String) -> Value + Send + Sync + 'static,
    judge: impl Fn(&str, usize) -> Value + Send + Sync + 'static,
    change: impl Fn(&dyn Fn(&str) -> String) -> Value + Send + Sync + 'static,
) -> (FlowRunSnapshot, Arc<MockFlowExecutor>) {
    let judged = AtomicUsize::new(0);
    // Only a fixer removes the cause of "Loud".
    let fixed = std::sync::atomic::AtomicBool::new(false);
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
                json!({"findings": [lead("Done", 1, "high"), lead("Loud", 2, "critical"), lead("Quiet", 3, "minor")]})
            }
            AgentRole::Skeptic => {
                let rows = extract_skeptic_findings(&turn.prompt);
                let mut ids = ids.lock().unwrap();
                for r in &rows {
                    let text = |key: &str| r[key].as_str().unwrap().to_string();
                    ids.insert(text("title"), text("id"));
                }
                let fixed = fixed.load(Ordering::SeqCst);
                let gone = |r: &Value| r["status"] == "fixed" && (fixed || r["title"] != "Loud");
                let verdict = |r: &Value| match gone(r) {
                    true => "reverified",
                    false => "verified",
                };
                json!({"verifications": rows.iter().map(|r| json!({"id": r["id"], "status": verdict(r), "note": "a.txt:1"})).collect::<Vec<_>>()})
            }
            AgentRole::LensReviewer => json!({"summary": "read", "findings": []}),
            AgentRole::Implementer | AgentRole::Fixer => {
                fixed.fetch_or(turn.role == AgentRole::Fixer, Ordering::SeqCst);
                std::fs::write(turn.cwd.join("a.txt"), format!("{}\n", turn.label)).unwrap();
                json!({"summary": "fixed"})
            }
            _ => json!({"summary": "done"}),
        }
    });
    let mut steps = vec![
        step("perf_scan", StepKind::Scan),
        step("tasks", StepKind::TaskList),
    ];
    let then = (then.iter()).map(|kind| step(json!(kind).as_str().unwrap(), *kind));
    steps.extend(then.chain([step("summary", StepKind::FinalSummary)]));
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
        &[StepKind::VerifyFindings],
        |id| {
            let mut tasks = fixing(&id("Done"));
            // Naming a finding is not fixing it.
            tasks[0]["notes"] = json!(format!("does not fix {}", id("Loud")));
            blueprint(json!({ "tasks": tasks }))
        },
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
        &[StepKind::VerifyFindings],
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
        &[StepKind::VerifyFindings],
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

/// A plan of five tasks and ten checks.
fn wide() -> (Vec<Value>, Vec<Value>) {
    let task = |n| json!({"title": format!("T{n}"), "description": "d", "owned_files": [format!("t{n}.txt")], "checks": [n]});
    let check = |n| json!({"title": format!("C{n}"), "kind": "inspect"});
    ((0..5).map(task).collect(), (0..10).map(check).collect())
}

fn added(findings: Value) -> (Value, Value) {
    (
        json!({"title": "New", "description": "d", "owned_files": ["new.txt"], "checks": [10], "findings": findings}),
        json!({"title": "New holds", "kind": "inspect"}),
    )
}

#[tokio::test]
async fn what_a_correction_adds_leaves_the_rest_of_the_plan() {
    let executor = MockFlowExecutor::new(|turn, _| {
        let (tasks, mut checks) = wide();
        let (task, check) = added(json!([]));
        if turn.prompt.contains(IS_CHANGE) {
            let same = json!({"title": "C9", "kind": "inspect"});
            return json!({"tasks": [task], "checklist": [same, check]});
        }
        checks[9]["kind"] = json!("api");
        match turn.prompt.contains(IS_PLAN) {
            true => blueprint(json!({"tasks": tasks, "checklist": checks})),
            false => json!({"summary": "done"}),
        }
    });
    let done = finished(&executor, steps()[1..].to_vec()).await;
    assert_eq!(count_of(&executor, IS_CHANGE), 1);
    assert_eq!((done.tasks.len(), done.checks.len()), (6, 11));
}

#[tokio::test]
async fn a_task_added_for_a_finding_leaves_the_rest_of_the_plan() {
    let (done, _) = planned_over_findings(
        &[StepKind::VerifyFindings],
        |id| {
            let (mut tasks, checks) = wide();
            tasks[0]["findings"] = json!([id("Done")]);
            blueprint(json!({"tasks": tasks, "checklist": checks}))
        },
        |_, _| unreachable!(),
        |id| {
            let (task, check) = added(json!([id("Loud")]));
            json!({"tasks": [task], "checklist": [check]})
        },
    )
    .await;
    assert_eq!((done.tasks.len(), done.checks.len()), (6, 11));
    assert_eq!(done.checks[10].task_ids, [done.tasks[5].id.clone()]);
}

/// A change that cannot be used leaves the plan as it was. What was found is
/// told as its question: the summary can become a pull request's text.
#[tokio::test]
async fn a_fact_the_plan_did_not_take_in_is_told_as_its_question() {
    let executor = MockFlowExecutor::new(|turn, _| {
        if turn.prompt.contains("# Collector: production settings") {
            return json!({"answers": [{"q": 1, "facts": [{"fact": "save.limit is 5150", "proof": "SELECT v FROM c", "quote": "5150"}]}]});
        }
        if turn.prompt.contains("FACT QUESTIONS") {
            return json!({"collect": []});
        }
        if turn.prompt.contains(IS_CHANGE) {
            // A check that Otto could not run.
            return json!({"tasks": [{"replaces": 0, "title": "Cap it at 5150"}],
                "checklist": [{"title": "Fast", "kind": "metric"}]});
        }
        match turn.prompt.contains(IS_PLAN) {
            true => blueprint(json!({"unknowns": [
                {"what": "The save limit", "needed_by": "Cap it", "collector": "settings", "question": "save.limit in production?"}]})),
            false => json!({"summary": "done"}),
        }
    });
    let done = finished(&executor, steps()).await;
    assert_eq!(done.tasks[0].title, "Cap it");
    let end = done.run.summary_markdown.unwrap();
    assert!(end.contains("- save.limit in production?"), "{end}");
    assert!(!end.contains("5150") && !end.contains("nobody"), "{end}");
}

#[tokio::test]
async fn every_unknown_is_told() {
    let executor = MockFlowExecutor::new(|turn, _| {
        let unknowns: Vec<_> = (0..30)
            .map(|n| json!({"what": format!("Value {n}.")}))
            .collect();
        match turn.prompt.contains(IS_PLAN) {
            true => blueprint(json!({ "unknowns": unknowns })),
            false => json!({"summary": "done"}),
        }
    });
    let done = finished(&executor, steps()[1..].to_vec()).await;
    let end = done.run.summary_markdown.unwrap();
    assert!(
        end.contains("- Value 23.") && end.contains("- Value 29."),
        "{end}"
    );
}

/// Stopped while the plan's gaps are closed, a run goes on with that plan:
/// the answers it already has belong to it.
#[tokio::test]
async fn a_stop_while_closing_the_gaps_keeps_the_plan_they_are_for() {
    let (plans, changes) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let executor = OutputExecutor::new(move |turn, n| {
        let said = |value: Value| turn_output(turn, n, value.to_string());
        let task = |title: &str| json!({"title": title, "description": "d", "owned_files": [format!("{title}.txt")], "checks": [0]});
        if turn.prompt.contains("FACT QUESTIONS") {
            return said(json!({"collect": [{"collector": "settings", "questions": ["first?"]}]}));
        }
        if turn.prompt.contains("# Collector: production settings") {
            return said(
                json!({"answers": [{"q": 1, "facts": [{"fact": "it is 50", "proof": "SELECT v FROM c", "quote": "50"}]}]}),
            );
        }
        if turn.prompt.contains("parts of it were rejected") {
            return said(json!({"checklist": [{"replaces": 0, "kind": "inspect"}]}));
        }
        if turn.prompt.contains(IS_CHANGE) {
            if changes.fetch_add(1, Ordering::SeqCst) == 0 {
                return AgentOutput {
                    error: Some("You've hit your usage limit".into()),
                    error_class: Some("usage_limit".into()),
                    ..turn_output(turn, n, "")
                };
            }
            return said(json!({"tasks": [{"replaces": 1, "title": "B at 50"}]}));
        }
        if turn.prompt.contains(IS_PLAN) {
            let tasks = match plans.fetch_add(1, Ordering::SeqCst) {
                0 => [task("A"), task("B")],
                _ => [task("Y"), task("Z")],
            };
            return said(blueprint(json!({"tasks": tasks,
                "checklist": [{"title": "Runs", "kind": "api"}],
                "unknowns": [{"what": "The limit", "collector": "settings", "question": "limit?"}]})));
        }
        said(json!({"summary": "done"}))
    });
    let (svc, _, fs) = setup(executor).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let req = request(&repo, steps()[..2].to_vec(), json!({}));
    let id = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    until(&svc, &id, RunStatus::Paused).await;
    super::planner_repos::resume(&svc, &id).await;
    let done = until(&svc, &id, RunStatus::Completed).await;
    let titles: Vec<_> = done.tasks.iter().map(|t| t.title.as_str()).collect();
    assert_eq!(titles, ["A", "B at 50"]);
    // The second look joined its collector's section, once.
    let sheet = svc.store.checkpoint(&id, crate::engine::facts::SHEET);
    let sheet = sheet.await.unwrap().unwrap();
    let sections = sheet["sections"].as_array().unwrap();
    assert_eq!(sections.len(), 1, "{sheet}");
    let asked: Vec<_> = (sections[0]["answers"].as_array().unwrap().iter())
        .map(|a| a["question"].as_str().unwrap())
        .collect();
    assert_eq!(asked, ["limit?", "first?"]);
}

/// What an accepted reason leaves out is not fixed after all, and nobody is
/// asked about it. Without a verdict, or with a no, it is fixed, and then the
/// summary does not call it left out.
#[tokio::test]
async fn only_an_accepted_reason_keeps_a_finding_from_the_fix_rounds() {
    let entry = |id: String| json!({"finding": id, "reason": "another team owns it"});
    for (judged, fixed) in [("accepted", false), ("cut", true), ("refused", true)] {
        let (done, _) = planned_over_findings(
            &[StepKind::FixLoop],
            move |id| {
                blueprint(json!({"tasks": fixing(&id("Done")),
                    "left_out": [entry(id("Loud")), entry(id("Quiet"))]}))
            },
            move |prompt, _| {
                let ids = prompt.split("\"finding\":\"").skip(1);
                let no = |rest: &str| json!({"finding": rest.split('"').next(), "why": "vague"});
                match judged {
                    "accepted" => json!({"refused": []}),
                    "refused" => json!({"refused": ids.map(no).collect::<Vec<_>>()}),
                    _ => json!({"summary": "The plan review reached its budget"}),
                }
            },
            |_| json!({"tasks": []}),
        )
        .await;
        let of = |title: &str| done.findings.iter().find(|f| f.title == title).unwrap();
        for title in ["Loud", "Quiet"] {
            let status = match fixed {
                true => FindingStatus::Reverified,
                false => FindingStatus::Verified,
            };
            assert_eq!(of(title).status, status, "{judged}: {title}");
            let told = format!("- {title}: another team owns it");
            let end = done.run.summary_markdown.as_deref().unwrap();
            assert_eq!(end.contains(&told), !fixed, "{judged}: {end}");
        }
        assert_eq!(of("Done").status, FindingStatus::Reverified);
        assert!(done.questions.is_empty(), "{:?}", done.questions);
    }
}

#[tokio::test]
async fn a_reason_nobody_judged_is_told_as_such() {
    let (done, executor) = planned_over_findings(
        &[StepKind::VerifyFindings],
        |id| {
            blueprint(json!({"tasks": fixing(&id("Done")),
                "left_out": [{"finding": id("Loud"), "reason": "another team owns it"}]}))
        },
        |_, _| json!({"summary": "The plan review reached its budget"}),
        |_| unreachable!(),
    )
    .await;
    assert_eq!(count_of(&executor, IS_CHANGE), 0);
    let told = "another team owns it The plan reviewer did not judge this.";
    for text in [
        done.steps[1].output_summary.as_deref().unwrap(),
        done.run.summary_markdown.as_deref().unwrap(),
    ] {
        assert!(text.contains(told), "{text}");
    }
}

/// "Another task's change removes the cause" is no reason to leave a finding
/// out: the task lists it, and what still stands after the build is fixed.
#[tokio::test]
async fn a_cause_another_task_should_remove_is_judged_after_the_build() {
    let (done, executor) = planned_over_findings(
        &[
            StepKind::Implement,
            StepKind::VerifyFindings,
            StepKind::FixLoop,
        ],
        |id| {
            blueprint(json!({"tasks": fixing(&id("Done")),
                "left_out": [{"finding": id("Loud"), "reason": "the task Fix removes the cause"}]}))
        },
        |prompt, _| {
            assert!(prompt.contains("that task has to list the finding"));
            let id = prompt.split("\"finding\":\"").nth(1).unwrap();
            json!({"refused": [{"finding": id.split('"').next(), "why": "the task has to list it"}]})
        },
        |id| json!({"tasks": [{"replaces": 0, "findings": [id("Done"), id("Loud")]}]}),
    )
    .await;
    let loud = done.findings.iter().find(|f| f.title == "Loud").unwrap();
    assert_eq!(loud.status, FindingStatus::Reverified);
    let calls = executor.calls.lock().unwrap();
    let fixes = |t: &&FlowTurn| t.role == AgentRole::Fixer && t.prompt.contains("Loud");
    assert_eq!(calls.iter().filter(fixes).count(), 1, "{:?}", done.tasks);
}

/// A correction that is the whole new plan and does not say so is taken as
/// one, when it does not work as a change of the first.
#[tokio::test]
async fn a_whole_new_plan_that_does_not_say_so_is_taken_as_one() {
    for flawed in ["tasks", "checklist"] {
        let executor = MockFlowExecutor::new(move |turn, _| {
            let task = |title: &str, file: &str| json!({"title": title, "description": "d", "owned_files": [file], "checks": [0]});
            if turn.prompt.contains(IS_CHANGE) {
                return json!({"tasks": [task("New", "src/")], "checklist": [{"title": "New holds", "kind": "inspect"}]});
            }
            if !turn.prompt.contains(IS_PLAN) {
                return json!({"summary": "done"});
            }
            match flawed {
                "tasks" => blueprint(json!({"tasks": [task("A", "src/"), task("B", "src/b.rs")]})),
                _ => blueprint(json!({"tasks": [task("A", "src/a.rs")],
                    "checklist": [{"title": "Old holds", "kind": "api"}]})),
            }
        });
        let done = finished(&executor, steps()[1..].to_vec()).await;
        assert_eq!(count_of(&executor, IS_CHANGE), 1);
        let tasks: Vec<_> = done.tasks.iter().map(|t| t.title.as_str()).collect();
        let checks: Vec<_> = done.checks.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(
            (tasks, checks),
            (vec!["New"], vec!["New holds"]),
            "{flawed}"
        );
        assert_eq!(done.checks[0].task_ids, [done.tasks[0].id.clone()]);
    }
}

/// A finding nobody fixes, left out by the plan or accepted by a person, does
/// not take a graver report of the same with it.
#[tokio::test]
async fn a_graver_report_of_a_finding_left_alone_is_judged_on_its_own() {
    let (svc, _, fs) = setup(MockFlowExecutor::new(|_, _| json!({"summary": "done"}))).await;
    fixture_repo(&fs.path().join("repo")).await;
    let req = request(&fs.path().join("repo"), steps()[2..].to_vec(), json!({}));
    let id = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    let mut snap = until(&svc, &id, RunStatus::Completed).await;
    let mut report = |lens: &str, severity: &str| {
        let req = json!({"lens": lens, "severity": severity, "title": "The save loop reads every row", "round": 1,
            "file_path": "a.txt", "line_start": 1, "claim": "It reads all", "evidence": "a.txt:1"});
        crate::service::record_finding(&mut snap, serde_json::from_value(req).unwrap())
            .map(|f| {
                let own = f.duplicate_of.is_none();
                let at = snap.findings.iter().position(|x| x.id == f.id).unwrap();
                if own {
                    snap.findings[at].status = FindingStatus::Verified;
                    snap.findings[at].leave_out(lens == "performance");
                }
                own
            })
            .unwrap()
    };
    assert!(report("performance", "minor"));
    assert!(!report("tests", "minor"), "the same again");
    assert!(report("correctness", "blocker"), "worse");
    assert!(
        !report("architecture", "blocker"),
        "one of its own is enough"
    );
}

/// Refuted by the review after the build, a finding gives back what was merged
/// into it, and only that is looked at again.
#[tokio::test]
async fn what_was_merged_into_a_finding_refuted_after_the_build_is_judged_alone() {
    let executor = MockFlowExecutor::new(|turn, _| match turn.role {
        AgentRole::Scanner => {
            let lead = |title: &str, cost: u32| {
                json!({"title": title, "severity": "minor", "file_path": "a.txt", "line_start": 1,
                    "claim": format!("{title} costs {cost} ms"), "evidence": "a.txt"})
            };
            json!({"findings": [lead("Wrong", 1), lead("Same", 20), lead("Stands", 40)]})
        }
        AgentRole::Skeptic => {
            let rows = extract_skeptic_findings(&turn.prompt);
            let id = |title: &str| rows.iter().find(|r| r["title"] == title).map(|r| &r["id"]);
            let baseline = turn.prompt.contains("Count independent causes only");
            let verdicts = rows.iter().map(|r| match r["title"].as_str() {
                Some("Same") if baseline => json!({"id": r["id"], "status": "refuted", "duplicate_of": id("Wrong"), "note": "a.txt:1"}),
                // Its own duplicate: nobody judged it before the build.
                Some("Wrong") if baseline => json!({"id": r["id"], "status": "refuted", "duplicate_of": r["id"], "note": "a.txt:1"}),
                Some("Wrong") if !baseline => json!({"id": r["id"], "status": "refuted", "note": "a.txt:1"}),
                _ => json!({"id": r["id"], "status": "verified", "note": "a.txt:1"}),
            });
            json!({"verifications": verdicts.collect::<Vec<_>>()})
        }
        AgentRole::Implementer => {
            std::fs::write(turn.cwd.join("a.txt"), "built\n").unwrap();
            json!({"summary": "built"})
        }
        _ if turn.prompt.contains(IS_PLAN) => blueprint(json!({})),
        _ => json!({"summary": "done"}),
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let steps = vec![
        step("perf_scan", StepKind::Scan),
        step("tasks", StepKind::TaskList),
        step("implement", StepKind::Implement),
        step("claims", StepKind::VerifyFindings),
    ];
    let patch = json!({"finding_target": 3, "max_parallel_agents": 1});
    let req = request(&repo, steps, patch);
    let id = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    let done = until(&svc, &id, RunStatus::Completed).await;
    let same = done.findings.iter().find(|f| f.title == "Same").unwrap();
    assert_eq!(
        (same.status, &same.duplicate_of),
        (FindingStatus::Verified, &None)
    );
    let calls = executor.calls.lock().unwrap();
    let looks: Vec<Vec<String>> = (calls.iter())
        .filter(|t| t.role == AgentRole::Skeptic)
        .map(|t| {
            let rows = extract_skeptic_findings(&t.prompt);
            (rows.iter())
                .map(|r| r["title"].as_str().unwrap().into())
                .collect()
        })
        .collect();
    assert_eq!(looks.last().unwrap(), &["Same"], "{looks:?}");
}

/// A plan change while the plan is written: the plan is written again.
#[tokio::test]
async fn a_repository_added_while_the_gaps_are_closed_is_planned() {
    use super::planner_repos::{Runs, answers, by, folders, repos_at, resume, started, text};
    use std::sync::atomic::AtomicBool;

    let (entered, go) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );
    let (seen, wait) = (entered.clone(), go.clone());
    let executor = Runs::new(move |turn, _| {
        if turn.prompt.contains("FACT QUESTIONS") {
            return json!({"collect": []});
        }
        if turn.prompt.contains("# Collector: production settings") {
            seen.store(true, Ordering::SeqCst);
            let start = std::time::Instant::now();
            while !wait.load(Ordering::SeqCst) && start.elapsed() < Duration::from_secs(20) {
                std::thread::sleep(Duration::from_millis(5));
            }
            return json!({"answers": [{"q": 1, "facts": [], "not_found": ["limit"]}]});
        }
        let mut reply = answers(turn, &json!({"summary": "s", "repos": []}));
        if turn.prompt.contains(IS_PLAN) {
            let asked = turn.prompt.contains("Show it there");
            assert_eq!(asked, folders(&turn.cwd).len() == 2);
            reply["unknowns"] =
                json!([{"what": "The limit", "collector": "settings", "question": "limit?"}]);
        }
        reply
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let repos = repos_at(fs.path(), &["api", "web"]).await;
    let steps = vec![
        step(FACTS_STEP, StepKind::Scan),
        step("list", StepKind::TaskList),
        step("implement", StepKind::Implement),
        step("summary", StepKind::FinalSummary),
    ];
    let id = started(&svc, &repos[0], steps, json!({}), by(&repos[..1])).await;
    while !entered.load(Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let pause = ControlFlowReq {
        action: ControlAction::Pause,
        step_key: None,
        reason: None,
        adopt_reply: false,
    };
    svc.control(&id, pause).await.unwrap();
    let web = text(&repos[1]);
    svc.add_repository(&id, &"u".to_string(), &web, "Show it there")
        .await
        .unwrap();
    go.store(true, Ordering::SeqCst);
    resume(&svc, &id).await;
    let done = until(&svc, &id, RunStatus::Completed).await;
    let titles: Vec<_> = done.tasks.iter().map(|t| t.title.as_str()).collect();
    assert_eq!(titles, ["Change api", "Change web"]);
}
