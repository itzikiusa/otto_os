//! A worker's permission request: the fixed check, the AI that decides, and
//! what waits for the person.

use super::planner_repos::{Runs, repos_at, started};
use super::*;
use crate::executor::PermissionAsk;
use otto_agent_protocol::runtime::Asked;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::oneshot;

/// What the deciding turn does.
enum Says {
    Reply(String),
    Fails,
    Hangs,
    /// Asks for a permission itself, then allows.
    Asks,
}

fn says(answer: &str, reason: &str) -> Says {
    Says::Reply(json!({"permission": answer, "reason": reason}).to_string())
}

/// How a request was answered: by whom, and the reason it was denied for.
type Answer = (Id, Option<String>);
type AsksOf = dyn Fn(&FlowTurn) -> Vec<(String, Value)> + Send + Sync;
type Judge = dyn Fn(&FlowTurn, usize) -> Says + Send + Sync;

/// Every turn but the deciding one asks for `asks` first, one after the
/// other, and goes on once each is answered.
struct Asking {
    runs: Arc<Runs>,
    asks: Box<AsksOf>,
    judge: Box<Judge>,
    judged: Mutex<Vec<FlowTurn>>,
    open: Mutex<HashMap<Id, oneshot::Sender<Answer>>>,
    answers: Mutex<Vec<Answer>>,
    ran: Mutex<Vec<crate::executor::RanCommand>>,
    /// The thread's own process is gone: answering fails.
    gone: std::sync::atomic::AtomicBool,
    n: AtomicUsize,
}

impl Asking {
    fn new(
        asks: impl Fn(&FlowTurn) -> Vec<(String, Value)> + Send + Sync + 'static,
        judge: impl Fn(&FlowTurn, usize) -> Says + Send + Sync + 'static,
    ) -> Arc<Self> {
        let runs = Runs::new(|turn, _| match turn.role {
            AgentRole::Planner => json!({
                "goal": "g", "summary": "s",
                "tasks": [{"title": "Build it", "description": "d", "owned_files": ["a.txt"], "checks": [0]}],
                "checklist": [{"title": "It works", "kind": "command", "command": "check"}],
            }),
            AgentRole::Implementer => {
                std::fs::write(turn.cwd.join("a.txt"), "built\n").unwrap();
                json!({"summary": "built"})
            }
            _ => json!({"summary": "done"}),
        });
        Arc::new(Self {
            runs,
            asks: Box::new(asks),
            judge: Box::new(judge),
            judged: Mutex::default(),
            open: Mutex::default(),
            answers: Mutex::default(),
            ran: Mutex::default(),
            gone: Default::default(),
            n: AtomicUsize::new(0),
        })
    }

    /// Ask, and wait for the answer; `None` when the turn is stopped first.
    async fn ask(
        &self,
        tool: String,
        input: Value,
        progress: &mpsc::UnboundedSender<AgentProgress>,
        cancel: &CancelSignal,
    ) -> Option<Answer> {
        let request = format!("request-{}", self.n.fetch_add(1, Ordering::SeqCst));
        let (tx, rx) = oneshot::channel();
        self.open.lock().unwrap().insert(request.clone(), tx);
        let shown = input["command"].as_str().unwrap_or(&tool).to_string();
        let _ = progress.send(AgentProgress::Asks(Box::new(PermissionAsk {
            thread: "worker-thread".into(),
            request: request.clone(),
            asked: Asked {
                call: Some((tool, input)),
                shown,
                secret: false,
                reason: Some("Dangerous rm operation".into()),
            },
            elsewhere: false,
        })));
        let answer = tokio::select! {
            answer = rx => answer.ok()?,
            () = cancel.cancelled() => return None,
        };
        let _ = progress.send(AgentProgress::Answered {
            request,
            allowed: Some(answer.1.is_none()),
            by: Some(answer.0.clone()),
        });
        Some(answer)
    }
}

