use super::*;

#[tokio::test]
async fn adopting_a_failed_reply_respects_step_level_delegation() {
    let exec = Arc::new(FailingThenRecoveringExecutor {
        calls: Mutex::new(Vec::new()),
        manual_reply: Mutex::new(Some(
            json!({"questions":[{"question":"Which interpreter?"}]}).to_string(),
        )),
        worker_reply: Mutex::new(None),
    });
    let (svc, _, fs) = setup(exec.clone()).await;
    let mut scan = step("perf_scan", StepKind::Scan);
    scan.delegate_to_ai = true;
    let req = request(fs.path(), vec![scan], json!({"read_only":true}));
    let run = svc.start("w".into(), "u".into(), req).await.unwrap();
    let id = &run.run.id;
    until(&svc, id, RunStatus::Failed).await;
    let resumed = svc
        .control(
            id,
            ControlFlowReq {
                action: ControlAction::Resume,
                step_key: None,
                reason: None,
                adopt_reply: true,
            },
        )
        .await
        .unwrap();
    assert_ne!(resumed.run.status, RunStatus::WaitingInput);
    let done = until(&svc, id, RunStatus::Completed).await;
    assert_eq!(done.questions.len(), 1);
    assert_eq!(done.questions[0].status, QuestionStatus::AnsweredAi);
    let calls = exec.calls.lock().unwrap();
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[1].role, AgentRole::Conductor);
    assert!(calls[2].prompt.contains("Use the pinned interpreter."));
}

#[tokio::test]
async fn extra_performance_planners_read_while_one_checkout_measures() {
    let executor = MockFlowExecutor::new(|_, _| json!({"summary":"Inspect startup."}));
    let (svc, _, fs) = setup(executor.clone()).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let mut scan = step("perf_scan", StepKind::Scan);
    scan.multi_model = true;
    let req = request(
        &repo,
        vec![scan],
        json!({"extra_planners":[
        {"provider":"fake","model":"second"},{"provider":"fake","model":"third"}],
        "max_parallel_agents":3,"max_worktrees":1,"capture_before_after":true}),
    );
    let run = svc.start("w".into(), "u".into(), req).await.unwrap();
    until(&svc, &run.run.id, RunStatus::Completed).await;
    let calls = executor.calls.lock().unwrap();
    assert_eq!(calls.len(), 4);
    assert_eq!(calls.iter().filter(|t| !t.read_only).count(), 1);
    assert!(
        calls
            .iter()
            .any(|t| t.read_only && t.assignment.model.as_deref() == Some("third"))
    );
    assert!(
        calls
            .iter()
            .any(|t| t.read_only && t.assignment.model.as_deref() == Some("second"))
    );
    assert!(calls.iter().any(|t| !t.read_only && t.cwd != repo));
}

