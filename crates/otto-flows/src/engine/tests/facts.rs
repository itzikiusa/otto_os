//! The Collect facts step: questions, read-only collectors, proof checked in
//! code, and who gets the fact sheet.

use super::*;
use crate::engine::facts::{FACTS_STEP, SHEET};

fn asks(rows: &[(&str, &[&str])]) -> Value {
    let rows: Vec<_> = (rows.iter())
        .map(|(who, questions)| json!({"collector": who, "input": "the save action", "questions": questions}))
        .collect();
    json!({"summary": "asked", "collect": rows})
}

fn answer(fact: &str, proof: &str, quote: &str) -> Value {
    json!({"answers": [{"q": 1, "facts": [{"fact": fact, "proof": proof, "quote": quote}], "not_found": []}], "conflicts": []})
}

/// Which collector a turn is, by its heading.
fn collector(turn: &FlowTurn) -> Option<&'static str> {
    [
        ("# Collector: files", "files"),
        ("# Collector: git history", "git"),
        ("# Collector: production settings", "settings"),
        ("# Collector: database facts", "database"),
        ("# Collector: logs and traces", "logs"),
        ("# Collector: tickets", "tickets"),
    ]
    .into_iter()
    .find_map(|(heading, key)| turn.prompt.contains(heading).then_some(key))
}

fn facts_step() -> FlowStepSpec {
    step(FACTS_STEP, StepKind::Scan)
}

async fn finished(
    executor: &Arc<MockFlowExecutor>,
    steps: Vec<FlowStepSpec>,
    patch: Value,
) -> (FlowRunSnapshot, Value) {
    let (svc, _, fs) = setup(executor.clone()).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let run = svc
        .start("w".into(), "u".into(), request(&repo, steps, patch))
        .await
        .unwrap();
    let done = until(&svc, &run.run.id, RunStatus::Completed).await;
    let sheet = svc.store.checkpoint(&run.run.id, SHEET).await.unwrap();
    (done, sheet.unwrap_or_default())
}

#[tokio::test]
async fn collectors_answer_and_only_proven_facts_reach_the_other_roles() {
    let executor = MockFlowExecutor::new(|turn, _| match collector(turn) {
        Some("files") => json!({"answers": [{"q": 1, "facts": [
            {"fact": "GOOD the file holds base", "proof": "a.txt:1", "quote": "base"},
            {"fact": "WRONGLINE", "proof": "a.txt:7", "quote": "base"},
            {"fact": "WRONGQUOTE", "proof": "b.txt:1", "quote": "something else"},
            {"fact": "NOPROOF", "proof": "I read it", "quote": "base"},
            {"fact": "OUTSIDE", "proof": "../../etc/hosts:1", "quote": "localhost"}
        ], "not_found": ["MISSING the retry count, looked in a.txt"]}], "conflicts": []}),
        Some("settings") => {
            assert!(turn.prompt.contains("GOOD the file holds base"));
            assert!(
                !turn.prompt.contains("WRONGLINE"),
                "an unproven fact went on"
            );
            answer(
                "PRODVALUE save.limit is 50",
                "SELECT v FROM config WHERE k='save.limit' -> 50",
                "50",
            )
        }
        Some(other) => panic!("nobody asked {other}"),
        None if turn.prompt.contains("FACT QUESTIONS") => asks(&[
            ("files", &["Where is it saved?"]),
            ("settings", &["Value of save.limit?"]),
        ]),
        None => json!({"summary": "planned", "approved": true}),
    });
    let (done, sheet) = finished(
        &executor,
        vec![
            facts_step(),
            step("scan", StepKind::Scan),
            step("plan", StepKind::Plan),
            step("plan_review", StepKind::PlanReview),
        ],
        json!({}),
    )
    .await;
    let calls = executor.calls.lock().unwrap();
    // One lead turn, two collectors, then the three steps.
    assert_eq!(calls.len(), 6);
    for turn in &calls[1..3] {
        assert!(turn.read_only, "{}", turn.label);
        assert!(turn.prompt.contains("# Rules for every fact collector"));
        assert!(turn.prompt.contains("1. "));
    }
    assert!(!calls[1].otto_tools && calls[2].otto_tools);
    for turn in &calls[3..] {
        assert!(!turn.otto_tools, "{}", turn.label);
        for held in ["GOOD", "PRODVALUE", "MISSING", "a.txt:1"] {
            assert!(turn.prompt.contains(held), "{} has no {held}", turn.label);
        }
        for dropped in ["WRONGLINE", "WRONGQUOTE", "NOPROOF", "OUTSIDE"] {
            assert!(
                !turn.prompt.contains(dropped),
                "{} has {dropped}",
                turn.label
            );
        }
    }
    assert_eq!(sheet["sections"][0]["dropped"], 4);
    let summary = done.steps[0].output_summary.as_deref().unwrap();
    assert!(
        summary.contains("2 facts") && summary.contains("4 dropped"),
        "{summary}"
    );
}

