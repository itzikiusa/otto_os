//! Nothing a run waits for is ended by a clock: what runs long is asked about
//! while it runs, and only a decision, or the run's own budget, stops it.
use super::check_runner::TestHost;
use std::sync::atomic::{AtomicBool, Ordering};

use otto_agent_protocol::OpenWork;

use super::governed::{Scripted, Turn, pass_all, settled};
use super::*;
use crate::engine::Pace;

/// Minutes become fractions of a second.
fn quick() -> Pace {
    let ms = Duration::from_millis;
    Pace {
        tick: ms(50),
        still: ms(600),
        thinking: ms(600),
        long: ms(2_500),
        gap: ms(1_000),
        minute: ms(20),
    }
}

const ENDS: [RunStatus; 3] = [RunStatus::Completed, RunStatus::Failed, RunStatus::Paused];

fn asked(turn: &FlowTurn) -> bool {
    turn.prompt.starts_with("SOMETHING RUNS LONG")
        || turn.prompt.contains("SOMETHING RUNS LONG, DECIDE")
}

fn says(decision: &str, reason: &str) -> Value {
    json!({"decision": decision, "reason": reason})
}

/// One task and check for each of `commands`, on a file of its own.
fn plan(commands: &[&str]) -> Value {
    let files = ["a.txt", "b.txt", "c.txt"];
    let tasks: Vec<_> = (0..commands.len())
        .map(|i| json!({"title": format!("Change {}", files[i]), "description": "do it", "owned_files": [files[i]], "checks": [i]}))
        .collect();
    let checks: Vec<_> = (commands.iter().enumerate())
        .map(|(i, c)| json!({"title": format!("Check {i}"), "kind": "command", "priority": "high", "command": c}))
        .collect();
    json!({"goal": "g", "summary": "s", "tasks": tasks, "checklist": checks})
}

/// Plans `plan`, builds every task at once; `lead` answers what runs long
/// and gets the count of its questions.
fn scripted(
    plan: Value,
    lead: impl Fn(&FlowTurn, usize) -> Turn + Send + Sync + 'static,
) -> (Arc<Scripted>, Arc<Mutex<Vec<String>>>) {
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let seen = prompts.clone();
    let exec = Scripted::new(move |turn, _| {
        if asked(turn) {
            let n = {
                let mut seen = seen.lock().unwrap();
                seen.push(turn.prompt.clone());
                seen.len()
            };
            return lead(turn, n);
        }
        Turn::Reply(match turn.role {
            AgentRole::Planner => plan.clone(),
            AgentRole::Implementer | AgentRole::Fixer => {
                for file in ["a.txt", "b.txt", "c.txt"] {
                    if turn.prompt.contains(&format!("Change {file}")) {
                        std::fs::write(turn.cwd.join(file), "work\n").unwrap();
                    }
                }
                json!({"summary": "built"})
            }
            AgentRole::Skeptic => pass_all(turn),
            _ => json!({"summary": "done"}),
        })
    });
    (exec, prompts)
}

struct Run {
    svc: Arc<FlowsService>,
    id: Id,
    fs: tempfile::TempDir,
}

async fn run(exec: Arc<Scripted>, patch: Value) -> Run {
    let mut steps = vec![
        step("tasks", StepKind::TaskList),
        step("implement", StepKind::Implement),
        step("verify", StepKind::VerifyGate),
        step("summary", StepKind::FinalSummary),
    ];
    steps.iter_mut().for_each(|s| s.budget_secs = 0);
    let mut config = json!({"checks_run_by_daemon": true, "delegate_questions_to_ai": true, "max_worktrees": 2, "max_parallel_agents": 4});
    for (k, v) in patch.as_object().unwrap() {
        config[k] = v.clone();
    }
    let (svc, _, fs) = setup(exec).await;
    svc.set_check_host(Arc::new(TestHost));
    svc.set_pace(quick());
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let req = request(&repo, steps, config);
    let id = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    Run { svc, id, fs }
}

