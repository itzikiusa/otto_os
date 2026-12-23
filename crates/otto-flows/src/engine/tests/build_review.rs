//! Reviews and fixes of a built task beside the tasks still being built.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};

use super::*;

pub(super) fn steps() -> Vec<FlowStepSpec> {
    vec![
        step("tasks", StepKind::TaskList),
        step("implement", StepKind::Implement),
        step("review", StepKind::TaskReview),
    ]
}

/// One task per file, titled after it.
pub(super) fn plan(files: &[&str]) -> Value {
    let tasks: Vec<_> = (files.iter())
        .map(|f| json!({"title": format!("Update {f}"), "description": format!("update {f}"), "owned_files": [f]}))
        .collect();
    json!({"checklist": [{"title": "Tests pass"}], "tasks": tasks})
}

pub(super) fn about(turn: &FlowTurn, file: &str) -> bool {
    turn.prompt.contains(&format!("update {file}"))
}

/// The mock, whose turns take a moment and wait for `gate` where `held` says.
pub(super) struct Paced {
    inner: Arc<MockFlowExecutor>,
    held: fn(&FlowTurn) -> bool,
    gate: Arc<AtomicBool>,
    /// A held turn went on because the gate opened, not for the time.
    pub(super) in_time: AtomicBool,
    now: AtomicUsize,
    most: AtomicUsize,
}

impl Paced {
    pub(super) fn new(inner: Arc<MockFlowExecutor>, held: fn(&FlowTurn) -> bool) -> Arc<Self> {
        Self::gated(inner, held, Arc::default())
    }

    pub(super) fn gated(
        inner: Arc<MockFlowExecutor>,
        held: fn(&FlowTurn) -> bool,
        gate: Arc<AtomicBool>,
    ) -> Arc<Self> {
        Arc::new(Self {
            inner,
            held,
            gate,
            in_time: AtomicBool::default(),
            now: AtomicUsize::default(),
            most: AtomicUsize::default(),
        })
    }

    pub(super) fn calls(&self) -> Vec<FlowTurn> {
        self.inner.calls.lock().unwrap().clone()
    }
}

#[async_trait]
impl FlowAgentExecutor for Paced {
    async fn resolve(&self, ws: &str, role: &FlowRoleAssignment) -> Result<FlowRoleAssignment> {
        self.inner.resolve(ws, role).await
    }
    async fn root(&self, run: &ThreadFlowRun) -> Result<Option<Id>> {
        self.inner.root(run).await
    }
    async fn execute(
        &self,
        turn: FlowTurn,
        progress: mpsc::UnboundedSender<AgentProgress>,
        cancel: CancelSignal,
    ) -> Result<AgentOutput> {
        self.most
            .fetch_max(self.now.fetch_add(1, SeqCst) + 1, SeqCst);
        tokio::time::sleep(Duration::from_millis(20)).await;
        if (self.held)(&turn) {
            for _ in 0..2_000 {
                if self.gate.load(SeqCst) {
                    self.in_time.store(true, SeqCst);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
        let out = self.inner.execute(turn, progress, cancel).await;
        self.now.fetch_sub(1, SeqCst);
        out
    }
}

pub(super) async fn start_on(
    executor: Arc<Paced>,
    steps: Vec<FlowStepSpec>,
    patch: Value,
) -> (Arc<FlowsService>, Id, tempfile::TempDir) {
    let (svc, _, fs) = setup(executor).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let req = request(&repo, steps, patch);
    let id = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    (svc, id, fs)
}

#[tokio::test]
async fn a_task_is_reviewed_and_fixed_while_another_is_still_built() {
    let fixed = Arc::new(AtomicBool::new(false));
    let approve = fixed.clone();
    let mock = MockFlowExecutor::new(move |turn, _| match turn.role {
        AgentRole::Planner => plan(&["a.txt", "b.txt"]),
        AgentRole::Implementer | AgentRole::Fixer => {
            let file = if about(turn, "a.txt") {
                "a.txt"
            } else {
                "b.txt"
            };
            let text = format!("{:?}\n", turn.role);
            std::fs::write(turn.cwd.join(file), text).unwrap();
            json!({"summary": "built"})
        }
        AgentRole::TaskReviewer if about(turn, "a.txt") => {
            let again = turn.label.ends_with("-1");
            approve.store(again, SeqCst);
            json!({"approved": again, "summary": "say who fixed it"})
        }
        AgentRole::TaskReviewer => json!({"approved": true, "summary": "fine"}),
        _ => json!({"summary": "covered"}),
    });
    let slow = |turn: &FlowTurn| turn.role == AgentRole::Implementer && about(turn, "b.txt");
    let executor = Paced::gated(mock, slow, fixed);
    let limits = json!({"max_worktrees": 2, "max_parallel_agents": 2});
    let (svc, id, fs) = start_on(executor.clone(), steps(), limits).await;
    let end = until(&svc, &id, RunStatus::Completed).await;
    assert!(
        executor.in_time.load(SeqCst),
        "a.txt was fixed before b.txt was built"
    );
    assert!(end.tasks.iter().all(|t| t.status == TaskStatus::Done));
    let repo = fs.path().join("repo");
    assert_eq!(landed(repo.join("a.txt")).unwrap(), "Fixer\n");
    assert_eq!(landed(repo.join("b.txt")).unwrap(), "Implementer\n");
    let calls = executor.calls();
    let reviews = calls.iter().filter(|t| t.role == AgentRole::TaskReviewer);
    assert_eq!(reviews.count(), 3, "nothing is reviewed twice");
}

#[tokio::test]
async fn a_review_and_the_builds_share_one_agent_limit() {
    let files = ["a.txt", "b.txt", "user.txt", "new.txt"];
    let mock = MockFlowExecutor::new(move |turn, _| match turn.role {
        AgentRole::Planner => plan(&files),
        AgentRole::Implementer => {
            let file = files.iter().find(|f| about(turn, f)).unwrap();
            std::fs::write(turn.cwd.join(file), "built\n").unwrap();
            json!({"summary": "built"})
        }
        AgentRole::TaskReviewer => json!({"approved": true, "summary": "fine"}),
        _ => json!({"summary": "covered"}),
    });
    let executor = Paced::new(mock, |_| false);
    let limits = json!({"max_worktrees": 4, "max_parallel_agents": 2});
    let (svc, id, _fs) = start_on(executor.clone(), steps(), limits).await;
    let end = until(&svc, &id, RunStatus::Completed).await;
    assert!(end.tasks.iter().all(|t| t.status == TaskStatus::Done));
    assert!(executor.most.load(SeqCst) <= 2);
}