#[tokio::test]
async fn a_collector_without_access_or_that_fails_does_not_stop_the_run() {
    let executor = MockFlowExecutor::new(|turn, _| match collector(turn) {
        Some("logs") => {
            json!({"answers": [{"q": 1, "facts": [], "not_found": ["not available: 401 from the log service"]}]})
        }
        Some("tickets") => json!({"summary": "no answers in it"}),
        Some("files") => answer("GOOD", "a.txt:1", "base"),
        Some(other) => panic!("nobody asked {other}"),
        None if turn.prompt.contains("FACT QUESTIONS") => asks(&[
            ("files", &["a?"]),
            ("logs", &["p95?"]),
            ("tickets", &["why?"]),
            ("nonsense", &["x?"]),
            ("git", &[]),
        ]),
        None => json!({"summary": "planned"}),
    });
    let (_, sheet) = finished(
        &executor,
        vec![facts_step(), step("plan", StepKind::Plan)],
        json!({}),
    )
    .await;
    let calls = executor.calls.lock().unwrap();
    let plan = &calls.last().unwrap().prompt;
    assert!(
        plan.contains("not available: 401 from the log service"),
        "{plan}"
    );
    assert!(plan.contains("GOOD"));
    let tickets = (sheet["sections"].as_array().unwrap().iter())
        .find(|s| s["collector"] == "tickets")
        .unwrap();
    assert!(
        tickets["missing"].as_str().unwrap().contains("no answers"),
        "{tickets}"
    );
}

#[tokio::test]
async fn the_git_collector_works_in_a_checkout_of_its_own_and_its_commits_are_checked() {
    let executor = MockFlowExecutor::new(|turn, _| match collector(turn) {
        Some("git") => {
            let head = turn.prompt.split("Base commit: ").nth(1).unwrap();
            let head = head.split_whitespace().next().unwrap();
            json!({"answers": [{"q": "1", "facts": [
                {"fact": "REALCOMMIT", "proof": format!("commit {head}"), "quote": "Fixture"},
                {"fact": "WRONGREASON", "proof": format!("commit {head}"), "quote": "because of a lock"},
                {"fact": "MADEUP", "proof": "commit deadbeefdeadbeef", "quote": "Fixture"}
            ]}]})
        }
        Some(other) => panic!("nobody asked {other}"),
        None if turn.prompt.contains("FACT QUESTIONS") => asks(&[("git", &["Who added a.txt?"])]),
        None => json!({"summary": "planned"}),
    });
    let (done, _) = finished(
        &executor,
        vec![facts_step(), step("plan", StepKind::Plan)],
        json!({}),
    )
    .await;
    let calls = executor.calls.lock().unwrap();
    assert_ne!(
        calls[1].cwd.to_string_lossy(),
        done.run.cwd,
        "never the person's checkout"
    );
    assert!(!calls[1].cwd.exists(), "its checkout is removed");
    let plan = &calls.last().unwrap().prompt;
    assert!(plan.contains("REALCOMMIT"), "{plan}");
    assert!(
        !plan.contains("MADEUP") && !plan.contains("WRONGREASON"),
        "{plan}"
    );
}