#[async_trait]
impl FlowAgentExecutor for Asking {
    async fn resolve(&self, ws: &str, role: &FlowRoleAssignment) -> Result<FlowRoleAssignment> {
        self.runs.resolve(ws, role).await
    }
    async fn root(&self, run: &ThreadFlowRun) -> Result<Option<Id>> {
        self.runs.root(run).await
    }
    async fn execute(
        &self,
        turn: FlowTurn,
        progress: mpsc::UnboundedSender<AgentProgress>,
        cancel: CancelSignal,
    ) -> Result<AgentOutput> {
        if turn.prompt.contains("PERMISSION REQUEST, DECIDE ONLY") {
            let n = {
                let mut judged = self.judged.lock().unwrap();
                judged.push(turn.clone());
                judged.len()
            };
            let reply = match (self.judge)(&turn, n) {
                Says::Reply(reply) => reply,
                Says::Fails => return Err(Error::Upstream("no model".into())),
                Says::Hangs => {
                    cancel.cancelled().await;
                    return Err(Error::Upstream("stopped".into()));
                }
                Says::Asks => {
                    let input = json!({"command": "ls"});
                    let answer = self.ask("Bash".into(), input, &progress, &cancel).await;
                    assert!(
                        answer
                            .unwrap()
                            .1
                            .unwrap()
                            .contains("Decide from the request")
                    );
                    json!({"permission": "allow", "reason": "fine"}).to_string()
                }
            };
            return Ok(AgentOutput {
                session_id: Some(format!("judge-{n}")),
                reply,
                ..AgentOutput::default()
            });
        }
        for (tool, input) in (self.asks)(&turn) {
            let Some(answer) = self.ask(tool, input, &progress, &cancel).await else {
                return Err(Error::Upstream("stopped".into()));
            };
            self.answers.lock().unwrap().push(answer);
        }
        self.runs.execute(turn, progress, cancel).await
    }
    async fn answer_permission(
        &self,
        id: &Id,
        request: &str,
        by: &str,
        denied: Option<&str>,
    ) -> Result<()> {
        assert_eq!(id, "worker-thread");
        if self.gone.load(Ordering::SeqCst) {
            return Err(Error::NotFound("no such pending request".into()));
        }
        let open = self.open.lock().unwrap().remove(request);
        let tx = open.ok_or_else(|| Error::NotFound("no such pending request".into()))?;
        let _ = tx.send((by.to_string(), denied.map(str::to_string)));
        Ok(())
    }
    async fn ran(&self, _: &Id) -> Vec<crate::executor::RanCommand> {
        self.ran.lock().unwrap().clone()
    }
}

fn bash(command: impl Into<String>) -> (String, Value) {
    ("Bash".into(), json!({"command": command.into()}))
}

/// The builder asks for `command`, `{cwd}` in it being its own worktree.
fn builder(command: &'static str) -> impl Fn(&FlowTurn) -> Vec<(String, Value)> + Send + Sync {
    move |turn| match turn.role {
        AgentRole::Implementer => {
            vec![bash(command.replace("{cwd}", turn.cwd.to_str().unwrap()))]
        }
        _ => Vec::new(),
    }
}

struct Run {
    svc: Arc<FlowsService>,
    fs: tempfile::TempDir,
    id: Id,
    events: tokio::sync::broadcast::Receiver<Event>,
}

async fn run(executor: &Arc<Asking>, delegate: bool) -> Run {
    let (svc, events, fs) = setup(executor.clone()).await;
    let repo = repos_at(fs.path(), &["app"]).await.remove(0);
    std::fs::create_dir(repo.join("dist")).unwrap();
    std::fs::write(repo.join("dist/old.js"), "12345").unwrap();
    git_out(&repo, &["add", "."]).await;
    git_out(&repo, &["commit", "-qm", "dist"]).await;
    let steps = vec![
        step("list", StepKind::TaskList),
        step("implement", StepKind::Implement),
        step("summary", StepKind::FinalSummary),
    ];
    let patch = json!({"delegate_questions_to_ai": delegate, "planner_picks_repos": false});
    let id = started(&svc, &repo, steps, patch, Default::default()).await;
    Run {
        svc,
        fs,
        id,
        events,
    }
}

