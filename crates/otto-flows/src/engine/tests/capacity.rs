use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::{Barrier, Semaphore};

/// No planner may finish before every member of its batch is live. A
/// synthesis joining a batch or an undersized batch trips the deadline.
struct PlannerBarrier {
    mock: Arc<MockFlowExecutor>,
    width: usize,
    started: Barrier,
    release: Semaphore,
    active: AtomicUsize,
    peak: AtomicUsize,
}

impl PlannerBarrier {
    fn new(width: usize) -> Arc<Self> {
        Arc::new(Self {
            mock: MockFlowExecutor::new(|turn, _| {
                if turn.role == AgentRole::Conductor {
                    json!({"summary": "reconciled"})
                } else {
                    // More than the synthesis budget in total. A large early
                    // reply must not silently discard another planner's input.
                    json!({"summary": format!("receipt({}) {}", turn.label, "א".repeat(1800))})
                }
            }),
            width,
            started: Barrier::new(width + 1),
            release: Semaphore::new(0),
            active: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
        })
    }

    async fn await_batch(&self) {
        tokio::time::timeout(Duration::from_secs(10), self.started.wait())
            .await
            .expect("all scheduled planners reached the barrier");
        assert_eq!(self.active.load(Ordering::SeqCst), self.width);
    }
}

#[async_trait]
impl FlowAgentExecutor for PlannerBarrier {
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
        if turn.role == AgentRole::Planner {
            let n = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak.fetch_max(n, Ordering::SeqCst);
            self.started.wait().await;
            tokio::select! {
                permit = self.release.acquire() => permit.unwrap().forget(),
                () = cancel.cancelled() => return Ok(AgentOutput::default()),
            }
            self.active.fetch_sub(1, Ordering::SeqCst);
        } else {
            assert_eq!(turn.role, AgentRole::Conductor);
            assert_eq!(self.active.load(Ordering::SeqCst), 0);
        }
        self.mock.execute(turn, progress, cancel).await
    }
}

fn ten_planners(dir: &Path) -> StartThreadFlowReq {
    let mut plan = step("plan", StepKind::Plan);
    plan.multi_model = true;
    request(
        dir,
        vec![plan],
        json!({
            "max_parallel_agents": 10,
            "extra_planners": (1..10).map(|i| json!({"provider":"fake","model":format!("model-{i}")})).collect::<Vec<_>>(),
        }),
    )
}

#[tokio::test]
async fn ten_planners_obey_linked_capacity_then_one_synthesis_receives_every_reply() {
    for width in [10, 2] {
        let executor = PlannerBarrier::new(width);
        let (svc, _, fs) = setup(executor.clone()).await;
        let start = svc
            .start("w".into(), "u".into(), ten_planners(fs.path()))
            .await
            .unwrap();
        let id = &start.run.id;
        for batch in 0..10 / width {
            executor.await_batch().await;
            let live = svc.snapshot(id).await.unwrap();
            assert_eq!(live.agents.len(), (batch + 1) * width);
            assert_eq!(
                live.agents
                    .iter()
                    .filter(|a| a.status == AgentStatus::Running)
                    .count(),
                width
            );
            assert!(live.agents.iter().all(|a| a.role == AgentRole::Planner));
            executor.release.add_permits(width);
        }
        let done = until(&svc, id, RunStatus::Completed).await;
        assert_eq!(done.steps[0].output_summary.as_deref(), Some("reconciled"));
        assert_eq!(executor.peak.load(Ordering::SeqCst), width);
        let turns = executor.mock.calls.lock().unwrap();
        assert_eq!(turns.len(), 11);
        assert_eq!(turns[10].role, AgentRole::Conductor);
        for i in 0..10 {
            let key = format!("receipt(plan · planner-{i})");
            assert_eq!(turns[10].prompt.matches(&key).count(), 1, "lost {key}");
        }
    }
}

