//! The lenses read each repository as soon as it is written, during Build, and
//! what they find is fixed there. The Review step reads only what is new.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};

use super::build_review::{Paced, about, plan, start_on};
use super::multirepo::two_services;
use super::planner_repos::resume;
use super::*;
use crate::playbooks::{PROPOSAL, YARDSTICK};

const A: &str = "svc-a/a.txt";
const B: &str = "svc-b/b.txt";

fn steps() -> Vec<FlowStepSpec> {
    vec![
        step("tasks", StepKind::TaskList),
        step("implement", StepKind::Implement),
        step("review", StepKind::FullReview),
        step("claims", StepKind::VerifyFindings),
        step("fix", StepKind::FixLoop),
    ]
}

fn limits(n: usize) -> Value {
    json!({"review_lenses": ["correctness"], "max_worktrees": n, "max_parallel_agents": n})
}

pub(super) fn finding(file: &str) -> Value {
    json!({"lens": "correctness", "severity": "major", "title": format!("Wrong {file}"),
        "file_path": file, "line_start": 1, "claim": "keeps the old value", "evidence": format!("{file}:1")})
}

/// Confirms every claim, and every fix.
pub(super) fn judged(turn: &FlowTurn) -> Value {
    if !turn.prompt.contains("Independently validate") {
        return json!({"summary": "checked"});
    }
    let rows: Vec<_> = (extract_skeptic_findings(&turn.prompt).iter())
        .map(|f| {
            let fixed = f["status"] == "fixed";
            let status = if fixed { "reverified" } else { "verified" };
            json!({"id": f["id"], "status": status, "note": "read line 1"})
        })
        .collect();
    json!({"summary": "judged", "verifications": rows})
}

/// A builder writes the file of `files` its task is about, a fixer every one
/// of the repository it works in: the name of the role.
fn write(turn: &FlowTurn, files: &[&str]) -> Value {
    for file in files {
        let path = turn.cwd.join(file);
        if turn.role == AgentRole::Implementer && about(turn, file) {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        } else if turn.role == AgentRole::Implementer || !path.exists() {
            continue;
        }
        std::fs::write(path, format!("{:?}\n", turn.role)).unwrap();
    }
    json!({"summary": "It is there.\nOpen points: the unit is a guess."})
}

/// One task for each of `files`. A lens reports `found`.
fn mock(
    files: &'static [&'static str],
    found: impl Fn(&FlowTurn) -> Vec<Value> + Send + Sync + 'static,
) -> Arc<MockFlowExecutor> {
    MockFlowExecutor::new(move |turn, _| match turn.role {
        AgentRole::Planner => plan(files),
        AgentRole::Implementer | AgentRole::Fixer => write(turn, files),
        AgentRole::LensReviewer => json!({"summary": "read", "findings": found(turn)}),
        AgentRole::Skeptic => judged(turn),
        _ => json!({"summary": "done", "approved": true}),
    })
}

/// Start a run over the repositories svc-a and svc-b.
async fn start_two(
    executor: Arc<Paced>,
    patch: Value,
) -> (Arc<FlowsService>, Id, tempfile::TempDir) {
    let (svc, _, fs) = setup(executor).await;
    let folder = two_services(fs.path()).await;
    let req = request(&folder, steps(), patch);
    let id = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    (svc, id, fs)
}

async fn when(
    svc: &FlowsService,
    id: &Id,
    what: &str,
    seen: impl Fn(&FlowRunSnapshot) -> bool,
) -> FlowRunSnapshot {
    for _ in 0..6_000 {
        let snap = svc.snapshot(id).await.unwrap();
        if seen(&snap) {
            return snap;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let snap = svc.snapshot(id).await.unwrap();
    panic!(
        "never: {what}\n{:?} {:?}\n{:#?}",
        snap.run.status, snap.run.error_message, snap.tasks
    );
}

fn task<'a>(snap: &'a FlowRunSnapshot, file: &str) -> &'a ThreadFlowTask {
    snap.tasks.iter().find(|t| t.owned_files == [file]).unwrap()
}

