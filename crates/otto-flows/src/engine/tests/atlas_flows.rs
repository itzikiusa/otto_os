//! Targeted tests for Thread Flows Pass 2 & Pass 3 improvements:
//! - OT-06.33: per-run store locking, targeted fast-paths, and contention measurement.
//! - OT-06.01: cryptographic verification evidence binding (revision, inputs, replay baseline).
//! - OT-06.27: dependency-aware task scheduling, integrated-schema handoff, and cycle rejection.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use sha2::{Digest, Sha256};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};

use super::*;
use crate::heavy_lock::HeavyLockStatus;
use crate::store::{AgentProgressUpdate, Store};

/// Open a real file-backed WAL SQLite database with split reader/writer pools,
/// matching the daemon's production `DbPool::split` configuration.
async fn split_wal_pool(dir: &Path) -> otto_state::DbPool {
    let db_path = dir.join("flows-wal.sqlite");
    let write_opts = SqliteConnectOptions::new()
        .filename(&db_path)
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .busy_timeout(Duration::from_secs(5));
    let write = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(write_opts)
        .await
        .unwrap();
    for ddl in [
        include_str!("../../../../otto-state/migrations/0257_thread_flows.sql"),
        include_str!("../../../../otto-state/migrations/0258_thread_flow_event_indexes.sql"),
        include_str!("../../../../otto-state/migrations/0260_thread_flow_checks.sql"),
        include_str!("../../../../otto-state/migrations/0263_thread_flow_attachments.sql"),
        include_str!("../../../../otto-state/migrations/0265_thread_flow_finding_verdicts.sql"),
        include_str!("../../../../otto-state/migrations/0311_thread_flow_directions.sql"),
    ] {
        sqlx::raw_sql(ddl).execute(&write).await.unwrap();
    }
    let read_opts = SqliteConnectOptions::new()
        .filename(&db_path)
        .read_only(true)
        .busy_timeout(Duration::from_secs(5));
    let read = SqlitePoolOptions::new()
        .max_connections(4)
        .connect_with(read_opts)
        .await
        .unwrap();
    otto_state::DbPool::split(read, write)
}

fn seed_snapshot(run_id: &str, step_id: &str, agent_id: &str) -> FlowRunSnapshot {
    let now = Utc::now();
    let step_spec = step("implement", StepKind::Implement);
    let config = FlowPresetConfig {
        steps: vec![step_spec],
        ..FlowPresetConfig::default()
    };
    let run = ThreadFlowRun {
        id: run_id.into(),
        workspace_id: "ws-1".into(),
        root_session_id: None,
        preset_id: "/feat".into(),
        preset_name: "Feature".into(),
        title: format!("Run {run_id}"),
        prompt: "implement".into(),
        cwd: "/tmp".into(),
        status: RunStatus::Running,
        current_step_id: Some(step_id.into()),
        current_iteration: 0,
        config,
        external_links: Vec::new(),
        skills: Vec::new(),
        instructions: String::new(),
        context_digest: None,
        metrics: FlowRunMetrics::default(),
        summary_markdown: None,
        comparison: None,
        error_message: None,
        created_by: "u".into(),
        created_at: now,
        updated_at: now,
        finished_at: None,
        goal: None,
        pull_requests: Vec::new(),
        review_scores: Vec::new(),
        attachments: Vec::new(),
        directions: Vec::new(),
    };
    let step_row = ThreadFlowStep {
        id: step_id.into(),
        run_id: run_id.into(),
        step_key: "implement".into(),
        title: "implement".into(),
        step_order: 0,
        status: StepStatus::Running,
        delegated_to_ai: false,
        iteration: 0,
        budget_secs: 600,
        active_secs: 0,
        lock_wait_secs: 0,
        output_summary: None,
        started_at: Some(now),
        finished_at: None,
    };
    let agent = ThreadFlowAgent {
        id: agent_id.into(),
        run_id: run_id.into(),
        role: AgentRole::Implementer,
        label: format!("worker-{run_id}"),
        provider: "fake".into(),
        model: Some("flagship".into()),
        session_id: None,
        task_id: None,
        lens: None,
        worktree_path: None,
        status: AgentStatus::Running,
        activity: "Starting".into(),
        budget_secs: 600,
        active_secs: 0,
        lock_wait_secs: 0,
        tokens_in: 0,
        tokens_out: 0,
        tokens_cached: 0,
        last_heartbeat_at: now,
        started_at: now,
        finished_at: None,
    };
    FlowRunSnapshot {
        run,
        steps: vec![step_row],
        tasks: Vec::new(),
        questions: Vec::new(),
        findings: Vec::new(),
        agents: vec![agent],
        checks: Vec::new(),
    }
}

async fn insert_with_agent(store: &Store, snap: FlowRunSnapshot) {
    let agent = snap.agents[0].clone();
    store.insert(&snap).await.unwrap();
    store
        .change(&snap.run.id, move |s, _| {
            s.agents.push(agent);
            Ok(())
        })
        .await
        .unwrap();
}