#[tokio::test]
async fn direction_replans_once_after_pause_and_preserves_the_original_goal() {
    let executor = OutputExecutor::new(|turn, n| {
        let reply = if turn.label.contains("rethink-") {
            assert!(turn.read_only && turn.prompt.contains("Prefer cold start"));
            "Measure cold start separately."
        } else {
            "Done"
        };
        turn_output(turn, n, json!({"summary":reply}).to_string())
    });
    *executor.hold.lock().unwrap() = Some(1);
    let (svc, _, fs) = setup(executor.clone()).await;
    let start = svc
        .start(
            "w".into(),
            "u".into(),
            request(fs.path(), vec![step("plan", StepKind::Plan)], json!({})),
        )
        .await
        .unwrap();
    let id = &start.run.id;
    tokio::time::timeout(Duration::from_secs(5), async {
        while executor.calls.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let by = "owner".to_string();
    let direct = |text: &str, rethink| DirectFlowReq {
        message: text.into(),
        rethink,
    };
    assert!(svc.direct(id, &by, direct(" ", false)).await.is_err());
    assert!(
        svc.direct(id, &by, direct(&"a".repeat(2001), false))
            .await
            .is_err()
    );
    let next = svc
        .direct(id, &by, direct("Prioritize search", false))
        .await
        .unwrap();
    assert_eq!(next.run.status, RunStatus::Running);
    let paused = svc
        .direct(id, &by, direct("Prefer cold start", true))
        .await
        .unwrap();
    assert_eq!(paused.run.status, RunStatus::Paused);
    assert_eq!(paused.run.directions.len(), 2);
    assert_eq!(paused.run.directions[1].by, by);
    executor.release.notify_one();
    svc.control(
        id,
        ControlFlowReq {
            action: ControlAction::Resume,
            step_key: None,
            reason: None,
            adopt_reply: false,
        },
    )
    .await
    .unwrap();
    let done = until(&svc, id, RunStatus::Completed).await;
    assert_eq!(done.run.prompt, start.run.prompt);
    assert_eq!(
        done.run.directions[1].plan.as_deref(),
        Some("Measure cold start separately.")
    );
    assert!(
        svc.direct(id, &by, direct("Too late", false))
            .await
            .is_err()
    );
    let calls = executor.calls.lock().unwrap();
    assert_eq!(calls.len(), 3);
    assert!(calls[2].prompt.contains("Measure cold start separately."));
    assert!(calls[2].prompt.contains("Prioritize search"));
}

#[tokio::test]
async fn delegated_answers_reach_later_steps_without_promotion_of_other_questions() {
    let executor = MockFlowExecutor::new(|t, n| {
        if t.role == AgentRole::Conductor {
            return json!({"answer":"Use local Python 3.13"});
        }
        if n == 1 {
            return json!({"questions":[{"question":"Which interpreter?"}]});
        }
        json!({"summary":"ok"})
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let req = request(
        fs.path(),
        vec![
            step("plan", StepKind::Plan),
            step("next", StepKind::PlanReview),
        ],
        json!({"delegate_questions_to_ai":true}),
    );
    let run = svc.start("w".into(), "u".into(), req).await.unwrap();
    let end = until(&svc, &run.run.id, RunStatus::Completed).await;
    assert_eq!(end.questions[0].status, QuestionStatus::AnsweredAi);
    let calls = executor.calls.lock().unwrap();
    assert!(
        calls
            .last()
            .unwrap()
            .prompt
            .contains("Use local Python 3.13")
    );
    assert!(calls[0].prompt.contains("routine"));
}

#[tokio::test]
async fn evidence_passes_keep_distinct_candidates_and_mark_shortfalls() {
    let executor = MockFlowExecutor::new(|t, _| {
        assert!(t.role == AgentRole::Scanner && t.read_only);
        assert_eq!(t.assignment.effort.as_deref(), Some("high"));
        let second = t.label.contains("discovery-2-");
        if second {
            assert!(t.prompt.contains("Expensive lookup"));
        }
        json!({"summary":"Measured inventory", "findings":[
            {"title":"Expensive lookup","file_path":"src/cache.rs","line_start":4,"claim":"Linear per request","evidence":"src/cache.rs:4 walks all rows"},
            {"title":"Empty evidence","file_path":"src/cache.rs","line_start":4,"claim":"missing"},
            {"title":"No claim","file_path":"src/cache.rs","line_start":4,"evidence":"cost"},
            {"title":"Missing source","file_path":"../outside","line_start":4,"claim":"outside","evidence":"x"},
            {"title":"Invented file","file_path":"src/absent.rs","line_start":1,"claim":"missing","evidence":"x"},
            {"title":"Invented location","file_path":"src/cache.rs","line_start":25,"claim":"past EOF","evidence":"x"},
            {"title":"Linked file","file_path":"src/link.rs","line_start":1,"claim":"link","evidence":"x"},
            {"title":"Linked directory","file_path":"alias/cache.rs","line_start":1,"claim":"link","evidence":"x"},
            {"title":if second {"Repeated allocation"} else {"Expensive lookup"},"file_path":"src/cache.rs","line_start":if second {24} else {4},"claim":"Duplicate work","evidence":"per row"}
        ]})
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let src = fs.path().join("src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("cache.rs"), "fn lookup() {}\n".repeat(24)).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(src.join("cache.rs"), src.join("link.rs")).unwrap();
        std::os::unix::fs::symlink(&src, fs.path().join("alias")).unwrap();
    }
    let mut req = request(
        fs.path(),
        vec![step("perf_scan", StepKind::Scan)],
        json!({"read_only":true,"max_parallel_agents":2,"finding_target":100,"discovery_passes":2}),
    );
    req.preset_id = "/perf".into();
    let start = svc.start("w".into(), "u".into(), req).await.unwrap();
    let done = until(&svc, &start.run.id, RunStatus::Completed).await;
    assert_eq!(done.steps[0].iteration, 2);
    assert_eq!(done.findings.len(), 2);
    assert!(
        done.findings
            .iter()
            .all(|f| f.status == FindingStatus::Unverified)
    );
    assert!(
        done.steps[0]
            .output_summary
            .as_deref()
            .unwrap()
            .contains("98 short")
    );
    assert_eq!(executor.calls.lock().unwrap().len(), 4);
}

#[tokio::test]
async fn two_scanners_quoting_the_same_lookup_count_once_without_losing_other_costs() {
    let expression = "next((n for name, n in symbols if name == key), -1)";
    let executor = MockFlowExecutor::new(move |_, _| {
        let mut first = json!({
            "title":"Linear scan lookup in tight loop causes O(N*M) complexity",
            "file_path":"resolve.py","line_start":6,"symbol":"resolve",
            "claim":"Performing a linear search over a list of 50,000 items for each of 2,800 requests results in ~140M comparisons.",
            "evidence":format!("The `{expression}` expression iterates through symbols.")
        });
        let repeat = json!({
            "title":"Inefficient linear search for symbol lookup",
            "file_path":"resolve.py","line_start":5,"symbol":"caller",
            "claim":"Scanning a list of 50,000 items for each of 2,800 requests results in ~140 million comparisons.",
            "evidence":format!("The loop `for key in ...: print({expression})` iterates on every request.")
        });
        let mut other_file = first.clone();
        other_file["file_path"] = json!("export.py");
        let lookup = first.clone();
        first["title"] = json!("Blocking stdout write per result");
        first["claim"] = json!("One synchronous print for each record blocks the caller");
        first["evidence"] = json!(format!("`print({expression})` writes each result out."));
        json!({"findings":[lookup, repeat, other_file, first]})
    });
    let (svc, _, fs) = setup(executor).await;
    for file in ["resolve.py", "export.py"] {
        std::fs::write(
            fs.path().join(file),
            format!("\n\n\n\nfor key in keys:\n    print({expression})\n"),
        )
        .unwrap();
    }
    let req = request(
        fs.path(),
        vec![step("perf_scan", StepKind::Scan)],
        json!({"read_only":true,"max_parallel_agents":2,"finding_target":4,"discovery_passes":2}),
    );
    let run = svc.start("w".into(), "u".into(), req).await.unwrap();
    let done = until(&svc, &run.run.id, RunStatus::Completed).await;
    assert_eq!(done.findings.len(), 3);
    assert!(
        !done
            .findings
            .iter()
            .any(|f| f.title.contains("Inefficient"))
    );
    assert!(
        done.steps[0]
            .output_summary
            .as_deref()
            .unwrap()
            .contains("1 short")
    );
}

#[test]
fn local_work_and_already_wrapped_commands_never_hold_the_shared_slot() {
    let mut checks = Vec::new();
    for (i, command) in [
        "cargo test --workspace",
        "cargo test -p ide --lib",
        "tools/heavy.sh cargo build --release",
        "cd ui && npm run test:unit",
        "cargo test --workspace",
        "python3 -m unittest",
        "bench latency",
    ]
    .into_iter()
    .enumerate()
    {
        let mut check = check_row("run", i, CheckKind::Command);
        check.command = Some(command.into());
        checks.push(check);
    }
    let batches = verify::batches(&checks, true);
    let parts: Vec<_> = batches
        .iter()
        .map(|(lock, batch)| (*lock, batch.iter().map(|c| c.seq).collect::<Vec<_>>()))
        .collect();
    assert_eq!(parts, [(false, vec![1, 2, 3, 5]), (true, vec![0, 4, 6])]);
    assert!(scheduling::shared(&checks[1], false));
    assert!(!scheduling::shared(&checks[2], false));
    for (command, shared) in [
        ("env RUST_LOG=info cargo test --workspace", true),
        (
            "cd repo && env RUST_LOG=debug cargo test --package=ide",
            false,
        ),
        ("CARGO_TARGET_DIR=/tmp/shared cargo test -p ide", true),
        ("cargo test -p ide --target-dir=/tmp/shared", true),
        (
            "cd repo && bash -e 'tools with spaces/heavy.sh' cargo test --workspace",
            false,
        ),
        (
            "env MODE=ci 'tools with spaces/heavy.sh' cargo build --release",
            false,
        ),
    ] {
        let mut check = check_row("run", 0, CheckKind::Command);
        check.command = Some(command.into());
        assert_eq!(scheduling::shared(&check, true), shared, "{command}");
    }
}

#[tokio::test]
async fn five_passes_keep_all_hundred_candidates_through_planning_review_and_handoff() {
    let executor = MockFlowExecutor::new(|t, _| match t.role {
        AgentRole::Scanner => {
            assert_eq!(t.assignment.model.as_deref(), Some("configured"));
            assert_eq!(t.assignment.effort.as_deref(), Some("xhigh"));
            let (_, suffix) = t.label.split_once("discovery-").unwrap();
            let (pass, slice) = suffix.split_once('-').unwrap();
            let pass = pass.parse::<usize>().unwrap();
            let slice = slice.parse::<usize>().unwrap();
            if pass > 1 {
                assert!(t.prompt.contains("refuted"));
                assert!(t.prompt.contains("at least 100 more"));
                let prior_start = (pass - 2) * 20;
                assert!(t.prompt.contains(&format!("route{prior_start}.ts")));
            }
            assert!(t.prompt.contains(
                [
                    "critical path",
                    "input size",
                    "cold and warm",
                    "disprove",
                    "residual cost"
                ][pass - 1]
            ));
            let rows = (0..100).filter(|i| i / 20 + 1 == pass && (i % 20) % 6 + 1 == slice).map(|i|json!({
                "title":format!("Repeated sorting on route {i}"), "file_path":format!("route{i}.ts"), "line_start":1,
                "claim":"Sort repeats per call on immutable data.", "evidence":"sorted() allocates a new array."
            })).collect::<Vec<_>>();
            json!({"summary":"Trace each data adapter", "findings":rows})
        }
        AgentRole::Planner => {
            let findings = context_items(&t.prompt, "performance-discovery");
            assert_eq!(findings.len(), 100);
            assert!(findings.iter().all(|f| f["evidence"].as_str().is_some()));
            assert!(findings.iter().all(|f| f["status"] == "refuted"));
            json!({"tasks":[], "checklist":[{"kind":"inspect","title":"All routes inspected"}],
                "stages":{"review":{"run":false,"reason":"Planner says trivial"}}})
        }
        AgentRole::PlanReviewer => json!({"checklist":[]}),
        AgentRole::Skeptic => {
            let rows = extract_skeptic_findings(&t.prompt);
            assert!(!rows.is_empty() && rows.len() <= 12);
            let checks = rows
                .iter()
                .map(|r| {
                    json!({"id":r["id"],"status":"refuted",
                "note":"route adapter is used once per immutable input, so no duplicate work"})
                })
                .collect::<Vec<_>>();
            json!({"verifications":checks})
        }
        AgentRole::Summarizer => {
            assert_eq!(context_items(&t.prompt, "summary-findings").len(), 100);
            json!({"summary":"No candidate survived verification.","comparison":[{"metric":"speedup","after":100.0,"improved":true}]})
        }
        _ => unreachable!(),
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    for i in 0..100 {
        std::fs::write(
            fs.path().join(format!("route{i}.ts")),
            "export const sorted = (a: number[]) => a.toSorted();",
        )
        .unwrap();
    }
    let req = request(
        fs.path(),
        vec![
            step("perf_scan", StepKind::Scan),
            step("tasks", StepKind::TaskList),
            step("verify", StepKind::VerifyGate),
            step("verify_findings", StepKind::VerifyFindings),
            step("summary", StepKind::FinalSummary),
        ],
        json!({"max_parallel_agents":6,"discovery_passes":5,"finding_target":100,"speedup_target":10,
        "roles":{"planner":{"model":"configured","provider":"fake","effort":"xhigh"}},
        "read_only":true,"capture_before_after":true}),
    );
    let run = svc.start("w".into(), "u".into(), req).await.unwrap();
    let done = until(&svc, &run.run.id, RunStatus::Completed).await;
    assert_eq!(done.findings.len(), 100);
    assert!(
        done.findings
            .iter()
            .all(|f| f.status == FindingStatus::Refuted)
    );
    let report = done.run.summary_markdown.unwrap();
    assert!(
        report.contains("100 distinct")
            && report.contains("100 refuted")
            && report.contains("10×")
            && report.contains("unverified"),
        "{report}"
    );
    assert!(done.run.comparison.unwrap().is_empty());
    let calls = executor.calls.lock().unwrap();
    assert_eq!(
        calls
            .iter()
            .filter(|t| t.role == AgentRole::Scanner)
            .count(),
        30
    );
    assert_eq!(
        calls
            .iter()
            .filter(|t| t.prompt.contains("Provide every id exactly once."))
            .count(),
        30 // each of the six scanners' own candidates, in every pass
    );
}

#[tokio::test]
async fn performance_findings_are_challenged_before_planning_and_rechecked_after_writing() {
    let executor = MockFlowExecutor::new(|t, _| match t.role {
        AgentRole::Scanner => json!({"summary":"Look at a.txt", "findings":[{
            "title":"Duplicate scan","file_path":"a.txt","line_start":1,
            "claim":"Two passes over the input", "evidence":"a.txt:1 repeats the scan."
        }]}),
        AgentRole::Skeptic => {
            let rows = extract_skeptic_findings(&t.prompt);
            assert_eq!(rows.len(), 1);
            let verified = rows[0]["status"] == "verified";
            let current = std::fs::read_to_string(t.cwd.join("a.txt")).unwrap();
            assert_eq!(
                current.trim(),
                if verified { "single pass" } else { "base" }
            );
            let verdict = if verified { "reverified" } else { "verified" };
            let note = if verified {
                "a.txt:1 now scans once"
            } else {
                "a.txt:1 repeats the scan on every request"
            };
            json!({"verifications":[{"id":rows[0]["id"],"status":verdict, "note":note}]})
        }
        AgentRole::Planner => {
            let rows = context_items(&t.prompt, "performance-discovery");
            assert_eq!(rows[0]["status"], "verified");
            assert_eq!(
                rows[0]["verifier_note"],
                "a.txt:1 repeats the scan on every request"
            );
            json!({"tasks":[{"title":"Remove duplicate scan","owned_files":["a.txt"]}],
                "checklist":[{"kind":"inspect","title":"One pass"}],
                "stages":{"review":{"run":false,"reason":"Looks easy"}}})
        }
        AgentRole::PlanReviewer => json!({"checklist":[]}),
        AgentRole::Implementer => {
            std::fs::write(t.cwd.join("a.txt"), "single pass\n").unwrap();
            json!({"summary":"Removed duplicate scan"})
        }
        _ => json!({"summary":"done"}),
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let req = request(
        &repo,
        vec![
            step("perf_scan", StepKind::Scan),
            step("tasks", StepKind::TaskList),
            step("build", StepKind::Implement),
            step("verify_findings", StepKind::VerifyFindings),
        ],
        json!({"max_parallel_agents":1,"finding_target":1}),
    );
    let run = svc.start("w".into(), "u".into(), req).await.unwrap();
    let done = until(&svc, &run.run.id, RunStatus::Completed).await;
    assert_eq!(done.findings[0].status, FindingStatus::Reverified);
    let note = done.findings[0].verifier_note.as_deref().unwrap();
    assert!(note.contains("on every request") && note.contains("now scans once"));
}

#[tokio::test]
async fn concurrent_scanners_share_one_conductor_for_the_same_question() {
    let executor = MockFlowExecutor::new(|turn, _| {
        if turn.role == AgentRole::Conductor {
            return json!({"answer":"Use the pinned local toolchain"});
        }
        if !turn.prompt.contains("pinned local toolchain") {
            return json!({"questions":[{"question":"Which toolchain?"}]});
        }
        json!({"summary":"Checked"})
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let req = request(
        fs.path(),
        vec![step("perf_scan", StepKind::Scan)],
        json!({
            "read_only":true, "max_parallel_agents":6, "finding_target":1, "delegate_questions_to_ai":true
        }),
    );
    let run = svc.start("w".into(), "u".into(), req).await.unwrap();
    let done = until(&svc, &run.run.id, RunStatus::Completed).await;
    assert_eq!(done.questions.len(), 1);
    assert_eq!(done.questions[0].status, QuestionStatus::AnsweredAi);
    assert_eq!(
        executor
            .calls
            .lock()
            .unwrap()
            .iter()
            .filter(|a| a.role == AgentRole::Conductor)
            .count(),
        1
    );
}

#[tokio::test]
async fn delegated_questions_repair_one_invalid_reply_before_asking_a_person() {
    let executor = MockFlowExecutor::new(|turn, n| match n {
        1 => json!({"questions":[{"question":"Which Python?"}]}),
        2 => json!("invalid answer"),
        3 => {
            assert_eq!(turn.role, AgentRole::Conductor);
            json!({"answer":"Use Python 3.13"})
        }
        _ => {
            assert!(turn.prompt.contains("Use Python 3.13"));
            json!({"summary":"Done"})
        }
    });
    let (svc, _, fs) = setup(executor).await;
    let req = request(
        fs.path(),
        vec![step("plan", StepKind::Plan)],
        json!({"delegate_questions_to_ai":true}),
    );
    let run = svc.start("w".into(), "u".into(), req).await.unwrap();
    let done = until(&svc, &run.run.id, RunStatus::Completed).await;
    assert_eq!(done.questions[0].status, QuestionStatus::AnsweredAi);
}

/// Two scanners with a finding each; the review of the first one's fails
/// `failures` times.
fn two_scanners(
    failures: usize,
    reviewed: Arc<std::sync::atomic::AtomicBool>,
) -> Arc<MockFlowExecutor> {
    let failed = std::sync::atomic::AtomicUsize::new(0);
    MockFlowExecutor::new(move |turn, _| {
        use std::sync::atomic::Ordering::SeqCst;
        match turn.role {
            AgentRole::Scanner => {
                let n = if turn.label.ends_with("-1") { 0 } else { 1 };
                json!({"summary": "read", "findings": [{
                    "title": format!("Repeated scan {n}"), "file_path": format!("route{n}.py"),
                    "line_start": 1, "claim": "A miss traverses the entire list.",
                    "evidence": "The read uses a generator on every request."
                }]})
            }
            AgentRole::Skeptic => {
                let rows = extract_skeptic_findings(&turn.prompt);
                if rows.iter().any(|r| r["file_path"] == "route1.py") {
                    if failed.fetch_add(1, SeqCst) < failures {
                        return json!({"verifications": []});
                    }
                    reviewed.store(true, SeqCst);
                }
                let checks: Vec<_> = (rows.iter())
                    .map(|r| json!({"id": r["id"], "status": "verified", "note": "Line 1 scans it."}))
                    .collect();
                json!({"verifications": checks})
            }
            AgentRole::Planner => {
                json!({"tasks": [], "checklist": [{"kind": "inspect", "title": "Read the report"}]})
            }
            _ => json!({"summary": "done"}),
        }
    })
}

#[tokio::test]
async fn a_scanners_findings_are_reviewed_while_another_still_scans() {
    for failures in [0, 2] {
        let reviewed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mock = two_scanners(failures, reviewed.clone());
        // The first scanner, which may measure, is the slow one.
        let slow = |t: &FlowTurn| t.role == AgentRole::Scanner && t.label.ends_with("-1");
        let gate = match failures {
            0 => reviewed,
            _ => Arc::new(true.into()),
        };
        let executor = build_review::Paced::gated(mock, slow, gate);
        let (svc, _, fs) = setup(executor.clone()).await;
        for i in 0..2 {
            let line = "next((x for x in rows if x == key), -1)";
            std::fs::write(fs.path().join(format!("route{i}.py")), line).unwrap();
        }
        let steps = vec![
            step("perf_scan", StepKind::Scan),
            step("tasks", StepKind::TaskList),
            step("verify_findings", StepKind::VerifyFindings),
        ];
        let patch = json!({"read_only": true, "max_parallel_agents": 2, "finding_target": 2});
        let req = request(fs.path(), steps, patch);
        let id = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
        let end = until(&svc, &id, RunStatus::Completed).await;
        assert!(executor.in_time.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(end.findings.len(), 2);
        // A review that failed twice is made again, and stops nothing.
        for finding in &end.findings {
            assert_eq!(finding.status, FindingStatus::Verified, "{failures}");
        }
    }
}

struct BatchBarrier {
    mock: Arc<MockFlowExecutor>,
    arrived: tokio::sync::Barrier,
    release: tokio::sync::Semaphore,
    width: usize,
}

#[async_trait]
impl FlowAgentExecutor for BatchBarrier {
    async fn linked_capacity(&self) -> usize {
        self.width
    }

    async fn resolve(&self, w: &str, a: &FlowRoleAssignment) -> Result<FlowRoleAssignment> {
        self.mock.resolve(w, a).await
    }
    async fn root(&self, run: &ThreadFlowRun) -> Result<Option<Id>> {
        self.mock.root(run).await
    }
    async fn execute(
        &self,
        turn: FlowTurn,
        progress: mpsc::UnboundedSender<AgentProgress>,
        cancel: CancelSignal,
    ) -> Result<AgentOutput> {
        let discovery_review =
            turn.role == AgentRole::Skeptic && turn.label.contains("discovery-review-");
        if discovery_review
            || turn.role == AgentRole::Implementer
            || turn.prompt.contains("VERIFY THESE CHECKS")
        {
            assert_eq!(turn.read_only, discovery_review);
            self.arrived.wait().await;
            self.release.acquire().await.unwrap().forget();
        }
        if turn.role == AgentRole::Implementer {
            let file = (0..6)
                .map(|i| format!("part-{i}.txt"))
                .find(|name| turn.prompt.contains(name))
                .unwrap();
            std::fs::write(turn.cwd.join(file), "tested\n").unwrap();
        }
        self.mock.execute(turn, progress, cancel).await
    }
}

#[tokio::test]
async fn discovery_publishes_reviewed_claims_while_the_next_reviewer_is_still_busy() {
    let executor = Arc::new(BatchBarrier {
        width: 2,
        arrived: tokio::sync::Barrier::new(3),
        release: tokio::sync::Semaphore::new(0),
        mock: MockFlowExecutor::new(|turn, _| match turn.role {
            AgentRole::Scanner => {
                let start = if turn.label.ends_with("-1") { 0 } else { 12 };
                let claims = (start..start+12).map(|i| json!({
                    "title":format!("Repeated scan {i}"), "file_path":format!("route{i}.py"),
                    "line_start":1, "claim":"A miss traverses the entire list.",
                    "evidence":"The read uses a generator on every request."
                })).collect::<Vec<_>>();
                json!({"findings":claims})
            }
            AgentRole::Skeptic => {
                let rows = extract_skeptic_findings(&turn.prompt);
                assert_eq!(rows.len(), 12);
                json!({"verifications":rows.iter().map(|r|json!({
                    "id":r["id"], "status":"verified", "note":"Line 1 scans every name on a miss."
                })).collect::<Vec<_>>()})
            }
            AgentRole::Planner => {
                json!({"tasks":[], "checklist":[{"kind":"inspect","title":"Read the report"}]})
            }
            _ => json!({"summary":"done"}),
        }),
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    for i in 0..24 {
        std::fs::write(
            fs.path().join(format!("route{i}.py")),
            "next((x for x in rows if x == key), -1)",
        )
        .unwrap();
    }
    let req = request(
        fs.path(),
        vec![
            step("perf_scan", StepKind::Scan),
            step("tasks", StepKind::TaskList),
            step("verify_findings", StepKind::VerifyFindings),
        ],
        json!({"read_only":true,"max_parallel_agents":2,"finding_target":24}),
    );
    let id = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    tokio::time::timeout(Duration::from_secs(8), executor.arrived.wait())
        .await
        .expect("two readers");
    executor.release.add_permits(1);
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let live = svc.snapshot(&id).await.unwrap();
            if live
                .findings
                .iter()
                .filter(|f| f.status == FindingStatus::Verified)
                .count()
                == 12
            {
                assert_eq!(
                    live.findings
                        .iter()
                        .filter(|f| f.status == FindingStatus::Unverified)
                        .count(),
                    12
                );
                assert_eq!(live.steps[0].status, StepStatus::Running);
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("first batch visible before releasing the second");
    executor.release.add_permits(1);
    let done = until(&svc, &id, RunStatus::Completed).await;
    assert!(
        done.findings
            .iter()
            .all(|f| f.status == FindingStatus::Verified)
    );
}

#[tokio::test]
async fn integrated_verifiers_have_separate_checkouts_and_publish_progress() {
    let executor = Arc::new(BatchBarrier {
        width: 2,
        arrived: tokio::sync::Barrier::new(3),
        release: tokio::sync::Semaphore::new(0),
        mock: MockFlowExecutor::new(|turn, _| {
            if turn.role == AgentRole::PlanReviewer {
                return json!({"checklist":[]});
            }
            assert_eq!(turn.role, AgentRole::Planner);
            let checks: Vec<_> = (1..=24)
                .map(|n| json!({"title":format!("Inspect case {n}"), "kind":"inspect"}))
                .collect();
            json!({"tasks":[],"checklist":checks})
        }),
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let req = request(
        &repo,
        vec![
            step("tasks", StepKind::TaskList),
            step("verify", StepKind::VerifyGate),
        ],
        json!({"max_parallel_agents":6,"max_worktrees":2,"max_checks_per_task":24}),
    );
    let start = svc.start("w".into(), "u".into(), req).await.unwrap();
    let id = &start.run.id;
    tokio::time::timeout(Duration::from_secs(8), executor.arrived.wait())
        .await
        .expect("two verifier batches reached the barrier");
    let live = svc.snapshot(id).await.unwrap();
    let paths: std::collections::HashSet<_> = live
        .agents
        .iter()
        .filter(|a| a.finished_at.is_none())
        .filter_map(|a| a.worktree_path.as_deref())
        .collect();
    assert_eq!(paths.len(), 2);
    executor.release.add_permits(1);
    tokio::time::timeout(Duration::from_secs(8), async {
        while svc
            .snapshot(id)
            .await
            .unwrap()
            .checks
            .iter()
            .filter(|c| c.status == CheckStatus::Passed)
            .count()
            != 12
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("first batch is visible while second is running");
    executor.release.add_permits(1);
    let done = until(&svc, id, RunStatus::Completed).await;
    assert_eq!(done.checks.len(), 24);
    assert!(
        done.checks
            .iter()
            .all(|c| c.status == CheckStatus::Passed && c.evidence.len() == 1 && c.attempts == 1)
    );
}

#[tokio::test]
async fn six_independent_writers_can_run_while_a_different_flow_owns_the_heavy_slot() {
    for width in [6, 2] {
        let executor = Arc::new(BatchBarrier {
            width,
            arrived: tokio::sync::Barrier::new(width + 1),
            release: tokio::sync::Semaphore::new(0),
            mock: MockFlowExecutor::new(|turn, _| {
                if turn.role == AgentRole::Planner {
                    let tasks = (0..6).map(|i| json!({
                        "title": format!("Work on section {i}"), "owned_files":[format!("part-{i}.txt")], "checks":[0]
                    })).collect::<Vec<_>>();
                    return json!({"tasks":tasks,"checklist":[{"kind":"command","title":"Full suite","command":"cargo test --workspace"}]});
                }
                if turn.role == AgentRole::Implementer {
                    assert!(
                        !turn.prompt.contains("cargo test --workspace"),
                        "no redundant workspace rebuild"
                    );
                }
                json!({"summary":"done"})
            }),
        });
        let (svc, _, fs) = setup(executor.clone()).await;
        let repo = fs.path().join("repo");
        fixture_repo(&repo).await;
        let mut ticket = svc
            .lock
            .enqueue(crate::heavy_lock::AcquireHeavyLockReq {
                run_id: "other".into(),
                agent_id: "benchmark".into(),
                command_label: "Shared replay".into(),
                timeout_secs: None,
            })
            .unwrap();
        let lease = ticket.acquire(None).await.unwrap();
        ticket.deliver();
        let mut req = request(
            &repo,
            vec![
                step("tasks", StepKind::TaskList),
                step("build", StepKind::Implement),
            ],
            json!({
                "max_parallel_agents":6, "max_worktrees":6, "use_heavy_lock":true
            }),
        );
        req.preset_id = "test-coverage".into();
        let start = svc.start("w".into(), "u".into(), req).await.unwrap();
        for _ in 0..6 / width {
            tokio::time::timeout(Duration::from_secs(10), executor.arrived.wait())
                .await
                .expect("writers ran concurrently");
            let live = svc.snapshot(&start.run.id).await.unwrap();
            let active: Vec<_> = live
                .agents
                .iter()
                .filter(|a| a.role == AgentRole::Implementer && a.finished_at.is_none())
                .collect();
            assert_eq!(active.len(), width, "linked capacity is a hard upper bound");
            assert_eq!(
                active
                    .iter()
                    .filter_map(|a| a.worktree_path.as_ref())
                    .collect::<std::collections::HashSet<_>>()
                    .len(),
                width
            );
            assert_eq!(svc.lock.status().queue_depth, 0);
            assert!(svc.lock.holds(&lease.lease_id));
            executor.release.add_permits(width);
        }
        let end = until(&svc, &start.run.id, RunStatus::Completed).await;
        assert!(end.tasks.iter().all(|t| t.status == TaskStatus::Done));
        for i in 0..6 {
            assert_eq!(
                landed(repo.join(format!("part-{i}.txt"))).unwrap(),
                "tested\n"
            );
        }
        assert!(svc.lock.release(&lease.lease_id));
    }
}
