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
        step("summary", StepKind::FinalSummary),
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
            lead("Report is slow", 30, "major", "The export reads row by row")]}),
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
    let end = done.run.summary_markdown.unwrap();
    assert!(
        end.contains("Not judged") && end.contains("- Report is slow"),
        "{end}"
    );
    for prompt in &scans {
        assert!(prompt.contains("at least 9 more") || prompt.contains("at least 8 more"));
        assert!(prompt.contains("never a limit"), "{prompt}");
        assert!(!prompt.contains("Aim for at least"), "{prompt}");
        assert!(prompt.contains("Read source and existing profiles only"));
    }
}

/// The reviewer of the finding that was first told as a duplicate of another:
/// on its own, it is real.
fn verdicts(turn: &FlowTurn, merged: &Mutex<Vec<String>>, first: &Value) -> Value {
    let (_, earlier) = turn.prompt.split_once("Earlier ones (data): ").unwrap();
    let earlier: Vec<Value> = serde_json::from_str(earlier.lines().next().unwrap()).unwrap();
    let rows = extract_skeptic_findings(&turn.prompt);
    let mut merged = merged.lock().unwrap();
    let answers = rows.iter().map(|r| {
        let title = r["title"].as_str().unwrap().to_string();
        let mut answer = json!({"id": r["id"], "status": "refuted", "note": "a.py:1"});
        if merged.contains(&title) {
            answer["status"] = json!("verified");
        } else if let Some(other) = earlier.first() {
            answer["duplicate_of"] = other["id"].clone();
            merged.push(title);
        } else if first == "unusable" {
            answer["duplicate_of"] = r["id"].clone();
        }
        answer
    });
    json!({"verifications": answers.collect::<Vec<_>>()})
}

/// The one refuted finding, and the one that was merged into it.
fn judged_alone(done: &FlowRunSnapshot) {
    let states: Vec<_> = (done.findings.iter())
        .map(|f| (&f.title, f.status))
        .collect();
    let of = |status| {
        (done.findings.iter())
            .find(|f| f.status == status)
            .unwrap_or_else(|| panic!("{states:?}"))
    };
    let (gone, real) = (of(FindingStatus::Refuted), of(FindingStatus::Verified));
    assert_eq!(done.findings.len(), 2);
    assert_eq!(real.duplicate_of, None);
    assert!(!gone.evidence.contains("Also at"), "{}", gone.evidence);
    assert_eq!(gone.severity, Severity::Minor);
}