// ---- OT-06.33: per-run lock isolation, fast-paths & contention metrics ----

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unrelated_runs_do_not_block_each_other_on_store_writes() {
    let dir = tempfile::tempdir().unwrap();
    let pool = split_wal_pool(dir.path()).await;
    let (events, _) = broadcast::channel(256);
    let store = Arc::new(Store::new(pool, events));

    insert_with_agent(&store, seed_snapshot("run-a", "step-a", "agent-a")).await;
    insert_with_agent(&store, seed_snapshot("run-b", "step-b", "agent-b")).await;

    let entered_a = Arc::new(tokio::sync::Notify::new());
    let release_a = Arc::new(std::sync::Barrier::new(2));

    let store_a = Arc::clone(&store);
    let entered_a_tx = Arc::clone(&entered_a);
    let release_a_worker = Arc::clone(&release_a);
    let task_a = tokio::spawn(async move {
        store_a
            .change("run-a", move |snap, _| {
                entered_a_tx.notify_one();
                // Hold run-a's per-run write lock while run-b performs full
                // updates and targeted fast-path heartbeats.
                release_a_worker.wait();
                snap.run.goal = Some("updated-a".into());
                Ok(())
            })
            .await
            .unwrap();
    });

    // Wait until run-a holds its per-run lock inside its closure.
    entered_a.notified().await;

    let before = store.contention_metrics();
    let cancel = CancelSignal::new();
    let sample = ResourceSnapshot {
        free_disk_gb: 80.0,
        cpu_load_pct: 12.5,
        ram_used_pct: 40.0,
        warning: None,
        sampled_at: Utc::now(),
    };

    // All of run-b's updates MUST complete immediately while run-a is held.
    tokio::time::timeout(Duration::from_secs(5), async {
        store
            .update_agent_progress(
                AgentProgressUpdate {
                    run_id: "run-b",
                    step_id: "step-b",
                    agent_id: "agent-b",
                    session: &Some("sess-b".into()),
                    activity: Some("Compiling".into()),
                    status: AgentStatus::Running,
                    heartbeat: true,
                    elapsed: Duration::from_secs(5),
                },
                &cancel,
            )
            .await
            .unwrap();
        store.update_run_resources("run-b", &sample).await.unwrap();
        store
            .change("run-b", |snap, _| {
                snap.run.goal = Some("updated-b".into());
                Ok(())
            })
            .await
            .unwrap();
    })
    .await
    .expect("run-b must not block behind run-a's per-run write lock");

    let during = store.contention_metrics();
    assert_eq!(
        during.contended_acquisitions - before.contended_acquisitions,
        0,
        "unrelated run updates must incur zero lock contention"
    );
    assert_eq!(during.fast_path_ops - before.fast_path_ops, 2);

    // Now release run-a and confirm both runs committed cleanly.
    release_a.wait();
    task_a.await.unwrap();

    let snap_a = store.snapshot("run-a").await.unwrap();
    let snap_b = store.snapshot("run-b").await.unwrap();
    assert_eq!(snap_a.run.goal.as_deref(), Some("updated-a"));
    assert_eq!(snap_b.run.goal.as_deref(), Some("updated-b"));
    assert_eq!(snap_b.agents[0].activity, "Compiling");
    assert_eq!(snap_b.agents[0].active_secs, 5);
    assert_eq!(snap_b.steps[0].active_secs, 5);
    assert_eq!(snap_b.run.metrics.active_secs, 5);
    assert_eq!(snap_b.run.metrics.resources, Some(sample));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_unrelated_run_heartbeats_measure_zero_cross_run_contention_and_same_run_serializes()
 {
    let dir = tempfile::tempdir().unwrap();
    let pool = split_wal_pool(dir.path()).await;
    let (events, _) = broadcast::channel(1024);
    let store = Arc::new(Store::new(pool, events));

    let run_count = 4usize;
    let beats_per_run = 15usize;
    for i in 0..run_count {
        insert_with_agent(
            &store,
            seed_snapshot(
                &format!("run-{i}"),
                &format!("step-{i}"),
                &format!("agent-{i}"),
            ),
        )
        .await;
    }

    // Verify exact conditional SQL statement counting:
    // 1. No-op change on a run WITHOUT tasks or checks executes exactly 7 snapshot SELECTs
    //    (skipping both `hydrate_task_deps` and `hydrate_check_held_out`) and 0 writes.
    store.reset_contention_metrics();
    store.change("run-0", |_, _| Ok(())).await.unwrap();
    assert_eq!(
        store.contention_metrics().sql_statements,
        7,
        "empty-tasks/checks no-op snapshot must record exact 7 SELECT statements"
    );

    // 2. Single agent-activity mutation on a run WITHOUT tasks/checks executes:
    //    7 reads + 1 put(run) + 1 put(agent) + 2 record(events) = 11 statements.
    store.reset_contention_metrics();
    store
        .change("run-0", |snap, _| {
            snap.agents[0].activity = "count-check-no-tasks".into();
            Ok(())
        })
        .await
        .unwrap();
    assert_eq!(
        store.contention_metrics().sql_statements,
        11,
        "mutating only agent without tasks/checks must count exact executed statements (7 reads + 4 writes)"
    );

    // 3. Seed a run WITH 1 task + 1 check -> no-op snapshot executes 9 SELECTs (7 + 2 hydrations)!
    let mut with_tc = seed_snapshot("run-tc", "step-tc", "agent-tc");
    let now = Utc::now();
    with_tc.tasks.push(ThreadFlowTask {
        id: "task-tc".into(),
        run_id: "run-tc".into(),
        seq: 1,
        title: "t".into(),
        description: String::new(),
        owned_files: vec![],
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
    });
    with_tc.checks.push(ThreadFlowCheck {
        id: "chk-tc".into(),
        run_id: "run-tc".into(),
        seq: 1,
        title: "c".into(),
        detail: String::new(),
        kind: CheckKind::Command,
        priority: CheckPriority::Medium,
        command: Some("true".into()),
        how: String::new(),
        expect: String::new(),
        metric: None,
        requests: vec![],
        method: CheckMethod::Runtime,
        source: "test".into(),
        task_ids: vec![],
        held_out: false,
        status: CheckStatus::Pending,
        attempts: 0,
        rounds_allowed: 1,
        preexisting: false,
        evidence: vec![],
        triage: None,
        decision: None,
        created_at: now,
        updated_at: now,
    });
    insert_with_agent(&store, with_tc).await;
    store.reset_contention_metrics();
    store.change("run-tc", |_, _| Ok(())).await.unwrap();
    assert_eq!(
        store.contention_metrics().sql_statements,
        9,
        "snapshot with tasks and checks must count both conditional hydration queries (7 + 2 = 9)"
    );

    // Run Path A (targeted fast-path) over a concurrent 4-run × 15-tick workload.
    store.reset_contention_metrics();
    let mut handles = Vec::with_capacity(run_count);
    for i in 0..run_count {
        let store = Arc::clone(&store);
        handles.push(tokio::spawn(async move {
            let run_id = format!("run-{i}");
            let step_id = format!("step-{i}");
            let agent_id = format!("agent-{i}");
            let session = Some(format!("sess-{i}"));
            let cancel = CancelSignal::new();
            for tick in 1..=beats_per_run {
                store
                    .update_agent_progress(
                        AgentProgressUpdate {
                            run_id: &run_id,
                            step_id: &step_id,
                            agent_id: &agent_id,
                            session: &session,
                            activity: Some(format!("tick-{tick}")),
                            status: AgentStatus::Running,
                            heartbeat: true,
                            elapsed: Duration::from_secs(tick as u64),
                        },
                        &cancel,
                    )
                    .await
                    .unwrap();
                let sample = ResourceSnapshot {
                    free_disk_gb: 100.0 - tick as f64,
                    cpu_load_pct: tick as f32,
                    ram_used_pct: 50.0,
                    warning: None,
                    sampled_at: Utc::now(),
                };
                store.update_run_resources(&run_id, &sample).await.unwrap();
                store
                    .update_lock_metrics(&run_id, &HeavyLockStatus::default())
                    .await
                    .unwrap();
            }
        }));
    }
    for h in handles {
        h.await.unwrap();
    }

    let fast_metrics = store.contention_metrics();
    assert_eq!(
        fast_metrics.contended_acquisitions, 0,
        "concurrent fast-path updates to unrelated runs must not contend on per-run locks"
    );
    assert_eq!(
        fast_metrics.fast_path_ops,
        (run_count * beats_per_run * 3) as u64
    );
    assert!(fast_metrics.update_duration_ns > 0);
    assert!(
        fast_metrics.sql_statements > 0,
        "must record exact executed SQL statements"
    );
    assert!(
        fast_metrics.p95_update_ns > 0,
        "must record fast-path p95 update latency"
    );

    // Run Path B (full-snapshot `store.change`) over the EXACT SAME concurrent
    // 4-run × 15-tick × 3-op workload on fresh comparable runs to measure SQL/op,
    // lock wait, and p95 latency for both paths symmetrically.
    for i in 0..run_count {
        insert_with_agent(
            &store,
            seed_snapshot(
                &format!("full-run-{i}"),
                &format!("full-step-{i}"),
                &format!("full-agent-{i}"),
            ),
        )
        .await;
    }
    store.reset_contention_metrics();
    let mut full_handles = Vec::with_capacity(run_count);
    for i in 0..run_count {
        let store = Arc::clone(&store);
        full_handles.push(tokio::spawn(async move {
            let run_id = format!("full-run-{i}");
            let session = Some(format!("sess-full-{i}"));
            for tick in 1..=beats_per_run {
                let s_clone = session.clone();
                store
                    .change(&run_id, move |snap, _| {
                        snap.agents[0].session_id = s_clone;
                        snap.agents[0].activity = format!("tick-{tick}");
                        snap.agents[0].active_secs = tick as u64;
                        snap.steps[0].active_secs = tick as u64;
                        snap.run.metrics.active_secs = tick as u64;
                        Ok(())
                    })
                    .await
                    .unwrap();
                let sample = ResourceSnapshot {
                    free_disk_gb: 100.0 - tick as f64,
                    cpu_load_pct: tick as f32,
                    ram_used_pct: 50.0,
                    warning: None,
                    sampled_at: Utc::now(),
                };
                store
                    .change(&run_id, move |snap, _| {
                        snap.run.metrics.resources = Some(sample);
                        Ok(())
                    })
                    .await
                    .unwrap();
                store
                    .change(&run_id, |snap, _| {
                        snap.run.metrics.heavy_lock_queue_depth = 0;
                        Ok(())
                    })
                    .await
                    .unwrap();
            }
        }));
    }
    for h in full_handles {
        h.await.unwrap();
    }
    let full_metrics = store.contention_metrics();
    assert_eq!(
        full_metrics.write_ops,
        (run_count * beats_per_run * 3) as u64
    );
    assert_eq!(
        full_metrics.contended_acquisitions, 0,
        "per-run locks isolate unrelated full-snapshot runs too"
    );
    assert!(
        full_metrics.p95_update_ns > 0,
        "must record full-snapshot p95 update latency"
    );
    let fast_sql_per_op = fast_metrics.sql_statements as f64 / (fast_metrics.fast_path_ops as f64);
    let full_sql_per_op = full_metrics.sql_statements as f64 / (full_metrics.write_ops as f64);
    eprintln!(
        "[OT-06.33 concurrent 4x15x3] fast_path: sql/op={fast_sql_per_op:.2} p95_update_us={:.1} lock_wait_ns={} p95_lock_wait_ns={} | full_snapshot: sql/op={full_sql_per_op:.2} p95_update_us={:.1} lock_wait_ns={} p95_lock_wait_ns={}",
        fast_metrics.p95_update_ns as f64 / 1000.0,
        fast_metrics.lock_wait_ns,
        fast_metrics.p95_lock_wait_ns,
        full_metrics.p95_update_ns as f64 / 1000.0,
        full_metrics.lock_wait_ns,
        full_metrics.p95_lock_wait_ns,
    );
    assert!(
        fast_sql_per_op < full_sql_per_op,
        "targeted fast-path ({fast_sql_per_op:.2} SQL/op) must use fewer statements than full snapshot change ({full_sql_per_op:.2} SQL/op)"
    );

    // Check cancellation: a cancelled `update_agent_progress` must not mutate the row.
    let cancelled = CancelSignal::new();
    cancelled.cancel();
    store
        .update_agent_progress(
            AgentProgressUpdate {
                run_id: "run-1",
                step_id: "step-1",
                agent_id: "agent-1",
                session: &Some("sess-cancelled".into()),
                activity: Some("should-not-commit".into()),
                status: AgentStatus::Running,
                heartbeat: true,
                elapsed: Duration::from_secs(999),
            },
            &cancelled,
        )
        .await
        .unwrap();
    let run1_after_cancel = store.snapshot("run-1").await.unwrap();
    assert_ne!(run1_after_cancel.agents[0].activity, "should-not-commit");

    // Check checkpoint recovery across fresh snapshot reads on all runs.
    for i in 1..run_count {
        let snap = store.snapshot(&format!("run-{i}")).await.unwrap();
        assert_eq!(snap.agents[0].active_secs, beats_per_run as u64);
        assert_eq!(snap.agents[0].activity, format!("tick-{beats_per_run}"));
        assert_eq!(snap.steps[0].active_secs, beats_per_run as u64);
        assert_eq!(snap.run.metrics.active_secs, beats_per_run as u64);
        assert!(snap.run.metrics.resources.is_some());
    }

    // Same-run concurrent updates MUST serialize atomically without lost writes
    // and deliver monotonically ordered live events.
    let mut rx = store.subscribe();
    let same_before = store.contention_metrics();
    let entered = Arc::new(tokio::sync::Notify::new());
    let store1 = Arc::clone(&store);
    let entered_tx = Arc::clone(&entered);
    let w1 = tokio::spawn(async move {
        store1
            .change("run-0", move |snap, out| {
                entered_tx.notify_one();
                std::thread::sleep(Duration::from_millis(25));
                snap.run.metrics.tokens_in += 100;
                crate::service::checkpoint(out, "ot-06-33-order", json!(1));
                Ok(())
            })
            .await
            .unwrap();
    });
    entered.notified().await;
    let store2 = Arc::clone(&store);
    let w2 = tokio::spawn(async move {
        store2
            .change("run-0", |snap, out| {
                snap.run.metrics.tokens_in += 250;
                crate::service::checkpoint(out, "ot-06-33-order", json!(2));
                Ok(())
            })
            .await
            .unwrap();
    });
    w1.await.unwrap();
    w2.await.unwrap();

    let same_after = store.contention_metrics();
    assert!(
        same_after.contended_acquisitions > same_before.contended_acquisitions,
        "concurrent writers to the same run must serialize on that run's lock"
    );
    assert!(same_after.lock_wait_ns > same_before.lock_wait_ns);
    assert!(same_after.p95_lock_wait_ns > 0);
    let final_run0 = store.snapshot("run-0").await.unwrap();
    assert_eq!(final_run0.run.metrics.tokens_in, 350);
    assert_eq!(
        store.checkpoint("run-0", "ot-06-33-order").await.unwrap(),
        Some(json!(2))
    );
    let mut seen_tokens = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if let otto_core::event::Event::ThreadFlowUpdated {
            run_id,
            kind,
            payload,
            ..
        } = ev
            && run_id == "run-0"
            && kind == "metrics"
            && let Some(t) = payload.get("tokens_in").and_then(|v| v.as_u64())
        {
            seen_tokens.push(t);
        }
    }
    assert_eq!(seen_tokens, vec![100, 350]);

    // Same-run concurrent contention comparison (4 writers × 8 ticks on the same run)
    // reporting lock wait and p95 latency for both fast-path and full-snapshot paths.
    store.reset_contention_metrics();
    let mut same_fast = Vec::new();
    for w in 0..4usize {
        let store = Arc::clone(&store);
        same_fast.push(tokio::spawn(async move {
            let cancel = CancelSignal::new();
            let sess = Some("sess-0".to_string());
            for tick in 1..=8usize {
                store
                    .update_agent_progress(
                        AgentProgressUpdate {
                            run_id: "run-0",
                            step_id: "step-0",
                            agent_id: "agent-0",
                            session: &sess,
                            activity: Some(format!("same-fast-{w}-{tick}")),
                            status: AgentStatus::Running,
                            heartbeat: true,
                            elapsed: Duration::from_secs(100 + (w * 8 + tick) as u64),
                        },
                        &cancel,
                    )
                    .await
                    .unwrap();
            }
        }));
    }
    for h in same_fast {
        h.await.unwrap();
    }
    let same_fast_m = store.contention_metrics();

    store.reset_contention_metrics();
    let mut same_full = Vec::new();
    for w in 0..4usize {
        let store = Arc::clone(&store);
        same_full.push(tokio::spawn(async move {
            for tick in 1..=8usize {
                store
                    .change("full-run-0", move |snap, _| {
                        snap.agents[0].activity = format!("same-full-{w}-{tick}");
                        Ok(())
                    })
                    .await
                    .unwrap();
            }
        }));
    }
    for h in same_full {
        h.await.unwrap();
    }
    let same_full_m = store.contention_metrics();
    eprintln!(
        "[OT-06.33 same-run 4x8] fast_path: sql={} p95_update_us={:.1} lock_wait_us={:.1} p95_lock_wait_us={:.1} | full_snapshot: sql={} p95_update_us={:.1} lock_wait_us={:.1} p95_lock_wait_us={:.1}",
        same_fast_m.sql_statements,
        same_fast_m.p95_update_ns as f64 / 1000.0,
        same_fast_m.lock_wait_ns as f64 / 1000.0,
        same_fast_m.p95_lock_wait_ns as f64 / 1000.0,
        same_full_m.sql_statements,
        same_full_m.p95_update_ns as f64 / 1000.0,
        same_full_m.lock_wait_ns as f64 / 1000.0,
        same_full_m.p95_lock_wait_ns as f64 / 1000.0,
    );
    assert!(same_fast_m.p95_update_ns > 0 && same_full_m.p95_update_ns > 0);
    assert!(
        same_fast_m.sql_statements < same_full_m.sql_statements,
        "same-run contended fast-path ({}) must execute fewer SQL statements than full snapshot ({})",
        same_fast_m.sql_statements,
        same_full_m.sql_statements
    );
}