fn working(snap: &FlowRunSnapshot, role: AgentRole) -> usize {
    (snap.agents.iter())
        .filter(|a| a.role == role && a.finished_at.is_none())
        .count()
}

/// The turns of `role` in the step `step`.
fn turns(executor: &Paced, step: &str, role: AgentRole) -> Vec<FlowTurn> {
    let mut calls = executor.calls();
    calls.retain(|t| t.role == role && t.label.starts_with(&format!("{step} · ")));
    calls
}

#[tokio::test]
async fn a_finished_repository_is_reviewed_and_fixed_while_another_is_still_built() {
    let mock = mock(&[A, B], |turn| {
        match turn.label.ends_with("lens-1-correctness-svc-a") {
            true => vec![finding(A)],
            false => Vec::new(),
        }
    });
    let gate = Arc::new(AtomicBool::new(false));
    let slow = |t: &FlowTurn| t.role == AgentRole::Implementer && about(t, B);
    let executor = Paced::gated(mock, slow, gate.clone());
    let (svc, id, fs) = start_two(executor.clone(), limits(2)).await;
    let mid = when(&svc, &id, "the finding is fixed", |s| {
        (s.findings.iter()).any(|f| f.status == FindingStatus::Fixed)
    })
    .await;
    assert_eq!(
        task(&mid, B).status,
        TaskStatus::InProgress,
        "still being built"
    );
    assert_eq!(mid.steps[1].status, StepStatus::Running);
    assert_eq!(mid.findings[0].round, 1);
    gate.store(true, SeqCst);
    let end = until(&svc, &id, RunStatus::Completed).await;
    assert!(executor.in_time.load(SeqCst));

    // One finding, one fix, which the Review step does not report again.
    assert_eq!(end.findings.len(), 1);
    assert_eq!(end.findings[0].status, FindingStatus::Reverified);
    let fix = end.findings[0].assigned_task_id.as_ref().unwrap();
    let fix = end.tasks.iter().find(|t| &t.id == fix).unwrap();
    assert_eq!(
        (fix.owned_files.clone(), fix.status),
        (vec!["svc-a".to_string()], TaskStatus::Done)
    );
    assert_eq!(turns(&executor, "implement", AgentRole::Fixer).len(), 1);
    assert_eq!(turns(&executor, "fix", AgentRole::Fixer).len(), 0);
    let folder = fs.path().join("services");
    assert_eq!(landed(folder.join(A)).unwrap(), "Fixer\n");
    assert_eq!(landed(folder.join(B)).unwrap(), "Implementer\n");

    // Each was read once, by itself, against what the person asked for.
    let read = turns(&executor, "implement", AgentRole::LensReviewer);
    assert_eq!(read.len(), 2);
    for told in [
        YARDSTICK,
        "Review repository svc-a only",
        "Implement and validate the requested behavior",
        "Answer each open point",
        "the unit is a guess",
    ] {
        assert!(read[0].prompt.contains(told), "{told}: {}", read[0].prompt);
    }
    // Then what changed since, and what crosses the two.
    let last = turns(&executor, "review", AgentRole::LensReviewer);
    assert_eq!(last.len(), 1);
    for told in [
        "Look only at what changed since, and at what crosses them",
        "In svc-a (paths below are inside it):",
        "+Fixer",
        "In svc-b (paths below are inside it):",
    ] {
        assert!(last[0].prompt.contains(told), "{told}: {}", last[0].prompt);
    }
    assert!(!last[0].prompt.contains("+Implementer"));
}