impl Run {
    async fn end(&self) -> FlowRunSnapshot {
        let end = settled(&self.svc, &self.id, &ENDS).await;
        assert_eq!(
            end.run.status,
            RunStatus::Completed,
            "{:?}",
            end.run.error_message
        );
        end
    }

    async fn when(&self, what: &str, seen: impl Fn(&FlowRunSnapshot) -> bool) -> FlowRunSnapshot {
        // Long enough for a busy machine.
        for _ in 0..8_000 {
            let snap = self.svc.snapshot(&self.id).await.unwrap();
            if seen(&snap) {
                return snap;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        panic!("never: {what}");
    }

    async fn control(&self, action: ControlAction) {
        let req = ControlFlowReq {
            action,
            step_key: None,
            reason: None,
            adopt_reply: false,
        };
        self.svc.control(&self.id, req).await.unwrap();
    }
}

fn check<'a>(snap: &'a FlowRunSnapshot, title: &str) -> &'a ThreadFlowCheck {
    snap.checks.iter().find(|c| c.title == title).unwrap()
}

/// The deepest path of a run: a task's own check, run by Otto and looked
/// after while it runs, saved from the bottom of it. A stack overflow aborts
/// the whole daemon, so this gets less than tokio's default worker stack of
/// 2 MiB, which it once filled: unoptimized frames grow with every feature.
#[test]
fn a_watched_task_check_fits_a_small_worker_stack() {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_stack_size(1536 * 1024)
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let (exec, _) = scripted(plan(&["sleep 4", "sleep 4"]), |_, _| {
                Turn::Reply(says("wait", "It works"))
            });
            let end = run(exec, json!({})).await.end().await;
            assert!(!end.run.waits.is_empty(), "Otto looked after them");
            for title in ["Check 0", "Check 1"] {
                assert_eq!(check(&end, title).status, CheckStatus::Passed);
            }
        });
}

#[tokio::test]
async fn a_hanging_check_is_asked_about_and_stopped_while_other_tasks_go_on() {
    // The lead answers only once the other task is done.
    let go = Arc::new(AtomicBool::new(false));
    let gate = go.clone();
    let (exec, prompts) = scripted(plan(&["echo step one; sleep 600", "true"]), move |_, _| {
        Turn::Reply(match gate.load(Ordering::SeqCst) {
            false => says("wait", "Let it"),
            true => says("without", "It hangs after step one"),
        })
    });
    let r = run(exec, json!({})).await;
    let mid = r
        .when("the other task is done", |s| {
            (s.tasks.iter()).any(|t| t.seq == 2 && t.status == TaskStatus::Done)
                && s.run.waits.iter().any(|w| !w.facts.is_empty())
        })
        .await;
    assert_eq!(check(&mid, "Check 1").status, CheckStatus::Passed);
    assert_ne!(check(&mid, "Check 0").status, CheckStatus::Skipped);
    let wait = &mid.run.waits.iter().find(|w| !w.facts.is_empty()).unwrap();
    assert_eq!(wait.kind, WaitKind::Command);
    assert!(
        wait.facts.contains("step one") && wait.expected_secs.is_none(),
        "{}",
        wait.facts
    );
    go.store(true, Ordering::SeqCst);
    let end = r.end().await;
    let given = check(&end, "Check 0");
    assert_eq!(given.status, CheckStatus::Skipped);
    let decision = given.decision.as_ref().unwrap();
    assert_eq!(
        (decision.by.as_str(), decision.note.as_str()),
        (BY_AI, "Not verified: It hangs after step one")
    );
    let told = &end.run.waits[0];
    assert!(told.ended_at.is_some() && told.asked_at.is_none());
    assert_eq!(told.stopped().unwrap().last_line, "step one");
    let prompts = prompts.lock().unwrap();
    assert!(
        prompts[0].contains("no output and no CPU"),
        "{}",
        prompts[0]
    );
}

