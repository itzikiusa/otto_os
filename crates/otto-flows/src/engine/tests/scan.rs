//! What scanners are asked, and one root cause that two of them report.

use super::*;
use crate::engine::facts::FACTS_STEP;

fn lead(title: &str, line: u32, severity: &str, claim: &str) -> Value {
    json!({"title": title, "severity": severity, "file_path": "a.py", "line_start": line,
        "claim": claim, "evidence": format!("line {line} shows it")})
}

/// A run of a scan with `patch`; `facts`: after a facts step that finds one.
async fn scanned(
    executor: &Arc<MockFlowExecutor>,
    facts: bool,
    patch: Value,
) -> (FlowRunSnapshot, Vec<String>) {
    let (svc, _, fs) = setup(executor.clone()).await;
    std::fs::write(fs.path().join("a.py"), "x = 1\n".repeat(40)).unwrap();
    let mut steps = vec![
        step(FACTS_STEP, StepKind::Scan),
        step("perf_scan", StepKind::Scan),
        step("tasks", StepKind::TaskList),
        step("verify_findings", StepKind::VerifyFindings),
    ];
    if !facts {
        steps.remove(0);
    }
    let req = request(fs.path(), steps, patch);
    let run = svc.start("w".into(), "u".into(), req).await.unwrap();
    let done = until(&svc, &run.run.id, RunStatus::Completed).await;
    let calls = executor.calls.lock().unwrap();
    let scans = (calls.iter())
        .filter(|t| t.prompt.contains("Performance discovery pass"))
        .map(|t| t.prompt.clone())
        .collect();
    (done, scans)
}

#[tokio::test]
async fn one_root_cause_from_two_scanners_is_one_finding() {
    let executor = MockFlowExecutor::new(|turn, _| match turn.role {
        AgentRole::Scanner if turn.prompt.contains("pass 1/2") => {
            json!({"findings": [lead("No index on orders", 3, "minor", "Every read walks the table")]})
        }
        AgentRole::Scanner => json!({"findings": [
            lead("Checkout waits two seconds", 20, "blocker", "The page blocks on its query"),
            lead("Report is slow", 30, "minor", "The export reads row by row")]}),
        AgentRole::Skeptic => {
            assert!(turn.prompt.contains("establish why the code does it"));
            let rows = extract_skeptic_findings(&turn.prompt);
            let id = |title: &str| {
                let at = turn.prompt.find(&format!("\"title\":\"{title}\""));
                let from = turn.prompt[..at?].rfind("\"id\":\"")? + 6;
                Some(turn.prompt[from..].split('"').next()?.to_string())
            };
            let verdicts: Vec<_> = (rows.iter())
                .map(|r| match r["title"].as_str().unwrap() {
                    "Checkout waits two seconds" => json!({"id": r["id"], "status": "refuted",
                        "note": "the missing index causes it", "duplicate_of": id("No index on orders").unwrap()}),
                    // Nothing earlier has this id: it stays open.
                    "Report is slow" => json!({"id": r["id"], "status": "refuted",
                        "note": "same as another", "duplicate_of": r["id"]}),
                    _ => json!({"id": r["id"], "status": "verified", "note": "line 3"}),
                })
                .collect();
            json!({"verifications": verdicts})
        }
        AgentRole::Planner => {
            json!({"tasks": [], "checklist": [{"kind": "inspect", "title": "Read it"}]})
        }
        _ => json!({"summary": "done"}),
    });
    let patch = json!({"read_only": true, "max_parallel_agents": 1, "discovery_passes": 2, "finding_target": 9});
    let (done, scans) = scanned(&executor, false, patch).await;
    let of = |title: &str| done.findings.iter().find(|f| f.title == title).unwrap();
    let kept = of("No index on orders");
    assert_eq!(kept.status, FindingStatus::Verified);
    assert_eq!(kept.severity, Severity::Blocker);
    assert!(
        kept.evidence.contains("Also at a.py:20"),
        "{}",
        kept.evidence
    );
    let same = of("Checkout waits two seconds");
    assert_eq!(same.status, FindingStatus::Deduped);
    assert_eq!(same.duplicate_of.as_ref(), Some(&kept.id));
    assert_eq!(of("Report is slow").status, FindingStatus::Unverified);
    for prompt in &scans {
        assert!(prompt.contains("at least 9 more") || prompt.contains("at least 8 more"));
        assert!(prompt.contains("never a limit"), "{prompt}");
        assert!(!prompt.contains("Aim for at least"), "{prompt}");
        assert!(prompt.contains("Read source and existing profiles only"));
    }
}