// ---- OT-06.01: verification evidence binding ----

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn observed_cmd(command: &str, exit: i32, output: &str) -> ObservedCommand {
    ObservedCommand {
        command: command.into(),
        exit_code: Some(exit),
        passed: exit == 0,
        output_tail: Some(output.into()),
    }
}

type FlowScript = dyn Fn(&FlowTurn, usize) -> (Value, Vec<ObservedCommand>) + Send + Sync;

struct ScriptedFlowExecutor {
    calls: Mutex<Vec<FlowTurn>>,
    script: Box<FlowScript>,
}

impl ScriptedFlowExecutor {
    fn new(
        script: impl Fn(&FlowTurn, usize) -> (Value, Vec<ObservedCommand>) + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            script: Box::new(script),
        })
    }
}

#[async_trait]
impl FlowAgentExecutor for ScriptedFlowExecutor {
    async fn resolve(
        &self,
        _: &str,
        assignment: &FlowRoleAssignment,
    ) -> Result<FlowRoleAssignment> {
        Ok(FlowRoleAssignment {
            provider: Some("fake".into()),
            model: Some("flagship".into()),
            effort: assignment.effort.clone(),
            account_id: assignment.account_id.clone(),
        })
    }

    async fn root(&self, _: &ThreadFlowRun) -> Result<Option<Id>> {
        Ok(Some("root-thread".into()))
    }