#[tokio::test]
async fn a_slow_check_that_works_finishes_after_one_question() {
    // Far past the expected time, with steady output.
    let mut plan =
        plan(&["until [ -f \"$(git rev-parse --git-common-dir)/go\" ]; do date; sleep 0.25; done"]);
    plan["checklist"][0]["expected_minutes"] = json!(0.005);
    plan["checklist"][0]["expected_why"] = json!("the CI log");
    let (exec, prompts) = scripted(plan, |_, _| {
        let mut wait = says("wait", "It prints steadily");
        wait["look_again_minutes"] = json!(1_000);
        Turn::Reply(wait)
    });
    let r = run(exec, json!({})).await;
    r.when("the lead said to wait", |s| {
        s.run.waits.iter().any(|w| !w.answers.is_empty())
    })
    .await;
    // It works on long after the answer, and nobody is asked again.
    tokio::time::sleep(quick().gap * 3).await;
    std::fs::write(r.fs.path().join("repo/.git/go"), "").unwrap();
    let end = r.end().await;
    let done = check(&end, "Check 0");
    assert_eq!(done.status, CheckStatus::Passed);
    assert_eq!(done.expected_secs, Some(1));
    assert!(done.evidence.last().unwrap().duration_secs.unwrap() >= 3.0);
    let prompts = prompts.lock().unwrap();
    assert_eq!(prompts.len(), 1, "a long healthy suite costs one question");
    assert!(
        prompts[0].contains("it works") && prompts[0].contains("the CI log"),
        "{}",
        prompts[0]
    );
    assert_eq!(end.run.waits[0].answers.len(), 1);
}

#[tokio::test]
async fn look_again_is_kept_after_a_restart() {
    let (exec, prompts) = scripted(
        plan(&[
            "echo up; until [ -f \"$(git rev-parse --git-common-dir)/go\" ]; do sleep 0.1; done",
        ]),
        |_, _| {
            let mut wait = says("wait", "It waits for a build");
            wait["look_again_minutes"] = json!(500);
            Turn::Reply(wait)
        },
    );
    let r = run(exec, json!({})).await;
    r.when("the lead said to wait", |s| {
        s.run.waits.iter().any(|w| w.look_again_secs.is_some())
    })
    .await;
    r.control(ControlAction::Pause).await;
    settled(&r.svc, &r.id, &[RunStatus::Paused]).await;
    r.control(ControlAction::Resume).await;
    let again = r
        .when("it runs again", |s| {
            s.run.waits.iter().any(|w| w.ended_at.is_none())
        })
        .await;
    let open = again
        .run
        .waits
        .iter()
        .find(|w| w.ended_at.is_none())
        .unwrap();
    assert!(open.look_again_secs.is_some() && open.answers.is_empty());
    // Twice the time after which a silent command is asked about.
    tokio::time::sleep(quick().still * 3).await;
    assert_eq!(prompts.lock().unwrap().len(), 1);
    std::fs::write(r.fs.path().join("repo/.git/go"), "").unwrap();
    let end = r.end().await;
    assert_eq!(check(&end, "Check 0").status, CheckStatus::Passed);
}

#[tokio::test]
async fn without_an_answer_nothing_is_cut_and_the_gaps_grow() {
    let (exec, prompts) = scripted(plan(&["sleep 6"]), |_, n| match n {
        1 => Turn::Fail("no model"),
        _ => Turn::Reply(json!({"summary": "not an answer"})),
    });
    let r = run(exec, json!({})).await;
    let end = r.end().await;
    assert_eq!(check(&end, "Check 0").status, CheckStatus::Passed);
    let waits = &end.run.waits[0];
    assert!(
        waits
            .answers
            .iter()
            .all(|a| a.by == BY_RULE && a.word == WaitWord::Wait)
    );
    // At 0.6, 1.7 and 3.8 s; the next would be at 8 s.
    let asked = prompts.lock().unwrap().len();
    assert!((2..=3).contains(&asked), "{asked}");
}

