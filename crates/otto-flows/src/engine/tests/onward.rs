//! The blueprint goes on where its plan was made, and what it and its builders
//! are told.

use super::*;
use crate::engine::facts::{FACTS_STEP, SHEET};

/// A plan, its review and its blueprint; one fact when a turn asks for it.
fn script(turn: &FlowTurn, _: usize) -> Value {
    if turn.prompt.contains("# Collector: git history") {
        return json!({"answers": [{"q": 1, "not_found": [], "facts": [
            {"fact": "OLDFACT the file holds base", "proof": "a.txt:1", "quote": "base"}
        ]}], "conflicts": []});
    }
    if turn.prompt.contains("FACT QUESTIONS") {
        return json!({"summary": "asked", "collect": [
            {"collector": "git", "input": "the save action", "questions": ["Where is it saved?"]}
        ]});
    }
    match turn.role {
        AgentRole::Planner if turn.label.ends_with("· task-list") => {
            build_review::plan(&["a.txt"])
        }
        AgentRole::Planner => json!({"summary": "THEPLAN"}),
        AgentRole::PlanReviewer => json!({"summary": "THEREVIEW"}),
        AgentRole::Conductor => json!({"summary": "THESYNTHESIS"}),
        _ => json!({"summary": "done", "approved": true}),
    }
}

fn steps() -> Vec<FlowStepSpec> {
    vec![
        step("plan", StepKind::Plan),
        step("plan_review", StepKind::PlanReview),
        step("tasks", StepKind::TaskList),
    ]
}

/// Run `steps`. The turn `hold` is stopped by a pause; the run goes on after
/// `meanwhile` changed it and its fact sheet.
async fn ran_on(
    steps: Vec<FlowStepSpec>,
    patch: Value,
    hold: Option<usize>,
    meanwhile: fn(&mut FlowRunSnapshot, &mut Value),
) -> (FlowRunSnapshot, Vec<FlowTurn>) {
    let mut executor = MockFlowExecutor::new(script);
    Arc::get_mut(&mut executor).unwrap().hold_call = hold;
    let (svc, _, fs) = setup(executor.clone()).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let req = request(&repo, steps, patch);
    let id = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    if let Some(hold) = hold {
        tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                let live = svc.snapshot(&id).await.unwrap().agents;
                let up = (live.iter()).any(|a| a.finished_at.is_none() && a.session_id.is_some());
                if executor.calls.lock().unwrap().len() == hold && up {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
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
        let sheet = svc.store.checkpoint(&id, SHEET).await.unwrap();
        let mut sheet = sheet.unwrap_or_default();
        svc.store
            .change(&id, |snap, out| {
                meanwhile(snap, &mut sheet);
                crate::service::checkpoint(out, SHEET, &sheet);
                Ok(())
            })
            .await
            .unwrap();
        svc.control(&id, control(ControlAction::Resume))
            .await
            .unwrap();
    }
    let end = until(&svc, &id, RunStatus::Completed).await;
    let calls = executor.calls.lock().unwrap().clone();
    (end, calls)
}

fn last<'a>(calls: &'a [FlowTurn], job: &str) -> &'a FlowTurn {
    let job = format!("· {job}");
    (calls.iter().rev())
        .find(|t| t.label.ends_with(&job))
        .unwrap()
}