    async fn execute(
        &self,
        turn: FlowTurn,
        progress: mpsc::UnboundedSender<AgentProgress>,
        _: CancelSignal,
    ) -> Result<AgentOutput> {
        let n = {
            let mut calls = self.calls.lock().unwrap();
            calls.push(turn.clone());
            calls.len()
        };
        let session = turn.thread.clone().unwrap_or_else(|| format!("worker-{n}"));
        let _ = progress.send(AgentProgress::Started(session.clone()));
        let (reply, commands) = (self.script)(&turn, n);
        Ok(AgentOutput {
            session_id: Some(session),
            model: turn.assignment.model.clone(),
            reply: reply.to_string(),
            commands,
            ..AgentOutput::default()
        })
    }
}

fn parse_verifier_rows(prompt: &str) -> Vec<Value> {
    let at = prompt.find("Checks: [").expect("verifier prompt");
    serde_json::Deserializer::from_str(&prompt[at + 8..])
        .into_iter()
        .next()
        .and_then(|rows: serde_json::Result<Vec<Value>>| rows.ok())
        .unwrap_or_default()
}

const SAMPLE_MANIFEST: &str = r#"{
  "version": 1,
  "subject": null,
  "harness": {},
  "cases": [
    {"name": "echo", "cmd": "cat a.txt", "stdin": null, "timeout_secs": 10.0, "compare_stderr": false,
     "exit_code": 0, "stdout": "outputs/000.stdout", "stdout_sha256": "aa", "stderr": "outputs/000.stderr",
     "stderr_sha256": "bb", "stable": true, "wall_ms": [1.0, 1.0, 1.0]}
  ]
}"#;

const SAMPLE_CASES: &str = "{\"name\":\"echo\",\"cmd\":\"cat a.txt\"}\n";

fn write_fake_recording(cwd: &Path) -> Vec<ObservedCommand> {
    let ottod = std::env::current_exe()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let folder = cwd.join(".otto-flow-recording");
    std::fs::create_dir_all(folder.join("recording")).unwrap();
    std::fs::write(folder.join("cases.jsonl"), SAMPLE_CASES).unwrap();
    std::fs::write(folder.join("recording/manifest.json"), SAMPLE_MANIFEST).unwrap();
    let cmd = format!(
        "'{ottod}' cases record --out .otto-flow-recording/recording .otto-flow-recording/cases.jsonl"
    );
    vec![observed_cmd(
        &cmd,
        0,
        &format!(
            "recording .otto-flow-recording/recording\ndigest {}\nOTTO_METRIC cases_recorded=1\n",
            sha256_hex(SAMPLE_MANIFEST.as_bytes())
        ),
    )]
}

#[tokio::test]
async fn verification_evidence_stamps_integrated_revision_inputs_and_replay_baseline() {
    let executor = ScriptedFlowExecutor::new(|turn, _| {
        if turn.prompt.contains("RECORD BEHAVIOUR") {
            return (
                json!({"summary": "recorded baseline"}),
                write_fake_recording(&turn.cwd),
            );
        }
        if turn.prompt.contains("VERIFY THESE CHECKS") {
            let rows = parse_verifier_rows(&turn.prompt);
            let replies: Vec<_> = rows
                .iter()
                .map(|r| {
                    json!({"id": r["id"], "passed": true, "command": r["command"], "evidence": "matched"})
                })
                .collect();
            let cmds = rows
                .iter()
                .filter_map(|r| r["command"].as_str())
                .map(|c| observed_cmd(c, 0, "matched 1 of 1 cases\nOTTO_METRIC cases_matched=1\n"))
                .collect();
            return (json!({"summary": "verified", "checks": replies}), cmds);
        }
        (json!({"summary": "ok"}), Vec::new())
    });

    let (svc, _, fs) = setup(executor).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let expected_tree = crate::token_opt::tree(&repo).await.unwrap();

    let req = request(
        &repo,
        vec![
            step(RECORD_STEP, StepKind::Scan),
            step("verify", StepKind::VerifyGate),
        ],
        json!({"verify_fix_rounds": 1}),
    );
    let started = svc.start("w".into(), "u".into(), req).await.unwrap();
    let done = until(&svc, &started.run.id, RunStatus::Completed).await;

    assert_eq!(done.checks.len(), 1);
    let check = &done.checks[0];
    assert_eq!(check.status, CheckStatus::Passed);
    let evidence = check.evidence.last().unwrap();
    let binding = evidence
        .binding
        .as_ref()
        .expect("evidence must stamp EvidenceBinding");
    assert_eq!(binding.revision.as_deref(), Some(expected_tree.as_str()));
    assert_eq!(binding.inputs_digest, check_inputs_digest(check));
    let baseline = binding
        .replay_baseline
        .as_ref()
        .expect("record check evidence must stamp replay_baseline");
    assert_eq!(
        baseline.manifest_digest,
        sha256_hex(SAMPLE_MANIFEST.as_bytes())
    );
    assert_eq!(baseline.baseline_revision, expected_tree);
    assert_eq!(
        baseline.cases_digest.as_deref(),
        Some(sha256_hex(SAMPLE_CASES.as_bytes()).as_str())
    );
    assert_eq!(
        verify::validate_evidence_binding(check, Some(&expected_tree), Some(baseline)),
        Ok(())
    );
}