#[tokio::test]
async fn a_check_stopped_before_says_so_when_it_hangs_again() {
    let (exec, prompts) = scripted(plan(&["echo boot; echo database; sleep 600"]), |_, n| {
        Turn::Reply(match n {
            1 => says("look", "I cannot tell"),
            2 => says("again", "Maybe a one-off"),
            _ => says("without", "Twice at the same line"),
        })
    });
    let r = run(exec, json!({})).await;
    let end = r.end().await;
    assert_eq!(check(&end, "Check 0").status, CheckStatus::Skipped);
    let prompts = prompts.lock().unwrap();
    assert_eq!(prompts.len(), 3);
    assert!(prompts[1].contains("Processes (pid") && prompts[1].contains("sleep 600"));
    assert!(
        !prompts[1].contains("\"look\": Otto shows"),
        "it looked already"
    );
    let before = prompts[2].split("\"stopped_before\":").nth(1).unwrap();
    assert!(
        before.starts_with("[{") && before.contains("database"),
        "{before}"
    );
}

#[tokio::test]
async fn a_lead_that_looks_twice_waits_with_the_normal_gap() {
    // Long enough for a second question on a busy machine.
    let (exec, prompts) = scripted(plan(&["sleep 8"]), |_, _| {
        Turn::Reply(says("look", "I still cannot tell"))
    });
    let r = run(exec, json!({})).await;
    let end = r.end().await;
    assert_eq!(check(&end, "Check 0").status, CheckStatus::Passed);
    // Each closer look is one more question; without a gap there are dozens.
    let asked = prompts.lock().unwrap().len();
    assert!((2..=9).contains(&asked), "{asked}");
}

#[tokio::test]
async fn in_a_run_that_asks_the_person_the_person_decides() {
    let (exec, prompts) = scripted(plan(&["echo here; sleep 600"]), |_, _| {
        Turn::Fail("not asked")
    });
    let r = run(exec.clone(), json!({"delegate_questions_to_ai": false})).await;
    let snap = r
        .when("a question", |s| s.run.waits.iter().any(|w| w.asks_person))
        .await;
    let wait = &snap.run.waits[0];
    assert!(
        exec.notes
            .lock()
            .unwrap()
            .iter()
            .any(|n| n.contains("sleep 600") && n.contains("keep waiting"))
    );
    let answer = |word| FlowWaitAnswer {
        word,
        reason: "I know this one".into(),
        how: String::new(),
        look_again_minutes: None,
        by: "u".into(),
        at: Utc::now(),
        elapsed_secs: 0,
        last_line: String::new(),
    };
    r.svc
        .answer_wait(&r.id, &wait.id, answer(WaitWord::Without))
        .await
        .unwrap();
    let twice = r
        .svc
        .answer_wait(&r.id, &wait.id, answer(WaitWord::Wait))
        .await;
    assert!(matches!(twice, Err(Error::Conflict(_))));
    let end = r.end().await;
    assert_eq!(check(&end, "Check 0").decision.as_ref().unwrap().by, "u");
    assert!(prompts.lock().unwrap().is_empty());
}

/// Every budget a turn had is long over and it still gets its report in.
#[tokio::test]
async fn a_turn_longer_than_every_old_limit_finishes() {
    let exec = Scripted::new(|turn, _| match asked(turn) {
        true => Turn::Reply(says("wait", "It thinks")),
        false => Turn::Slow(4_000, json!({"summary": "planned well"})),
    });
    let (svc, _, fs) = setup(exec.clone()).await;
    svc.set_pace(quick());
    let mut plan = step("plan", StepKind::Plan);
    plan.budget_secs = 1;
    let patch = json!({"turn_budgets": {"planner": 1}, "delegate_questions_to_ai": true});
    let id = super::governed::start(&svc, &fs, vec![plan], patch).await;
    let end = until(&svc, &id, RunStatus::Completed).await;
    let turn = end
        .agents
        .iter()
        .find(|a| a.role == AgentRole::Planner)
        .unwrap();
    assert_eq!(turn.status, AgentStatus::Done);
    assert!(turn.active_secs >= 3);
    assert_eq!(end.steps[0].output_summary.as_deref(), Some("planned well"));
    let wait = end
        .run
        .waits
        .iter()
        .find(|w| w.kind == WaitKind::Turn)
        .unwrap();
    assert_eq!(
        (wait.expected_secs, wait.expected_from.as_str()),
        (Some(1), "set for this run")
    );
}

