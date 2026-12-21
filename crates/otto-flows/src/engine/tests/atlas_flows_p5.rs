//! Pass 5 Thread Flows tests covering ALL 24 tasks (OT-06.04 .. OT-06.32).
//! Each test demonstrates its capability in a two-worker flow with an
//! interrupted dependency, verifying that only eligible work resumes and
//! that the checkpoint retains the correct revision.

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::Utc;
use serde_json::json;

use super::*;
use crate::insights::*;
use crate::service::checkpoint;

/// Build a persisted two-worker flow run with an interrupted dependency graph:
/// - `t-schema` (worker 1, interrupted `Pending` or `Done` depending on helper)
/// - `t-consumer` (depends on `t-schema`, blocked while `t-schema` is unfinished)
/// - `t-docs` (worker 2, independent, eligible to resume immediately)
///
/// Includes a landed integration journal entry pinning checkpoint revision `rev-base-101`.
async fn seed_two_worker_interrupted_flow(
    svc: &Arc<FlowsService>,
    cwd: &Path,
) -> (Id, Id, Id, Id, String) {
    let executor_noop = svc.clone();
    let req = request(
        cwd,
        vec![
            step("tasks", StepKind::TaskList),
            step("implement", StepKind::Implement),
            step("verify", StepKind::VerifyGate),
        ],
        json!({"max_worktrees": 2, "max_parallel_agents": 2}),
    );
    let started = executor_noop
        .start("w".into(), "alice_local".into(), req)
        .await
        .unwrap();
    let run_id = started.run.id.clone();
    // Pause immediately so our test controls task/checkpoint transitions deterministically.
    let _ = executor_noop
        .control(
            &run_id,
            ControlFlowReq {
                action: ControlAction::Pause,
                step_key: None,
                reason: Some("interrupted dependency fixture".into()),
                adopt_reply: false,
            },
        )
        .await;

    let now = Utc::now();
    let rev = "rev-base-101".to_string();
    let t_schema: Id = "task-schema".into();
    let t_consumer: Id = "task-consumer".into();
    let t_docs: Id = "task-docs".into();

    let make_task =
        |id: &Id, seq: usize, title: &str, file: &str, status: TaskStatus, deps: Vec<Id>| {
            ThreadFlowTask {
                id: id.clone(),
                run_id: run_id.clone(),
                seq,
                title: title.into(),
                description: format!("work on {file}"),
                owned_files: vec![file.into()],
                status,
                assigned_provider: Some("codex".into()),
                assigned_model: Some("gpt-5".into()),
                assigned_session_id: Some(format!("sess-{id}")),
                worktree_path: None,
                required_skills: Vec::new(),
                skill_checks: Vec::new(),
                review_notes: None,
                fix_attempts: 0,
                tokens_used: 1200,
                created_at: now,
                updated_at: now,
                context: String::new(),
                bet: None,
                group: "core".into(),
                depends_on: deps,
            }
        };

    let journal = vec![TaskIntegrationRecord {
        seq: 1,
        task_id: "task-init".into(),
        task_title: "Bootstrap base".into(),
        step_key: "implement".into(),
        attempt_key: "task-init-0".into(),
        repo_rel: String::new(),
        worker_base_tree: "rev-000".into(),
        worker_end_tree: rev.clone(),
        pre_tree: "rev-000".into(),
        post_tree: Some(rev.clone()),
        paths: vec!["base.rs".into()],
        before_blobs: BTreeMap::new(),
        after_blobs: BTreeMap::from([("base.rs".into(), "blob-101".into())]),
        state: TaskIntegrationState::Landed,
        updated_at: now,
    }];

    svc.store
        .change(&run_id, |snap, out| {
            snap.run.status = RunStatus::Paused;
            snap.run.goal = Some("Ship schema, consumer, and independent docs safely".into());
            snap.tasks = vec![
                make_task(
                    &t_schema,
                    1,
                    "Edit schema",
                    "schema.sql",
                    TaskStatus::Pending,
                    vec![],
                ),
                make_task(
                    &t_consumer,
                    2,
                    "Update consumer",
                    "consumer.rs",
                    TaskStatus::Pending,
                    vec![t_schema.clone()],
                ),
                make_task(
                    &t_docs,
                    3,
                    "Update docs",
                    "docs.md",
                    TaskStatus::Pending,
                    vec![],
                ),
            ];
            checkpoint(out, crate::engine::INTEGRATION_JOURNAL, &journal);
            Ok(())
        })
        .await
        .unwrap();

    (run_id, t_schema, t_consumer, t_docs, rev)
}

#[tokio::test]
async fn ot_06_04_longest_dependency_chain_beside_worker_graph() {
    let (svc, _, fs) = setup(MockFlowExecutor::with_held_first_turn()).await;
    let (run_id, t_schema, t_consumer, t_docs, rev) =
        seed_two_worker_interrupted_flow(&svc, fs.path()).await;

    let report = svc.insights(&run_id).await.unwrap();
    assert_eq!(report.critical_path.chain_length, 2);
    assert_eq!(
        report
            .critical_path
            .chain
            .iter()
            .map(|n| n.task_id.as_str())
            .collect::<Vec<_>>(),
        vec![t_schema.as_str(), t_consumer.as_str()]
    );
    assert_eq!(
        report.critical_path.bottleneck_task_id.as_deref(),
        Some(t_schema.as_str())
    );
    // Eligible to resume: schema & docs (NOT consumer, whose dependency was interrupted).
    assert!(report.critical_path.eligible_task_ids.contains(&t_schema));
    assert!(report.critical_path.eligible_task_ids.contains(&t_docs));
    assert!(!report.critical_path.eligible_task_ids.contains(&t_consumer));
    assert_eq!(report.critical_path.blocked_task_ids, vec![t_consumer]);
    assert_eq!(
        report.critical_path.checkpoint_revision.as_deref(),
        Some(rev.as_str())
    );
}

#[tokio::test]
async fn ot_06_05_estimate_peak_disk_use_before_provisioning_worktrees() {
    let (svc, _, fs) = setup(MockFlowExecutor::with_held_first_turn()).await;
    std::fs::write(fs.path().join("payload.bin"), vec![0u8; 2 * 1024 * 1024]).unwrap();
    let (run_id, _t_schema, t_consumer, _t_docs, rev) =
        seed_two_worker_interrupted_flow(&svc, fs.path()).await;

    let est = svc
        .estimate_disk_before_worktrees(&run_id, Some(2))
        .await
        .unwrap();
    assert!(est.repo_working_bytes >= 2 * 1024 * 1024);
    assert_eq!(est.planned_worktrees, 2);
    assert!(est.peak_bytes >= est.estimated_per_worktree_bytes * 2);

    // Constrained headroom must warn and recommend capping worktrees.
    let tight = estimate_worktree_disk_usage(2 * 1024 * 1024 * 1024, 4, 22.0, 20.0);
    assert!(!tight.within_budget);
    assert!(tight.warning.is_some());
    assert!(tight.recommended_max_worktrees < 4);

    // Checkpoint revision & eligibility remain intact.
    let insights = svc.insights(&run_id).await.unwrap();
    assert_eq!(insights.checkpoint_revision.as_deref(), Some(rev.as_str()));
    assert_eq!(insights.critical_path.blocked_task_ids, vec![t_consumer]);
}

#[tokio::test]
async fn ot_06_06_explain_unused_capacity_when_ready_tasks_remain_queued() {
    let (svc, _, fs) = setup(MockFlowExecutor::with_held_first_turn()).await;
    let (run_id, _t_schema, t_consumer, _t_docs, rev) =
        seed_two_worker_interrupted_flow(&svc, fs.path()).await;

    svc.store
        .change(&run_id, |snap, _| {
            snap.run.config.max_parallel_agents = 4;
            snap.run.config.max_worktrees = 2;
            Ok(())
        })
        .await
        .unwrap();

    let insights = svc.insights(&run_id).await.unwrap();
    assert_eq!(insights.capacity.configured_parallel_agents, 4);
    assert_eq!(insights.capacity.configured_worktrees, 2);
    assert_eq!(insights.capacity.ready_queued_tasks, 2);
    assert_eq!(insights.capacity.blocked_by_dependencies, 1);
    let codes: Vec<&str> = insights
        .capacity
        .reasons
        .iter()
        .map(|r| r.code.as_str())
        .collect();
    assert!(codes.contains(&"run_paused"));
    assert!(codes.contains(&"worktree_cap"));
    assert!(codes.contains(&"dependency_barrier"));
    assert_eq!(insights.checkpoint_revision.as_deref(), Some(rev.as_str()));
    assert_eq!(insights.critical_path.blocked_task_ids, vec![t_consumer]);
}