#[tokio::test]
async fn stale_evidence_after_integrated_tree_change_is_invalidated_and_reverified() {
    let verify_turn = Arc::new(AtomicUsize::new(0));
    let verify_turn_c = Arc::clone(&verify_turn);
    let executor = ScriptedFlowExecutor::new(move |turn, _| {
        if turn.prompt.contains("CHECKLIST COVERAGE REVIEW") {
            return (json!({"summary": "ok", "checklist": []}), Vec::new());
        }
        if turn.prompt.contains("Write the blueprint") {
            return (
                json!({
                    "summary": "planned",
                    "goal": "update a.txt",
                    "tasks": [{
                        "title": "Edit a.txt",
                        "description": "update a.txt",
                        "owned_files": ["a.txt"],
                        "checks": []
                    }],
                    "checklist": [
                        {"title": "Check A", "kind": "command", "priority": "high", "command": "cmd-a"},
                        {"title": "Check B", "kind": "command", "priority": "high", "command": "cmd-b"}
                    ]
                }),
                Vec::new(),
            );
        }
        if turn.role == AgentRole::Implementer {
            std::fs::write(turn.cwd.join("a.txt"), "v1\n").unwrap();
            return (json!({"summary": "wrote v1"}), Vec::new());
        }
        if turn.role == AgentRole::Fixer {
            std::fs::write(turn.cwd.join("a.txt"), "v2-fixed\n").unwrap();
            return (json!({"summary": "fixed a.txt"}), Vec::new());
        }
        if turn.prompt.contains("VERIFY THESE CHECKS") {
            let round = verify_turn_c.fetch_add(1, Ordering::SeqCst) + 1;
            let rows = parse_verifier_rows(&turn.prompt);
            let mut replies = Vec::new();
            let mut cmds = Vec::new();
            for r in &rows {
                let cmd = r["command"].as_str().unwrap_or_default();
                // Round 1: cmd-a passes on v1, cmd-b fails on v1 -> triggers fix to v2.
                // Subsequent rounds on v2: both pass.
                let exit = if round == 1 && cmd == "cmd-b" { 1 } else { 0 };
                cmds.push(observed_cmd(
                    cmd,
                    exit,
                    if exit == 0 { "ok" } else { "fail" },
                ));
                replies.push(json!({"id": r["id"], "passed": exit == 0, "command": cmd}));
            }
            return (json!({"summary": "verified", "checks": replies}), cmds);
        }
        (json!({"summary": "done"}), Vec::new())
    });

    let (svc, _, fs) = setup(executor).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;

    let req = request(
        &repo,
        vec![
            step("tasks", StepKind::TaskList),
            step("implement", StepKind::Implement),
            step("verify", StepKind::VerifyGate),
        ],
        json!({"verify_fix_rounds": 2}),
    );
    let started = svc.start("w".into(), "u".into(), req).await.unwrap();
    let done = until(&svc, &started.run.id, RunStatus::Completed).await;

    let final_tree = crate::token_opt::tree(&repo).await.unwrap();
    let check_a = done.checks.iter().find(|c| c.title == "Check A").unwrap();
    let check_b = done.checks.iter().find(|c| c.title == "Check B").unwrap();

    // Check A passed on v1, was invalidated when Fixer moved the tree to v2,
    // and was re-verified on v2.
    assert_eq!(check_a.status, CheckStatus::Passed);
    assert_eq!(check_a.attempts, 2);
    assert_eq!(check_a.evidence.len(), 2);
    let rev_r1 = check_a.evidence[0]
        .binding
        .as_ref()
        .unwrap()
        .revision
        .as_deref()
        .unwrap();
    let rev_r2 = check_a.evidence[1]
        .binding
        .as_ref()
        .unwrap()
        .revision
        .as_deref()
        .unwrap();
    assert_ne!(rev_r1, rev_r2, "v1 and v2 integrated trees must differ");
    assert_eq!(rev_r2, final_tree);

    // Every passed check's latest evidence binds to the exact final integrated tree.
    assert_eq!(check_b.status, CheckStatus::Passed);
    assert_eq!(
        check_b
            .evidence
            .last()
            .unwrap()
            .binding
            .as_ref()
            .unwrap()
            .revision
            .as_deref(),
        Some(final_tree.as_str())
    );
}

#[tokio::test]
async fn tampered_replay_baseline_manifest_is_rejected_during_verification() {
    let manifest_path: Arc<Mutex<Option<PathBuf>>> = Arc::default();
    let manifest_path_c = Arc::clone(&manifest_path);
    let executor = ScriptedFlowExecutor::new(move |turn, _| {
        if turn.prompt.contains("RECORD BEHAVIOUR") {
            return (
                json!({"summary": "recorded baseline"}),
                write_fake_recording(&turn.cwd),
            );
        }
        if turn.prompt.contains("VERIFY THESE CHECKS") {
            // Tamper with the kept recording manifest on disk before verification commits.
            if let Some(path) = manifest_path_c.lock().unwrap().as_ref() {
                std::fs::write(path, "{\"version\":1,\"cases\":[]}").unwrap();
            }
            let rows = parse_verifier_rows(&turn.prompt);
            let replies: Vec<_> = rows
                .iter()
                .map(|r| {
                    json!({"id": r["id"], "passed": true, "command": r["command"], "evidence": "matched"})
                })
                .collect();
            let cmds = rows
                .iter()
                .filter_map(|r| r["command"].as_str())
                .map(|c| observed_cmd(c, 0, "matched 1 of 1 cases\n"))
                .collect();
            return (json!({"summary": "verified", "checks": replies}), cmds);
        }
        (json!({"summary": "triaged", "triage": []}), Vec::new())
    });

    let (svc, _, fs) = setup(executor).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;

    let req = request(
        &repo,
        vec![
            step(RECORD_STEP, StepKind::Scan),
            step("verify", StepKind::VerifyGate),
        ],
        json!({"verify_fix_rounds": 0}),
    );
    let started = svc.start("w".into(), "u".into(), req).await.unwrap();
    let id = started.run.id.clone();
    *manifest_path.lock().unwrap() =
        Some(svc.recording(&id).join("recording").join("manifest.json"));

    let waiting = until(&svc, &id, RunStatus::WaitingInput).await;
    assert_eq!(waiting.checks.len(), 1);
    let check = &waiting.checks[0];
    assert_eq!(check.status, CheckStatus::NeedsDecision);
    let evidence = check.evidence.last().unwrap();
    assert!(!evidence.passed);
    assert!(
        evidence
            .summary
            .contains("replay baseline is no longer valid"),
        "{}",
        evidence.summary
    );
}