/// Runs a performance flow whose settings collector finds `value` or not.
async fn measured_with(value: Option<&'static str>) -> (Vec<FlowTurn>, String) {
    let executor = MockFlowExecutor::new(move |turn, _| {
        if turn.prompt.contains("FACT QUESTIONS") {
            return json!({"collect": [{"collector": "settings", "questions": ["limit?"]}]});
        }
        if turn.prompt.contains("# Collector: production settings") {
            let facts =
                value.map(|v| json!({"fact": v, "proof": "SELECT v FROM c", "quote": "50"}));
            return json!({"answers": [{"q": 1, "facts": facts.into_iter().collect::<Vec<_>>(), "not_found": []}]});
        }
        match turn.role {
            AgentRole::Planner => {
                json!({"tasks": [], "checklist": [{"kind": "inspect", "title": "Read it"}]})
            }
            AgentRole::Summarizer => {
                json!({"summary": "done", "comparison": [{"metric": "p95", "baseline": 2, "after": 1, "improved": true}]})
            }
            _ => json!({"summary": "done"}),
        }
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let steps = vec![
        step(FACTS_STEP, StepKind::Scan),
        step("perf_scan", StepKind::Scan),
        step("tasks", StepKind::TaskList),
        step("summary", StepKind::FinalSummary),
    ];
    let patch = json!({"capture_before_after": true, "max_parallel_agents": 1});
    let run = svc
        .start("w".into(), "u".into(), request(&repo, steps, patch))
        .await
        .unwrap();
    let done = until(&svc, &run.run.id, RunStatus::Completed).await;
    let calls = executor.calls.lock().unwrap().clone();
    (calls, done.run.summary_markdown.unwrap())
}

#[tokio::test]
async fn a_measuring_run_uses_the_production_settings_and_says_what_it_cannot_show() {
    for (value, told) in [
        (Some("limit is 50"), "Measure each workload twice"),
        (None, "none are known"),
    ] {
        let (calls, summary) = measured_with(value).await;
        let has = |role: AgentRole, words: &str| {
            (calls.iter()).any(|t| t.role == role && !t.otto_tools && t.prompt.contains(words))
        };
        assert!(has(AgentRole::Scanner, told), "{told}");
        assert!(has(AgentRole::Planner, told), "{told}");
        assert!(has(
            AgentRole::Summarizer,
            "What the measurements cannot show"
        ));
        assert!(
            summary.contains("## What the measurements cannot show"),
            "{summary}"
        );
    }
}

#[tokio::test]
async fn scanners_start_from_the_facts_when_there_are_some() {
    let executor = MockFlowExecutor::new(|turn, _| {
        if turn.prompt.contains("FACT QUESTIONS") {
            return json!({"collect": [{"collector": "settings", "questions": ["limit?"]}]});
        }
        if turn.prompt.contains("# Collector: production settings") {
            return json!({"answers": [{"q": 1, "facts": [{"fact": "limit is 50", "proof": "SELECT v FROM c", "quote": "50"}]}]});
        }
        match turn.role {
            AgentRole::Planner => {
                json!({"tasks": [], "checklist": [{"kind": "inspect", "title": "Read it"}]})
            }
            _ => json!({"summary": "done"}),
        }
    });
    let patch = json!({"read_only": true, "max_parallel_agents": 1, "finding_target": 2});
    let (_, scans) = scanned(&executor, true, patch).await;
    assert_eq!(scans.len(), 1);
    assert!(scans[0].contains("limit is 50") && scans[0].contains("Start from the fact sheet"));
    assert!(!scans[0].contains("existing profiles only"));
}