/// Several findings in several folders are one fix task for each repository,
/// and the repositories do not wait for each other.
#[tokio::test]
async fn each_repository_has_one_fix_and_both_are_made_side_by_side() {
    let mock = mock(&[A, B], |turn| {
        if !turn.label.contains("lens-1-") {
            return Vec::new();
        }
        match turn.label.ends_with("-svc-a") {
            true => vec![finding(A), finding("svc-a/src/x.rs")],
            false => vec![finding(B), finding("svc-b/src/y.rs")],
        }
    });
    let gate = Arc::new(AtomicBool::new(false));
    let executor = Paced::gated(mock, |t| t.role == AgentRole::Fixer, gate.clone());
    let (svc, id, _fs) = start_two(executor.clone(), limits(2)).await;
    when(&svc, &id, "both fixes are made", |s| {
        working(s, AgentRole::Fixer) == 2
    })
    .await;
    gate.store(true, SeqCst);
    let end = until(&svc, &id, RunStatus::Completed).await;
    assert_eq!(turns(&executor, "implement", AgentRole::Fixer).len(), 2);
    let mut owned: Vec<_> = (end.tasks.iter())
        .filter(|t| t.title.starts_with("Fix review findings"))
        .map(|t| t.owned_files.join(","))
        .collect();
    owned.sort();
    assert_eq!(owned, ["svc-a", "svc-b"]);
    assert_eq!(end.findings.len(), 4);
    for f in &end.findings {
        assert_eq!(f.status, FindingStatus::Reverified, "{}", f.title);
    }
}

/// The lenses replace the review of the only task of a repository, when they
/// come right after it.
#[tokio::test]
async fn the_only_task_of_a_repository_has_no_review_of_its_own() {
    let cases: [(&'static [&'static str], &str, bool, usize); 4] = [
        (&["a.txt"], "standard", true, 0),
        (&["a.txt", "b.txt"], "standard", true, 2),
        (&["a.txt"], "quick", true, 1),
        (&["a.txt"], "standard", false, 1),
    ];
    for (files, depth, lenses, reviews) in cases {
        let executor = Paced::new(mock(files, |_| Vec::new()), |_| false);
        let mut all = steps();
        all.insert(2, step("each", StepKind::TaskReview));
        if !lenses {
            all.truncate(3);
        }
        let mut patch = limits(1);
        patch["depth"] = json!(depth);
        let (svc, id, _fs) = start_on(executor.clone(), all, patch).await;
        let end = until(&svc, &id, RunStatus::Completed).await;
        assert!(end.tasks.iter().all(|t| t.status == TaskStatus::Done));
        let case = format!("{files:?} {depth} {lenses}");
        let calls = executor.calls();
        let of = |role| calls.iter().filter(|t| t.role == role).count();
        assert_eq!(of(AgentRole::TaskReviewer), reviews, "{case}");
        // Nothing changed after Build: the Review step reads nothing again.
        assert_eq!(of(AgentRole::LensReviewer), usize::from(lenses), "{case}");
        let read = turns(&executor, "implement", AgentRole::LensReviewer);
        assert_eq!(read.len(), usize::from(lenses), "{case}");
        assert_eq!(end.run.review_scores.len(), usize::from(lenses), "{case}");
    }
}

#[tokio::test]
async fn the_review_step_reads_only_what_the_fix_during_build_changed() {
    let mock = mock(&["a.txt"], |turn| match turn.label.contains("lens-1-") {
        true => vec![finding("a.txt")],
        false => Vec::new(),
    });
    let executor = Paced::new(mock, |_| false);
    let (svc, id, _fs) = start_on(executor.clone(), steps(), limits(1)).await;
    let end = until(&svc, &id, RunStatus::Completed).await;
    assert_eq!(end.findings.len(), 1);
    assert_eq!(end.findings[0].status, FindingStatus::Reverified);
    let last = turns(&executor, "review", AgentRole::LensReviewer);
    assert_eq!(last.len(), 1);
    let prompt = &last[0].prompt;
    assert!(prompt.contains("Changes since the preceding review:"));
    // What was reviewed is what it changed from, not the code before the run.
    assert!(prompt.contains("-Implementer\n+Fixer"), "{prompt}");
    assert!(!prompt.contains("-base\n"), "{prompt}");
    let built = turns(&executor, "implement", AgentRole::Implementer);
    let fixed = turns(&executor, "implement", AgentRole::Fixer);
    for turn in [&built[0], &fixed[0]] {
        assert!(turn.prompt.contains(PROPOSAL.trim()), "{}", turn.prompt);
    }
}