// ---- OT-06.27: dependency-aware task scheduling & cycle rejection ----

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dependent_consumer_runs_on_integrated_schema_while_docs_run_immediately() {
    struct AsyncWave0Executor {
        schema_started: Arc<AtomicBool>,
        schema_finished: Arc<AtomicBool>,
        docs_started: Arc<AtomicBool>,
        consumer_started: Arc<AtomicBool>,
        consumer_saw_integrated_schema: Arc<AtomicBool>,
        docs_ran_before_schema_finished: Arc<AtomicBool>,
        // Async rendezvous proving schema and docs execute genuinely
        // concurrently inside FuturesUnordered BEFORE schema finishes, while
        // consumer has NOT been released yet.
        wave0_barrier: Arc<tokio::sync::Barrier>,
        counter: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl FlowAgentExecutor for AsyncWave0Executor {
        async fn resolve(
            &self,
            _: &str,
            assignment: &FlowRoleAssignment,
        ) -> Result<FlowRoleAssignment> {
            Ok(FlowRoleAssignment {
                provider: Some(assignment.provider.clone().unwrap_or_else(|| "fake".into())),
                model: Some(
                    assignment
                        .model
                        .clone()
                        .unwrap_or_else(|| "flagship".into()),
                ),
                effort: assignment.effort.clone(),
                account_id: assignment.account_id.clone(),
            })
        }

        async fn root(&self, _: &ThreadFlowRun) -> Result<Option<Id>> {
            Ok(Some("root-thread".into()))
        }

        async fn execute(
            &self,
            turn: FlowTurn,
            progress: mpsc::UnboundedSender<AgentProgress>,
            _: CancelSignal,
        ) -> Result<AgentOutput> {
            let n = self.counter.fetch_add(1, Ordering::SeqCst) + 1;
            let session = turn.thread.clone().unwrap_or_else(|| format!("worker-{n}"));
            let _ = progress.send(AgentProgress::Started(session.clone()));
            let reply = if turn.prompt.contains("CHECKLIST COVERAGE REVIEW") {
                json!({"summary": "ok", "checklist": []})
            } else if turn.prompt.contains("Write the blueprint") {
                json!({
                    "summary": "planned schema + consumer + independent docs",
                    "goal": "add users schema, consumer, and docs",
                    "tasks": [
                        {
                            "key": "schema",
                            "title": "Edit schema",
                            "description": "add users table to schema.sql",
                            "owned_files": ["schema.sql"],
                            "depends_on": []
                        },
                        {
                            "key": "consumer",
                            "title": "Update consumer",
                            "description": "read schema.sql and implement consumer.rs",
                            "owned_files": ["consumer.rs"],
                            "depends_on": ["schema"]
                        },
                        {
                            "key": "docs",
                            "title": "Update docs",
                            "description": "write independent docs.md",
                            "owned_files": ["docs.md"],
                            "depends_on": []
                        }
                    ],
                    "checklist": [
                        {"title": "Schema and consumer present", "kind": "inspect", "priority": "high"}
                    ]
                })
            } else if turn.role == AgentRole::Implementer {
                if turn.prompt.contains("Edit schema") {
                    self.schema_started.store(true, Ordering::SeqCst);
                    assert!(
                        !self.consumer_started.load(Ordering::SeqCst),
                        "consumer must not start before schema integrates"
                    );
                    // Rendezvous asynchronously with `docs` (bounded timeout)
                    // to prove real Wave 0 concurrency before schema completes.
                    tokio::time::timeout(Duration::from_secs(5), self.wave0_barrier.wait())
                        .await
                        .expect("schema and docs must rendezvous concurrently in wave 0");
                    std::fs::write(
                        turn.cwd.join("schema.sql"),
                        "CREATE TABLE users (id INT PRIMARY KEY);\n",
                    )
                    .unwrap();
                    self.schema_finished.store(true, Ordering::SeqCst);
                    json!({"summary": "schema updated"})
                } else if turn.prompt.contains("Update docs") {
                    self.docs_started.store(true, Ordering::SeqCst);
                    assert!(
                        !self.consumer_started.load(Ordering::SeqCst),
                        "docs runs in wave 0 before consumer starts"
                    );
                    if !self.schema_finished.load(Ordering::SeqCst) {
                        self.docs_ran_before_schema_finished
                            .store(true, Ordering::SeqCst);
                    }
                    tokio::time::timeout(Duration::from_secs(5), self.wave0_barrier.wait())
                        .await
                        .expect("docs and schema must rendezvous concurrently in wave 0");
                    std::fs::write(turn.cwd.join("docs.md"), "# Users guide\n").unwrap();
                    json!({"summary": "docs updated"})
                } else if turn.prompt.contains("Update consumer") {
                    self.consumer_started.store(true, Ordering::SeqCst);
                    let schema_contents =
                        std::fs::read_to_string(turn.cwd.join("schema.sql")).unwrap_or_default();
                    if schema_contents.contains("CREATE TABLE users") {
                        self.consumer_saw_integrated_schema
                            .store(true, Ordering::SeqCst);
                    }
                    std::fs::write(
                        turn.cwd.join("consumer.rs"),
                        "pub const QUERY: &str = \"SELECT id FROM users\";\n",
                    )
                    .unwrap();
                    json!({"summary": "consumer updated"})
                } else {
                    json!({"summary": "ok"})
                }
            } else {
                json!({"summary": "ok"})
            };
            Ok(AgentOutput {
                session_id: Some(session),
                model: turn.assignment.model.clone(),
                reply: reply.to_string(),
                ..AgentOutput::default()
            })
        }
    }

    let schema_started = Arc::new(AtomicBool::new(false));
    let schema_finished = Arc::new(AtomicBool::new(false));
    let docs_started = Arc::new(AtomicBool::new(false));
    let consumer_started = Arc::new(AtomicBool::new(false));
    let consumer_saw_integrated_schema = Arc::new(AtomicBool::new(false));
    let docs_ran_before_schema_finished = Arc::new(AtomicBool::new(false));
    let executor = Arc::new(AsyncWave0Executor {
        schema_started: Arc::clone(&schema_started),
        schema_finished: Arc::clone(&schema_finished),
        docs_started: Arc::clone(&docs_started),
        consumer_started: Arc::clone(&consumer_started),
        consumer_saw_integrated_schema: Arc::clone(&consumer_saw_integrated_schema),
        docs_ran_before_schema_finished: Arc::clone(&docs_ran_before_schema_finished),
        wave0_barrier: Arc::new(tokio::sync::Barrier::new(2)),
        counter: AtomicUsize::new(0),
    });

    let (svc, _, fs) = setup(executor).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;

    let req = request(
        &repo,
        vec![
            step("tasks", StepKind::TaskList),
            step("implement", StepKind::Implement),
        ],
        json!({"max_parallel_agents": 3, "max_worktrees": 3}),
    );
    let started = svc.start("w".into(), "u".into(), req).await.unwrap();
    let done = until(&svc, &started.run.id, RunStatus::Completed).await;

    assert!(schema_started.load(Ordering::SeqCst));
    assert!(docs_started.load(Ordering::SeqCst));
    assert!(
        docs_ran_before_schema_finished.load(Ordering::SeqCst),
        "independent docs must launch immediately alongside schema"
    );
    assert!(consumer_started.load(Ordering::SeqCst));
    assert!(
        consumer_saw_integrated_schema.load(Ordering::SeqCst),
        "consumer worktree must be based on the integrated schema revision"
    );

    // Persisted snapshot preserves resolved task dependency IDs.
    let schema_task = done
        .tasks
        .iter()
        .find(|t| t.title == "Edit schema")
        .unwrap();
    let consumer_task = done
        .tasks
        .iter()
        .find(|t| t.title == "Update consumer")
        .unwrap();
    let docs_task = done
        .tasks
        .iter()
        .find(|t| t.title == "Update docs")
        .unwrap();
    assert!(schema_task.depends_on.is_empty());
    assert_eq!(consumer_task.depends_on, vec![schema_task.id.clone()]);
    assert!(docs_task.depends_on.is_empty());

    // Final repository checkout contains all three integrated slices.
    assert!(
        std::fs::read_to_string(repo.join("schema.sql"))
            .unwrap()
            .contains("CREATE TABLE users")
    );
    assert!(
        std::fs::read_to_string(repo.join("consumer.rs"))
            .unwrap()
            .contains("SELECT id FROM users")
    );
    assert!(
        std::fs::read_to_string(repo.join("docs.md"))
            .unwrap()
            .contains("# Users guide")
    );
}

#[tokio::test]
async fn cyclic_task_dependencies_are_rejected_before_launch() {
    let implementer_calls = Arc::new(AtomicUsize::new(0));
    let implementer_calls_c = Arc::clone(&implementer_calls);

    let executor = ScriptedFlowExecutor::new(move |turn, _| {
        if turn.role == AgentRole::Implementer {
            implementer_calls_c.fetch_add(1, Ordering::SeqCst);
        }
        if turn.prompt.contains("Write the blueprint") {
            return (
                json!({
                    "summary": "cyclic plan",
                    "goal": "cycle",
                    "tasks": [
                        {
                            "key": "schema",
                            "title": "Edit schema",
                            "description": "schema",
                            "owned_files": ["schema.sql"],
                            "depends_on": ["consumer"]
                        },
                        {
                            "key": "consumer",
                            "title": "Update consumer",
                            "description": "consumer",
                            "owned_files": ["consumer.rs"],
                            "depends_on": ["schema"]
                        }
                    ],
                    "checklist": [
                        {"title": "Check", "kind": "inspect", "priority": "high"}
                    ]
                }),
                Vec::new(),
            );
        }
        (json!({"summary": "ok"}), Vec::new())
    });

    let (svc, _, fs) = setup(executor).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;

    let req = request(
        &repo,
        vec![
            step("tasks", StepKind::TaskList),
            step("implement", StepKind::Implement),
        ],
        json!({"max_parallel_agents": 3, "max_worktrees": 3}),
    );
    let started = svc.start("w".into(), "u".into(), req).await.unwrap();
    let failed = until(&svc, &started.run.id, RunStatus::Failed).await;
    assert_eq!(
        implementer_calls.load(Ordering::SeqCst),
        0,
        "cyclic task plans must be rejected before launching any worker"
    );
    let msg = failed.run.error_message.as_deref().unwrap_or_default();
    assert!(msg.contains("cycle"), "expected cycle error, got: {msg}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn failed_prerequisite_never_releases_dependent_task() {
    let launched: Arc<Mutex<HashSet<String>>> = Arc::default();
    let launched_c = Arc::clone(&launched);
    let executor = ScriptedFlowExecutor::new(move |turn, _| {
        if turn.prompt.contains("CHECKLIST COVERAGE REVIEW") {
            return (json!({"summary": "ok", "checklist": []}), Vec::new());
        }
        if turn.prompt.contains("Write the blueprint") {
            return (
                json!({
                    "summary": "plan",
                    "goal": "test prerequisite failure",
                    "tasks": [
                        {
                            "key": "schema",
                            "title": "Edit schema",
                            "description": "schema",
                            "owned_files": ["schema.sql"],
                            "depends_on": []
                        },
                        {
                            "key": "consumer",
                            "title": "Update consumer",
                            "description": "consumer",
                            "owned_files": ["consumer.rs"],
                            "depends_on": ["schema"]
                        },
                        {
                            "key": "docs",
                            "title": "Update docs",
                            "description": "docs",
                            "owned_files": ["docs.md"],
                            "depends_on": []
                        }
                    ],
                    "checklist": [
                        {"title": "Check", "kind": "inspect", "priority": "high"}
                    ]
                }),
                Vec::new(),
            );
        }
        if turn.role == AgentRole::Implementer {
            if turn.prompt.contains("Edit schema") {
                launched_c.lock().unwrap().insert("schema".into());
                // Deliberately violate ownership by editing an unowned file so schema fails integration.
                std::fs::write(turn.cwd.join("b.txt"), "illegal-edit\n").unwrap();
                return (json!({"summary": "edited unowned file"}), Vec::new());
            }
            if turn.prompt.contains("Update docs") {
                launched_c.lock().unwrap().insert("docs".into());
                std::fs::write(turn.cwd.join("docs.md"), "# Docs\n").unwrap();
                return (json!({"summary": "docs done"}), Vec::new());
            }
            if turn.prompt.contains("Update consumer") {
                launched_c.lock().unwrap().insert("consumer".into());
                return (json!({"summary": "consumer"}), Vec::new());
            }
        }
        (json!({"summary": "ok"}), Vec::new())
    });

    let (svc, _, fs) = setup(executor).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;

    let req = request(
        &repo,
        vec![
            step("tasks", StepKind::TaskList),
            step("implement", StepKind::Implement),
        ],
        json!({"max_parallel_agents": 3, "max_worktrees": 3}),
    );
    let started = svc.start("w".into(), "u".into(), req).await.unwrap();
    let failed = until(&svc, &started.run.id, RunStatus::Failed).await;
    let ran_tasks = launched.lock().unwrap().clone();
    assert!(ran_tasks.contains("schema"));
    assert!(ran_tasks.contains("docs"));
    assert!(
        !ran_tasks.contains("consumer"),
        "dependent consumer must never launch when its prerequisite fails to integrate: {ran_tasks:?}"
    );
    assert!(failed.run.error_message.is_some());
}

#[tokio::test]
async fn persisted_cycle_is_rejected_by_implement_before_launching_any_worker() {
    let implementer_calls = Arc::new(AtomicUsize::new(0));
    let implementer_calls_c = Arc::clone(&implementer_calls);
    let executor = ScriptedFlowExecutor::new(move |turn, _| {
        if turn.role == AgentRole::Implementer {
            implementer_calls_c.fetch_add(1, Ordering::SeqCst);
        }
        (json!({"summary": "ok"}), Vec::new())
    });

    let (svc, _, fs) = setup(executor).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let repo = tokio::fs::canonicalize(&repo).await.unwrap();
    // seeding a cyclic pair of tasks directly in the store.
    let now = Utc::now();
    let step_spec = step("implement", StepKind::Implement);
    let config = FlowPresetConfig {
        steps: vec![step_spec],
        min_free_disk_gb: 0.0,
        max_ram_percent: 100.0,
        require_build_gate_before_review: false,
        ..FlowPresetConfig::default()
    };
    let run_id: Id = "run-persisted-cycle".into();
    let step_id: Id = "step-persisted-cycle".into();
    let run = ThreadFlowRun {
        id: run_id.clone(),
        workspace_id: "w".into(),
        root_session_id: Some("root-thread".into()),
        preset_id: "/feat".into(),
        preset_name: "Feature".into(),
        title: "Cycle run".into(),
        prompt: "run".into(),
        cwd: repo.to_string_lossy().into_owned(),
        status: RunStatus::Paused,
        current_step_id: None,
        current_iteration: 0,
        config,
        external_links: Vec::new(),
        skills: Vec::new(),
        instructions: String::new(),
        context_digest: None,
        metrics: FlowRunMetrics::default(),
        summary_markdown: None,
        comparison: None,
        error_message: None,
        created_by: "u".into(),
        created_at: now,
        updated_at: now,
        finished_at: None,
        goal: None,
        pull_requests: Vec::new(),
        review_scores: Vec::new(),
        attachments: Vec::new(),
        directions: Vec::new(),
    };
    let step_row = ThreadFlowStep {
        id: step_id,
        run_id: run_id.clone(),
        step_key: "implement".into(),
        title: "implement".into(),
        step_order: 0,
        status: StepStatus::Pending,
        delegated_to_ai: false,
        iteration: 0,
        budget_secs: 30,
        active_secs: 0,
        lock_wait_secs: 0,
        output_summary: None,
        started_at: None,
        finished_at: None,
    };
    let make_task = |id: &str, seq: usize, title: &str, file: &str, dep: &str| ThreadFlowTask {
        id: id.into(),
        run_id: run_id.clone(),
        seq,
        title: title.into(),
        description: title.into(),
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
        depends_on: vec![dep.into()],
    };
    let snap = FlowRunSnapshot {
        run,
        steps: vec![step_row],
        tasks: vec![
            make_task("task-a", 1, "Task A", "a.txt", "task-b"),
            make_task("task-b", 2, "Task B", "b.txt", "task-a"),
        ],
        questions: Vec::new(),
        findings: Vec::new(),
        agents: Vec::new(),
        checks: Vec::new(),
    };
    svc.store.insert(&snap).await.unwrap();

    // Resume the paused run: Implement must validate the persisted graph and
    // reject the cycle before launching any implementer agent.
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
    let failed = until(&svc, &run_id, RunStatus::Failed).await;
    assert_eq!(implementer_calls.load(Ordering::SeqCst), 0);
    let msg = failed.run.error_message.as_deref().unwrap_or_default();
    assert!(msg.contains("cycle"), "expected cycle error, got: {msg}");
}

/// OT-06.01 R2: Complete a run with a passing replay check AND an independent
/// passing unit-test check, then tamper with the kept recording manifest on
/// disk AFTER completion. PR preview must flag the drifted replay claim while
/// preserving the proven independent check, and PR create must refuse.
#[tokio::test]
async fn pr_preview_and_create_detect_post_completion_replay_drift_while_preserving_independent_claims()
 {
    let manifest_sha = sha256_hex(SAMPLE_MANIFEST.as_bytes());
    let manifest_sha_c = manifest_sha.clone();
    let executor = ScriptedFlowExecutor::new(move |turn, _| {
        if turn.prompt.contains("RECORD") {
            let cmds = write_fake_recording(&turn.cwd);
            return (json!({"summary": "recorded"}), cmds);
        }
        if turn.prompt.contains("CHECKLIST COVERAGE REVIEW") {
            return (json!({"summary": "ok", "checklist": []}), Vec::new());
        }
        if turn.prompt.contains("Write the blueprint") {
            return (
                json!({
                    "summary": "plan",
                    "goal": "edit a.txt",
                    "tasks": [{"title": "Edit a.txt", "description": "update a", "owned_files": ["a.txt"]}],
                    "checklist": [
                        {"title": "Independent unit test", "kind": "command", "priority": "high", "command": "true"}
                    ]
                }),
                Vec::new(),
            );
        }
        if turn.role == AgentRole::Implementer {
            std::fs::write(turn.cwd.join("a.txt"), "updated\n").unwrap();
            return (json!({"summary": "edited"}), Vec::new());
        }
        if turn.prompt.contains("VERIFY") {
            let rows = parse_verifier_rows(&turn.prompt);
            let mut cmds = Vec::new();
            let mut replies = Vec::new();
            for row in rows {
                let id = row["id"].as_str().unwrap_or_default().to_string();
                let run_cmd = row["command"].as_str().unwrap_or_default();
                cmds.push(observed_cmd(
                    run_cmd,
                    0,
                    &format!("digest {manifest_sha_c}\nok"),
                ));
                replies
                    .push(json!({"id": id, "passed": true, "command": run_cmd, "evidence": "ok"}));
            }
            return (json!({"summary": "verified", "checks": replies}), cmds);
        }
        (json!({"summary": "ok"}), Vec::new())
    });

    let (svc, _, fs) = setup(executor).await;
    let repo = fs.path().join("pr-drift-repo");
    fixture_repo(&repo).await;
    let req = request(
        &repo,
        vec![
            step(crate::engine::RECORD_STEP, StepKind::Scan),
            step("tasks", StepKind::TaskList),
            step("implement", StepKind::Implement),
            step("verify", StepKind::VerifyGate),
        ],
        json!({}),
    );
    let started = svc.start("w".into(), "u".into(), req).await.unwrap();
    let done = until(&svc, &started.run.id, RunStatus::Completed).await;
    assert!(done.checks.len() >= 2);
    assert!(done.checks.iter().all(|c| c.status == CheckStatus::Passed));

    // Tamper with the kept recording manifest AFTER completion!
    let kept_manifest = svc
        .recording(&started.run.id)
        .join("recording")
        .join("manifest.json");
    tokio::fs::write(&kept_manifest, "{\"version\":1,\"cases\":[\"tampered\"]}")
        .await
        .unwrap();

    struct FakePrCtx {
        svc: Arc<FlowsService>,
        roles: Arc<dyn otto_core::auth::RoleChecker>,
    }
    #[async_trait::async_trait]
    impl crate::api::FlowsCtx for FakePrCtx {
        fn flows(&self) -> &Arc<FlowsService> {
            &self.svc
        }
        fn roles(&self) -> &Arc<dyn otto_core::auth::RoleChecker> {
            &self.roles
        }
        async fn flow_repo(
            &self,
            _: &otto_core::domain::User,
            _: &Path,
        ) -> Result<Option<crate::api::FlowRepo>> {
            Ok(Some(crate::api::FlowRepo {
                id: "repo-1".into(),
                name: "pr-drift-repo".into(),
                default_branch: "main".into(),
            }))
        }
        async fn open_flow_pr(
            &self,
            _: &otto_core::domain::User,
            _: &Id,
            _: &Path,
            _: &otto_core::api::CreatePrReq,
            _: bool,
        ) -> Result<(u64, String)> {
            Ok((1, "https://example.invalid/pr/1".into()))
        }
    }

    let ctx = FakePrCtx {
        svc: svc.clone(),
        roles: Arc::new(AnyRole),
    };
    let user = otto_core::domain::User {
        id: "u".into(),
        username: "u".into(),
        display_name: "u".into(),
        is_root: true,
        disabled: false,
        created_at: Utc::now(),
    };
    let pr_req = FlowPullRequestReq {
        dry_run: true,
        repo: None,
        title: None,
        description: None,
        target_branch: None,
        draft: None,
        head: None,
        task_ids: None,
        recheck_command: None,
    };
    let preview = crate::pull_request::preview(&ctx, &user, &started.run.id, &pr_req)
        .await
        .unwrap();
    assert!(
        preview
            .stale_claims
            .iter()
            .any(|s| s.contains("replay baseline drifted")),
        "expected drifted replay claim in preview.stale_claims, got {:?}",
        preview.stale_claims
    );
    assert!(
        preview
            .proven_claims
            .iter()
            .any(|p| p.contains("Independent unit test")),
        "expected independent check preserved in preview.proven_claims, got {:?}",
        preview.proven_claims
    );

    let err = crate::pull_request::create(&ctx, &user, &started.run.id, &pr_req)
        .await
        .unwrap_err();
    assert!(
        err.public_message().contains("drifted since completion"),
        "expected PR create refusal on drifted claim, got: {}",
        err.public_message()
    );
}