/// The run goes on without a builder's report; what it left is checked.
#[tokio::test]
async fn a_silent_builder_is_ended_by_the_lead_and_its_work_kept() {
    let exec = Scripted::new(|turn, _| match turn.role {
        _ if asked(turn) => Turn::Reply(says("without", "It wrote the file and went silent")),
        AgentRole::Planner => Turn::Reply(plan(&["grep -q partial a.txt"])),
        AgentRole::Implementer => {
            std::fs::write(turn.cwd.join("a.txt"), "partial change\n").unwrap();
            Turn::UntilStopped
        }
        AgentRole::Skeptic => Turn::Reply(pass_all(turn)),
        _ => Turn::Reply(json!({"summary": "done"})),
    });
    let r = run(exec, json!({})).await;
    let end = r.end().await;
    assert_eq!(
        landed(r.fs.path().join("repo/a.txt")).unwrap(),
        "partial change\n"
    );
    assert_eq!(end.tasks.len(), 1, "no follow-up task because of time");
    assert_eq!(end.tasks[0].status, TaskStatus::Done);
    assert_eq!(check(&end, "Check 0").status, CheckStatus::Passed);
    let builder = end
        .agents
        .iter()
        .find(|a| a.role == AgentRole::Implementer)
        .unwrap();
    assert_eq!(builder.status, AgentStatus::Cancelled);
}

/// A worker's hanging command: the worker goes on in its conversation.
#[tokio::test]
async fn a_command_a_worker_waits_for_is_stopped_and_the_worker_told() {
    let exec = Scripted::new(|turn, _| match turn.role {
        _ if asked(turn) => {
            let mut again = says("again", "The suite hangs on one test");
            again["how"] = json!("run only pkg/a with -v");
            Turn::Reply(again)
        }
        _ if turn.prompt.contains("run only pkg/a with -v") => {
            assert!(turn.thread.is_some() && turn.prompt.contains("go test ./..."));
            Turn::Reply(json!({"summary": "planned"}))
        }
        _ => Turn::UntilStopped,
    });
    *exec.open.lock().unwrap() = Some(OpenWork {
        tool: None,
        what: "go test ./...".into(),
        output: Some("ok pkg/b\n".into()),
        since: Utc::now() - chrono::Duration::minutes(3),
    });
    let (svc, _, fs) = setup(exec.clone()).await;
    svc.set_pace(quick());
    let patch = json!({"delegate_questions_to_ai": true});
    let id = super::governed::start(&svc, &fs, vec![step("plan", StepKind::Plan)], patch).await;
    let end = until(&svc, &id, RunStatus::Completed).await;
    assert_eq!(end.steps[0].output_summary.as_deref(), Some("planned"));
    let wait = &end.run.waits[0];
    assert_eq!(
        (wait.kind, wait.what.as_str()),
        (WaitKind::Tool, "go test ./...")
    );
    assert_eq!(wait.answers[0].last_line, "ok pkg/b");
}

