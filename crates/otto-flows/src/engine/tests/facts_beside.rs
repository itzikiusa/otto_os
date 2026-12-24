//! Facts that are looked up while the plan is made and built.

use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

use super::planner_repos::resume;
use super::*;
use crate::engine::facts::{FACTS_STEP, SHEET};

const QUESTIONS: &str = "FACT QUESTIONS";
const SETTINGS: &str = "# Collector: production settings";
const GIT: &str = "# Collector: git history";
const OPEN: &str = "STILL BEING LOOKED UP";

/// The mock, whose settings collector and builder wait for a gate of theirs.
struct Gated {
    inner: Arc<MockFlowExecutor>,
    /// Every turn, from the moment it starts.
    began: Mutex<Vec<FlowTurn>>,
    settings: AtomicBool,
    build: AtomicBool,
    /// The planner's turn fails once the settings are looked up.
    fails: bool,
    /// The settings collector's provider is at its limit from this turn on.
    limit: Option<usize>,
}

impl Gated {
    fn new(script: impl Fn(&FlowTurn, usize) -> Value + Send + Sync + 'static) -> Self {
        Self {
            inner: MockFlowExecutor::new(script),
            began: Mutex::default(),
            settings: AtomicBool::new(false),
            build: AtomicBool::new(true),
            fails: false,
            limit: None,
        }
    }

    /// The turns so far for which `which` holds.
    fn turns(&self, which: impl Fn(&FlowTurn) -> bool) -> Vec<FlowTurn> {
        let began = self.began.lock().unwrap();
        began.iter().filter(|t| which(t)).cloned().collect()
    }

    fn with(&self, words: &str) -> Vec<FlowTurn> {
        self.turns(|t| t.prompt.contains(words))
    }
}

#[async_trait]
impl FlowAgentExecutor for Gated {
    async fn resolve(&self, ws: &str, role: &FlowRoleAssignment) -> Result<FlowRoleAssignment> {
        self.inner.resolve(ws, role).await
    }