#[tokio::test]
async fn cancelling_at_capacity_does_not_launch_deferred_workers_or_synthesis() {
    let executor = PlannerBarrier::new(2);
    let (svc, _, fs) = setup(executor.clone()).await;
    let run = svc
        .start("w".into(), "u".into(), ten_planners(fs.path()))
        .await
        .unwrap();
    executor.await_batch().await;
    svc.control(
        &run.run.id,
        ControlFlowReq {
            action: ControlAction::Cancel,
            step_key: None,
            reason: None,
            adopt_reply: false,
        },
    )
    .await
    .unwrap();
    let done = until(&svc, &run.run.id, RunStatus::Cancelled).await;
    assert_eq!(done.agents.len(), 2);
    assert!(
        done.agents
            .iter()
            .all(|a| a.status == AgentStatus::Cancelled)
    );
    assert!(executor.mock.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn after_partial_failure_restart_only_retries_the_missing_planner() {
    let failed = std::sync::atomic::AtomicBool::new(false);
    let executor = OutputExecutor::new(move |turn, n| {
        if turn.label.ends_with("planner-7") && !failed.swap(true, Ordering::SeqCst) {
            return AgentOutput {
                error: Some("disposable login unavailable".into()),
                error_class: Some("auth".into()),
                ..turn_output(turn, n, "")
            };
        }
        turn_output(turn, n, json!({"summary": turn.label}).to_string())
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let run = svc
        .start("w".into(), "u".into(), ten_planners(fs.path()))
        .await
        .unwrap();
    let id = &run.run.id;
    let stopped = until(&svc, id, RunStatus::Failed).await;
    assert_eq!(
        stopped
            .agents
            .iter()
            .filter(|a| a.status == AgentStatus::Done)
            .count(),
        9
    );
    // The first service lets go of the run before the second one takes it.
    while svc.jobs.lock().await.contains_key(id) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let (events, _) = broadcast::channel(64);
    let restarted = FlowsService::with_executor(
        svc.store.pool.clone(),
        events,
        executor.clone(),
        fs.path().join("worktrees"),
    );
    restarted.initialize().await.unwrap();
    restarted
        .control(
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
    until(&restarted, id, RunStatus::Completed).await;
    let calls = executor.calls.lock().unwrap();
    let labels: Vec<_> = calls.iter().map(|t| &t.label).collect();
    assert_eq!(
        labels.len(),
        12,
        "ten attempts, one retry, one synthesis: {labels:?}"
    );
    assert!(calls[10].label.ends_with("planner-7"));
    assert_eq!(calls[11].role, AgentRole::Conductor);
}

#[tokio::test]
async fn a_slow_planner_does_not_block_a_free_slot_or_reorder_the_handoff() {
    let executor = OutputExecutor::new(|turn, n| {
        turn_output(turn, n, json!({"summary": turn.label}).to_string())
    });
    *executor.hold.lock().unwrap() = Some(1);
    let (svc, _, fs) = setup(executor.clone()).await;
    let mut req = ten_planners(fs.path());
    req.config_override.as_mut().unwrap()["max_parallel_agents"] = json!(2);
    let run = svc.start("w".into(), "u".into(), req).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while executor.calls.lock().unwrap().len() < 10 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the other nine planners use the free slot");
    assert_eq!(executor.calls.lock().unwrap().len(), 10);
    assert!(
        executor
            .notices
            .lock()
            .unwrap()
            .iter()
            .any(|(_, note)| note.contains("up to 2 at a time (parallel agent limit)"))
    );
    executor.release.notify_one();
    until(&svc, &run.run.id, RunStatus::Completed).await;
    let calls = executor.calls.lock().unwrap();
    assert_eq!(calls.len(), 11);
    assert_eq!(calls[10].role, AgentRole::Conductor);
    let offsets: Vec<_> = (0..10)
        .map(|i| {
            calls[10]
                .prompt
                .find(&format!("plan · planner-{i}"))
                .unwrap()
        })
        .collect();
    assert!(offsets.is_sorted());
}