#[tokio::test]
async fn the_blueprint_goes_on_in_the_planners_conversation_with_only_what_is_new() {
    let mut steps = steps();
    // The scan waits for the facts, so the plan has them all.
    steps.insert(0, step("scan", StepKind::Scan));
    steps.insert(0, step(FACTS_STEP, StepKind::Scan));
    // Questions, collector, scan, plan; the plan review is stopped, and the
    // sheet has one more fact when the run goes on.
    let (end, calls) = ran_on(steps, json!({}), Some(5), |_, sheet| {
        let facts = sheet["sections"][0]["answers"][0]["facts"]
            .as_array_mut()
            .unwrap();
        let mut new = facts[0].clone();
        new["fact"] = json!("NEWFACT nobody else writes it");
        facts.push(new);
    })
    .await;
    let (plan, blueprint) = (last(&calls, "planner-0"), last(&calls, "task-list"));
    assert_eq!(blueprint.thread.as_deref(), Some("worker-4"));
    let row = (end.agents.iter().rev()).find(|a| a.label.ends_with("· task-list"));
    assert_eq!(row.unwrap().began, Some(AgentStart::Continued));
    // The same first bytes, which a conversation that has them is not sent.
    let (held, own) = blueprint.prompt.split_at(blueprint.shared_len);
    assert_eq!(held, &plan.prompt[..plan.shared_len]);
    assert!(held.contains("OLDFACT") && !held.contains("NEWFACT"));
    for told in [
        "Go on from your plan",
        "THEREVIEW",
        "NEWFACT",
        "Where is it saved?",
    ] {
        assert!(own.contains(told), "{told}: {own}");
    }
    for known in ["THEPLAN", "OLDFACT", "You worked on this before"] {
        assert!(!own.contains(known), "{known}: {own}");
    }
    assert_eq!(end.tasks.len(), 1);
}

#[tokio::test]
async fn a_plan_of_several_planners_or_of_another_model_gets_a_fresh_blueprint() {
    let two = json!({"extra_planners": [{"provider": "fake", "model": "second"}]});
    let mut both = steps();
    both[0].multi_model = true;
    let (_, calls) = ran_on(both, two, None, |_, _| {}).await;
    let blueprint = last(&calls, "task-list");
    assert!(blueprint.thread.is_none());
    assert!(blueprint.prompt.contains("THESYNTHESIS"));

    let (_, calls) = ran_on(steps(), json!({}), Some(2), |snap, _| {
        snap.run.config.roles.planner.model = Some("another".into());
    })
    .await;
    let blueprint = last(&calls, "task-list");
    assert!(blueprint.thread.is_none());
    for told in ["THEPLAN", "THEREVIEW"] {
        assert!(blueprint.prompt.contains(told), "{told}");
    }
}

#[tokio::test]
async fn a_blueprint_cut_off_in_the_planners_conversation_goes_on_there() {
    let (end, calls) = ran_on(steps(), json!({}), Some(3), |_, _| {}).await;
    let turns: Vec<_> = (calls.iter())
        .filter(|t| t.label.ends_with("· task-list"))
        .collect();
    assert_eq!(turns.len(), 2);
    for turn in &turns {
        assert_eq!(turn.thread.as_deref(), Some("worker-1"));
        assert!(!turn.prompt.contains("THEPLAN"), "{}", turn.prompt);
    }
    assert!(turns[1].prompt.contains("your turn was cut off"));
    assert_eq!(end.tasks.len(), 1);
}

#[tokio::test]
async fn the_plan_review_asks_what_the_coverage_turn_asked_and_only_deep_has_both() {
    for (depth, turns) in [("standard", 0), ("deep", 1)] {
        let (_, calls) = ran_on(steps(), json!({"depth": depth}), None, |_, _| {}).await;
        let covered = calls.iter().filter(|t| t.prompt.contains(IS_COVERAGE));
        assert_eq!(covered.count(), turns, "{depth}");
        let review = last(&calls, "review-plan");
        assert!(review.prompt.contains(tasks::PLAN_QUESTIONS), "{depth}");
        let blueprint = last(&calls, "task-list");
        assert!(!blueprint.prompt.contains(tasks::PLAN_QUESTIONS));
        assert!(
            (blueprint.prompt).contains("Answer each point of the plan review"),
            "{depth}"
        );
    }
    // Without a plan review the blueprint answers them itself.
    let mut unreviewed = steps();
    unreviewed.remove(1);
    let (_, calls) = ran_on(unreviewed, json!({}), None, |_, _| {}).await;
    let blueprint = last(&calls, "task-list");
    assert!(blueprint.prompt.contains(tasks::PLAN_QUESTIONS));
}