#[tokio::test]
async fn a_mockup_does_not_hold_up_the_review_of_its_repository() {
    let files: &[&str] = &["a.txt", "mockup/page.html"];
    let gate = Arc::new(AtomicBool::new(false));
    let slow = |t: &FlowTurn| t.role == AgentRole::Implementer && about(t, "mockup/page.html");
    let executor = Paced::gated(mock(files, |_| Vec::new()), slow, gate.clone());
    let (svc, id, _fs) = start_on(executor.clone(), steps(), limits(2)).await;
    let mid = when(&svc, &id, "the lens reported", |s| {
        !s.run.review_scores.is_empty()
    })
    .await;
    assert_eq!(
        task(&mid, "mockup/page.html").status,
        TaskStatus::InProgress
    );
    gate.store(true, SeqCst);
    let end = until(&svc, &id, RunStatus::Completed).await;
    assert!(executor.in_time.load(SeqCst));
    assert!(end.tasks.iter().all(|t| t.status == TaskStatus::Done));
    let read = turns(&executor, "implement", AgentRole::LensReviewer);
    assert_eq!(read.len(), 1, "a mockup is not read by itself");
    assert!(read[0].prompt.contains("Leave the mockups in it out."));
}

type Held = fn(&FlowTurn) -> bool;

/// Paused and restarted while a lens reads, while its claims are judged or
/// while they are fixed: the review goes on there, and nothing is done twice.
#[tokio::test]
async fn a_restart_during_a_review_in_build_goes_on_where_it_was() {
    let cases: [(AgentRole, Held); 3] = [
        (AgentRole::LensReviewer, |t| {
            t.role == AgentRole::LensReviewer
        }),
        (AgentRole::Skeptic, |t| {
            t.role == AgentRole::Skeptic && t.prompt.contains("Independently validate")
        }),
        (AgentRole::Fixer, |t| t.role == AgentRole::Fixer),
    ];
    for (role, held) in cases {
        let mock = mock(&["a.txt"], |turn| match turn.label.contains("lens-1-") {
            true => vec![finding("a.txt")],
            false => Vec::new(),
        });
        let gate = Arc::new(AtomicBool::new(false));
        let executor = Paced::gated(mock, held, gate.clone());
        let (svc, id, fs) = start_on(executor.clone(), steps(), limits(1)).await;
        let mid = when(&svc, &id, "it works", |s| working(s, role) == 1).await;
        assert_eq!(mid.steps[1].status, StepStatus::Running, "{role:?}");
        let pause = ControlFlowReq {
            action: ControlAction::Pause,
            step_key: None,
            reason: None,
            adopt_reply: false,
        };
        svc.control(&id, pause).await.unwrap();
        gate.store(true, SeqCst);
        while svc.jobs.lock().await.contains_key(&id) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let (events, _) = broadcast::channel(512);
        let next = FlowsService::with_executor(
            svc.store.pool.clone(),
            events,
            executor.clone(),
            fs.path().join("worktrees"),
        );
        next.initialize().await.unwrap();
        resume(&next, &id).await;
        let end = until(&next, &id, RunStatus::Completed).await;
        assert_eq!(end.findings.len(), 1, "{role:?}");
        assert_eq!(end.findings[0].status, FindingStatus::Reverified);
        assert_eq!(end.tasks.len(), 2, "{role:?}: the task and one fix");
        assert!(end.tasks.iter().all(|t| t.status == TaskStatus::Done));
        assert_eq!(landed(fs.path().join("repo/a.txt")).unwrap(), "Fixer\n");
        assert_eq!(turns(&executor, "fix", AgentRole::Fixer).len(), 0);
        if role != AgentRole::LensReviewer {
            let read = turns(&executor, "implement", AgentRole::LensReviewer);
            assert_eq!(read.len(), 1, "{role:?}: it had reported");
        }
    }
}