/// Near the end of its budget the run says so once; at it the run pauses, and
/// Resume gives it as much again.
#[tokio::test]
async fn near_its_budget_the_run_says_so_and_at_it_pauses_with_everything_saved() {
    let (exec, _) = scripted(plan(&["sleep 5", "true"]), |_, _| {
        Turn::Reply(says("wait", "fine"))
    });
    let r = run(
        exec.clone(),
        json!({"run_budget_secs": 5, "max_worktrees": 1, "max_parallel_agents": 1}),
    )
    .await;
    let near = |notes: &Mutex<Vec<String>>| {
        notes
            .lock()
            .unwrap()
            .iter()
            .filter(|n| n.contains("left. At the end"))
            .count()
    };
    let parked = settled(&r.svc, &r.id, &ENDS).await;
    assert_eq!(
        parked.run.status,
        RunStatus::Paused,
        "{:?}",
        parked.run.error_message
    );
    assert_eq!(near(&exec.notes), 1);
    assert!(
        parked.run.plan_changes.is_empty(),
        "one task that has not started has no order"
    );
    r.control(ControlAction::Resume).await;
    // The five seconds of the check fit into what one Resume gives, or into
    // a few on a busy machine.
    let mut end = settled(&r.svc, &r.id, &ENDS).await;
    for _ in 0..20 {
        if end.run.status == RunStatus::Paused {
            r.control(ControlAction::Resume).await;
            end = settled(&r.svc, &r.id, &ENDS).await;
        }
    }
    assert_eq!(
        end.run.status,
        RunStatus::Completed,
        "{:?}",
        end.run.error_message
    );
    assert!(end.checks.iter().all(|c| c.status == CheckStatus::Passed));
}

#[tokio::test]
async fn near_its_budget_the_lead_orders_the_tasks_that_have_not_started() {
    let (exec, _) = scripted(plan(&["sleep 5", "true", "true"]), |_, _| {
        Turn::Reply(says("wait", "fine"))
    });
    let r = run(
        exec,
        json!({"run_budget_secs": 5, "max_worktrees": 1, "max_parallel_agents": 1}),
    )
    .await;
    let parked = settled(&r.svc, &r.id, &ENDS).await;
    assert_eq!(parked.run.status, RunStatus::Paused);
    if parked
        .tasks
        .iter()
        .filter(|t| t.status == TaskStatus::Pending)
        .count()
        > 1
    {
        assert_eq!(parked.run.plan_changes[0].asked_by, ["Otto"]);
    }
}

/// Nobody set a budget: past the time its depth lets expect the run says so
/// once, the lead decides what comes first, and nothing pauses.
#[tokio::test]
async fn past_its_expected_time_a_run_without_a_budget_goes_on() {
    let (exec, _) = scripted(plan(&["sleep 4", "true"]), |_, _| {
        Turn::Reply(says("wait", "fine"))
    });
    let r = run(
        exec.clone(),
        json!({"max_worktrees": 1, "max_parallel_agents": 1}),
    )
    .await;
    let late = r.svc.store.change(&r.id, |snap, _| {
        snap.run.metrics.wall_secs = 3 * 3600;
        snap.run.metrics.tokens_out = 90_000_000;
        Ok(())
    });
    late.await.unwrap();
    let end = settled(&r.svc, &r.id, &ENDS).await;
    let m = &end.run.metrics;
    assert_eq!(
        end.run.status,
        RunStatus::Completed,
        "{:?}",
        end.run.error_message
    );
    assert_eq!((m.budget_hits, m.budget_near), (0, 0));
    assert_eq!((m.expected_secs, m.expected_passed), (Some(3 * 3600), true));
    let notes = exec.notes.lock().unwrap();
    let told = notes
        .iter()
        .filter(|n| n.contains("than the 180 min expected"));
    assert_eq!(told.count(), 1, "{notes:?}");
}

#[tokio::test]
async fn a_run_without_a_budget_has_none() {
    let (exec, _) = scripted(plan(&["sleep 3"]), |_, _| Turn::Reply(says("wait", "fine")));
    let r = run(exec, json!({"run_budget_secs": 0, "run_budget_tokens": 0})).await;
    let end = r.end().await;
    assert_eq!(end.run.metrics.budget_hits, 0);
    assert_eq!(end.run.metrics.budget_near, 0);
}