/// Two scanners' findings are reviewed side by side: the second is merged into
/// the first, and only then is the first refuted.
#[tokio::test]
async fn a_finding_merged_into_a_refuted_one_is_judged_on_its_own() {
    let merged = Mutex::new(Vec::new());
    let mock = MockFlowExecutor::new(move |turn, _| match turn.role {
        // Whichever is recorded second is the more severe one.
        AgentRole::Scanner if turn.prompt.contains("slice 1/2") => {
            json!({"findings": [lead("No index on orders", 3, "minor", "Every read walks the table")]})
        }
        AgentRole::Scanner => {
            json!({"findings": [lead("Checkout waits two seconds", 20, "minor", "The page blocks on its query")]})
        }
        AgentRole::Skeptic => verdicts(turn, &merged, &json!(null)),
        AgentRole::Planner => {
            json!({"tasks": [], "checklist": [{"kind": "inspect", "title": "Read it"}]})
        }
        _ => json!({"summary": "done"}),
    });
    let gate = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let first = |turn: &FlowTurn| {
        turn.role == AgentRole::Skeptic && turn.prompt.contains("Earlier ones (data): []")
    };
    let paced = super::build_review::Paced::gated(mock, first, gate.clone());
    let steps = vec![
        step("perf_scan", StepKind::Scan),
        step("tasks", StepKind::TaskList),
        step("verify_findings", StepKind::VerifyFindings),
    ];
    let patch = json!({"read_only": true, "max_parallel_agents": 2, "finding_target": 2});
    let (svc, _, fs) = setup(paced).await;
    std::fs::write(fs.path().join("a.py"), "x = 1\n".repeat(40)).unwrap();
    let req = request(fs.path(), steps, patch);
    let id = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    let merge = async {
        loop {
            let snap = svc.snapshot(&id).await.unwrap();
            if (snap.findings.iter()).any(|f| f.status == FindingStatus::Deduped) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(8), merge)
        .await
        .expect("merged while the first review runs");
    gate.store(true, std::sync::atomic::Ordering::SeqCst);
    judged_alone(&until(&svc, &id, RunStatus::Completed).await);
}

/// The same when the first is refuted only by the review that ends the pass.
#[tokio::test]
async fn a_finding_reopened_by_the_last_review_is_judged_in_the_same_pass() {
    let merged = Mutex::new(Vec::new());
    let executor = MockFlowExecutor::new(move |turn, _| match turn.role {
        AgentRole::Scanner if turn.prompt.contains("pass 1/2") => {
            json!({"findings": [lead("No index on orders", 3, "minor", "Every read walks the table")]})
        }
        AgentRole::Scanner => {
            json!({"findings": [lead("Checkout waits two seconds", 20, "blocker", "The page blocks on its query")]})
        }
        AgentRole::Skeptic => {
            let second = !merged.lock().unwrap().is_empty();
            let first = if second { "refuted" } else { "unusable" };
            verdicts(turn, &merged, &json!(first))
        }
        AgentRole::Planner => {
            json!({"tasks": [], "checklist": [{"kind": "inspect", "title": "Read it"}]})
        }
        _ => json!({"summary": "done"}),
    });
    let patch = json!({"read_only": true, "max_parallel_agents": 1, "discovery_passes": 2, "finding_target": 9});
    let (done, _) = scanned(&executor, false, patch).await;
    judged_alone(&done);
    let real = &done.findings[1];
    assert_eq!(real.severity, Severity::Blocker);
}

fn finding(id: &str, severity: &str) -> ThreadFlowFinding {
    serde_json::from_value(json!({"id": id, "run_id": "r", "round": 1,
        "lens": crate::engine::discovery::CANDIDATE, "severity": severity, "title": id,
        "file_path": "a.py", "line_start": 2, "claim": "c", "evidence": "e",
        "fingerprint": id, "status": "unverified",
        "created_at": "2026-12-23T00:00:00Z", "updated_at": "2026-12-23T00:00:00Z"}))
    .unwrap()
}

/// A value that was looked up is no open risk of the finding that named it;
/// another value it names still is.
#[test]
fn a_value_that_was_found_is_no_longer_unknown() {
    let mut f = finding("Slow save", "major");
    f.status = FindingStatus::Verified;
    f.claim = "Waits; production value unknown: `pool.size`.".into();
    let looked_up = |question: &str| {
        serde_json::from_value(
            json!({"what": "A limit", "needed_by": "Slow save", "question": question}),
        )
        .unwrap()
    };
    for (question, open) in [("pool.size in production?", 0), ("save.limit?", 1)] {
        let found = [looked_up(question)];
        let unread = crate::engine::gaps::unread_values(std::slice::from_ref(&f), &[], &found);
        assert_eq!(unread.len(), open, "{question}");
    }
}

/// B is merged into A and A into C: with C refuted, both count again, each
/// with its own severity.
#[test]
fn a_chain_of_merged_findings_reopens_whole() {
    let mut all = [
        ("C", "note"),
        ("A", "minor"),
        ("B", "blocker"),
        ("D", "major"),
    ]
    .map(|(id, severity)| finding(id, severity));
    let mut merge = |id: &str, first: &str| {
        crate::engine::review::merge(&mut all, &id.into(), &first.into(), "same".into());
    };
    merge("B", "A");
    merge("D", "A");
    merge("A", "C");
    assert_eq!(all[0].severity, Severity::Blocker);
    assert_eq!(all[1].evidence, "e\nAlso at a.py:2.\nAlso at a.py:2.");
    all[0].status = FindingStatus::Refuted;
    assert!(crate::engine::review::reopen(&mut all, &"C".into()));
    let severities = [
        Severity::Note,
        Severity::Minor,
        Severity::Blocker,
        Severity::Major,
    ];
    for (f, severity) in all.iter().zip(severities) {
        assert_eq!(
            (f.severity, f.evidence.as_str()),
            (severity, "e"),
            "{}",
            f.id
        );
        assert_eq!(f.duplicate_of, None);
        assert_eq!(f.status == FindingStatus::Unverified, f.id != "C");
        assert!(f.meta.is_empty());
    }
    assert!(!crate::engine::review::reopen(&mut all, &"C".into()));
}

/// Runs a performance flow whose settings collector returns `fact` or none.
async fn measured_with(fact: Option<Value>) -> (Vec<FlowTurn>, String) {
    let executor = MockFlowExecutor::new(move |turn, _| {
        if turn.prompt.contains("FACT QUESTIONS") {
            return json!({"collect": [{"collector": "settings", "questions": ["limit?"]}]});
        }
        if turn.prompt.contains("# Collector: production settings") {
            let facts: Vec<_> = fact.iter().collect();
            return json!({"answers": [{"q": 1, "facts": facts, "not_found": []}]});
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
    let known = "Measure each workload twice";
    let unknown = "none are known";
    let fact = |environment: &str, set: Value, proof: &str| json!({"fact": "size is 50, timeout is not set", "proof": proof, "quote": "50", "environment": environment, "set": set});
    let query = "SELECT v FROM c";
    for (fact, told) in [
        (Some(fact("production", json!(true), query)), known),
        // A port and a time are no file and its line.
        (
            Some(fact(
                "Production",
                json!(true),
                "config-db:3306 at 10:15:00",
            )),
            known,
        ),
        (Some(fact("staging", json!(true), query)), unknown),
        (Some(fact("production", json!(false), query)), unknown),
        (Some(fact("production", json!(true), "a.txt:1")), unknown),
        // Without the two fields nobody knows.
        (
            Some(json!({"fact": "limit is 50", "proof": query, "quote": "50"})),
            unknown,
        ),
        (None, unknown),
    ] {
        let (calls, summary) = measured_with(fact).await;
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