#[tokio::test]
async fn ot_06_07_separate_speculative_findings_from_independently_reproduced_failures() {
    let (svc, _, fs) = setup(MockFlowExecutor::with_held_first_turn()).await;
    let (run_id, _t_schema, t_consumer, _t_docs, rev) =
        seed_two_worker_interrupted_flow(&svc, fs.path()).await;

    let f_repro = svc
        .report_finding(
            &run_id,
            ReportFlowFindingReq {
                lens: "correctness".into(),
                severity: Severity::Major,
                title: "Null deref on empty token".into(),
                file_path: "auth.rs".into(),
                line_start: Some(42),
                claim: "Panics when token is empty".into(),
                evidence: "auth.rs:42 test_empty_token exit 101".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    svc.update_finding(
        &run_id,
        &f_repro.id,
        UpdateFlowFindingReq {
            status: FindingStatus::Verified,
            verifier_note: Some(Some("Reproduced with cargo test test_empty_token".into())),
            assigned_task_id: None,
            duplicate_of: None,
        },
    )
    .await
    .unwrap();

    let f_spec = svc
        .report_finding(
            &run_id,
            ReportFlowFindingReq {
                lens: "architecture".into(),
                severity: Severity::Minor,
                title: "Possible race under load".into(),
                file_path: "pool.rs".into(),
                line_start: Some(88),
                claim: "Might contend if many threads connect".into(),
                evidence: "looks suspicious".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    let insights = svc.insights(&run_id).await.unwrap();
    assert_eq!(insights.findings_partition.reproduced_count, 1);
    assert_eq!(insights.findings_partition.speculative_count, 1);
    assert_eq!(
        insights.findings_partition.reproduced[0].finding_id,
        f_repro.id
    );
    assert_eq!(
        insights.findings_partition.speculative[0].finding_id,
        f_spec.id
    );
    assert_eq!(insights.checkpoint_revision.as_deref(), Some(rev.as_str()));
    assert_eq!(insights.critical_path.blocked_task_ids, vec![t_consumer]);
}

#[tokio::test]
async fn ot_06_08_trace_which_user_clarification_changed_each_checklist_item() {
    let (svc, _, fs) = setup(MockFlowExecutor::with_held_first_turn()).await;
    let (run_id, _t_schema, t_consumer, _t_docs, rev) =
        seed_two_worker_interrupted_flow(&svc, fs.path()).await;

    let qid: Id = "q-clarify-1".into();
    let now = Utc::now();
    svc.store
        .change(&run_id, |snap, _| {
            snap.questions.push(ThreadFlowQuestion {
                id: qid.clone(),
                run_id: run_id.clone(),
                task_id: None,
                step_key: Some("tasks".into()),
                question: "Should timeout be strict 5s?".into(),
                context: "API client SLA".into(),
                options: vec!["5s strict".into(), "30s lenient".into()],
                status: QuestionStatus::AnsweredUser,
                answer: Some("Enforce 5s strict timeout".into()),
                answered_by: Some("alice_local".into()),
                blocking: false,
                created_at: now,
                answered_at: Some(now),
            });
            Ok(())
        })
        .await
        .unwrap();

    let check = svc
        .add_check(
            &run_id,
            AddFlowCheckReq {
                title: "API client enforces 5s timeout".into(),
                detail: "Added after user clarification".into(),
                kind: CheckKind::Command,
                priority: CheckPriority::High,
                command: Some("cargo test timeout_5s".into()),
                how: String::new(),
                expect: "exit 0".into(),
                metric: None,
                requests: Vec::new(),
                method: Some(CheckMethod::Test),
                task_ids: Vec::new(),
                held_out: false,
                question_id: Some(qid.clone()),
            },
        )
        .await
        .unwrap();

    let insights = svc.insights(&run_id).await.unwrap();
    assert_eq!(insights.checklist_provenance.len(), 1);
    assert_eq!(insights.checklist_provenance[0].check_id, check.id);
    assert_eq!(insights.checklist_provenance[0].question_id, qid);
    assert_eq!(
        insights.checklist_provenance[0].answer_text,
        "Enforce 5s strict timeout"
    );
    assert_eq!(insights.checkpoint_revision.as_deref(), Some(rev.as_str()));
    assert_eq!(insights.critical_path.blocked_task_ids, vec![t_consumer]);
}

#[tokio::test]
async fn ot_06_09_scoped_replan_after_dependency_withdrawn() {
    let (svc, _, fs) = setup(MockFlowExecutor::with_held_first_turn()).await;
    let (run_id, t_schema, t_consumer, t_docs, rev) =
        seed_two_worker_interrupted_flow(&svc, fs.path()).await;

    // Mark independent docs task already Done to prove it stays preserved.
    svc.store
        .change(&run_id, |snap, _| {
            snap.tasks
                .iter_mut()
                .find(|t| t.id == t_docs)
                .unwrap()
                .status = TaskStatus::Done;
            Ok(())
        })
        .await
        .unwrap();

    let replan = svc
        .scoped_replan(
            &run_id,
            ScopedReplanReq {
                withdrawn_task_id: t_schema.clone(),
                reason: "Legacy schema table deprecated".into(),
                replacement_tasks: vec![ReplacementTaskSpec {
                    title: "Add v2 schema view".into(),
                    description: "Create compatibility view".into(),
                    owned_files: vec!["schema_v2.sql".into()],
                    depends_on: Vec::new(),
                    group: "core".into(),
                }],
            },
        )
        .await
        .unwrap();

    assert_eq!(replan.affected_task_ids, vec![t_consumer.clone()]);
    assert_eq!(replan.preserved_task_ids, vec![t_docs.clone()]);
    assert_eq!(replan.added_task_ids.len(), 1);
    assert_eq!(replan.superseded_plan_version, 1);
    assert_eq!(replan.checkpoint_revision.as_deref(), Some(rev.as_str()));

    let snap = svc.snapshot(&run_id).await.unwrap();
    assert_eq!(
        snap.tasks.iter().find(|t| t.id == t_schema).unwrap().status,
        TaskStatus::Skipped
    );
    assert_eq!(
        snap.tasks.iter().find(|t| t.id == t_docs).unwrap().status,
        TaskStatus::Done
    );
    let consumer = snap.tasks.iter().find(|t| t.id == t_consumer).unwrap();
    assert_eq!(consumer.depends_on, replan.added_task_ids);
}

#[tokio::test]
async fn ot_06_10_preview_completed_tasks_invalidated_by_direction_change() {
    let (svc, _, fs) = setup(MockFlowExecutor::with_held_first_turn()).await;
    let (run_id, t_schema, t_consumer, t_docs, rev) =
        seed_two_worker_interrupted_flow(&svc, fs.path()).await;

    svc.store
        .change(&run_id, |snap, _| {
            for t in &mut snap.tasks {
                if t.id == t_schema || t.id == t_docs {
                    t.status = TaskStatus::Done;
                }
            }
            Ok(())
        })
        .await
        .unwrap();

    let preview = svc
        .preview_direction_change(
            &run_id,
            DirectionChangePreviewReq {
                summary: "Switch schema.sql column type from TEXT to UUID".into(),
                changed_files: vec!["schema.sql".into()],
                changed_task_ids: Vec::new(),
                changed_check_ids: Vec::new(),
            },
        )
        .await
        .unwrap();

    assert_eq!(preview.invalidated_completed_tasks.len(), 1);
    assert_eq!(preview.invalidated_completed_tasks[0].task_id, t_schema);
    assert_eq!(preview.invalidated_pending_tasks.len(), 1);
    assert_eq!(preview.invalidated_pending_tasks[0].task_id, t_consumer);
    assert_eq!(preview.preserved_completed_tasks, vec![t_docs]);
    assert_eq!(preview.checkpoint_revision.as_deref(), Some(rev.as_str()));
}

#[tokio::test]
async fn ot_06_11_expose_duplicate_discovery_leads_grouped_by_underlying_cause() {
    let (svc, _, fs) = setup(MockFlowExecutor::with_held_first_turn()).await;
    let (run_id, _t_schema, t_consumer, _t_docs, rev) =
        seed_two_worker_interrupted_flow(&svc, fs.path()).await;

    let lead1 = svc
        .report_finding(
            &run_id,
            ReportFlowFindingReq {
                lens: "security".into(),
                severity: Severity::Blocker,
                title: "Missing CSRF validation".into(),
                file_path: "routes.rs".into(),
                line_start: Some(15),
                symbol: Some("post_transfer".into()),
                claim: "Endpoint accepts cross-origin POST".into(),
                evidence: "routes.rs:15".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let lead2 = svc
        .report_finding(
            &run_id,
            ReportFlowFindingReq {
                lens: "correctness".into(),
                severity: Severity::Major,
                title: "Missing CSRF validation".into(),
                file_path: "routes.rs".into(),
                line_start: Some(15),
                symbol: Some("post_transfer".into()),
                claim: "Cross-origin POST bypasses check".into(),
                evidence: "routes.rs:15".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    let insights = svc.insights(&run_id).await.unwrap();
    assert_eq!(insights.cause_clusters.len(), 1);
    assert_eq!(insights.cause_clusters[0].canonical_finding_id, lead1.id);
    assert_eq!(
        insights.cause_clusters[0].duplicate_finding_ids,
        vec![lead2.id]
    );
    assert_eq!(insights.cause_clusters[0].total_leads, 2);
    assert_eq!(
        insights.cause_clusters[0].lenses,
        vec!["correctness".to_string(), "security".to_string()]
    );
    assert_eq!(insights.checkpoint_revision.as_deref(), Some(rev.as_str()));
    assert_eq!(insights.critical_path.blocked_task_ids, vec![t_consumer]);
}

#[tokio::test]
async fn ot_06_12_contest_automated_verdict_with_counterexample() {
    let (svc, _, fs) = setup(MockFlowExecutor::with_held_first_turn()).await;
    let (run_id, _t_schema, t_consumer, _t_docs, rev) =
        seed_two_worker_interrupted_flow(&svc, fs.path()).await;

    let f = svc
        .report_finding(
            &run_id,
            ReportFlowFindingReq {
                lens: "correctness".into(),
                severity: Severity::Major,
                title: "Integer overflow in pagination".into(),
                file_path: "page.rs".into(),
                line_start: Some(21),
                claim: "page * limit overflows u32".into(),
                evidence: "page.rs:21".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    svc.update_finding(
        &run_id,
        &f.id,
        UpdateFlowFindingReq {
            status: FindingStatus::Refuted,
            verifier_note: Some(Some("Auto skeptic marked unreachable".into())),
            assigned_task_id: None,
            duplicate_of: None,
        },
    )
    .await
    .unwrap();

    // Blank counterexample must be rejected.
    assert!(
        svc.contest_verdict(
            &run_id,
            "reviewer-1",
            ContestVerdictReq {
                target_kind: VerdictTargetKind::Finding,
                target_id: f.id.clone(),
                counterexample: "   ".into(),
                expected_outcome: String::new(),
                command_or_input: None,
            },
        )
        .await
        .is_err()
    );

    let contested = svc
        .contest_verdict(
            &run_id,
            "reviewer-1",
            ContestVerdictReq {
                target_kind: VerdictTargetKind::Finding,
                target_id: f.id.clone(),
                counterexample: "page=100000, limit=50000 wraps to 705032704".into(),
                expected_outcome: "Return 400 Bad Request using checked_mul".into(),
                command_or_input: Some("cargo test page_overflow".into()),
            },
        )
        .await
        .unwrap();

    assert_eq!(contested.prior_verdict, "refuted");
    assert_eq!(contested.new_status, "unverified");
    assert_eq!(contested.checkpoint_revision.as_deref(), Some(rev.as_str()));

    let snap = svc.snapshot(&run_id).await.unwrap();
    assert_eq!(snap.findings[0].status, FindingStatus::Unverified);
    let insights = svc.insights(&run_id).await.unwrap();
    assert_eq!(insights.verdict_contestations.len(), 1);
    assert_eq!(insights.critical_path.blocked_task_ids, vec![t_consumer]);
}

#[tokio::test]
async fn ot_06_13_display_per_pass_marginal_yield_of_newly_confirmed_findings() {
    let (svc, _, fs) = setup(MockFlowExecutor::with_held_first_turn()).await;
    let (run_id, _t_schema, t_consumer, _t_docs, rev) =
        seed_two_worker_interrupted_flow(&svc, fs.path()).await;

    let f1 = svc
        .report_finding(
            &run_id,
            ReportFlowFindingReq {
                round: Some(1),
                lens: "correctness".into(),
                severity: Severity::Major,
                title: "Leak in parser".into(),
                file_path: "parse.rs".into(),
                claim: "Leaks buffer".into(),
                evidence: "parse.rs:12".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    svc.update_finding(
        &run_id,
        &f1.id,
        UpdateFlowFindingReq {
            status: FindingStatus::Verified,
            verifier_note: Some(Some("Confirmed".into())),
            assigned_task_id: None,
            duplicate_of: None,
        },
    )
    .await
    .unwrap();

    let f2 = svc
        .report_finding(
            &run_id,
            ReportFlowFindingReq {
                round: Some(2),
                lens: "tests".into(),
                severity: Severity::Minor,
                title: "False positive style nit".into(),
                file_path: "fmt.rs".into(),
                claim: "Nit".into(),
                evidence: "fmt.rs:3".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    svc.update_finding(
        &run_id,
        &f2.id,
        UpdateFlowFindingReq {
            status: FindingStatus::Refuted,
            verifier_note: Some(Some("Not a bug".into())),
            assigned_task_id: None,
            duplicate_of: None,
        },
    )
    .await
    .unwrap();

    let insights = svc.insights(&run_id).await.unwrap();
    assert_eq!(insights.pass_marginal_yield.len(), 2);
    assert_eq!(insights.pass_marginal_yield[0].round, 1);
    assert_eq!(insights.pass_marginal_yield[0].newly_confirmed, 1);
    assert_eq!(insights.pass_marginal_yield[0].marginal_yield_pct, 100.0);
    assert!(!insights.pass_marginal_yield[0].diminishing_returns);
    assert_eq!(insights.pass_marginal_yield[1].round, 2);
    assert_eq!(insights.pass_marginal_yield[1].newly_confirmed, 0);
    assert!(insights.pass_marginal_yield[1].diminishing_returns);
    assert_eq!(insights.checkpoint_revision.as_deref(), Some(rev.as_str()));
    assert_eq!(insights.critical_path.blocked_task_ids, vec![t_consumer]);
}

#[tokio::test]
async fn ot_06_14_flag_performance_result_dominated_by_startup_variance() {
    let (svc, _, fs) = setup(MockFlowExecutor::with_held_first_turn()).await;
    let (run_id, _t_schema, t_consumer, _t_docs, rev) =
        seed_two_worker_interrupted_flow(&svc, fs.path()).await;

    let noisy = analyze_startup_variance("query_p95", &[420.0, 40.0, 41.0, 39.5, 40.5]);
    assert!(noisy.dominated_by_startup_variance);
    assert!(noisy.startup_ratio > 5.0);
    assert!(noisy.overall_cv_pct > noisy.steady_cv_pct * 5.0);

    let steady = analyze_startup_variance("query_p95", &[41.0, 40.2, 39.8, 40.5, 40.1]);
    assert!(!steady.dominated_by_startup_variance);

    let insights = svc.insights(&run_id).await.unwrap();
    assert_eq!(insights.checkpoint_revision.as_deref(), Some(rev.as_str()));
    assert_eq!(insights.critical_path.blocked_task_ids, vec![t_consumer]);
}

#[tokio::test]
async fn ot_06_15_quantify_excluded_replay_samples_speedup_impact() {
    let (svc, _, fs) = setup(MockFlowExecutor::with_held_first_turn()).await;
    let (run_id, _t_schema, t_consumer, _t_docs, rev) =
        seed_two_worker_interrupted_flow(&svc, fs.path()).await;

    let impact = quantify_replay_exclusions(
        &[100.0, 100.0, 100.0, 100.0],
        &[95.0, 90.0, 48.0, 47.0],
        &[(0, "cold warmup".into()), (1, "GC pause".into())],
        Some(1.8),
    );
    assert_eq!(impact.total_samples, 4);
    assert_eq!(impact.excluded_count, 2);
    assert!(impact.speedup_included_only > impact.speedup_all_samples);
    assert!(impact.delta_speedup > 0.0);
    assert!(impact.changes_verdict);

    let insights = svc.insights(&run_id).await.unwrap();
    assert_eq!(insights.checkpoint_revision.as_deref(), Some(rev.as_str()));
    assert_eq!(insights.critical_path.blocked_task_ids, vec![t_consumer]);
}

#[tokio::test]
async fn ot_06_16_compare_resource_use_alongside_speedup_target() {
    let (svc, _, fs) = setup(MockFlowExecutor::with_held_first_turn()).await;
    let (run_id, _t_schema, t_consumer, _t_docs, rev) =
        seed_two_worker_interrupted_flow(&svc, fs.path()).await;

    svc.add_check(
        &run_id,
        AddFlowCheckReq {
            title: "Query latency speedup".into(),
            detail: "2x faster p95".into(),
            kind: CheckKind::Metric,
            priority: CheckPriority::High,
            command: Some("bench query".into()),
            how: String::new(),
            expect: "<= 50ms".into(),
            metric: Some(CheckMetric {
                name: "p95".into(),
                baseline: Some(100.0),
                target: 50.0,
                unit: "ms".into(),
                direction: MetricDirection::Lower,
                best: Some(45.0),
            }),
            requests: Vec::new(),
            method: Some(CheckMethod::Runtime),
            task_ids: Vec::new(),
            held_out: false,
            question_id: None,
        },
    )
    .await
    .unwrap();

    let snap = svc.snapshot(&run_id).await.unwrap();
    let cmp = compare_speedup_and_resources(
        &snap,
        Some(ResourceUsagePoint {
            ram_used_pct: 40.0,
            cpu_load_pct: 30.0,
            free_disk_gb: 80.0,
            tokens_total: 0,
        }),
        Some(ResourceUsagePoint {
            ram_used_pct: 68.0,
            cpu_load_pct: 42.0,
            free_disk_gb: 79.5,
            tokens_total: 12_000,
        }),
    )
    .unwrap();
    assert!(cmp.target_met);
    assert!(cmp.speedup_ratio.unwrap() > 2.0);
    assert_eq!(cmp.ram_delta_pct, Some(28.0));
    assert!(cmp.resource_regression_warning.is_some());

    let insights = svc.insights(&run_id).await.unwrap();
    assert_eq!(insights.checkpoint_revision.as_deref(), Some(rev.as_str()));
    assert_eq!(insights.critical_path.blocked_task_ids, vec![t_consumer]);
}

#[tokio::test]
async fn ot_06_17_save_minimal_reproduction_from_failing_verification_run() {
    let (svc, _, fs) = setup(MockFlowExecutor::with_held_first_turn()).await;
    let (run_id, _t_schema, t_consumer, _t_docs, rev) =
        seed_two_worker_interrupted_flow(&svc, fs.path()).await;

    let check = svc
        .add_check(
            &run_id,
            AddFlowCheckReq {
                title: "Schema migration tests".into(),
                detail: String::new(),
                kind: CheckKind::Command,
                priority: CheckPriority::High,
                command: Some("cargo test -p otto-flows migration_smoke".into()),
                how: String::new(),
                expect: "exit 0".into(),
                metric: None,
                requests: Vec::new(),
                method: Some(CheckMethod::Test),
                task_ids: Vec::new(),
                held_out: false,
                question_id: None,
            },
        )
        .await
        .unwrap();

    svc.store
        .change(&run_id, |snap, _| {
            let c = snap.checks.iter_mut().find(|c| c.id == check.id).unwrap();
            c.status = CheckStatus::Failed;
            c.attempts = 1;
            c.evidence.push(CheckEvidence {
                round: 1,
                kind: EvidenceKind::Command,
                passed: false,
                summary: "exit 101".into(),
                command: c.command.clone(),
                exit_code: Some(101),
                output_tail: "assertion failed: expected column 'v2'".into(),
                value: None,
                files: Vec::new(),
                session_id: Some("verif-1".into()),
                at: Utc::now(),
                api: None,
                binding: Some(EvidenceBinding {
                    revision: Some(rev.clone()),
                    inputs_digest: "abc".into(),
                    replay_baseline: None,
                }),
            });
            Ok(())
        })
        .await
        .unwrap();

    let repro = svc
        .save_minimal_reproduction(&run_id, &check.id, Some(1))
        .await
        .unwrap();
    assert_eq!(repro.check_id, check.id);
    assert_eq!(repro.revision.as_deref(), Some(rev.as_str()));
    assert_eq!(repro.exit_code, Some(101));
    assert!(Path::new(&repro.artifact_path).is_file());
    assert!(
        repro
            .repro_script
            .contains("cargo test -p otto-flows migration_smoke")
    );

    let insights = svc.insights(&run_id).await.unwrap();
    assert_eq!(insights.minimal_repros.len(), 1);
    assert_eq!(insights.critical_path.blocked_task_ids, vec![t_consumer]);
}

#[tokio::test]
async fn ot_06_18_measure_which_changed_branches_passing_test_exercised() {
    let (svc, _, fs) = setup(MockFlowExecutor::with_held_first_turn()).await;
    let (run_id, _t_schema, t_consumer, _t_docs, rev) =
        seed_two_worker_interrupted_flow(&svc, fs.path()).await;

    let diff = "\
diff --git a/src/guard.rs b/src/guard.rs
--- a/src/guard.rs
+++ b/src/guard.rs
@@ -10,2 +10,6 @@
 pub fn check(x: i32) -> bool {
+    if x > 0 {
+        return true;
+    } else if x < -10 {
+        return false;
+    }
     false
";
    let mut executed: HashMap<String, HashSet<u32>> = HashMap::new();
    executed.insert("src/guard.rs".into(), HashSet::from([11]));
    let cov = measure_changed_branch_coverage(diff, &executed);
    assert_eq!(cov.total_changed_branches, 2);
    assert_eq!(cov.exercised_branches, 1);
    assert_eq!(cov.unexercised_branches, 1);
    assert_eq!(cov.coverage_pct, 50.0);

    let insights = svc.insights(&run_id).await.unwrap();
    assert_eq!(insights.checkpoint_revision.as_deref(), Some(rev.as_str()));
    assert_eq!(insights.critical_path.blocked_task_ids, vec![t_consumer]);
}

#[tokio::test]
async fn ot_06_19_link_merged_line_back_to_worker_and_task() {
    let (svc, _, fs) = setup(MockFlowExecutor::with_held_first_turn()).await;
    let repo = fs.path().join("schema-attr-repo");
    fixture_repo(&repo).await;
    let mut lines: Vec<String> = (1..=20).map(|i| format!("-- line {i}")).collect();
    std::fs::write(repo.join("schema.sql"), format!("{}\n", lines.join("\n"))).unwrap();
    let pre_tree = crate::token_opt::tree(&repo).await.unwrap();
    lines[13] = "CREATE TABLE users (id INT PRIMARY KEY);".into();
    std::fs::write(repo.join("schema.sql"), format!("{}\n", lines.join("\n"))).unwrap();
    let post_tree = crate::token_opt::tree(&repo).await.unwrap();

    let (run_id, t_schema, t_consumer, _t_docs, _rev) =
        seed_two_worker_interrupted_flow(&svc, &repo).await;

    let mut repo_cp = crate::engine::RepoCheckpoint::default();
    repo_cp.repos.insert(
        String::new(),
        crate::engine::Repo {
            root: repo.to_string_lossy().into_owned(),
            baseline: pre_tree.clone(),
            clean_head: None,
            head_ref: None,
        },
    );
    let mut journal = svc.integration_journal(&run_id).await.unwrap();
    journal.push(TaskIntegrationRecord {
        seq: 2,
        task_id: t_schema.clone(),
        task_title: "Edit schema".into(),
        step_key: "implement".into(),
        attempt_key: "task-schema-0".into(),
        repo_rel: String::new(),
        worker_base_tree: pre_tree.clone(),
        worker_end_tree: post_tree.clone(),
        pre_tree,
        post_tree: Some(post_tree.clone()),
        paths: vec!["schema.sql".into()],
        before_blobs: BTreeMap::new(),
        after_blobs: BTreeMap::from([("schema.sql".into(), "blob-202".into())]),
        state: TaskIntegrationState::Landed,
        updated_at: Utc::now(),
    });
    svc.store
        .change(&run_id, |_s, out| {
            checkpoint(out, "repo", &repo_cp);
            checkpoint(out, crate::engine::INTEGRATION_JOURNAL, &journal);
            Ok(())
        })
        .await
        .unwrap();

    let rows = svc
        .line_attribution(&run_id, Some("schema.sql"), Some(14))
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].task_id, t_schema);
    assert_eq!(rows[0].line, Some(14));
    assert_eq!(
        rows[0].worker_session_id.as_deref(),
        Some("sess-task-schema")
    );
    assert_eq!(rows[0].revision.as_deref(), Some(post_tree.as_str()));

    let insights = svc.insights(&run_id).await.unwrap();
    assert_eq!(
        insights.checkpoint_revision.as_deref(),
        Some(post_tree.as_str())
    );
    assert_eq!(insights.critical_path.blocked_task_ids, vec![t_consumer]);
}

#[tokio::test]
async fn ot_06_20_let_owner_defer_criterion_with_explicit_reason() {
    let (svc, _, fs) = setup(MockFlowExecutor::with_held_first_turn()).await;
    let (run_id, _t_schema, t_consumer, _t_docs, rev) =
        seed_two_worker_interrupted_flow(&svc, fs.path()).await;

    let check = svc
        .add_check(
            &run_id,
            AddFlowCheckReq {
                title: "Dark mode contrast audit".into(),
                detail: String::new(),
                kind: CheckKind::Human,
                priority: CheckPriority::Low,
                command: None,
                how: "Inspect in dark theme".into(),
                expect: "AA contrast".into(),
                metric: None,
                requests: Vec::new(),
                method: Some(CheckMethod::Judgment),
                task_ids: Vec::new(),
                held_out: false,
                question_id: None,
            },
        )
        .await
        .unwrap();

    // Empty reason must fail.
    assert!(
        svc.defer_check(
            &run_id,
            &check.id,
            "owner-1",
            DeferCheckReq {
                reason: "   ".into(),
                followup_ref: None,
            },
        )
        .await
        .is_err()
    );

    let deferred = svc
        .defer_check(
            &run_id,
            &check.id,
            "owner-1",
            DeferCheckReq {
                reason: "Tracked in follow-up design polish sprint".into(),
                followup_ref: Some("OTTO-412".into()),
            },
        )
        .await
        .unwrap();
    assert_eq!(deferred.check_id, check.id);
    assert_eq!(deferred.followup_ref.as_deref(), Some("OTTO-412"));
    assert_eq!(deferred.checkpoint_revision.as_deref(), Some(rev.as_str()));

    let snap = svc.snapshot(&run_id).await.unwrap();
    let updated = snap.checks.iter().find(|c| c.id == check.id).unwrap();
    assert_eq!(updated.status, CheckStatus::Skipped);
    assert!(
        updated
            .decision
            .as_ref()
            .unwrap()
            .note
            .contains("Deferred: Tracked in follow-up design polish sprint")
    );
    let insights = svc.insights(&run_id).await.unwrap();
    assert_eq!(insights.deferred_criteria.len(), 1);
    assert_eq!(insights.critical_path.blocked_task_ids, vec![t_consumer]);
}

#[tokio::test]
async fn ot_06_21_separate_queue_time_from_active_agent_time_in_flow_reports() {
    let (svc, _, fs) = setup(MockFlowExecutor::with_held_first_turn()).await;
    let (run_id, _t_schema, t_consumer, _t_docs, rev) =
        seed_two_worker_interrupted_flow(&svc, fs.path()).await;

    svc.store
        .change(&run_id, |snap, _| {
            snap.run.metrics.active_secs = 180;
            snap.run.metrics.lock_wait_secs = 60;
            if let Some(st) = snap.steps.get_mut(1) {
                st.active_secs = 180;
                st.lock_wait_secs = 60;
            }
            Ok(())
        })
        .await
        .unwrap();

    let insights = svc.insights(&run_id).await.unwrap();
    assert_eq!(insights.time_breakdown.active_agent_secs, 180);
    assert_eq!(insights.time_breakdown.queue_wait_secs, 60);
    assert_eq!(insights.time_breakdown.active_pct, 75.0);
    assert_eq!(insights.time_breakdown.queue_pct, 25.0);
    assert_eq!(insights.checkpoint_revision.as_deref(), Some(rev.as_str()));
    assert_eq!(insights.critical_path.blocked_task_ids, vec![t_consumer]);
}

#[tokio::test]
async fn ot_06_22_show_cost_of_verification_retries_by_criterion() {
    let (svc, _, fs) = setup(MockFlowExecutor::with_held_first_turn()).await;
    let (run_id, t_schema, t_consumer, _t_docs, rev) =
        seed_two_worker_interrupted_flow(&svc, fs.path()).await;

    let c_flaky = svc
        .add_check(
            &run_id,
            AddFlowCheckReq {
                title: "Flaky contract test".into(),
                detail: String::new(),
                kind: CheckKind::Command,
                priority: CheckPriority::High,
                command: Some("cargo test contract".into()),
                how: String::new(),
                expect: "exit 0".into(),
                metric: None,
                requests: Vec::new(),
                method: Some(CheckMethod::Test),
                task_ids: vec![t_schema.clone()],
                held_out: false,
                question_id: None,
            },
        )
        .await
        .unwrap();
    let c_clean = svc
        .add_check(
            &run_id,
            AddFlowCheckReq {
                title: "Clean lint check".into(),
                detail: String::new(),
                kind: CheckKind::Command,
                priority: CheckPriority::Medium,
                command: Some("cargo clippy".into()),
                how: String::new(),
                expect: "exit 0".into(),
                metric: None,
                requests: Vec::new(),
                method: Some(CheckMethod::Static),
                task_ids: Vec::new(),
                held_out: false,
                question_id: None,
            },
        )
        .await
        .unwrap();

    svc.store
        .change(&run_id, |snap, _| {
            snap.agents.push(ThreadFlowAgent {
                id: "ag-verif".into(),
                run_id: run_id.clone(),
                role: AgentRole::Skeptic,
                label: "verifier".into(),
                provider: "codex".into(),
                model: Some("gpt-5".into()),
                session_id: None,
                task_id: None,
                lens: None,
                worktree_path: None,
                status: AgentStatus::Done,
                activity: String::new(),
                budget_secs: 0,
                active_secs: 30,
                lock_wait_secs: 0,
                tokens_in: 4000,
                tokens_out: 1000,
                tokens_cached: 0,
                last_heartbeat_at: Utc::now(),
                started_at: Utc::now(),
                finished_at: Some(Utc::now()),
            });
            snap.checks
                .iter_mut()
                .find(|c| c.id == c_flaky.id)
                .unwrap()
                .attempts = 4;
            snap.checks
                .iter_mut()
                .find(|c| c.id == c_clean.id)
                .unwrap()
                .attempts = 1;
            Ok(())
        })
        .await
        .unwrap();

    let insights = svc.insights(&run_id).await.unwrap();
    assert_eq!(insights.verification_retry_costs[0].check_id, c_flaky.id);
    assert_eq!(insights.verification_retry_costs[0].retry_attempts, 3);
    assert!(insights.verification_retry_costs[0].estimated_retry_tokens >= 3000);
    assert_eq!(
        insights.verification_retry_costs[0].share_of_retry_cost_pct,
        100.0
    );
    assert_eq!(insights.verification_retry_costs[1].retry_attempts, 0);
    assert_eq!(insights.checkpoint_revision.as_deref(), Some(rev.as_str()));
    assert_eq!(insights.critical_path.blocked_task_ids, vec![t_consumer]);
}

#[tokio::test]
async fn ot_06_23_suggest_splitting_tasks_repeatedly_blocked_by_same_file() {
    let (svc, _, fs) = setup(MockFlowExecutor::with_held_first_turn()).await;
    let (run_id, t_schema, t_consumer, _t_docs, rev) =
        seed_two_worker_interrupted_flow(&svc, fs.path()).await;

    let events = vec![
        FileBlockEvent {
            file: "shared/types.rs".into(),
            task_id: t_schema.clone(),
            task_title: "Edit schema".into(),
            reason: "checkout conflict".into(),
            at: Utc::now(),
        },
        FileBlockEvent {
            file: "shared/types.rs".into(),
            task_id: t_consumer.clone(),
            task_title: "Update consumer".into(),
            reason: "semantic overlap".into(),
            at: Utc::now(),
        },
    ];
    svc.store
        .change(&run_id, |_s, out| {
            checkpoint(out, FILE_BLOCKS_KEY, &events);
            Ok(())
        })
        .await
        .unwrap();

    let insights = svc.insights(&run_id).await.unwrap();
    assert_eq!(insights.task_split_suggestions.len(), 1);
    assert_eq!(
        insights.task_split_suggestions[0].hotspot_file,
        "shared/types.rs"
    );
    assert_eq!(insights.task_split_suggestions[0].block_count, 2);
    assert!(
        !insights.task_split_suggestions[0]
            .suggested_splits
            .is_empty()
    );
    assert_eq!(insights.checkpoint_revision.as_deref(), Some(rev.as_str()));
    assert_eq!(insights.critical_path.blocked_task_ids, vec![t_consumer]);
}

#[tokio::test]
async fn ot_06_24_keep_superseded_plans_accessible_beside_final_run_report() {
    let (svc, _, fs) = setup(MockFlowExecutor::with_held_first_turn()).await;
    let (run_id, t_schema, _t_consumer, _t_docs, rev) =
        seed_two_worker_interrupted_flow(&svc, fs.path()).await;

    svc.scoped_replan(
        &run_id,
        ScopedReplanReq {
            withdrawn_task_id: t_schema.clone(),
            reason: "Pivot to streaming schema".into(),
            replacement_tasks: Vec::new(),
        },
    )
    .await
    .unwrap();

    let insights = svc.insights(&run_id).await.unwrap();
    assert_eq!(insights.superseded_plans.len(), 1);
    assert_eq!(insights.superseded_plans[0].version, 1);
    assert!(
        insights.superseded_plans[0]
            .reason
            .contains("Pivot to streaming schema")
    );
    assert_eq!(insights.superseded_plans[0].tasks.len(), 3);
    assert_eq!(
        insights.superseded_plans[0].revision_stamp.as_deref(),
        Some(rev.as_str())
    );
}

#[tokio::test]
async fn ot_06_25_offer_compact_readonly_report_with_local_usernames_removed() {
    let (svc, _, fs) = setup(MockFlowExecutor::with_held_first_turn()).await;
    let (run_id, _t_schema, t_consumer, _t_docs, rev) =
        seed_two_worker_interrupted_flow(&svc, fs.path()).await;

    svc.store
        .change(&run_id, |snap, _| {
            snap.run.cwd = "/Users/alice_local/projects/secret-app".into();
            snap.run.summary_markdown =
                Some("Ran by alice_local at /Users/alice_local/repo and bob@corp.internal".into());
            Ok(())
        })
        .await
        .unwrap();

    let report = svc.sanitized_compact_report(&run_id).await.unwrap();
    assert!(!report.markdown.contains("alice_local"));
    assert!(!report.markdown.contains("bob@corp.internal"));
    assert!(report.markdown.contains("/Users/<user>/"));
    assert!(report.markdown.contains("<user>@corp.internal"));
    assert!(report.redacted_usernames_count >= 3);
    assert_eq!(report.revision.as_deref(), Some(rev.as_str()));

    let insights = svc.insights(&run_id).await.unwrap();
    assert_eq!(insights.critical_path.blocked_task_ids, vec![t_consumer]);
}

#[tokio::test]
async fn ot_06_31_version_edits_to_replay_commands_and_invalidate_old_results() {
    let (svc, _, fs) = setup(MockFlowExecutor::with_held_first_turn()).await;
    let (run_id, _t_schema, t_consumer, _t_docs, rev) =
        seed_two_worker_interrupted_flow(&svc, fs.path()).await;

    let check = svc
        .add_check(
            &run_id,
            AddFlowCheckReq {
                title: "Replay recorded cases".into(),
                detail: String::new(),
                kind: CheckKind::Command,
                priority: CheckPriority::High,
                command: Some("ottod cases replay --from rec --digest aaa111".into()),
                how: String::new(),
                expect: "exit 0".into(),
                metric: None,
                requests: Vec::new(),
                method: Some(CheckMethod::Runtime),
                task_ids: Vec::new(),
                held_out: false,
                question_id: None,
            },
        )
        .await
        .unwrap();

    // Mark check Passed under old v1 command.
    svc.store
        .change(&run_id, |snap, _| {
            let c = snap.checks.iter_mut().find(|c| c.id == check.id).unwrap();
            c.source = "record".into();
            c.status = CheckStatus::Passed;
            c.attempts = 1;
            let digest = crate::engine::check_inputs_digest(c);
            c.evidence.push(CheckEvidence {
                round: 1,
                kind: EvidenceKind::Command,
                passed: true,
                summary: "matched".into(),
                command: c.command.clone(),
                exit_code: Some(0),
                output_tail: "matched 5 of 5".into(),
                value: None,
                files: Vec::new(),
                session_id: Some("verif-1".into()),
                at: Utc::now(),
                api: None,
                binding: Some(EvidenceBinding {
                    revision: Some(rev.clone()),
                    inputs_digest: digest,
                    replay_baseline: None,
                }),
            });
            Ok(())
        })
        .await
        .unwrap();

    let v2 = svc
        .edit_replay_command(
            &run_id,
            &check.id,
            "alice_local",
            "ottod cases replay --from rec --digest bbb222 --strict".into(),
            "Enable strict header comparison".into(),
        )
        .await
        .unwrap();
    assert_eq!(v2.version, 2);
    assert_eq!(v2.invalidated_rounds, vec![1]);

    // Old result is invalidated (status reset to Pending).
    let snap = svc.snapshot(&run_id).await.unwrap();
    let updated = snap.checks.iter().find(|c| c.id == check.id).unwrap();
    assert_eq!(updated.status, CheckStatus::Pending);

    let insights = svc.insights(&run_id).await.unwrap();
    assert_eq!(insights.replay_command_versions.len(), 2);
    assert_eq!(insights.checkpoint_revision.as_deref(), Some(rev.as_str()));
    assert_eq!(insights.critical_path.blocked_task_ids, vec![t_consumer]);
}

#[tokio::test]
async fn ot_06_32_stagger_eligible_worker_retries_to_avoid_synchronized_bursts() {
    let (svc, _, fs) = setup(MockFlowExecutor::with_held_first_turn()).await;
    let (run_id, t_schema, t_consumer, t_docs, rev) =
        seed_two_worker_interrupted_flow(&svc, fs.path()).await;

    // Only the two eligible tasks (`t_schema`, `t_docs`) schedule retries;
    // blocked dependent `t_consumer` is excluded.
    let insights_before = svc.insights(&run_id).await.unwrap();
    assert_eq!(insights_before.critical_path.eligible_task_ids.len(), 2);
    assert!(
        !insights_before
            .critical_path
            .eligible_task_ids
            .contains(&t_consumer)
    );

    let schedule = plan_staggered_retries(
        &[t_schema.clone(), t_docs.clone()],
        1,
        5_000,
        1_500,
        Utc::now(),
    );
    assert_eq!(schedule.slots.len(), 2);
    let gap = schedule.slots[1]
        .total_delay_ms
        .saturating_sub(schedule.slots[0].total_delay_ms);
    assert!(
        gap >= 1_500,
        "eligible retries must be staggered by >= min_gap_ms (got {gap} ms)"
    );
    assert_ne!(
        schedule.slots[0].scheduled_at,
        schedule.slots[1].scheduled_at
    );

    svc.store
        .change(&run_id, |_s, out| {
            checkpoint(out, RETRY_STAGGER_KEY, &schedule);
            Ok(())
        })
        .await
        .unwrap();

    let insights = svc.insights(&run_id).await.unwrap();
    assert!(insights.retry_stagger.is_some());
    assert!(
        insights
            .capacity
            .reasons
            .iter()
            .any(|r| r.code == "retry_stagger_backoff")
    );
    assert_eq!(insights.checkpoint_revision.as_deref(), Some(rev.as_str()));
}

// ============================================================================
// Round 2 end-to-end & service tests for Pass 5 findings
// ============================================================================

#[tokio::test]
async fn ot_06_06_r2_non_git_folder_reports_effective_concurrency_one_and_reason() {
    let (svc, _, fs) = setup(MockFlowExecutor::with_held_first_turn()).await;
    // fs.path() is a plain directory, NOT a Git repo.
    let (run_id, _, _, _, _) = seed_two_worker_interrupted_flow(&svc, fs.path()).await;
    svc.store
        .change(&run_id, |snap, _| {
            snap.run.status = RunStatus::Running;
            Ok(())
        })
        .await
        .unwrap();
    let insights = svc.insights(&run_id).await.unwrap();
    assert_eq!(insights.capacity.effective_concurrency, 1);
    assert!(
        insights
            .capacity
            .reasons
            .iter()
            .any(|r| r.code == "no_git_worktrees"),
        "expected no_git_worktrees reason, got {:?}",
        insights.capacity.reasons
    );
}

#[tokio::test]
async fn ot_06_07_r2_verified_but_unreproduced_lead_stays_speculative() {
    let now = Utc::now();
    let inspected_only = ThreadFlowFinding {
        id: "f-inspected".into(),
        run_id: "r1".into(),
        round: 1,
        lens: "correctness".into(),
        severity: Severity::Major,
        title: "Possible bug by code reading".into(),
        file_path: "src/lib.rs".into(),
        line_start: Some(12),
        symbol: None,
        claim: "May fail".into(),
        evidence: "src/lib.rs:12".into(),
        fingerprint: "fp-1".into(),
        duplicate_of: None,
        status: FindingStatus::Verified,
        verifier_note: Some("looks plausible, could not reproduce".into()),
        assigned_task_id: None,
        reviewer_session_id: None,
        fixer_session_id: None,
        created_at: now,
        updated_at: now,
        verdict: None,
        meta: serde_json::Map::from_iter([("reproduced".into(), json!(false))]),
    };
    let reproduced = ThreadFlowFinding {
        id: "f-repro".into(),
        run_id: "r1".into(),
        round: 1,
        lens: "correctness".into(),
        severity: Severity::Major,
        title: "Confirmed panic".into(),
        file_path: "src/lib.rs".into(),
        line_start: Some(40),
        symbol: None,
        claim: "Panics".into(),
        evidence: "cargo test exited with exit 101: assertion failed".into(),
        fingerprint: "fp-2".into(),
        duplicate_of: None,
        status: FindingStatus::Verified,
        verifier_note: Some("Independently reproduced with cargo test".into()),
        assigned_task_id: None,
        reviewer_session_id: None,
        fixer_session_id: None,
        created_at: now,
        updated_at: now,
        verdict: None,
        meta: serde_json::Map::from_iter([
            ("reproduced".into(), json!(true)),
            ("repro_command".into(), json!("cargo test panic_case")),
        ]),
    };
    let part = partition_findings_by_evidence(&[inspected_only, reproduced]);
    assert_eq!(part.reproduced_count, 1);
    assert_eq!(part.reproduced[0].finding_id, "f-repro");
    assert_eq!(part.speculative_count, 1);
    assert_eq!(part.speculative[0].finding_id, "f-inspected");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ot_06_09_r2_scoped_replan_with_actual_resume_uses_fresh_attempt_and_preserves_unrelated() {
    let executed_titles: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
    let executed_c = Arc::clone(&executed_titles);
    let executor = OutputExecutor::new(move |turn, n| {
        if turn.role == AgentRole::Implementer {
            if turn.prompt.contains("Replacement schema") {
                executed_c.lock().unwrap().push((
                    "replacement".into(),
                    turn.cwd.to_string_lossy().into_owned(),
                ));
                std::fs::write(
                    turn.cwd.join("schema_v2.sql"),
                    "CREATE TABLE v2_users (id INT);\n",
                )
                .unwrap();
                return turn_output(
                    turn,
                    n,
                    json!({"summary": "replacement landed"}).to_string(),
                );
            }
            if turn.prompt.contains("Update consumer") {
                let saw_v2 = std::fs::read_to_string(turn.cwd.join("schema_v2.sql"))
                    .unwrap_or_default()
                    .contains("v2_users");
                executed_c.lock().unwrap().push((
                    format!("consumer:saw_v2={saw_v2}"),
                    turn.cwd.to_string_lossy().into_owned(),
                ));
                std::fs::write(
                    turn.cwd.join("consumer.rs"),
                    "pub const V2: &str = \"v2_users\";\n",
                )
                .unwrap();
                return turn_output(
                    turn,
                    n,
                    json!({"summary": "consumer updated for v2"}).to_string(),
                );
            }
            if turn.prompt.contains("Update docs") {
                executed_c
                    .lock()
                    .unwrap()
                    .push(("docs".into(), turn.cwd.to_string_lossy().into_owned()));
            }
        }
        turn_output(turn, n, json!({"summary": "ok"}).to_string())
    });

    let (svc, _, fs) = setup(executor).await;
    let repo = fs.path().join("replan-resume-repo");
    fixture_repo(&repo).await;
    let req = request(
        &repo,
        vec![step("implement", StepKind::Implement)],
        json!({"max_parallel_agents": 2, "max_worktrees": 2}),
    );
    let started = svc.start("w".into(), "u".into(), req).await.unwrap();
    let run_id = started.run.id.clone();
    let _ = svc
        .control(
            &run_id,
            ControlFlowReq {
                action: ControlAction::Pause,
                step_key: None,
                reason: Some("seed completed tasks before replan".into()),
                adopt_reply: false,
            },
        )
        .await;
    let now = Utc::now();
    let t_schema: Id = "t-schema".into();
    let t_consumer: Id = "t-consumer".into();
    let t_docs: Id = "t-docs".into();
    let mk = |id: &Id, seq: usize, title: &str, file: &str, status: TaskStatus, deps: Vec<Id>| {
        ThreadFlowTask {
            id: id.clone(),
            run_id: run_id.clone(),
            seq,
            title: title.into(),
            description: format!("work on {file}"),
            owned_files: vec![file.into()],
            status,
            assigned_provider: Some("fake".into()),
            assigned_model: Some("flagship".into()),
            assigned_session_id: Some(format!("old-sess-{id}")),
            worktree_path: Some("/old/worktree".into()),
            required_skills: Vec::new(),
            skill_checks: Vec::new(),
            review_notes: None,
            fix_attempts: 0,
            tokens_used: 500,
            created_at: now,
            updated_at: now,
            context: String::new(),
            bet: None,
            group: String::new(),
            depends_on: deps,
        }
    };
    // Seed a stale receipt & integration marker for `task-t-consumer-0` to prove
    // scoped_replan bumps `fix_attempts` and prevents reusing stale work!
    svc.store
        .change(&run_id, |snap, out| {
            snap.run.status = RunStatus::Paused;
            let step_id = snap.steps[0].id.clone();
            snap.steps[0].status = StepStatus::Pending;
            snap.tasks = vec![
                mk(&t_schema, 1, "Edit schema", "schema.sql", TaskStatus::Done, vec![]),
                mk(
                    &t_consumer,
                    2,
                    "Update consumer",
                    "consumer.rs",
                    TaskStatus::Done,
                    vec![t_schema.clone()],
                ),
                mk(&t_docs, 3, "Update docs", "docs.md", TaskStatus::Done, vec![]),
            ];
            checkpoint(
                out,
                &format!("{step_id}:task-{t_consumer}-0"),
                json!({"report":{"summary":"stale receipt"},"session":"old-sess","completed_commands":[],"commands":[]}),
            );
            checkpoint(
                out,
                &format!("{step_id}:task-{t_consumer}-0-integrated"),
                true,
            );
            Ok(())
        })
        .await
        .unwrap();

    let replan = svc
        .scoped_replan(
            &run_id,
            ScopedReplanReq {
                withdrawn_task_id: t_schema.clone(),
                reason: "Switch to v2 schema".into(),
                replacement_tasks: vec![ReplacementTaskSpec {
                    title: "Replacement schema".into(),
                    description: "write schema_v2.sql".into(),
                    owned_files: vec!["schema_v2.sql".into()],
                    depends_on: vec![],
                    group: String::new(),
                }],
            },
        )
        .await
        .unwrap();
    assert_eq!(replan.affected_task_ids, vec![t_consumer.clone()]);
    assert_eq!(replan.preserved_task_ids, vec![t_docs.clone()]);

    let after_replan = svc.store.snapshot(&run_id).await.unwrap();
    let consumer_row = after_replan
        .tasks
        .iter()
        .find(|t| t.id == t_consumer)
        .unwrap();
    assert_eq!(
        consumer_row.fix_attempts, 1,
        "must advance fix_attempts for fresh attempt key"
    );
    assert!(consumer_row.assigned_session_id.is_none());
    assert!(consumer_row.worktree_path.is_none());

    // Actually resume the flow!
    svc.control(
        &run_id,
        ControlFlowReq {
            action: ControlAction::Resume,
            step_key: None,
            reason: None,
            adopt_reply: false,
        },
    )
    .await
    .unwrap();
    let done = until(&svc, &run_id, RunStatus::Completed).await;
    let ran = executed_titles.lock().unwrap().clone();
    assert!(
        ran.iter().any(|(tag, _)| tag == "replacement"),
        "replacement must run on resume: {ran:?}"
    );
    assert!(
        ran.iter().any(|(tag, _)| tag == "consumer:saw_v2=true"),
        "affected consumer must run fresh on top of integrated replacement: {ran:?}"
    );
    assert!(
        !ran.iter().any(|(tag, _)| tag == "docs"),
        "unrelated completed docs must be preserved without re-running: {ran:?}"
    );
    assert_eq!(
        done.tasks.iter().find(|t| t.id == t_docs).unwrap().status,
        TaskStatus::Done
    );
    assert!(
        std::fs::read_to_string(repo.join("consumer.rs"))
            .unwrap()
            .contains("v2_users")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ot_06_12_r2_contesting_deduped_finding_clears_duplicate_link_and_reaches_skeptic() {
    let skeptic_prompts: Arc<Mutex<Vec<String>>> = Arc::default();
    let prompts_c = Arc::clone(&skeptic_prompts);
    let executor = OutputExecutor::new(move |turn, n| {
        if turn.role == AgentRole::Skeptic {
            prompts_c.lock().unwrap().push(turn.prompt.clone());
            return turn_output(
                turn,
                n,
                json!({
                    "summary": "verified contested finding",
                    "verifications": [{
                        "id": "f-dedup",
                        "status": "verified",
                        "note": "Independently reproduced counterexample: exit 1",
                        "reproduced": true,
                        "repro_command": "curl -X POST /api/x"
                    }]
                })
                .to_string(),
            );
        }
        turn_output(turn, n, json!({"summary": "ok"}).to_string())
    });
    let (svc, _, fs) = setup(executor).await;
    let req = request(
        fs.path(),
        vec![step("verify_findings", StepKind::VerifyFindings)],
        json!({}),
    );
    let run_id = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    let _ = svc
        .control(
            &run_id,
            ControlFlowReq {
                action: ControlAction::Pause,
                step_key: None,
                reason: Some("seed deduped finding".into()),
                adopt_reply: false,
            },
        )
        .await;
    let now = Utc::now();
    svc.store
        .change(&run_id, |snap, _| {
            snap.run.status = RunStatus::Paused;
            snap.run.current_iteration = 1;
            snap.steps[0].status = StepStatus::Pending;
            snap.findings = vec![
                ThreadFlowFinding {
                    id: "f-canon".into(),
                    run_id: run_id.clone(),
                    round: 1,
                    lens: "security".into(),
                    severity: Severity::Major,
                    title: "Canonical auth issue".into(),
                    file_path: "auth.rs".into(),
                    line_start: Some(10),
                    symbol: None,
                    claim: "Bypass".into(),
                    evidence: "auth.rs:10".into(),
                    fingerprint: "fp-a".into(),
                    duplicate_of: None,
                    status: FindingStatus::Refuted,
                    verifier_note: Some("refuted".into()),
                    assigned_task_id: None,
                    reviewer_session_id: None,
                    fixer_session_id: None,
                    created_at: now,
                    updated_at: now,
                    verdict: None,
                    meta: serde_json::Map::new(),
                },
                ThreadFlowFinding {
                    id: "f-dedup".into(),
                    run_id: run_id.clone(),
                    round: 1,
                    lens: "correctness".into(),
                    severity: Severity::Major,
                    title: "Distinct tenant bypass".into(),
                    file_path: "auth.rs".into(),
                    line_start: Some(25),
                    symbol: None,
                    claim: "Different code path".into(),
                    evidence: "auth.rs:25".into(),
                    fingerprint: "fp-b".into(),
                    duplicate_of: Some("f-canon".into()),
                    status: FindingStatus::Deduped,
                    verifier_note: None,
                    assigned_task_id: None,
                    reviewer_session_id: None,
                    fixer_session_id: None,
                    created_at: now,
                    updated_at: now,
                    verdict: None,
                    meta: serde_json::Map::new(),
                },
            ];
            Ok(())
        })
        .await
        .unwrap();

    svc.contest_verdict(
        &run_id,
        "reviewer-1",
        ContestVerdictReq {
            target_kind: VerdictTargetKind::Finding,
            target_id: "f-dedup".into(),
            counterexample: "POST /api/x with tenant-B token returned 200".into(),
            expected_outcome: "403 Forbidden".into(),
            command_or_input: Some("curl -X POST /api/x".into()),
        },
    )
    .await
    .unwrap();

    let after_contest = svc.store.snapshot(&run_id).await.unwrap();
    let f_dedup = after_contest
        .findings
        .iter()
        .find(|f| f.id == "f-dedup")
        .unwrap();
    assert_eq!(f_dedup.status, FindingStatus::Unverified);
    assert!(
        f_dedup.duplicate_of.is_none(),
        "duplicate_of must be cleared so skeptic picks it up"
    );

    // Resume into VerifyFindings: the skeptic MUST receive f-dedup and its counterexample!
    svc.control(
        &run_id,
        ControlFlowReq {
            action: ControlAction::Resume,
            step_key: None,
            reason: None,
            adopt_reply: false,
        },
    )
    .await
    .unwrap();
    let done = until(&svc, &run_id, RunStatus::Completed).await;
    let prompts = skeptic_prompts.lock().unwrap();
    assert!(
        prompts
            .iter()
            .any(|p| p.contains("f-dedup") && p.contains("tenant-B token returned 200")),
        "contested deduped finding must reach the next skeptic pass: {prompts:?}"
    );
    assert_eq!(
        done.findings
            .iter()
            .find(|f| f.id == "f-dedup")
            .unwrap()
            .status,
        FindingStatus::Verified
    );
}

#[tokio::test]
async fn ot_06_13_r2_zero_finding_second_pass_retained_with_diminishing_returns() {
    let (svc, _, fs) = setup(MockFlowExecutor::with_held_first_turn()).await;
    let (run_id, _, _, _, _) = seed_two_worker_interrupted_flow(&svc, fs.path()).await;
    let now = Utc::now();
    svc.store
        .change(&run_id, |snap, out| {
            snap.run.current_iteration = 2;
            snap.findings = vec![ThreadFlowFinding {
                id: "f-r1".into(),
                run_id: run_id.clone(),
                round: 1,
                lens: "security".into(),
                severity: Severity::Major,
                title: "Round 1 issue".into(),
                file_path: "a.rs".into(),
                line_start: Some(5),
                symbol: None,
                claim: "bug".into(),
                evidence: "exit 1".into(),
                fingerprint: "fp-r1".into(),
                duplicate_of: None,
                status: FindingStatus::Verified,
                verifier_note: Some("reproduced".into()),
                assigned_task_id: None,
                reviewer_session_id: None,
                fixer_session_id: None,
                created_at: now,
                updated_at: now,
                verdict: None,
                meta: serde_json::Map::from_iter([("reproduced".into(), json!(true))]),
            }];
            checkpoint(out, "review:1:recorded", true);
            checkpoint(out, "review:2:recorded", true);
            Ok(())
        })
        .await
        .unwrap();

    let insights = svc.insights(&run_id).await.unwrap();
    assert_eq!(insights.pass_marginal_yield.len(), 2);
    assert_eq!(insights.pass_marginal_yield[0].round, 1);
    assert_eq!(insights.pass_marginal_yield[0].newly_confirmed, 1);
    assert_eq!(insights.pass_marginal_yield[1].round, 2);
    assert_eq!(insights.pass_marginal_yield[1].raw_findings, 0);
    assert_eq!(insights.pass_marginal_yield[1].newly_confirmed, 0);
    assert!(insights.pass_marginal_yield[1].diminishing_returns);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ot_06_14_15_16_18_r2_live_verification_wires_variance_exclusions_resources_and_branch_coverage()
 {
    let executor = OutputExecutor::new(move |turn, n| {
        if turn.prompt.contains("VERIFY") {
            let mut replies = Vec::new();
            let mut cmds = Vec::new();
            for (id, kind) in verifier_rows(&turn.prompt) {
                if kind == "metric" {
                    let out_tail = concat!(
                        "OTTO_SAMPLES_MS=420,40,39,41\n",
                        "OTTO_REPLAY_EXCLUSIONS={\"baseline_ms\":[100,100,100,100],\"candidate_ms\":[100,90,40,40],\"excluded\":[[0,\"warmup\"],[1,\"gc\"]],\"target_speedup\":2.0}\n",
                        "OTTO_METRIC latency_ms=40\n"
                    );
                    cmds.push(observed("bench-cmd", 0, out_tail));
                    replies.push(
                        json!({"id": id, "passed": true, "command": "bench-cmd", "evidence": "ok"}),
                    );
                } else {
                    let cov_out = "SF:branch.rs\nDA:2,1\nend_of_record\n";
                    cmds.push(observed("test-cmd", 0, cov_out));
                    replies.push(
                        json!({"id": id, "passed": true, "command": "test-cmd", "evidence": "ok"}),
                    );
                }
            }
            return verifier_output(turn, n, replies, cmds);
        }
        turn_output(turn, n, json!({"summary": "ok"}).to_string())
    });
    let (svc, _, fs) = setup(executor).await;
    let repo = fs.path().join("diag-repo");
    fixture_repo(&repo).await;

    let req = request(
        &repo,
        vec![step("verify", StepKind::VerifyGate)],
        json!({
            "checks": [
                {
                    "title": "Latency benchmark",
                    "kind": "metric",
                    "priority": "high",
                    "command": "bench-cmd",
                    "metric": {"name": "latency_ms", "baseline": 100.0, "target": 50.0, "unit": "ms", "direction": "lower"}
                },
                {
                    "title": "Unit tests with coverage",
                    "kind": "command",
                    "priority": "high",
                    "command": "test-cmd"
                }
            ]
        }),
    );
    // Write a file with two branches AFTER repo baseline was committed in fixture_repo,
    // wait — fixture_repo committed a.txt, so edit branch.rs right after start or before verify.
    let started = svc.start("w".into(), "u".into(), req).await.unwrap();
    let run_id = started.run.id.clone();
    // Pause? Actually let's add branch.rs BEFORE start won't show in baseline..current;
    // instead let's test branch.rs diff directly via a run that edits branch.rs in Implement!
    let _done = until(&svc, &run_id, RunStatus::Completed).await;

    // Seed comparable baseline & regressed after resource points through the service.
    svc.record_resource_comparison_points(
        &run_id,
        Some(ResourceUsagePoint {
            ram_used_pct: 40.0,
            cpu_load_pct: 20.0,
            free_disk_gb: 90.0,
            tokens_total: 1000,
        }),
        Some(ResourceUsagePoint {
            ram_used_pct: 68.0,
            cpu_load_pct: 55.0,
            free_disk_gb: 82.0,
            tokens_total: 4000,
        }),
    )
    .await
    .unwrap();

    // Also record a steady control series via service to verify both cold-start & steady.
    svc.record_benchmark_samples(&run_id, "steady_control_ms", &[41.0, 40.0, 39.5, 40.5])
        .await
        .unwrap();

    let insights = svc.insights(&run_id).await.unwrap();
    // OT-06.14: cold-start flagged, steady control not flagged.
    let cold = insights
        .startup_variance
        .iter()
        .find(|v| v.metric_name == "latency_ms")
        .expect("latency_ms startup variance must be populated by live verification");
    assert!(cold.dominated_by_startup_variance);
    let steady = insights
        .startup_variance
        .iter()
        .find(|v| v.metric_name == "steady_control_ms")
        .unwrap();
    assert!(!steady.dominated_by_startup_variance);

    // OT-06.15: replay exclusion delta and verdict flip populated by live verification!
    assert_eq!(insights.replay_exclusions.len(), 1);
    assert_eq!(insights.replay_exclusions[0].excluded_count, 2);
    assert!(insights.replay_exclusions[0].changes_verdict);

    // OT-06.16: baseline + after resources populated with regression warning!
    let sr = insights.speedup_resources.expect("speedup_resources");
    assert!(sr.target_met);
    assert_eq!(sr.ram_delta_pct, Some(28.0));
    assert!(sr.resource_regression_warning.is_some());

    // OT-06.18: Verify changed-branch coverage on an actual diff through Implement + VerifyGate!
    let exec2 = OutputExecutor::new(move |turn, n| {
        if turn.role == AgentRole::Implementer {
            std::fs::write(
                turn.cwd.join("branch.rs"),
                "pub fn route(x: i32) -> i32 {\n    if x > 0 {\n        1\n    } else if x < 0 {\n        -1\n    } else {\n        0\n    }\n}\n",
            )
            .unwrap();
            return turn_output(turn, n, json!({"summary": "added branch.rs"}).to_string());
        }
        if turn.prompt.contains("VERIFY") {
            let mut replies = Vec::new();
            let mut cmds = Vec::new();
            for (id, _) in verifier_rows(&turn.prompt) {
                // Only line 2 (`if x > 0`) was executed; line 4 (`else if x < 0`) was NOT!
                cmds.push(observed(
                    "cov-test",
                    0,
                    "SF:branch.rs\nDA:2,1\nend_of_record\n",
                ));
                replies.push(
                    json!({"id": id, "passed": true, "command": "cov-test", "evidence": "ok"}),
                );
            }
            return verifier_output(turn, n, replies, cmds);
        }
        turn_output(turn, n, json!({"summary": "ok"}).to_string())
    });
    let (svc2, _, fs2) = setup(exec2).await;
    let repo2 = fs2.path().join("cov-repo");
    fixture_repo(&repo2).await;
    let req2 = request(
        &repo2,
        vec![
            step("implement", StepKind::Implement),
            step("verify", StepKind::VerifyGate),
        ],
        json!({
            "checks": [{
                "title": "Branch coverage test",
                "kind": "command",
                "priority": "high",
                "command": "cov-test"
            }]
        }),
    );
    let started2 = svc2.start("w".into(), "u".into(), req2).await.unwrap();
    let r2 = started2.run.id.clone();
    let _ = svc2
        .control(
            &r2,
            ControlFlowReq {
                action: ControlAction::Pause,
                step_key: None,
                reason: Some("seed task".into()),
                adopt_reply: false,
            },
        )
        .await;
    let now = Utc::now();
    svc2.store
        .change(&r2, |snap, _| {
            snap.run.status = RunStatus::Paused;
            snap.tasks.push(ThreadFlowTask {
                id: "t-br".into(),
                run_id: r2.clone(),
                seq: 1,
                title: "Add branch.rs".into(),
                description: "write branch.rs".into(),
                owned_files: vec!["branch.rs".into()],
                status: TaskStatus::Pending,
                assigned_provider: None,
                assigned_model: None,
                assigned_session_id: None,
                worktree_path: None,
                required_skills: Vec::new(),
                skill_checks: Vec::new(),
                review_notes: None,
                fix_attempts: 0,
                tokens_used: 0,
                created_at: now,
                updated_at: now,
                context: String::new(),
                bet: None,
                group: String::new(),
                depends_on: vec![],
            });
            Ok(())
        })
        .await
        .unwrap();
    svc2.control(
        &r2,
        ControlFlowReq {
            action: ControlAction::Resume,
            step_key: None,
            reason: None,
            adopt_reply: false,
        },
    )
    .await
    .unwrap();
    let _ = until(&svc2, &r2, RunStatus::Completed).await;
    let ins2 = svc2.insights(&r2).await.unwrap();
    assert_eq!(ins2.branch_coverage.len(), 1);
    let bc = &ins2.branch_coverage[0].coverage;
    assert!(
        bc.exercised_branches >= 1,
        "expected exercised branch: {bc:?}"
    );
    assert!(
        bc.unexercised_branches >= 1,
        "expected missed branch: {bc:?}"
    );
    assert!(
        bc.branches
            .iter()
            .any(|b| b.file == "branch.rs" && b.line == 2 && b.exercised)
    );
    assert!(
        bc.branches
            .iter()
            .any(|b| b.file == "branch.rs" && b.line == 4 && !b.exercised)
    );
}

#[tokio::test]
async fn ot_06_19_r2_hunk_line_attribution_ignores_untouched_and_absent_lines() {
    let (svc, _, fs) = setup(MockFlowExecutor::with_held_first_turn()).await;
    let repo = fs.path().join("line-attr-repo");
    fixture_repo(&repo).await;

    // Create a 30-line file and commit it as the starting tree.
    let mut lines: Vec<String> = (1..=30).map(|i| format!("line-{i}")).collect();
    std::fs::write(repo.join("thirty.txt"), format!("{}\n", lines.join("\n"))).unwrap();
    let pre1 = crate::token_opt::tree(&repo).await.unwrap();

    // Worker 1 changes line 20.
    lines[19] = "line-20-by-worker-1".into();
    std::fs::write(repo.join("thirty.txt"), format!("{}\n", lines.join("\n"))).unwrap();
    let post1 = crate::token_opt::tree(&repo).await.unwrap();

    // Worker 2 changes line 10.
    lines[9] = "line-10-by-worker-2".into();
    std::fs::write(repo.join("thirty.txt"), format!("{}\n", lines.join("\n"))).unwrap();
    let post2 = crate::token_opt::tree(&repo).await.unwrap();

    let (run_id, _, _, _, _) = seed_two_worker_interrupted_flow(&svc, &repo).await;
    let now = Utc::now();
    let mut repo_cp = crate::engine::RepoCheckpoint::default();
    repo_cp.repos.insert(
        String::new(),
        crate::engine::Repo {
            root: repo.to_string_lossy().into_owned(),
            baseline: pre1.clone(),
            clean_head: None,
            head_ref: None,
        },
    );
    let journal = vec![
        TaskIntegrationRecord {
            seq: 1,
            task_id: "task-schema".into(),
            task_title: "Worker 1".into(),
            step_key: "implement".into(),
            attempt_key: "task-schema-0".into(),
            repo_rel: String::new(),
            worker_base_tree: pre1.clone(),
            worker_end_tree: post1.clone(),
            pre_tree: pre1.clone(),
            post_tree: Some(post1.clone()),
            paths: vec!["thirty.txt".into()],
            before_blobs: BTreeMap::new(),
            after_blobs: BTreeMap::new(),
            state: TaskIntegrationState::Landed,
            updated_at: now,
        },
        TaskIntegrationRecord {
            seq: 2,
            task_id: "task-docs".into(),
            task_title: "Worker 2".into(),
            step_key: "implement".into(),
            attempt_key: "task-docs-0".into(),
            repo_rel: String::new(),
            worker_base_tree: post1.clone(),
            worker_end_tree: post2.clone(),
            pre_tree: post1,
            post_tree: Some(post2),
            paths: vec!["thirty.txt".into()],
            before_blobs: BTreeMap::new(),
            after_blobs: BTreeMap::new(),
            state: TaskIntegrationState::Landed,
            updated_at: now,
        },
    ];
    svc.store
        .change(&run_id, |_s, out| {
            checkpoint(out, "repo", &repo_cp);
            checkpoint(out, crate::engine::INTEGRATION_JOURNAL, &journal);
            Ok(())
        })
        .await
        .unwrap();

    // Line 20 -> Worker 1; Line 10 -> Worker 2; untouched line 2 -> empty; line 500 -> empty!
    let l20 = svc
        .line_attribution(&run_id, Some("thirty.txt"), Some(20))
        .await
        .unwrap();
    assert_eq!(l20.len(), 1);
    assert_eq!(l20[0].task_id, "task-schema");

    let l10 = svc
        .line_attribution(&run_id, Some("thirty.txt"), Some(10))
        .await
        .unwrap();
    assert_eq!(l10.len(), 1);
    assert_eq!(l10[0].task_id, "task-docs");

    let untouched = svc
        .line_attribution(&run_id, Some("thirty.txt"), Some(2))
        .await
        .unwrap();
    assert!(
        untouched.is_empty(),
        "untouched line 2 must return empty attribution: {untouched:?}"
    );

    let absent = svc
        .line_attribution(&run_id, Some("thirty.txt"), Some(500))
        .await
        .unwrap();
    assert!(
        absent.is_empty(),
        "nonexistent line 500 must return empty attribution: {absent:?}"
    );
}

#[tokio::test]
async fn ot_06_20_r2_deferring_last_needs_decision_resumes_waiting_run() {
    let (svc, _, fs) = setup(MockFlowExecutor::with_held_first_turn()).await;
    let (run_id, _, _, _, _) = seed_two_worker_interrupted_flow(&svc, fs.path()).await;
    let c1 = svc
        .add_check(
            &run_id,
            AddFlowCheckReq {
                title: "Blocker 1".into(),
                detail: String::new(),
                kind: CheckKind::Command,
                priority: CheckPriority::High,
                command: Some("true".into()),
                how: String::new(),
                expect: "exit 0".into(),
                metric: None,
                requests: Vec::new(),
                method: Some(CheckMethod::Test),
                task_ids: Vec::new(),
                held_out: false,
                question_id: None,
            },
        )
        .await
        .unwrap();
    let c2 = svc
        .add_check(
            &run_id,
            AddFlowCheckReq {
                title: "Blocker 2".into(),
                detail: String::new(),
                kind: CheckKind::Command,
                priority: CheckPriority::High,
                command: Some("true".into()),
                how: String::new(),
                expect: "exit 0".into(),
                metric: None,
                requests: Vec::new(),
                method: Some(CheckMethod::Test),
                task_ids: Vec::new(),
                held_out: false,
                question_id: None,
            },
        )
        .await
        .unwrap();

    svc.store
        .change(&run_id, |snap, _| {
            snap.run.status = RunStatus::WaitingInput;
            snap.run.current_step_id = Some(snap.steps[0].id.clone());
            snap.steps[0].status = StepStatus::WaitingInput;
            for c in &mut snap.checks {
                c.status = CheckStatus::NeedsDecision;
            }
            Ok(())
        })
        .await
        .unwrap();

    // Deferring 1st of 2 blockers must keep WaitingInput!
    svc.defer_check(
        &run_id,
        &c1.id,
        "owner-1",
        DeferCheckReq {
            reason: "Tracked in follow-up".into(),
            followup_ref: Some("OTTO-100".into()),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        svc.store.run(&run_id).await.unwrap().status,
        RunStatus::WaitingInput
    );

    // Deferring the LAST blocker must transition the waiting run back to Running!
    svc.defer_check(
        &run_id,
        &c2.id,
        "owner-1",
        DeferCheckReq {
            reason: "Accepted for v2".into(),
            followup_ref: Some("OTTO-101".into()),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        svc.store.run(&run_id).await.unwrap().status,
        RunStatus::Running
    );
}

#[tokio::test]
async fn ot_06_21_22_23_r2_scheduler_queue_wait_shared_retry_tokens_and_unique_blockers() {
    let (svc, _, fs) = setup(MockFlowExecutor::with_held_first_turn()).await;
    let (run_id, t_schema, t_consumer, _, _) =
        seed_two_worker_interrupted_flow(&svc, fs.path()).await;

    // OT-06.21: Scheduler ready-queue wait (no heavy lock) shows up in time_breakdown!
    let q = SchedulerQueueMetrics {
        total_queue_wait_ms: 30_000,
        by_step_ms: [("implement".into(), 30_000)].into(),
        by_task_ms: [(t_schema.clone(), 30_000)].into(),
    };
    svc.store
        .change(&run_id, |snap, out| {
            snap.run.metrics.active_secs = 60;
            snap.run.metrics.lock_wait_secs = 0;
            checkpoint(out, SCHEDULER_QUEUE_KEY, &q);
            Ok(())
        })
        .await
        .unwrap();
    let ins = svc.insights(&run_id).await.unwrap();
    assert_eq!(ins.time_breakdown.lock_wait_secs, 0);
    assert_eq!(ins.time_breakdown.scheduler_queue_secs, 30);
    assert_eq!(ins.time_breakdown.queue_wait_secs, 30);

    // OT-06.22: Two retried criteria linked to the same fix task (3000 tokens)
    // must sum to 3000 (not 6000) and flag shared_task_tokens.
    let c1 = svc
        .add_check(
            &run_id,
            AddFlowCheckReq {
                title: "Crit A".into(),
                detail: String::new(),
                kind: CheckKind::Command,
                priority: CheckPriority::High,
                command: Some("true".into()),
                how: String::new(),
                expect: "exit 0".into(),
                metric: None,
                requests: Vec::new(),
                method: Some(CheckMethod::Test),
                task_ids: vec![t_schema.clone()],
                held_out: false,
                question_id: None,
            },
        )
        .await
        .unwrap();
    let c2 = svc
        .add_check(
            &run_id,
            AddFlowCheckReq {
                title: "Crit B".into(),
                detail: String::new(),
                kind: CheckKind::Command,
                priority: CheckPriority::High,
                command: Some("true".into()),
                how: String::new(),
                expect: "exit 0".into(),
                metric: None,
                requests: Vec::new(),
                method: Some(CheckMethod::Test),
                task_ids: vec![t_schema.clone()],
                held_out: false,
                question_id: None,
            },
        )
        .await
        .unwrap();
    svc.store
        .change(&run_id, |snap, _| {
            snap.agents.clear();
            let t = snap.tasks.iter_mut().find(|t| t.id == t_schema).unwrap();
            t.fix_attempts = 1;
            t.tokens_used = 3_000;
            for c in &mut snap.checks {
                if c.id == c1.id || c.id == c2.id {
                    c.attempts = 2;
                }
            }
            Ok(())
        })
        .await
        .unwrap();
    let ins2 = svc.insights(&run_id).await.unwrap();
    let total_retry_tokens: u64 = ins2
        .verification_retry_costs
        .iter()
        .map(|r| r.estimated_retry_tokens)
        .sum();
    assert_eq!(
        total_retry_tokens, 3_000,
        "shared fix tokens must never double-count"
    );
    assert!(
        ins2.verification_retry_costs
            .iter()
            .all(|r| r.shared_task_tokens)
    );

    // OT-06.23: One failed joint check recorded in BOTH semantic_conflicts and
    // file_blocks counts as 1 hit (0 suggestions); a passed semantic conflict
    // does not count; a 2nd distinct failed check triggers 1 split suggestion.
    let t0 = Utc::now();
    let one_fail_sc = vec![
        SemanticConflictReport {
            incoming_task_id: t_consumer.clone(),
            incoming_task_title: "Consumer".into(),
            overlaps: vec![SemanticOverlap {
                task_a: t_schema.clone(),
                task_a_title: "Schema".into(),
                task_b: t_consumer.clone(),
                task_b_title: "Consumer".into(),
                files_a: vec!["schema.sql".into()],
                files_b: vec!["consumer.rs".into()],
                symbols: vec!["users".into()],
            }],
            passed: false,
            summary: "failed once".into(),
            at: t0,
        },
        SemanticConflictReport {
            incoming_task_id: t_consumer.clone(),
            incoming_task_title: "Consumer".into(),
            overlaps: vec![SemanticOverlap {
                task_a: t_schema.clone(),
                task_a_title: "Schema".into(),
                task_b: t_consumer.clone(),
                task_b_title: "Consumer".into(),
                files_a: vec!["schema.sql".into()],
                files_b: vec!["consumer.rs".into()],
                symbols: vec!["users".into()],
            }],
            passed: true,
            summary: "passed recheck".into(),
            at: t0 + chrono::Duration::seconds(10),
        },
    ];
    let one_fail_fb = vec![FileBlockEvent {
        file: "consumer.rs".into(),
        task_id: t_consumer.clone(),
        task_title: "Consumer".into(),
        reason: "same single failed joint check".into(),
        at: t0,
    }];
    let snap_now = svc.store.snapshot(&run_id).await.unwrap();
    assert!(
        suggest_task_splits(&snap_now.tasks, &one_fail_sc, &one_fail_fb).is_empty(),
        "a single failed joint check plus a passed recheck must not hit the 2-block threshold"
    );
    let mut two_fail_fb = one_fail_fb;
    two_fail_fb.push(FileBlockEvent {
        file: "consumer.rs".into(),
        task_id: t_consumer.clone(),
        task_title: "Consumer".into(),
        reason: "second distinct failure".into(),
        at: t0 + chrono::Duration::seconds(120),
    });
    let splits = suggest_task_splits(&snap_now.tasks, &one_fail_sc, &two_fail_fb);
    assert_eq!(splits.len(), 1);
    assert_eq!(splits[0].hotspot_file, "consumer.rs");
    assert_eq!(splits[0].block_count, 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ot_06_31_r2_editing_metric_command_via_update_check_clears_stale_best() {
    let executor = OutputExecutor::new(move |turn, n| {
        if turn.prompt.contains("VERIFY") {
            let mut replies = Vec::new();
            let mut cmds = Vec::new();
            for (id, _) in verifier_rows(&turn.prompt) {
                // New edited command measures 100ms (1x speedup, below 2x target of 50ms).
                cmds.push(observed("bench-v2", 0, "OTTO_METRIC latency_ms=100\n"));
                replies.push(
                    json!({"id": id, "passed": false, "command": "bench-v2", "evidence": "100ms"}),
                );
            }
            return verifier_output(turn, n, replies, cmds);
        }
        turn_output(
            turn,
            n,
            json!({"summary": "triaged", "triage": []}).to_string(),
        )
    });
    let (svc, _, fs) = setup(executor).await;
    let req = request(
        fs.path(),
        vec![step("verify", StepKind::VerifyGate)],
        json!({
            "verify_fix_rounds": 0,
            "checks": [{
                "title": "Speedup benchmark",
                "kind": "metric",
                "priority": "high",
                "command": "bench-v1",
                "metric": {"name": "latency_ms", "baseline": 100.0, "target": 50.0, "unit": "ms", "direction": "lower"}
            }]
        }),
    );
    let started = svc.start("w".into(), "u".into(), req).await.unwrap();
    let run_id = started.run.id.clone();
    let _ = svc
        .control(
            &run_id,
            ControlFlowReq {
                action: ControlAction::Pause,
                step_key: None,
                reason: Some("seed 3x v1 result".into()),
                adopt_reply: false,
            },
        )
        .await;
    let check_id = svc.store.snapshot(&run_id).await.unwrap().checks[0]
        .id
        .clone();
    // Seed a 3x passing measurement (33ms) under v1 command.
    svc.store
        .change(&run_id, |snap, _| {
            snap.run.status = RunStatus::Paused;
            snap.steps[0].status = StepStatus::Pending;
            let c = snap.checks.iter_mut().find(|c| c.id == check_id).unwrap();
            c.status = CheckStatus::Passed;
            c.attempts = 1;
            let digest_v1 = crate::engine::check_inputs_digest(c);
            c.metric.as_mut().unwrap().best = Some(33.3);
            c.evidence.push(CheckEvidence {
                round: 1,
                kind: EvidenceKind::Metric,
                passed: true,
                summary: "33.3ms (3x)".into(),
                command: Some("bench-v1".into()),
                exit_code: Some(0),
                output_tail: "OTTO_METRIC latency_ms=33.3".into(),
                value: Some(33.3),
                files: Vec::new(),
                session_id: None,
                at: Utc::now(),
                api: None,
                binding: Some(EvidenceBinding {
                    revision: None,
                    inputs_digest: digest_v1,
                    replay_baseline: None,
                }),
            });
            Ok(())
        })
        .await
        .unwrap();

    // Edit command through the normal `update_check` endpoint!
    let updated = svc
        .update_check(
            &run_id,
            &check_id,
            "u",
            UpdateFlowCheckReq {
                command: Some(Some("bench-v2".into())),
                ..UpdateFlowCheckReq::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(updated.status, CheckStatus::Pending);
    assert_eq!(
        updated.metric.as_ref().unwrap().best,
        None,
        "editing command via update_check must clear stale metric.best"
    );
    assert_eq!(
        updated.evidence.len(),
        1,
        "prior v1 evidence kept as history"
    );

    // Resume verification with the slower 1x result (100ms): target_met MUST be false!
    svc.control(
        &run_id,
        ControlFlowReq {
            action: ControlAction::Resume,
            step_key: None,
            reason: None,
            adopt_reply: false,
        },
    )
    .await
    .unwrap();
    let waiting = until(&svc, &run_id, RunStatus::WaitingInput).await;
    let c = waiting.checks.iter().find(|c| c.id == check_id).unwrap();
    assert_eq!(c.metric.as_ref().unwrap().best, Some(100.0));
    let insights = svc.insights(&run_id).await.unwrap();
    let sr = insights.speedup_resources.expect("speedup_resources");
    assert_eq!(sr.current_value, Some(100.0));
    assert!(
        !sr.target_met,
        "slower v2 command must not show Target met from v1"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ot_06_32_r2_live_retry_branch_staggers_colliding_uuids_and_persists_schedule() {
    let attempts: Arc<Mutex<HashMap<String, usize>>> = Arc::default();
    let attempts_c = Arc::clone(&attempts);
    let consumer_ran = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let consumer_ran_c = Arc::clone(&consumer_ran);

    let executor = OutputExecutor::new(move |turn, n| {
        if turn.role == AgentRole::Implementer {
            let tid = turn.task_id.clone().unwrap_or_default();
            if tid == "task-blocked-consumer" {
                consumer_ran_c.store(true, std::sync::atomic::Ordering::SeqCst);
                return turn_output(turn, n, json!({"summary": "consumer done"}).to_string());
            }
            let count = {
                let mut map = attempts_c.lock().unwrap();
                let entry = map.entry(tid.clone()).or_default();
                *entry += 1;
                *entry
            };
            if count == 1 {
                // First attempt hits transient rate_limit on BOTH colliding UUID tasks!
                return AgentOutput {
                    session_id: Some(format!("s-{n}")),
                    error: Some("429 rate limited".into()),
                    error_class: Some("rate_limit".into()),
                    ..AgentOutput::default()
                };
            }
            return turn_output(turn, n, json!({"summary": "recovered"}).to_string());
        }
        turn_output(turn, n, json!({"summary": "ok"}).to_string())
    });

    let (svc, _, fs) = setup(executor).await;
    let repo = fs.path().join("stagger-live-repo");
    fixture_repo(&repo).await;
    let req = request(
        &repo,
        vec![step("implement", StepKind::Implement)],
        json!({"max_parallel_agents": 3, "max_worktrees": 3}),
    );
    let started = svc.start("w".into(), "u".into(), req).await.unwrap();
    let run_id = started.run.id.clone();
    let _ = svc
        .control(
            &run_id,
            ControlFlowReq {
                action: ControlAction::Pause,
                step_key: None,
                reason: Some("seed colliding UUID workers + blocked consumer".into()),
                adopt_reply: false,
            },
        )
        .await;
    let now = Utc::now();
    // Exact colliding UUIDs from Codex R1 review (`...0020` and `...0055`):
    let u1: Id = "00000000-0000-4000-a000-000000000020".into();
    let u2: Id = "00000000-0000-4000-a000-000000000055".into();
    let blocked: Id = "task-blocked-consumer".into();
    let mk = |id: &Id, seq: usize, title: &str, file: &str, deps: Vec<Id>| ThreadFlowTask {
        id: id.clone(),
        run_id: run_id.clone(),
        seq,
        title: title.into(),
        description: file.into(),
        owned_files: vec![file.into()],
        status: TaskStatus::Pending,
        assigned_provider: None,
        assigned_model: None,
        assigned_session_id: None,
        worktree_path: None,
        required_skills: Vec::new(),
        skill_checks: Vec::new(),
        review_notes: None,
        fix_attempts: 0,
        tokens_used: 0,
        created_at: now,
        updated_at: now,
        context: String::new(),
        bet: None,
        group: String::new(),
        depends_on: deps,
    };
    svc.store
        .change(&run_id, |snap, _| {
            snap.run.status = RunStatus::Paused;
            snap.steps[0].status = StepStatus::Pending;
            snap.tasks = vec![
                mk(&u1, 1, "Worker 20", "w20.txt", vec![]),
                mk(&u2, 2, "Worker 55", "w55.txt", vec![]),
                mk(
                    &blocked,
                    3,
                    "Blocked consumer",
                    "cons.txt",
                    vec![u1.clone()],
                ),
            ];
            Ok(())
        })
        .await
        .unwrap();

    svc.control(
        &run_id,
        ControlFlowReq {
            action: ControlAction::Resume,
            step_key: None,
            reason: None,
            adopt_reply: false,
        },
    )
    .await
    .unwrap();
    let _done = until(&svc, &run_id, RunStatus::Completed).await;

    let insights = svc.insights(&run_id).await.unwrap();
    let sched = insights
        .retry_stagger
        .expect("live retry branch must persist RETRY_STAGGER_KEY schedule");
    assert_eq!(
        sched.slots.len(),
        2,
        "only the 2 eligible retrying workers must be scheduled (never blocked consumer): {sched:?}"
    );
    assert!(
        !sched
            .slots
            .iter()
            .any(|s| s.worker_key.contains("task-blocked-consumer")),
        "blocked consumer must never enter retry stagger schedule"
    );
    let gap = sched.slots[1]
        .total_delay_ms
        .saturating_sub(sched.slots[0].total_delay_ms);
    assert!(
        gap >= sched.min_gap_ms,
        "colliding UUIDs must still maintain >= {}ms spacing, got {gap}ms ({sched:?})",
        sched.min_gap_ms
    );
    assert!(consumer_ran.load(std::sync::atomic::Ordering::SeqCst));
}

// ── Post-R2 regression tests (OT-06.07, OT-06.15, OT-06.18) ─────────────────

#[test]
fn ot_06_07_post_r2_zero_exit_and_proposed_repro_command_stay_speculative() {
    let now = Utc::now();
    let make = |id: &str,
                evidence: &str,
                note: Option<&str>,
                meta: serde_json::Map<String, Value>| ThreadFlowFinding {
        id: id.into(),
        run_id: "r-0607".into(),
        round: 1,
        lens: "correctness".into(),
        severity: Severity::Major,
        title: id.into(),
        file_path: "src/lib.rs".into(),
        line_start: Some(10),
        symbol: None,
        claim: "potential bug".into(),
        evidence: evidence.into(),
        fingerprint: format!("fp-{id}"),
        duplicate_of: None,
        status: FindingStatus::Verified,
        verifier_note: note.map(str::to_string),
        assigned_task_id: None,
        reviewer_session_id: None,
        fixer_session_id: None,
        created_at: now,
        updated_at: now,
        verdict: None,
        meta,
    };

    let findings = vec![
        // 1. Successful command ("exited with status 0") with omitted `reproduced` -> SPECULATIVE!
        make(
            "f-exit-zero",
            "src/lib.rs:10",
            Some("cargo test exited with status 0"),
            serde_json::Map::new(),
        ),
        // 2. Proposed repro_command alone with omitted `reproduced` -> SPECULATIVE!
        make(
            "f-proposed-cmd",
            "src/lib.rs:10",
            Some("Possible null deref"),
            serde_json::Map::from_iter([(
                "repro_command".into(),
                json!("cargo test null_deref_case"),
            )]),
        ),
        // 3. Unexecuted suggestion in note with omitted `reproduced` -> SPECULATIVE!
        make(
            "f-suggestion",
            "src/lib.rs:10",
            Some("To reproduce: run curl -X POST /api/orders"),
            serde_json::Map::new(),
        ),
        // 4. Explicit repro_exit_code == 0 with omitted `reproduced` -> SPECULATIVE!
        make(
            "f-meta-zero",
            "src/lib.rs:10",
            Some("ran check"),
            serde_json::Map::from_iter([("repro_exit_code".into(), json!(0))]),
        ),
        // 5. Real observed failure (non-zero exit 101 + assertion failed) with omitted `reproduced` -> REPRODUCED!
        make(
            "f-observed-fail",
            "src/lib.rs:10",
            Some("cargo test exited with status 101: assertion failed"),
            serde_json::Map::new(),
        ),
        // 6. Real non-zero repro_exit_code == 101 with omitted `reproduced` -> REPRODUCED!
        make(
            "f-meta-nonzero",
            "src/lib.rs:10",
            Some("ran repro"),
            serde_json::Map::from_iter([("repro_exit_code".into(), json!(101))]),
        ),
    ];

    let part = partition_findings_by_evidence(&findings);
    let repro_ids: Vec<&str> = part
        .reproduced
        .iter()
        .map(|f| f.finding_id.as_str())
        .collect();
    let spec_ids: Vec<&str> = part
        .speculative
        .iter()
        .map(|f| f.finding_id.as_str())
        .collect();

    assert_eq!(repro_ids, vec!["f-observed-fail", "f-meta-nonzero"]);
    assert_eq!(
        spec_ids,
        vec![
            "f-exit-zero",
            "f-proposed-cmd",
            "f-suggestion",
            "f-meta-zero"
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ot_06_15_post_r2_record_speedup_preset_feeds_real_included_and_excluded_timings_without_scripted_marker()
 {
    // Verifier runs the preset speedup command from `engine/record.rs:589` and
    // emits ONLY the aggregate metrics that `ottod cases replay` emits
    // (NO scripted `OTTO_REPLAY_EXCLUSIONS=` line!).
    let expected_cmd: Arc<Mutex<String>> = Arc::default();
    let expected_cmd_c = Arc::clone(&expected_cmd);
    let executor = OutputExecutor::new(move |turn, n| {
        if turn.role == AgentRole::Implementer {
            // Candidate tree: first run (cold warmup) takes ~90ms (creates marker file),
            // subsequent warmed runs take ~5ms!
            std::fs::write(
                turn.cwd.join("bench_subject.sh"),
                "#!/bin/sh\nif [ ! -f .warmed ]; then touch .warmed; sleep 0.09; else sleep 0.005; fi\necho ok\n",
            )
            .unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(
                    turn.cwd.join("bench_subject.sh"),
                    std::fs::Permissions::from_mode(0o755),
                )
                .unwrap();
            }
            return turn_output(
                turn,
                n,
                json!({"summary": "optimized bench_subject.sh"}).to_string(),
            );
        }
        if turn.prompt.contains("VERIFY") {
            let mut replies = Vec::new();
            let mut cmds = Vec::new();
            let cmd = expected_cmd_c.lock().unwrap().clone();
            for (id, _kind) in verifier_rows(&turn.prompt) {
                cmds.push(observed(
                    &cmd,
                    0,
                    "baseline 45.0 ms (median of 2 rounds), now 10.0 ms (median of 2)\nOTTO_METRIC speedup=4.50\nOTTO_METRIC noise_pct=2.0\n",
                ));
                replies.push(json!({
                    "id": id,
                    "passed": true,
                    "command": cmd,
                    "evidence": "OTTO_METRIC speedup=4.50"
                }));
            }
            return verifier_output(turn, n, replies, cmds);
        }
        turn_output(turn, n, json!({"summary": "ok"}).to_string())
    });

    let (svc, _, fs) = setup(executor).await;
    let repo = fs.path().join("perf-preset-repo");
    fixture_repo(&repo).await;
    // Baseline version of `bench_subject.sh` (always ~45ms), committed before `svc.start`.
    std::fs::write(
        repo.join("bench_subject.sh"),
        "#!/bin/sh\nsleep 0.045\necho ok\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            repo.join("bench_subject.sh"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
    }
    let _ = crate::token_opt::git(&repo, &["add", "bench_subject.sh"]).await;
    let _ = crate::token_opt::git(&repo, &["commit", "-m", "add bench subject"]).await;

    let req = request(
        &repo,
        vec![
            step("implement", StepKind::Implement),
            step("verify", StepKind::VerifyGate),
        ],
        json!({}),
    );
    let run_id = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    let _ = svc
        .control(
            &run_id,
            ControlFlowReq {
                action: ControlAction::Pause,
                step_key: None,
                reason: Some("seed record speedup check".into()),
                adopt_reply: false,
            },
        )
        .await;

    let baseline_rev = crate::token_opt::tree(&repo).await.unwrap();

    // Seed kept recording manifest + valid git baseline checkout of `baseline_rev`.
    let rec_dir = svc.recording(&run_id).join("recording");
    std::fs::create_dir_all(&rec_dir).unwrap();
    let manifest_json = json!({
        "version": 1,
        "subject": "./bench_subject.sh",
        "harness": {},
        "cases": [
            {
                "name": "steady-work",
                "cmd": "{subject}",
                "stdin": null,
                "timeout_secs": 5.0,
                "compare_stderr": false,
                "exit_code": 0,
                "stdout": "0.out",
                "stdout_sha256": "e3b0c442",
                "stderr": "0.err",
                "stderr_sha256": "e3b0c442",
                "stable": true,
                "wall_ms": [95.0, 45.0, 45.0]
            }
        ]
    });
    let manifest_bytes = serde_json::to_vec_pretty(&manifest_json).unwrap();
    std::fs::write(rec_dir.join("manifest.json"), &manifest_bytes).unwrap();
    let manifest_digest =
        crate::insights::sha256_str(std::str::from_utf8(&manifest_bytes).unwrap());

    let baseline_checkout = svc.worktrees.join(&run_id).join("scan-record_cases-0");
    crate::token_opt::prepare_worktree(&repo, &baseline_checkout, &baseline_rev)
        .await
        .unwrap();

    let replay_cmd =
        crate::engine::record::replay_command("ottod", &rec_dir, &manifest_digest, None);
    // Build the exact speedup_check preset from `engine/record.rs:589` with target 2.5x!
    let mut chk = crate::engine::record::speedup_check(&replay_cmd, &baseline_checkout, Some(2.5));
    chk.id = "chk-speedup-preset".into();
    chk.run_id = run_id.clone();
    chk.seq = 1;
    chk.rounds_allowed = 1;
    if let Some(cmd) = chk.command.as_mut() {
        cmd.push_str(" --runs 2");
    }
    *expected_cmd.lock().unwrap() = chk.command.clone().unwrap_or_default();

    let now = Utc::now();
    svc.store
        .change(&run_id, |snap, out| {
            snap.run.status = RunStatus::Paused;
            snap.run.finished_at = None;
            for s in &mut snap.steps {
                s.status = StepStatus::Pending;
                s.finished_at = None;
            }
            snap.tasks = vec![ThreadFlowTask {
                id: "t-opt".into(),
                run_id: run_id.clone(),
                seq: 1,
                title: "Optimize bench_subject.sh".into(),
                description: "Speed up steady state".into(),
                owned_files: vec!["bench_subject.sh".into()],
                depends_on: vec![],
                status: TaskStatus::Pending,
                assigned_provider: None,
                assigned_model: None,
                assigned_session_id: None,
                worktree_path: None,
                required_skills: vec![],
                skill_checks: vec![],
                review_notes: None,
                fix_attempts: 0,
                tokens_used: 0,
                created_at: now,
                updated_at: now,
                context: String::new(),
                bet: None,
                group: String::new(),
            }];
            snap.checks = vec![chk];
            checkpoint(
                out,
                crate::engine::record::REPLAY_BASELINE_KEY,
                &ReplayBaselineFingerprint {
                    manifest_digest: manifest_digest.clone(),
                    baseline_revision: baseline_rev.clone(),
                    cases_digest: None,
                },
            );
            Ok(())
        })
        .await
        .unwrap();

    svc.control(
        &run_id,
        ControlFlowReq {
            action: ControlAction::Resume,
            step_key: None,
            reason: None,
            adopt_reply: false,
        },
    )
    .await
    .unwrap();
    let _done = until(&svc, &run_id, RunStatus::Completed).await;

    let insights = svc.insights(&run_id).await.unwrap();
    assert!(
        !insights.replay_exclusions.is_empty(),
        "record speedup preset must produce real replay exclusion comparison without scripted OTTO_REPLAY_EXCLUSIONS"
    );
    let impact = &insights.replay_exclusions[0];
    assert_eq!(
        impact.total_samples, 3,
        "warmup round 0 + 2 measured rounds"
    );
    assert_eq!(impact.excluded_count, 1);
    assert_eq!(impact.excluded.len(), 1);
    assert!(
        impact.excluded[0].reason.contains("warmup round 0"),
        "expected warmup exclusion reason, got: {:?}",
        impact.excluded
    );
    assert!(
        impact.speedup_included_only > impact.speedup_all_samples,
        "warmed included speedup ({:.2}x) must exceed all-samples speedup including cold warmup ({:.2}x)",
        impact.speedup_included_only,
        impact.speedup_all_samples
    );
    assert!(
        impact.speedup_included_only >= 2.5,
        "warmed steady-state rounds must pass 2.5x target (got {:.2}x)",
        impact.speedup_included_only
    );
    // Warmup round 0 drags all-samples speedup down, flipping or testing verdict sensitivity.
    assert_eq!(
        impact.changes_verdict,
        impact.speedup_all_samples < 2.5 && impact.speedup_included_only >= 2.5
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ot_06_18_post_r2_two_checks_sharing_folder_and_stale_artifact_on_retry() {
    let round_counter = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let round_c = Arc::clone(&round_counter);

    let executor = OutputExecutor::new(move |turn, n| {
        if turn.role == AgentRole::Implementer {
            std::fs::write(
                turn.cwd.join("branch.rs"),
                "pub fn route(x: i32) -> i32 {\n    if x > 0 {\n        1\n    } else if x < 0 {\n        -1\n    } else {\n        0\n    }\n}\n",
            )
            .unwrap();
            return turn_output(turn, n, json!({"summary": "added branch.rs"}).to_string());
        }
        if turn.prompt.contains("VERIFY") {
            let round = round_c.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            let mut replies = Vec::new();
            let mut cmds = Vec::new();
            let rows = verifier_rows(&turn.prompt);

            if round == 1 {
                // Round 1: Two checks share the same folder!
                // Check 1 writes BOTH a shared `coverage.lcov` in the repo root AND its
                // own `.otto-flow-evidence/<c1>/coverage.lcov`.
                // Check 2 passes WITHOUT writing any coverage!
                let (c1_id, _) = &rows[0];
                let lcov = "SF:branch.rs\nDA:2,1\nend_of_record\n";
                std::fs::write(turn.cwd.join("coverage.lcov"), lcov).unwrap();
                let c1_dir = turn.cwd.join(".otto-flow-evidence").join(c1_id);
                std::fs::create_dir_all(&c1_dir).unwrap();
                std::fs::write(c1_dir.join("coverage.lcov"), lcov).unwrap();

                cmds.push(observed("cargo test check_one", 0, "ok"));
                cmds.push(observed("cargo test check_two", 0, "ok"));
                replies.push(json!({"id": c1_id, "passed": true, "command": "cargo test check_one", "evidence": "ok"}));
                if let Some((c2_id, _)) = rows.get(1) {
                    replies.push(json!({"id": c2_id, "passed": true, "command": "cargo test check_two", "evidence": "ok"}));
                }
            } else {
                // Round 2 (retry on new revision): Check 1 passes WITHOUT writing fresh coverage!
                let (c1_id, _) = &rows[0];
                cmds.push(observed("cargo test check_one", 0, "ok"));
                replies.push(json!({"id": c1_id, "passed": true, "command": "cargo test check_one", "evidence": "ok"}));
                if let Some((c2_id, _)) = rows.get(1) {
                    cmds.push(observed("cargo test check_two", 0, "ok"));
                    replies.push(json!({"id": c2_id, "passed": true, "command": "cargo test check_two", "evidence": "ok"}));
                }
            }
            return verifier_output(turn, n, replies, cmds);
        }
        turn_output(turn, n, json!({"summary": "ok"}).to_string())
    });

    let (svc, _, fs) = setup(executor).await;
    let repo = fs.path().join("cov-iso-repo");
    fixture_repo(&repo).await;

    let req = request(
        &repo,
        vec![
            step("implement", StepKind::Implement),
            step("verify", StepKind::VerifyGate),
        ],
        json!({}),
    );
    let run_id = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    let _ = svc
        .control(
            &run_id,
            ControlFlowReq {
                action: ControlAction::Pause,
                step_key: None,
                reason: Some("seed two checks".into()),
                adopt_reply: false,
            },
        )
        .await;

    let now = Utc::now();
    let mk_chk = |id: &str, seq: usize, cmd: &str| ThreadFlowCheck {
        id: id.into(),
        run_id: run_id.clone(),
        seq,
        title: id.into(),
        detail: String::new(),
        kind: CheckKind::Command,
        priority: CheckPriority::High,
        command: Some(cmd.into()),
        how: String::new(),
        expect: "pass".into(),
        metric: None,
        requests: vec![],
        method: CheckMethod::Runtime,
        source: "test".into(),
        task_ids: vec![],
        held_out: false,
        status: CheckStatus::Pending,
        attempts: 0,
        rounds_allowed: 2,
        preexisting: false,
        evidence: vec![],
        triage: None,
        decision: None,
        created_at: now,
        updated_at: now,
    };

    svc.store
        .change(&run_id, |snap, _| {
            snap.run.status = RunStatus::Paused;
            snap.run.finished_at = None;
            for s in &mut snap.steps {
                s.status = StepStatus::Pending;
                s.finished_at = None;
            }
            snap.tasks = vec![ThreadFlowTask {
                id: "t-cov".into(),
                run_id: run_id.clone(),
                seq: 1,
                title: "Add branch.rs".into(),
                description: "Add branching helper".into(),
                owned_files: vec!["branch.rs".into()],
                depends_on: vec![],
                status: TaskStatus::Pending,
                assigned_provider: None,
                assigned_model: None,
                assigned_session_id: None,
                worktree_path: None,
                required_skills: vec![],
                skill_checks: vec![],
                review_notes: None,
                fix_attempts: 0,
                tokens_used: 0,
                created_at: now,
                updated_at: now,
                context: String::new(),
                bet: None,
                group: String::new(),
            }];
            snap.checks = vec![
                mk_chk("chk-cov-1", 1, "cargo test check_one"),
                mk_chk("chk-cov-2", 2, "cargo test check_two"),
            ];
            Ok(())
        })
        .await
        .unwrap();

    // Round 1: Run both checks sharing `repo`.
    svc.control(
        &run_id,
        ControlFlowReq {
            action: ControlAction::Resume,
            step_key: None,
            reason: None,
            adopt_reply: false,
        },
    )
    .await
    .unwrap();
    let _done1 = until(&svc, &run_id, RunStatus::Completed).await;

    let insights1 = svc.insights(&run_id).await.unwrap();
    assert_eq!(
        insights1.branch_coverage.len(),
        1,
        "only chk-cov-1 produced coverage; chk-cov-2 must NEVER inherit shared coverage.lcov: {:?}",
        insights1.branch_coverage
    );
    assert_eq!(insights1.branch_coverage[0].check_id, "chk-cov-1");
    assert_eq!(insights1.branch_coverage[0].coverage.exercised_branches, 1);

    // Round 2 (retry on a new revision): leave a STALE `.otto-flow-evidence/chk-cov-1/coverage.lcov`
    // on disk from earlier AND mutate `branch.rs` to create a new revision, then retry WITHOUT
    // writing fresh coverage.
    std::fs::write(
        repo.join("branch.rs"),
        "pub fn f(x: i32) -> i32 {\n    if x > 1 { 2 } else { 0 }\n}\n",
    )
    .unwrap();
    let stale_dir = repo.join(".otto-flow-evidence").join("chk-cov-1");
    std::fs::create_dir_all(&stale_dir).unwrap();
    std::fs::write(
        stale_dir.join("coverage.lcov"),
        "SF:branch.rs\nDA:2,99\nend_of_record\n",
    )
    .unwrap();

    svc.store
        .change(&run_id, |snap, _| {
            snap.run.status = RunStatus::Paused;
            snap.run.finished_at = None;
            snap.steps[1].status = StepStatus::Pending;
            snap.steps[1].finished_at = None;
            for c in &mut snap.checks {
                c.status = CheckStatus::Pending;
            }
            Ok(())
        })
        .await
        .unwrap();

    svc.control(
        &run_id,
        ControlFlowReq {
            action: ControlAction::Resume,
            step_key: None,
            reason: None,
            adopt_reply: false,
        },
    )
    .await
    .unwrap();
    let _done2 = until(&svc, &run_id, RunStatus::Completed).await;

    let insights2 = svc.insights(&run_id).await.unwrap();
    assert!(
        insights2.branch_coverage.is_empty(),
        "stale coverage artifact from prior revision must be cleaned/rejected on retry without fresh coverage: {:?}",
        insights2.branch_coverage
    );
}