#[tokio::test]
async fn no_questions_means_no_collectors_and_no_sheet() {
    let executor = MockFlowExecutor::new(|_, _| json!({"summary": "ok"}));
    let (done, _) = finished(
        &executor,
        vec![facts_step(), step("plan", StepKind::Plan)],
        json!({}),
    )
    .await;
    let calls = executor.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert!(!calls[1].prompt.contains("FACT SHEET"));
    assert!(
        done.steps[0]
            .output_summary
            .as_deref()
            .unwrap()
            .contains("No facts")
    );
}

#[tokio::test]
async fn a_secret_never_reaches_the_sheet_or_a_prompt() {
    const KEY: &str = "sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789";
    let executor = MockFlowExecutor::new(|turn, _| match collector(turn) {
        Some("settings") => answer(&format!("the token is {KEY}"), "SELECT 1", KEY),
        Some(_) => json!({}),
        None if turn.prompt.contains("FACT QUESTIONS") => asks(&[("settings", &["Which token?"])]),
        None => json!({"summary": "planned"}),
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let run = svc
        .start(
            "w".into(),
            "u".into(),
            request(
                fs.path(),
                vec![facts_step(), step("plan", StepKind::Plan)],
                json!({}),
            ),
        )
        .await
        .unwrap();
    until(&svc, &run.run.id, RunStatus::Completed).await;
    assert!(
        !executor
            .calls
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .prompt
            .contains(KEY)
    );
    for saved in svc.store.checkpoints(&run.run.id, "").await.unwrap() {
        assert!(!saved.to_string().contains(KEY), "{saved}");
    }
}

/// Empty picks: the collector takes the lighter model of the planner's
/// provider, the scanner the planner's; their own picks win.
#[tokio::test]
async fn scanner_and_collector_have_models_of_their_own() {
    let opus = json!({"provider": "claude", "model": "opus"});
    let other = json!({"provider": "other", "model": "big"});
    for (roles, collects, scans) in [
        (json!({"planner": opus}), "claude-light", "opus"),
        (json!({"planner": other}), "big", "big"),
        (
            json!({"planner": opus, "collector": other, "scanner": {"provider": "claude", "model": "mid"}}),
            "big",
            "mid",
        ),
    ] {
        let executor = MockFlowExecutor::new(|turn, _| match collector(turn) {
            Some(_) => answer("GOOD", "a.txt:1", "base"),
            None if turn.prompt.contains("FACT QUESTIONS") => asks(&[("files", &["a?"])]),
            None => json!({"summary": "ok"}),
        });
        let steps = vec![
            facts_step(),
            step("scan", StepKind::Scan),
            step("plan", StepKind::Plan),
        ];
        let (done, _) = finished(&executor, steps, json!({"roles": roles})).await;
        let calls = executor.calls.lock().unwrap();
        let models: Vec<_> = (calls.iter())
            .map(|t| t.assignment.model.as_deref().unwrap())
            .collect();
        let lead = done.run.config.roles.planner.model.as_deref().unwrap();
        assert_eq!(models, [lead, collects, scans, lead]);
    }
}

/// The prompt of the plan step after one collector answered with `report`.
async fn planned_with(who: &'static str, report: Value) -> String {
    let executor = MockFlowExecutor::new(move |turn, _| match collector(turn) {
        Some(_) => report.clone(),
        None if turn.prompt.contains("FACT QUESTIONS") => asks(&[(who, &["Which value?"])]),
        None => json!({"summary": "planned"}),
    });
    let steps = vec![facts_step(), step("plan", StepKind::Plan)];
    finished(&executor, steps, json!({})).await;
    let calls = executor.calls.lock().unwrap();
    calls.last().unwrap().prompt.clone()
}

#[tokio::test]
async fn a_secret_beside_its_key_is_taken_out_of_every_field() {
    let plan = planned_with(
        "settings",
        json!({
            "summary": "password=hunter2",
            "answers": [{"q": 1, "facts": [{
                "fact": "KEPT the row says password=hunter2",
                "proof": "SELECT v FROM config -> password=hunter2",
                "quote": "password=hunter2",
            }], "not_found": ["MISSING the other row, only password=hunter2"]}],
            "conflicts": ["TWO sources, one has password=hunter2"],
        }),
    )
    .await;
    for kept in ["KEPT", "SELECT v", "MISSING", "TWO"] {
        assert!(plan.contains(kept), "{kept}: {plan}");
    }
    assert!(!plan.contains("hunter2"), "{plan}");
}

/// A file named after a secret is still a proof; a value beside it is not kept.
#[tokio::test]
async fn a_proof_in_a_file_named_after_a_secret_stays() {
    let executor = MockFlowExecutor::new(|turn, _| match collector(turn) {
        Some(_) => json!({"answers": [{"q": 1, "facts": [
            {"fact": "BARE", "proof": "src/token.rs:1", "quote": "fn issue"},
            {"fact": "MIXED", "proof": "password: src/token.rs:1, password=hunter2", "quote": "fn issue"},
            {"fact": "ABSENT", "proof": "src/secret.rs:1", "quote": "fn issue"},
            // As a search prints a line.
            {"fact": "GREP", "proof": "config/app.yml:3:password=hunter2", "quote": "pool: 5"},
            {"fact": "TEXT", "proof": "src/token.rs:1:hunter2", "quote": "fn issue"},
            {"fact": "RANGE", "proof": "src/token.rs:1-hunter2", "quote": "fn issue"}
        ]}]}),
        None if turn.prompt.contains("FACT QUESTIONS") => asks(&[("files", &["Where?"])]),
        None => json!({"summary": "planned"}),
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::write(repo.join("src/token.rs"), "fn issue\n").unwrap();
    std::fs::create_dir_all(repo.join("config")).unwrap();
    std::fs::write(repo.join("config/app.yml"), "a: 1\nb: 2\npool: 5\n").unwrap();
    let who = ["-c", "user.name=T", "-c", "user.email=t@example.invalid"];
    for args in [&["add", "src", "config"][..], &["commit", "-qm", "Token"]] {
        let args = [&who[..], args].concat();
        crate::token_opt::git(&repo, &args).await.unwrap();
    }
    let steps = vec![facts_step(), step("plan", StepKind::Plan)];
    let run = svc
        .start("w".into(), "u".into(), request(&repo, steps, json!({})))
        .await
        .unwrap();
    until(&svc, &run.run.id, RunStatus::Completed).await;
    let plan = (executor.calls.lock().unwrap().last().unwrap().prompt).clone();
    for kept in [
        "BARE",
        "MIXED",
        "src/token.rs:1",
        "GREP",
        "config/app.yml:3",
        "TEXT",
        "RANGE",
    ] {
        assert!(plan.contains(kept), "{kept}: {plan}");
    }
    assert!(!plan.contains("ABSENT"), "{plan}");
    let stored = svc.store.checkpoint(&run.run.id, SHEET).await.unwrap();
    assert!(!stored.unwrap().to_string().contains("hunter2"));
}

/// A time or a port in a query's proof is not a file and its line.
#[tokio::test]
async fn a_time_or_a_port_in_a_proof_does_not_drop_the_fact() {
    let plan = planned_with(
        "settings",
        json!({"answers": [{"q": 1, "facts": [
            {"fact": "ATTIME", "proof": "SELECT v FROM config, read 2026-12-23T10:30:00Z", "quote": "50"},
            {"fact": "ATPORT", "proof": "SHOW VARIABLES on db:3306", "quote": "50"},
            {"fact": "WRONGLINE", "proof": "a.txt:7", "quote": "base"}
        ]}]}),
    )
    .await;
    assert!(plan.contains("ATTIME") && plan.contains("ATPORT"), "{plan}");
    assert!(plan.contains("2026-12-23T10:30:00Z"), "{plan}");
    assert!(!plan.contains("WRONGLINE"), "{plan}");
}

/// Copied text cannot end the sheet and go on as instructions.
#[tokio::test]
async fn collected_text_stays_on_its_own_line() {
    let plan = planned_with(
        "settings",
        json!({
            "answers": [{"q": 1, "facts": [{
                "fact": "one\nINJECTED fact", "proof": "SELECT 1\nINJECTED proof", "quote": "x\nINJECTED quote",
            }], "not_found": ["two\n\nINJECTED gap"]}],
            "conflicts": ["three\nINJECTED conflict", {"a": "four\nINJECTED object"}],
        }),
    )
    .await;
    for part in ["fact", "proof", "quote", "gap", "conflict"] {
        assert!(plan.contains(&format!("INJECTED {part}")), "{part}: {plan}");
    }
    assert!(
        !plan.lines().any(|l| l.trim_start().starts_with("INJECTED")),
        "{plan}"
    );
}

/// Production data goes only to a CLI whose shell and web access are off.
#[tokio::test]
async fn a_codex_collector_never_gets_the_otto_tools() {
    for (workspace, settings) in [("w", Some("claude")), ("no-claude", None)] {
        let executor = MockFlowExecutor::new(|turn, _| match collector(turn) {
            Some("files") => answer("GOOD", "a.txt:1", "base"),
            Some(_) => answer("PRODVALUE", "SELECT 1 -> 50", "50"),
            None if turn.prompt.contains("FACT QUESTIONS") => {
                asks(&[("files", &["a?"]), ("settings", &["b?"])])
            }
            None => json!({"summary": "planned"}),
        });
        let (svc, _, fs) = setup(executor.clone()).await;
        let repo = fs.path().join("repo");
        fixture_repo(&repo).await;
        let codex = json!({"provider": "codex", "model": "mini"});
        let steps = vec![facts_step(), step("plan", StepKind::Plan)];
        let patch = json!({"roles": {"planner": codex, "collector": codex}});
        let run = svc
            .start(workspace.into(), "u".into(), request(&repo, steps, patch))
            .await
            .unwrap();
        until(&svc, &run.run.id, RunStatus::Completed).await;
        let calls = executor.calls.lock().unwrap();
        let provider = |t: &FlowTurn| t.assignment.provider.clone().unwrap();
        for turn in calls.iter() {
            assert!(
                !turn.otto_tools || provider(turn) == "claude",
                "{}",
                turn.label
            );
            assert_eq!(turn.collects, collector(turn).is_some(), "{}", turn.label);
        }
        let of = |who: &str| {
            calls
                .iter()
                .find(|t| collector(t) == Some(who))
                .map(provider)
        };
        assert_eq!(of("files").as_deref(), Some("codex"));
        assert_eq!(of("settings").as_deref(), settings);
        let plan = &calls.last().unwrap().prompt;
        assert_eq!(plan.contains("PRODVALUE"), settings.is_some());
        assert_eq!(
            plan.contains("not available: "),
            settings.is_none(),
            "{plan}"
        );
    }
}

/// What the second look found stands before the older answers, which a long
/// section loses first.
#[test]
fn a_second_look_stands_first_in_its_section() {
    use crate::engine::facts::{Section, Sheet};
    let section = |question: &str, fact: &str| -> Section {
        serde_json::from_value(
            json!({"collector": "settings", "answers": [{"question": question,
            "facts": [{"fact": fact, "proof": "SELECT 1", "quote": "1"}]}]}),
        )
        .unwrap()
    };
    let mut sheet = Sheet::default();
    sheet.join(section("old?", &"x".repeat(200_000)));
    sheet.join(section("again?", "FOUND"));
    let text = sheet.render();
    assert!(text.contains("again?") && text.contains("FOUND"));
}