#[tokio::test]
async fn a_blueprint_plans_one_task_for_each_repository_unless_the_run_is_quick() {
    let rules = [
        "Plan one task for each repository, with its tests, including the test of the whole flow",
        "Split a repository only when the parts share no code, table or definition",
        "It contains no SQL, no code and no classification rules",
        "that you changed or dropped, with the reason, in notes",
        "Do not tell a task to run the full test suite or a full build",
    ];
    for (depth, asked) in [("standard", true), ("deep", true), ("quick", false)] {
        let only = vec![step("tasks", StepKind::TaskList)];
        let (_, calls) = ran_on(only, json!({"depth": depth}), None, |_, _| {}).await;
        let prompt = &last(&calls, "task-list").prompt;
        for rule in rules {
            assert_eq!(prompt.contains(rule), asked, "{depth}: {rule}");
        }
        // A mockup stays a task of its own at every depth.
        assert!(prompt.contains(tasks::MOCKUPS), "{depth}");
    }
}

#[tokio::test]
async fn a_builder_gets_every_word_of_the_notes_and_is_told_what_to_read_first() {
    let executor = MockFlowExecutor::new(|turn, _| match turn.role {
        AgentRole::Planner => {
            let mut plan = build_review::plan(&["user.txt"]);
            plan["tasks"][0]["notes"] =
                json!(format!("{}LASTWORD", "a known fact. ".repeat(2_000)));
            plan
        }
        _ => json!({"summary": "done", "approved": true}),
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let req = request(&repo, build_review::steps(), json!({}));
    let id = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    let end = until(&svc, &id, RunStatus::Completed).await;
    assert!(end.tasks[0].context.ends_with("LASTWORD"));
    let calls = executor.calls.lock().unwrap();
    let mut read = 0;
    for turn in calls
        .iter()
        .filter(|t| matches!(t.role, AgentRole::Implementer | AgentRole::TaskReviewer))
    {
        read += 1;
        assert!(turn.prompt.contains("LASTWORD"), "{:?}", turn.role);
        for rule in [
            "Start with the files this task changes and their direct callers",
            "Do not print many whole files at once",
            "Test suites that start containers run one after another",
        ] {
            assert!(turn.prompt.contains(rule), "{:?}: {rule}", turn.role);
        }
    }
    assert_eq!(read, 2);
}

#[test]
fn a_conversation_is_compacted_by_its_role_and_the_window_of_its_model() {
    let limits = |provider: Option<&str>, model: Option<&str>| {
        let who = FlowRoleAssignment {
            provider: provider.map(Into::into),
            model: model.map(Into::into),
            ..FlowRoleAssignment::default()
        };
        let limit = |role| crate::engine::reuse::context_limit(role, &who);
        assert_eq!(limit(AgentRole::Implementer), limit(AgentRole::Fixer));
        for role in [
            AgentRole::Scanner,
            AgentRole::PlanReviewer,
            AgentRole::TaskReviewer,
            AgentRole::Conductor,
        ] {
            assert_eq!(limit(role), limit(AgentRole::Planner), "{role:?}");
        }
        (limit(AgentRole::Planner), limit(AgentRole::Implementer))
    };
    for model in [
        "claude-opus-5-6",
        "claude-opus-4-6",
        "claude-sonnet-5",
        "claude-haiku-5-5-20260901",
        "claude-sonnet-4-5[1m]",
        "opus",
        "Sonnet",
        "opus[1m]",
    ] {
        let wide = limits(Some("claude"), Some(model));
        assert_eq!(wide, (600_000, 400_000), "{model}");
        assert_eq!(limits(None, Some(model)), wide, "{model}");
    }
    for (provider, model) in [
        ("claude", Some("claude-opus-4-20250514")),
        ("claude", Some("claude-sonnet-4-5-20250929")),
        ("claude", Some("claude-haiku-4-5")),
        ("claude", Some("claude-3-5-sonnet-20241022")),
        ("claude", Some("something-else")),
        ("claude", None),
        ("codex", Some("a-model")),
        ("codex", Some("opus")),
    ] {
        let narrow = limits(Some(provider), model);
        assert_eq!(narrow, (200_000, 250_000), "{provider} {model:?}");
    }
}