/// The builders of one repository and the lenses of another share the limit.
#[tokio::test]
async fn reviews_during_build_keep_the_agent_limit() {
    let files: &[&str] = &[A, "svc-b/a.txt", B];
    let executor = Paced::new(mock(files, |_| Vec::new()), |_| false);
    let mut patch = limits(2);
    patch["max_worktrees"] = json!(3);
    patch["review_lenses"] = json!(["correctness", "tests", "performance"]);
    let (svc, id, _fs) = start_two(executor.clone(), patch).await;
    let end = until(&svc, &id, RunStatus::Completed).await;
    assert!(end.tasks.iter().all(|t| t.status == TaskStatus::Done));
    assert_eq!(
        turns(&executor, "implement", AgentRole::LensReviewer).len(),
        6
    );
    assert!(executor.most.load(SeqCst) <= 2);
}

#[test]
fn only_a_task_whose_files_are_all_mockups_is_one() {
    let mockup = |title: &str, files: &[&str]| {
        let task: ThreadFlowTask = serde_json::from_value(json!({
            "id": "t", "run_id": "r", "seq": 1, "title": title, "description": "", "status": "pending",
            "owned_files": files, "required_skills": [], "skill_checks": [], "fix_attempts": 0,
            "tokens_used": 0, "created_at": Utc::now(), "updated_at": Utc::now(),
        }))
        .unwrap();
        crate::engine::early::mockup(&task)
    };
    assert!(mockup("Screens", &["docs/mockups"]));
    assert!(mockup("Screens", &["mockup.html", "mockup.css"]));
    assert!(mockup("Mockup of the page", &["design/page.html"]));
    assert!(!mockup("The page", &["ui/page.html"]));
    assert!(!mockup("Mockup of the page", &["src/page.rs"]));
    assert!(!mockup("Screens", &["docs/mockups", "src/page.rs"]));
    assert!(!mockup("Mockup", &[]));
}

/// The mock, watched: how many agents write at once. With `breaks`, the
/// builder of B fails while the lenses read A.
struct Watched {
    inner: Arc<MockFlowExecutor>,
    breaks: bool,
    reads: AtomicBool,
    broke: AtomicBool,
    writers: AtomicUsize,
    most: AtomicUsize,
}

impl Watched {
    fn new(inner: Arc<MockFlowExecutor>, breaks: bool) -> Arc<Self> {
        Arc::new(Self {
            inner,
            breaks,
            reads: AtomicBool::default(),
            broke: AtomicBool::default(),
            writers: AtomicUsize::default(),
            most: AtomicUsize::default(),
        })
    }
}

async fn set(flag: &AtomicBool) {
    for _ in 0..2_000 {
        if flag.load(SeqCst) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
}

#[async_trait]
impl FlowAgentExecutor for Watched {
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
        if self.breaks && turn.role == AgentRole::Implementer && about(&turn, B) {
            set(&self.reads).await;
            self.broke.store(true, SeqCst);
            return Err(Error::Upstream("the builder broke".into()));
        }
        if self.breaks && turn.role == AgentRole::LensReviewer {
            self.reads.store(true, SeqCst);
            set(&self.broke).await;
        }
        let writes = matches!(turn.role, AgentRole::Implementer | AgentRole::Fixer);
        if writes {
            let now = self.writers.fetch_add(1, SeqCst) + 1;
            self.most.fetch_max(now, SeqCst);
            let slow = if about(&turn, B) { 600 } else { 30 };
            tokio::time::sleep(Duration::from_millis(slow)).await;
        }
        let out = self.inner.execute(turn, progress, cancel).await;
        if writes {
            self.writers.fetch_sub(1, SeqCst);
        }
        out
    }
}