    fn sealed(&self, provider: &str) -> bool {
        self.inner.sealed(provider)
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
        self.began.lock().unwrap().push(turn.clone());
        let gate = if turn.prompt.contains(SETTINGS) {
            Some((&self.settings, "held"))
        } else {
            (turn.role == AgentRole::Implementer).then_some((&self.build, "builds"))
        };
        if let Some((gate, name)) = gate {
            let session = turn.thread.clone().unwrap_or_else(|| name.into());
            let _ = progress.send(AgentProgress::Started(session.clone()));
            while !gate.load(SeqCst) {
                if cancel.is_cancelled() {
                    return Ok(AgentOutput {
                        session_id: Some(session),
                        ..AgentOutput::default()
                    });
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
        if turn.prompt.contains(SETTINGS)
            && (self.limit).is_some_and(|from| self.with(SETTINGS).len() > from)
        {
            return Ok(AgentOutput {
                error: Some("weekly limit reached".into()),
                error_class: Some("usage_limit".into()),
                ..AgentOutput::default()
            });
        }
        if self.fails && turn.role == AgentRole::Planner {
            while self.with(SETTINGS).is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            return Err(Error::Upstream("the planner broke".into()));
        }
        self.inner.execute(turn, progress, cancel).await
    }
}

/// Asks for a setting and a reason; plans, builds and reviews one task.
fn script(turn: &FlowTurn, _: usize) -> Value {
    let found = |fact: &str, proof: &str, quote: &str| json!({"summary": "s", "answers": [{"q": 1, "facts": [{"fact": fact, "proof": proof, "quote": quote}]}]});
    if turn.prompt.contains(QUESTIONS) {
        return json!({"collect": [
            {"collector": "settings", "input": "save.limit", "questions": ["What is save.limit?"]},
            {"collector": "git", "input": "a.txt", "questions": ["Why is it capped?"]}]});
    }
    if turn.prompt.contains(SETTINGS) {
        return found("LIMIT is 5150", "SELECT v FROM c", "5150");
    }
    if turn.prompt.contains(GIT) {
        return found("REASON is known", "a.txt:1", "base");
    }
    match turn.role {
        AgentRole::Planner => json!({"summary": "s", "goal": "g",
            "stages": {"build": true, "task_review": {"run": true}},
            "tasks": [{"title": "Cap it", "description": "d", "owned_files": ["a.txt"], "checks": [0]}],
            "checklist": [{"title": "Reads well", "kind": "inspect"}]}),
        AgentRole::Implementer => {
            std::fs::write(turn.cwd.join("a.txt"), "built\n").unwrap();
            json!({"summary": "built"})
        }
        AgentRole::TaskReviewer => json!({"approved": true, "summary": "fine"}),
        _ => json!({"summary": "done"}),
    }
}

fn steps() -> Vec<FlowStepSpec> {
    vec![
        step(FACTS_STEP, StepKind::Scan),
        step("plan", StepKind::Plan),
        step("tasks", StepKind::TaskList),
        step("implement", StepKind::Implement),
        step("review", StepKind::TaskReview),
        step("verify", StepKind::VerifyGate),
        step("summary", StepKind::FinalSummary),
    ]
}

async fn start(
    executor: Arc<Gated>,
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

/// The run once `there` holds for it.
async fn once(
    svc: &FlowsService,
    id: &Id,
    there: impl Fn(&FlowRunSnapshot) -> bool,
) -> FlowRunSnapshot {
    let looking = async {
        loop {
            let snap = svc.snapshot(id).await.unwrap();
            if there(&snap) {
                return snap;
            }
            assert!(!snap.run.status.terminal(), "{:?}", snap.run.error_message);
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    (tokio::time::timeout(Duration::from_secs(60), looking).await).expect("the run got there")
}

/// Whether the settings collector works in a conversation Otto knows.
fn looking(snap: &FlowRunSnapshot) -> bool {
    let held = |a: &ThreadFlowAgent| a.session_id.as_deref() == Some("held");
    (snap.agents.iter()).any(|a| a.finished_at.is_none() && held(a))
}

fn control(action: ControlAction, step_key: Option<&str>) -> ControlFlowReq {
    ControlFlowReq {
        action,
        step_key: step_key.map(str::to_string),
        reason: None,
        adopt_reply: false,
    }
}

#[tokio::test]
async fn the_plan_and_the_build_go_on_and_verify_waits_for_the_facts() {
    let executor = Arc::new(Gated::new(script));
    let (svc, id, _fs) = start(executor.clone(), steps(), json!({})).await;
    let snap = once(&svc, &id, |s| {
        s.steps[4].status == StepStatus::Completed && looking(s)
    })
    .await;
    assert_eq!(snap.steps[0].status, StepStatus::Running);
    let plan = executor.turns(|t| t.role == AgentRole::Planner);
    assert!(plan[0].prompt.contains(OPEN), "{}", plan[0].prompt);
    // What is there is on the sheet, and what is not is named.
    let build = executor.turns(|t| t.role == AgentRole::Implementer);
    assert!(build[0].prompt.contains("settings: What is save.limit?"));
    assert!(build[0].prompt.contains("for either value"));
    tokio::time::sleep(Duration::from_millis(200)).await;
    let snap = svc.snapshot(&id).await.unwrap();
    assert_eq!(snap.steps[5].status, StepStatus::Pending);

    executor.settings.store(true, SeqCst);
    let done = until(&svc, &id, RunStatus::Completed).await;
    assert_eq!(done.steps[0].status, StepStatus::Completed);
    let summary = done.steps[0].output_summary.as_deref().unwrap();
    assert!(summary.contains("2 facts from 2 collectors"), "{summary}");
    assert_eq!(executor.with(QUESTIONS).len(), 1);
    assert_eq!(executor.with(SETTINGS).len(), 1);
}

#[tokio::test]
async fn an_answer_that_comes_during_the_build_reaches_the_reviewer() {
    let gated = Gated::new(script);
    gated.build.store(false, SeqCst);
    let executor = Arc::new(gated);
    let (svc, id, _fs) = start(executor.clone(), steps(), json!({})).await;
    once(&svc, &id, |s| {
        looking(s) && s.steps[3].status == StepStatus::Running
    })
    .await;
    executor.settings.store(true, SeqCst);
    once(&svc, &id, |s| s.steps[0].status == StepStatus::Completed).await;
    executor.build.store(true, SeqCst);
    until(&svc, &id, RunStatus::Completed).await;
    let reviews = executor.turns(|t| t.role == AgentRole::TaskReviewer);
    assert!(!reviews.is_empty());
    for turn in reviews {
        assert!(turn.prompt.contains("LIMIT is 5150"), "{}", turn.prompt);
        assert!(!turn.prompt.contains(OPEN), "{}", turn.prompt);
    }
}

/// What the plan does not know is looked up beside the build.
#[tokio::test]
async fn a_second_look_never_holds_the_blueprint() {
    let executor = Arc::new(Gated::new(|turn, n| {
        if turn.prompt.contains(QUESTIONS) {
            return json!({"collect": []});
        }
        let mut reply = script(turn, n);
        if turn.role == AgentRole::Planner {
            reply["unknowns"] = json!([{"what": "The limit", "needed_by": "Cap it", "collector": "settings", "question": "save.limit in production?"}]);
        }
        reply
    }));
    let mut steps = steps();
    steps.remove(1);
    let (svc, id, _fs) = start(executor.clone(), steps, json!({})).await;
    let snap = once(&svc, &id, |s| {
        s.steps[2].status == StepStatus::Completed && looking(s)
    })
    .await;
    assert_eq!(snap.steps[0].status, StepStatus::Running);
    let build = executor.turns(|t| t.role == AgentRole::Implementer);
    assert!(build[0].prompt.contains("save.limit in production?"));
    executor.settings.store(true, SeqCst);
    let done = until(&svc, &id, RunStatus::Completed).await;
    assert_eq!(done.steps[0].status, StepStatus::Completed);
    assert_eq!(executor.with(SETTINGS).len(), 1);
    let sheet = svc.store.checkpoint(&id, SHEET).await.unwrap().unwrap();
    assert!(sheet["open"].as_array().unwrap().is_empty(), "{sheet}");
    assert!(sheet.to_string().contains("LIMIT is 5150"), "{sheet}");
}

/// After a pause only the collector that did not end goes on, in its own
/// conversation.
#[tokio::test]
async fn a_paused_run_goes_on_with_the_collectors_that_did_not_end() {
    let executor = Arc::new(Gated::new(script));
    let (svc, id, _fs) = start(executor.clone(), steps(), json!({})).await;
    once(&svc, &id, |s| {
        s.steps[4].status == StepStatus::Completed && looking(s)
    })
    .await;
    svc.control(&id, control(ControlAction::Pause, None))
        .await
        .unwrap();
    let paused = until(&svc, &id, RunStatus::Paused).await;
    assert_eq!(paused.steps[0].status, StepStatus::Pending);
    resume(&svc, &id).await;
    once(&svc, &id, |_| executor.with(SETTINGS).len() == 2).await;
    executor.settings.store(true, SeqCst);
    until(&svc, &id, RunStatus::Completed).await;
    let turns = executor.with(SETTINGS);
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[1].thread.as_deref(), Some("held"));
    assert_eq!(executor.with(QUESTIONS).len(), 1);
    assert_eq!(executor.with(GIT).len(), 1);
}

#[tokio::test]
async fn a_failed_plan_stops_the_collectors_and_only_the_plan_failed() {
    let executor = Arc::new(Gated {
        fails: true,
        ..Gated::new(script)
    });
    let (svc, id, _fs) = start(executor.clone(), steps(), json!({})).await;
    let end = until(&svc, &id, RunStatus::Failed).await;
    assert_eq!(end.steps[0].status, StepStatus::Pending);
    assert_eq!(end.steps[1].status, StepStatus::Failed);
    assert!(end.agents.iter().all(|a| a.finished_at.is_some()));
    // Stopped is not answered: a resumed run goes on with it.
    let sheet = svc.store.checkpoint(&id, SHEET).await.unwrap().unwrap();
    let open = sheet["open"].as_array().unwrap();
    assert!(open.iter().any(|a| a["collector"] == "settings"), "{sheet}");
    let held = |a: &&ThreadFlowAgent| a.session_id.as_deref() == Some("held");
    let held = end.agents.iter().find(held).unwrap();
    assert_eq!(held.status, AgentStatus::Cancelled);
}

/// A person who skips the step does not wait for what it still looks up.
#[tokio::test]
async fn skipping_the_facts_lets_the_run_end_without_them() {
    let executor = Arc::new(Gated::new(script));
    let (svc, id, _fs) = start(executor.clone(), steps(), json!({})).await;
    once(&svc, &id, |s| {
        s.steps[4].status == StepStatus::Completed && looking(s)
    })
    .await;
    svc.control(&id, control(ControlAction::SkipStep, Some(FACTS_STEP)))
        .await
        .unwrap();
    let done = until(&svc, &id, RunStatus::Completed).await;
    assert_eq!(done.steps[0].status, StepStatus::Skipped);
    assert_eq!(executor.with(SETTINGS).len(), 1);
}

#[tokio::test]
async fn a_facts_step_that_is_off_does_not_run_beside_the_plan() {
    let executor = Arc::new(Gated::new(script));
    let mut steps = steps();
    steps[0].enabled = false;
    let (svc, id, _fs) = start(executor.clone(), steps, json!({})).await;
    until(&svc, &id, RunStatus::Completed).await;
    assert!(executor.with(QUESTIONS).is_empty());
}

/// With one agent at a time the plan has every fact, as before.
#[tokio::test]
async fn a_run_of_one_agent_looks_the_facts_up_first() {
    let gated = Gated::new(script);
    gated.settings.store(true, SeqCst);
    let executor = Arc::new(gated);
    let patch = json!({"max_parallel_agents": 1});
    let (svc, id, _fs) = start(executor.clone(), steps(), patch).await;
    until(&svc, &id, RunStatus::Completed).await;
    let plan = executor.turns(|t| t.role == AgentRole::Planner);
    assert!(plan[0].prompt.contains("LIMIT is 5150") && plan[0].prompt.contains("REASON"));
    assert!(!plan[0].prompt.contains(OPEN));
}

/// The lenses read the code before the value was known: the Review step has
/// them look at it again, with what came after.
#[tokio::test]
async fn a_fact_that_comes_after_the_review_in_build_is_held_against_the_code() {
    let executor = Arc::new(Gated::new(script));
    let mut steps = steps();
    steps.truncate(4);
    steps.extend([
        step("verify", StepKind::VerifyGate),
        step("deep", StepKind::FullReview),
        step("claims", StepKind::VerifyFindings),
        step("fix", StepKind::FixLoop),
    ]);
    let lens = json!({"review_lenses": ["correctness"]});
    let (svc, id, _fs) = start(executor.clone(), steps, lens).await;
    once(&svc, &id, |s| !s.run.review_scores.is_empty() && looking(s)).await;
    executor.settings.store(true, SeqCst);
    until(&svc, &id, RunStatus::Completed).await;
    let read = executor.turns(|t| t.role == AgentRole::LensReviewer);
    assert_eq!(read.len(), 2);
    assert!(!read[0].prompt.contains("LIMIT is 5150"));
    let (_, scope) = (read[1].prompt).split_once("came after").unwrap();
    assert!(scope.contains("LIMIT is 5150"), "{}", read[1].prompt);
    assert!(!scope.contains("REASON is known"), "{}", read[1].prompt);
}

#[tokio::test]
async fn a_collector_at_its_providers_limit_does_not_pause_the_run() {
    let gated = Gated {
        limit: Some(0),
        ..Gated::new(script)
    };
    gated.settings.store(true, SeqCst);
    let executor = Arc::new(gated);
    let (svc, id, _fs) = start(executor.clone(), steps(), json!({})).await;
    until(&svc, &id, RunStatus::Completed).await;
    let sheet = svc.store.checkpoint(&id, SHEET).await.unwrap().unwrap();
    let sheet = sheet.to_string();
    assert!(sheet.contains("weekly limit reached"), "{sheet}");
    assert!(sheet.contains("REASON is known"), "{sheet}");
}

/// A second look that fails leaves its question on the sheet, unanswered.
#[tokio::test]
async fn a_question_whose_second_look_failed_reads_not_found() {
    let gated = Gated {
        limit: Some(1),
        ..Gated::new(|turn, n| {
            let mut reply = script(turn, n);
            if turn.role == AgentRole::Planner {
                reply["unknowns"] = json!([{"what": "The floor", "needed_by": "Cap it", "collector": "settings", "question": "What is save.floor?"}]);
            }
            reply
        })
    };
    gated.settings.store(true, SeqCst);
    let executor = Arc::new(gated);
    let (svc, id, _fs) = start(executor.clone(), steps(), json!({})).await;
    until(&svc, &id, RunStatus::Completed).await;
    assert_eq!(executor.with(SETTINGS).len(), 2);
    let sheet = svc.store.checkpoint(&id, SHEET).await.unwrap().unwrap();
    let settings = (sheet["sections"].as_array().unwrap().iter())
        .find(|s| s["collector"] == "settings")
        .unwrap();
    let floor = (settings["answers"].as_array().unwrap().iter())
        .find(|a| a["question"] == "What is save.floor?")
        .unwrap();
    assert!(
        floor["not_found"][0]
            .as_str()
            .unwrap()
            .contains("weekly limit")
    );
}