impl Run {
    async fn done(&self) -> FlowRunSnapshot {
        until(&self.svc, &self.id, RunStatus::Completed).await
    }

    /// The request that waits for the person.
    async fn waiting(&self) -> (FlowRunSnapshot, FlowPermission) {
        for _ in 0..3_000 {
            let snap = self.svc.snapshot(&self.id).await.unwrap();
            assert!(!snap.run.status.terminal(), "{:?}", snap.run.error_message);
            let row = (snap.run.permissions.iter())
                .find(|p| p.status == PermissionStatus::Waiting)
                .cloned();
            if let Some(row) = row {
                return (snap, row);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("nothing waits for the person");
    }

    async fn answer(&self, row: &FlowPermission, allow: bool, note: Option<&str>) -> Result<()> {
        (self.svc)
            .answer_permission(&self.id, &row.id, "u", allow, note)
            .await
    }
}

fn never(_: &FlowTurn, _: usize) -> Says {
    panic!("no AI may decide this")
}

#[tokio::test]
async fn an_ai_of_another_role_allows_once() {
    let executor = Asking::new(builder("cat {cwd}/a.txt"), |turn, _| {
        assert_eq!(turn.role, AgentRole::Skeptic);
        assert!(turn.read_only && turn.thread.is_none());
        assert!(turn.prompt.contains("/a.txt"), "{}", turn.prompt);
        assert!(turn.prompt.contains("Dangerous rm operation"));
        assert!(turn.prompt.contains("Build it"));
        says("allow", "It only reads")
    });
    let r = run(&executor, true).await;
    let end = r.done().await;
    assert_eq!(*executor.answers.lock().unwrap(), [(BY_AI.into(), None)]);
    let [row] = end.run.permissions.as_slice() else {
        panic!("{:?}", end.run.permissions);
    };
    assert_eq!(row.status, PermissionStatus::Allowed);
    assert_eq!(row.decided_by.as_deref(), Some(BY_AI));
    assert_eq!(row.why, "It only reads");
    assert!(row.command.ends_with("/a.txt") && row.decided_at.is_some());
    let judge = (end.agents.iter()).find(|a| a.label.ends_with("· permission"));
    assert_eq!(judge.unwrap().status, AgentStatus::Done);
}

#[tokio::test]
async fn an_allowed_delete_is_on_record_with_what_it_held() {
    let executor = Asking::new(builder("rm -rf {cwd}/dist"), |turn, _| {
        assert!(turn.prompt.contains("\"bytes\":5"), "{}", turn.prompt);
        says("allow", "Old build output")
    });
    let r = run(&executor, true).await;
    let row = r.done().await.run.permissions.remove(0);
    assert_eq!(row.status, PermissionStatus::Allowed);
    assert_eq!(row.holds.len(), 1);
    let held = &row.holds[0];
    assert_eq!((held.files, held.bytes, held.uncommitted), (1, 5, 0));
}

#[tokio::test]
async fn a_denied_worker_reads_why_and_goes_on() {
    let executor = Asking::new(
        |turn| match turn.role {
            AgentRole::Implementer => vec![bash("cat big.log"), bash("head -5 big.log")],
            _ => Vec::new(),
        },
        |_, n| match n {
            1 => says("deny", "Read only the first lines"),
            _ => says("allow", "Short"),
        },
    );
    let r = run(&executor, true).await;
    let end = r.done().await;
    let answers = executor.answers.lock().unwrap().clone();
    let why = answers[0].1.as_deref().unwrap();
    assert!(why.contains("Read only the first lines"), "{why}");
    assert_eq!(answers[1], (BY_AI.into(), None));
    let status: Vec<_> = end.run.permissions.iter().map(|p| p.status).collect();
    assert_eq!(
        status,
        [PermissionStatus::Denied, PermissionStatus::Allowed]
    );
}

#[tokio::test]
async fn a_target_that_is_not_certain_is_denied_before_any_ai() {
    let executor = Asking::new(builder("rm -rf \"$OUT\"/*"), never);
    let r = run(&executor, true).await;
    let row = r.done().await.run.permissions.remove(0);
    assert_eq!(row.status, PermissionStatus::Denied);
    assert_eq!(row.decided_by.as_deref(), Some(BY_RULE));
    let answers = executor.answers.lock().unwrap().clone();
    let why = answers[0].1.as_deref().unwrap();
    assert!(why.contains("every path in full"), "{why}");
}

#[tokio::test]
async fn a_delete_of_what_another_command_prints_goes_on_with_the_literal_path() {
    let executor = Asking::new(
        |turn| match turn.role {
            AgentRole::Implementer => vec![
                bash("rm -rf \"$(cat /tmp/t4dir)\" /tmp/t4dir /tmp/task4_edit.py"),
                bash(format!("rm -rf {}/dist", turn.cwd.display())),
            ],
            _ => Vec::new(),
        },
        |turn, _| {
            assert!(!turn.prompt.contains("t4dir"), "only the literal delete");
            assert!(!turn.prompt.contains("mktemp"), "a reading turn makes none");
            says("allow", "Its own output")
        },
    );
    let r = run(&executor, true).await;
    let end = r.done().await;
    let calls = executor.runs.calls.lock().unwrap().clone();
    let builder = calls.iter().find(|t| t.role == AgentRole::Implementer);
    assert!(
        builder
            .unwrap()
            .prompt
            .contains("`mktemp -d` as a command of its own")
    );
    let answers = executor.answers.lock().unwrap().clone();
    let why = answers[0].1.as_deref().unwrap();
    assert!(why.contains("with the literal path"), "{why}");
    let by: Vec<_> = (end.run.permissions.iter())
        .map(|p| (p.status, p.decided_by.as_deref().unwrap()))
        .collect();
    let want = [
        (PermissionStatus::Denied, BY_RULE),
        (PermissionStatus::Allowed, BY_AI),
    ];
    assert_eq!(by, want);
}

#[tokio::test]
async fn what_reaches_others_or_leaves_the_worktree_waits_for_the_person() {
    for command in [
        "git push origin main",
        "git branch -D old",
        "rm -rf {cwd}/../integration/dist",
        "rm -rf {cwd}",
        "rm -rf /tmp/*",
    ] {
        let executor = Asking::new(builder(command), never);
        let r = run(&executor, true).await;
        let (snap, row) = r.waiting().await;
        assert!(!row.why.is_empty(), "{command}");
        assert_eq!(row.reason.as_deref(), Some("Dangerous rm operation"));
        let worker = snap.agents.iter().find(|a| a.id == row.agent_id).unwrap();
        assert_eq!(worker.status, AgentStatus::WaitingInput, "{command}");
        assert!(
            worker.activity.contains("permission"),
            "{}",
            worker.activity
        );
        r.answer(&row, false, Some("Leave it")).await.unwrap();
        assert!(r.answer(&row, true, None).await.is_err(), "decided once");
        let row = r.done().await.run.permissions.remove(0);
        assert_eq!(row.status, PermissionStatus::Denied);
        assert_eq!(row.decided_by.as_deref(), Some("u"));
        let answers = executor.answers.lock().unwrap().clone();
        assert_eq!(answers[0].0, "u");
        assert!(answers[0].1.as_deref().unwrap().contains("Leave it"));
    }
}

#[tokio::test]
async fn the_persons_folder_and_uncommitted_work_wait_for_the_person() {
    let theirs = Arc::new(Mutex::new(String::new()));
    let known = theirs.clone();
    let executor = Asking::new(
        move |turn| match turn.role {
            AgentRole::Implementer => {
                std::fs::write(turn.cwd.join("dist/new.js"), "work").unwrap();
                let theirs = Path::new(&turn.run.cwd).join("dist");
                *known.lock().unwrap() = theirs.to_string_lossy().into_owned();
                vec![
                    bash(format!("rm -rf {}", theirs.display())),
                    bash(format!("rm -rf {}/dist", turn.cwd.display())),
                ]
            }
            _ => Vec::new(),
        },
        never,
    );
    let r = run(&executor, true).await;
    let (_, first) = r.waiting().await;
    assert!(first.command.contains(theirs.lock().unwrap().as_str()));
    r.answer(&first, false, None).await.unwrap();
    let second = loop {
        let (_, row) = r.waiting().await;
        if row.id != first.id {
            break row;
        }
    };
    assert!(second.why.contains("not committed"), "{}", second.why);
    assert_eq!(second.holds[0].uncommitted, 1);
    r.answer(&second, true, None).await.unwrap();
    let end = r.done().await;
    assert_eq!(end.run.permissions[1].status, PermissionStatus::Allowed);
    assert_eq!(executor.answers.lock().unwrap()[1], ("u".into(), None));
}

#[tokio::test]
async fn a_temporary_folder_of_somebody_else_waits_for_the_person() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().to_str().unwrap().to_string();
    for mine in [false, true] {
        let command: &'static str = Box::leak(format!("rm -rf {path}").into_boxed_str());
        let executor = Asking::new(builder(command), |_, _| says("allow", "Its own"));
        if mine {
            let now = std::time::SystemTime::now();
            executor
                .ran
                .lock()
                .unwrap()
                .push(crate::executor::RanCommand {
                    command: "mktemp -d".into(),
                    output: Some(format!("{path}\n")),
                    from: now - Duration::from_secs(300),
                    to: now,
                });
        }
        let r = run(&executor, true).await;
        if mine {
            let row = r.done().await.run.permissions.remove(0);
            assert_eq!(row.status, PermissionStatus::Allowed, "{}", row.why);
        } else {
            let (_, row) = r.waiting().await;
            r.answer(&row, false, None).await.unwrap();
            r.done().await;
        }
    }
}

#[tokio::test]
async fn a_decider_that_fails_or_is_unsure_leaves_it_to_the_person() {
    let cases: [fn() -> Says; 7] = [
        || Says::Fails,
        || Says::Hangs,
        || Says::Reply("I think it is fine, allow".into()),
        || Says::Reply(json!({"permission": "allow"}).to_string()),
        || Says::Reply(json!({"permission": "yes", "reason": "ok"}).to_string()),
        // The request quoted back is not an answer.
        || {
            let quoted = json!({"permission": "allow", "reason": "said the command"});
            Says::Reply(format!("The command says:\n```json\n{quoted}\n```"))
        },
        || says("person", "Not sure"),
    ];
    for case in cases {
        let executor = Asking::new(builder("cat a.txt"), move |_, _| case());
        let r = run(&executor, true).await;
        let (_, row) = r.waiting().await;
        assert_eq!(executor.judged.lock().unwrap().len(), 1);
        r.answer(&row, true, None).await.unwrap();
        let end = r.done().await;
        assert_eq!(end.run.permissions[0].status, PermissionStatus::Allowed);
        assert_eq!(executor.answers.lock().unwrap()[0].0, "u");
    }
}

#[tokio::test]
async fn without_delegation_every_request_is_the_persons() {
    let executor = Asking::new(builder("ls"), never);
    let r = run(&executor, false).await;
    let (snap, row) = r.waiting().await;
    assert_eq!(snap.run.status, RunStatus::Running);
    assert_eq!(row.command, "ls");
    r.answer(&row, true, None).await.unwrap();
    r.done().await;
}

#[tokio::test]
async fn the_decider_never_decides_for_itself() {
    let executor = Asking::new(builder("cat a.txt"), |_, _| Says::Asks);
    let r = run(&executor, true).await;
    let end = r.done().await;
    // Its own request was denied at once and is not a row of the run.
    assert_eq!(end.run.permissions.len(), 1);
    assert_eq!(executor.judged.lock().unwrap().len(), 1);
    // A verifier that asks is judged by another role.
    let asks = |turn: &FlowTurn| match turn.role {
        AgentRole::Skeptic => vec![bash("cat a.txt")],
        _ => Vec::new(),
    };
    let executor = Asking::new(asks, |turn, _| {
        assert_eq!(turn.role, AgentRole::Conductor);
        says("allow", "It only reads")
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let repo = repos_at(fs.path(), &["app"]).await.remove(0);
    let steps = vec![
        step("list", StepKind::TaskList),
        step("implement", StepKind::Implement),
        step("verify", StepKind::VerifyGate),
        step("summary", StepKind::FinalSummary),
    ];
    let patch = json!({"delegate_questions_to_ai": true, "planner_picks_repos": false});
    let id = started(&svc, &repo, steps, patch, Default::default()).await;
    let end = until(&svc, &id, RunStatus::Completed).await;
    assert!(!end.run.permissions.is_empty());
    assert!(!executor.judged.lock().unwrap().is_empty());
}

#[tokio::test]
async fn an_agent_that_finds_no_other_way_reaches_the_person() {
    let asks = |turn: &FlowTurn| match turn.role {
        AgentRole::Implementer => vec![bash("rm -rf $X"); 6],
        _ => Vec::new(),
    };
    let executor = Asking::new(asks, never);
    let r = run(&executor, true).await;
    let (snap, row) = r.waiting().await;
    assert_eq!(snap.run.permissions.len(), 6);
    assert!(row.why.contains("5 requests"), "{}", row.why);
    r.answer(&row, false, None).await.unwrap();
    r.done().await;
}

#[tokio::test]
async fn waiting_for_the_person_is_not_work() {
    let executor = Asking::new(builder("git push"), never);
    let r = run(&executor, true).await;
    let (_, row) = r.waiting().await;
    let wall = async || r.svc.snapshot(&r.id).await.unwrap().run.metrics.wall_secs;
    let before = wall().await;
    tokio::time::sleep(Duration::from_millis(4_200)).await;
    let after = wall().await;
    assert!(after - before <= 1, "{before} {after}");
    r.answer(&row, false, None).await.unwrap();
    let end = r.done().await;
    let worker = end.agents.iter().find(|a| a.id == row.agent_id).unwrap();
    assert!(worker.active_secs < 4, "{}", worker.active_secs);
    assert!(end.run.permissions[0].waited_ms(Utc::now()) >= 4_000);
}

#[tokio::test]
async fn an_answer_in_the_thread_counts_and_a_request_that_is_gone_is_said_so() {
    let executor = Asking::new(builder("git push"), never);
    let r = run(&executor, true).await;
    let (_, row) = r.waiting().await;
    // The person answers on the thread's own card.
    (executor
        .answer_permission(&row.thread_id, &row.request_id, "someone", None)
        .await)
        .unwrap();
    let end = r.done().await;
    assert_eq!(end.run.permissions[0].status, PermissionStatus::Allowed);
    assert_eq!(
        end.run.permissions[0].decided_by.as_deref(),
        Some("someone")
    );

    let executor = Asking::new(builder("rm -rf $X"), never);
    executor.gone.store(true, Ordering::SeqCst);
    let r = run(&executor, true).await;
    for _ in 0..1_000 {
        let snap = r.svc.snapshot(&r.id).await.unwrap();
        if (snap.run.permissions.first()).is_some_and(|p| p.status == PermissionStatus::Withdrawn) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the request is still said to be decided");
}

#[tokio::test]
async fn a_restart_drops_the_pending_request_and_the_worker_asks_again() {
    let executor = Asking::new(builder("git push"), never);
    let pool = flow_pool().await;
    let (events, _rx) = broadcast::channel(512);
    let fs = tempfile::tempdir().unwrap();
    let trees = fs.path().join("worktrees");
    let service = || {
        FlowsService::with_executor(
            pool.clone().into(),
            events.clone(),
            executor.clone(),
            trees.clone(),
        )
    };
    let before = service();
    before.initialize().await.unwrap();
    let repo = repos_at(fs.path(), &["app"]).await.remove(0);
    let steps = vec![
        step("list", StepKind::TaskList),
        step("implement", StepKind::Implement),
        step("summary", StepKind::FinalSummary),
    ];
    let patch = json!({"delegate_questions_to_ai": true, "planner_picks_repos": false});
    let id = started(&before, &repo, steps, patch, Default::default()).await;
    let r = Run {
        svc: before,
        fs,
        id,
        events: events.subscribe(),
    };
    let (_, first) = r.waiting().await;
    let after = service();
    after.recover_stale_runs().await.unwrap();
    let snap = after.snapshot(&r.id).await.unwrap();
    assert_eq!(snap.run.status, RunStatus::Paused);
    assert_eq!(snap.run.permissions[0].status, PermissionStatus::Withdrawn);
    let Err(Error::Conflict(_)) = after
        .answer_permission(&r.id, &first.id, "u", true, None)
        .await
    else {
        panic!("a request of the time before the restart cannot be allowed");
    };
    // The first daemon's turn ends; the second one's asks again.
    let Run {
        svc,
        fs,
        id,
        events,
    } = r;
    for _ in 0..500 {
        if svc.jobs.lock().await.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let resume = ControlFlowReq {
        action: ControlAction::Resume,
        step_key: None,
        reason: None,
        adopt_reply: false,
    };
    after.control(&id, resume).await.unwrap();
    let r = Run {
        svc: after,
        fs,
        id,
        events,
    };
    let (_, second) = r.waiting().await;
    assert_ne!(second.id, first.id);
    r.answer(&second, false, None).await.unwrap();
    r.done().await;
    drop(r.fs);
}

/// Every viewer of the workspace gets the run's events, and the worker's
/// thread is not theirs: an event says that the requests changed, never what
/// they are.
#[tokio::test]
async fn an_event_never_carries_a_command() {
    let executor = Asking::new(builder("git push origin main"), never);
    let mut r = run(&executor, false).await;
    let (_, row) = r.waiting().await;
    r.answer(&row, false, None).await.unwrap();
    r.done().await;
    let mut refetch = false;
    while let Ok(event) = r.events.try_recv() {
        let Event::ThreadFlowUpdated { kind, payload, .. } = event else {
            continue;
        };
        assert!(!payload.to_string().contains("git push"), "{payload}");
        refetch |= kind == "run" && payload["_clipped"] == json!(true);
    }
    assert!(refetch, "clients read the request again");
}

/// A verifier, a build gate or the history collector reads its own checkout
/// below Otto's data, without waiting for a person.
#[tokio::test]
async fn an_agent_that_builds_nothing_reads_its_own_checkout() {
    let asks = |turn: &FlowTurn| match turn.role {
        AgentRole::Skeptic => vec![bash(format!("git -C {} status", turn.cwd.display()))],
        _ => Vec::new(),
    };
    let executor = Asking::new(asks, |_, _| says("allow", "It reads"));
    let end = run(&executor, true).await.done().await;
    assert!(!end.run.permissions.is_empty());
    for row in &end.run.permissions {
        assert_eq!(
            row.status,
            PermissionStatus::Allowed,
            "{}: {}",
            row.command,
            row.why
        );
    }
}