async fn start_watched(
    executor: Arc<Watched>,
    patch: Value,
) -> (Arc<FlowsService>, Id, tempfile::TempDir) {
    let (svc, _, fs) = setup(executor).await;
    let folder = two_services(fs.path()).await;
    let req = request(&folder, steps(), patch);
    let id = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    (svc, id, fs)
}

fn only_a(turn: &FlowTurn) -> Vec<Value> {
    match turn.label.ends_with("lens-1-correctness-svc-a") {
        true => vec![finding(A)],
        false => Vec::new(),
    }
}

#[tokio::test]
async fn a_failed_build_starts_no_fix_of_what_a_lens_was_reading() {
    let executor = Watched::new(mock(&[A, B], only_a), true);
    let (svc, id, _fs) = start_watched(executor.clone(), limits(2)).await;
    let end = until(&svc, &id, RunStatus::Failed).await;
    // What the lens found is kept for when the run goes on.
    assert_eq!(end.findings.len(), 1);
    let calls = executor.inner.calls.lock().unwrap();
    let after =
        |t: &&FlowTurn| t.role == AgentRole::Fixer || t.prompt.contains("Independently validate");
    assert_eq!(calls.iter().filter(after).count(), 0);
}

#[tokio::test]
async fn a_fix_during_build_keeps_the_limit_of_agents_that_write() {
    let executor = Watched::new(mock(&[A, B], only_a), false);
    let mut patch = limits(3);
    patch["max_worktrees"] = json!(1);
    let (svc, id, _fs) = start_watched(executor.clone(), patch).await;
    let end = until(&svc, &id, RunStatus::Completed).await;
    assert_eq!(end.findings[0].status, FindingStatus::Reverified);
    assert_eq!(executor.most.load(SeqCst), 1);
}

/// A request beside the finding is refused while B is still built: A is fixed
/// then, not after the build.
#[tokio::test]
async fn a_refused_request_does_not_end_the_review_of_a_repository() {
    let mock = MockFlowExecutor::new(|turn, _| match turn.role {
        AgentRole::Planner if turn.prompt.contains("PLAN CHANGE") => {
            json!({"summary": "Not needed", "change": {}})
        }
        AgentRole::Planner => plan(&[A, B]),
        AgentRole::Implementer | AgentRole::Fixer => write(turn, &[A, B]),
        AgentRole::LensReviewer => {
            let mut read = json!({"summary": "read", "findings": only_a(turn)});
            if turn.label.ends_with("lens-1-correctness-svc-a") {
                read["plan_change"] = json!({"reason": "Something is missing", "evidence": "e", "tasks": ["Write it"]});
            }
            read
        }
        AgentRole::Skeptic => judged(turn),
        _ => json!({"summary": "done", "approved": true}),
    });
    let gate = Arc::new(AtomicBool::new(false));
    let slow = |t: &FlowTurn| t.role == AgentRole::Implementer && about(t, B);
    let executor = Paced::gated(mock, slow, gate.clone());
    let (svc, id, _fs) = start_two(executor.clone(), limits(3)).await;
    let mid = when(&svc, &id, "the finding is fixed", |s| {
        (s.findings.iter()).any(|f| f.status == FindingStatus::Fixed)
    })
    .await;
    assert_eq!(task(&mid, B).status, TaskStatus::InProgress);
    assert_eq!(mid.run.plan_changes[0].status, PlanChangeStatus::Refused);
    gate.store(true, SeqCst);
    until(&svc, &id, RunStatus::Completed).await;
    assert!(executor.in_time.load(SeqCst));
}
