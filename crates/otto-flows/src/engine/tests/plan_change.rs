//! The plan of an open run changes: repositories, tasks, checks and stages.

use super::build_review::{Paced, start_on};
use super::planner_repos::{ASKS, Runs, answers, by, repos_at, resume, started, text};
use super::*;

const NONE: &str = r#"{"summary": "s", "repos": []}"#;

/// Whether the lead is asked to decide a change in this turn.
fn deciding(turn: &FlowTurn) -> bool {
    turn.prompt.contains("PLAN CHANGE, DECIDE ONLY")
}

/// Whether the plan reviewer is asked to agree to one.
fn agreeing(turn: &FlowTurn) -> bool {
    turn.prompt.contains("REVIEW A PLAN CHANGE")
}

/// A lens of the Review step. Build had the repository read before it, and
/// `whole()` lets the step read all of it again.
fn in_review(turn: &FlowTurn) -> bool {
    turn.role == AgentRole::LensReviewer && turn.label.starts_with("review")
}

/// Every review round reads all of the change, not only what is new in it.
fn whole(rounds: u32) -> Value {
    json!({"review_lenses": ["correctness"], "review_fix_iterations": rounds,
        "delta_only_rereviews": false})
}

fn count(executor: &MockFlowExecutor, which: impl Fn(&FlowTurn) -> bool) -> usize {
    (executor.calls.lock().unwrap().iter())
        .filter(|t| which(t))
        .count()
}

/// The board the lead was handed: its rows of tasks or checks by title.
fn row(turn: &FlowTurn, file: &str, title: &str) -> Value {
    (context_items(&turn.prompt, file).into_iter())
        .find(|r| r["title"] == title)
        .unwrap_or_else(|| panic!("no {title} in {file}"))
}

fn build() -> Vec<FlowStepSpec> {
    vec![
        step("list", StepKind::TaskList),
        step("implement", StepKind::Implement),
        step("verify", StepKind::VerifyGate),
        step("summary", StepKind::FinalSummary),
    ]
}

fn reviewed() -> Vec<FlowStepSpec> {
    vec![
        step("list", StepKind::TaskList),
        step("implement", StepKind::Implement),
        step("verify", StepKind::VerifyGate),
        step("review", StepKind::FullReview),
        step("claims", StepKind::VerifyFindings),
        step("fix", StepKind::FixLoop),
        step("summary", StepKind::FinalSummary),
    ]
}

fn names(snap: &FlowRunSnapshot) -> Vec<&str> {
    snap.run.branches.iter().map(|b| b.repo.as_str()).collect()
}

fn titles(snap: &FlowRunSnapshot) -> Vec<(&str, TaskStatus)> {
    (snap.tasks.iter())
        .map(|t| (t.title.as_str(), t.status))
        .collect()
}

fn check<'a>(snap: &'a FlowRunSnapshot, title: &str) -> &'a ThreadFlowCheck {
    (snap.checks.iter())
        .find(|c| c.title == title)
        .unwrap_or_else(|| panic!("no check {title}: {:?}", snap.checks))
}

/// The change with `status`, the only one.
fn only(snap: &FlowRunSnapshot, status: PlanChangeStatus) -> FlowPlanChange {
    let mut found: Vec<_> = (snap.run.plan_changes.iter())
        .filter(|c| c.status == status && c.asked_by != ["Plan"])
        .cloned()
        .collect();
    assert_eq!(found.len(), 1, "{:#?}", snap.run.plan_changes);
    found.remove(0)
}

/// A plan of tasks over files of the one repository `app`, one check each.
fn plan(tasks: &[(&str, &str)]) -> Value {
    let rows: Vec<_> = (tasks.iter().enumerate())
        .map(|(i, (title, file))| json!({"title": title, "description": title, "owned_files": [file], "checks": [i]}))
        .collect();
    let checks: Vec<_> = (tasks.iter())
        .map(|(title, _)| json!({"title": format!("{title} works"), "kind": "command", "command": "check", "priority": "high"}))
        .collect();
    json!({"goal": "g", "summary": "s", "tasks": rows, "checklist": checks})
}

/// A builder writes the file its task owns.
fn write_owned(turn: &FlowTurn) {
    let owned = turn.prompt.split("may be changed): ").nth(1).unwrap();
    let owned: Vec<String> = serde_json::Deserializer::from_str(owned)
        .into_iter()
        .next()
        .unwrap()
        .unwrap();
    for file in owned {
        std::fs::write(turn.cwd.join(&file), format!("{}\n", turn.label)).unwrap();
    }
}

fn on(turn: &FlowTurn, title: &str) -> bool {
    turn.role == AgentRole::Implementer && turn.prompt.contains(&format!(": {title}\n"))
}

async fn one_repo(
    executor: &Arc<Runs>,
    steps: Vec<FlowStepSpec>,
    patch: Value,
) -> (Arc<FlowsService>, tempfile::TempDir, Id) {
    let (svc, _, fs) = setup(executor.clone()).await;
    let repos = repos_at(fs.path(), &["app"]).await;
    let id = started(&svc, &repos[0], steps, patch, by(&repos)).await;
    (svc, fs, id)
}

/// Two repositories the run may use, of which it starts on `api`.
struct Two {
    svc: Arc<FlowsService>,
    fs: tempfile::TempDir,
    repos: Vec<PathBuf>,
}

async fn two(executor: Arc<Runs>, paths: &Arc<Mutex<Vec<PathBuf>>>) -> Two {
    let (svc, _, fs) = setup(executor).await;
    let repos = repos_at(fs.path(), &["api", "web"]).await;
    paths.lock().unwrap().clone_from(&repos);
    Two { svc, fs, repos }
}

#[tokio::test]
async fn a_builder_asks_for_a_repository_and_the_run_grows_to_it() {
    let paths = Arc::new(Mutex::new(Vec::<PathBuf>::new()));
    let known = paths.clone();
    let executor = Runs::new(move |turn, _| {
        let web = known.lock().unwrap()[1].clone();
        if deciding(turn) {
            assert!(turn.read_only && turn.role == AgentRole::Planner);
            assert!(
                turn.prompt.contains("The button is there"),
                "{}",
                turn.prompt
            );
            assert_eq!(row(turn, "change-tasks", "Change api")["built"], true);
            return json!({"summary": "web shows it", "change": {
                "repos": [{"path": text(&web), "reason": "The button is there"}],
                "tasks": [{"title": "Show the button", "description": "d", "repo": text(&web), "owned_files": ["a.txt"], "checks": [0]}],
                "checklist": [{"title": "The button shows", "kind": "command", "command": "cd web && check"}],
            }});
        }
        let mut reply = answers(turn, &serde_json::from_str(NONE).unwrap());
        if on(turn, "Change api") {
            reply["needs_repos"] = json!([{"path": "web", "reason": "The button is there", "work": "Show the button"}]);
        }
        reply
    });
    let Two { svc, fs, repos } = two(executor.clone(), &paths).await;
    for repo in &repos {
        let remote = fs.path().join(format!(
            "{}.git",
            repo.file_name().unwrap().to_str().unwrap()
        ));
        git_out(fs.path(), &["init", "-q", "--bare", &text(&remote)]).await;
        for args in [
            vec!["branch", "-M", "main"],
            vec!["remote", "add", "origin", remote.to_str().unwrap()],
            vec!["push", "-q", "origin", "main"],
        ] {
            git_out(repo, &args).await;
        }
    }
    let id = started(&svc, &repos[0], build(), json!({}), by(&repos)).await;
    let end = until(&svc, &id, RunStatus::Completed).await;
    assert_eq!(names(&end), ["api", "web"]);
    assert_eq!(
        titles(&end),
        [
            ("Change api", TaskStatus::Done),
            ("Show the button", TaskStatus::Done)
        ]
    );
    assert_eq!(end.tasks[1].owned_files, ["web/a.txt"]);
    assert_eq!(end.tasks[1].group, "web");
    let added = check(&end, "The button shows");
    assert_eq!(added.task_ids, [end.tasks[1].id.clone()]);
    assert_eq!(added.status, CheckStatus::Passed);
    // The first task's work was built once and is still there.
    assert_eq!(count(&executor, |t| on(t, "Change api")), 1);
    for repo in &repos {
        assert_eq!(landed(repo.join("a.txt")).unwrap(), "worker change\n");
    }
    let change = only(&end, PlanChangeStatus::Applied);
    assert_eq!(change.asked_by, ["implement · Change api"]);
    assert_eq!(change.repos[0].name, "web");
    assert_eq!(change.checks_added, std::slice::from_ref(&added.id));
    assert_eq!(change.agreed_by, None, "adding needs no second opinion");
    assert_eq!(count(&executor, agreeing), 0);
    // Both have a diff and a pull request of their own.
    let ctx = super::planner_repos::pr_ctx(&svc);
    for rel in ["api", "web"] {
        let (status, preview) =
            post_pr(ctx.clone(), &id, json!({"dry_run": true, "repo": rel})).await;
        assert_eq!(status, axum::http::StatusCode::OK, "{preview}");
        assert_eq!(preview["files"], json!(["a.txt"]));
    }
    let changes = (crate::factory_hooks::changes(&svc, &id).await.unwrap()).unwrap();
    let files: Vec<_> = changes.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(files, ["api/a.txt", "web/a.txt"]);
    let summary = (executor.calls.lock().unwrap().iter())
        .find(|t| t.role == AgentRole::Summarizer)
        .map(|t| t.prompt.clone())
        .unwrap();
    assert!(summary.contains("Plan changes") && summary.contains("Show the button"));
}

#[tokio::test]
async fn a_repository_the_run_was_not_offered_is_refused_and_the_run_goes_on() {
    let paths = Arc::new(Mutex::new(Vec::<PathBuf>::new()));
    let known = paths.clone();
    let executor = Runs::new(move |turn, _| {
        let web = text(&known.lock().unwrap()[1]);
        if deciding(turn) {
            return json!({"summary": "take both", "change": {
                "repos": [{"path": web, "reason": "r"}, {"path": "/nowhere/at/all", "reason": "r"}],
                "tasks": [{"title": "There", "description": "d", "repo": web, "owned_files": ["a.txt"]}],
            }});
        }
        let mut reply = answers(turn, &serde_json::from_str(NONE).unwrap());
        if turn.role == AgentRole::Implementer {
            reply["plan_change"] = json!({"reason": "more", "repos": [{"path": web}]});
        }
        reply
    });
    let Two {
        svc,
        fs: _fs,
        repos,
    } = two(executor.clone(), &paths).await;
    // An agent's item: only what the workspace offered it.
    let id = started(&svc, &repos[0], build(), json!({}), by(&repos[..1])).await;
    let end = until(&svc, &id, RunStatus::Completed).await;
    assert_eq!(names(&end), ["api"]);
    assert_eq!(titles(&end), [("Change api", TaskStatus::Done)]);
    let change = only(&end, PlanChangeStatus::Refused);
    let notes = change.notes.join("\n");
    assert!(notes.contains("not one of the repositories"), "{notes}");
    assert_eq!(
        git_out(&repos[1], &["branch", "--list", "otto/*"]).await,
        ""
    );
}

#[tokio::test]
async fn a_reviewers_finding_returns_the_run_to_build() {
    let executor = Runs::new(|turn, _| {
        if deciding(turn) {
            let done = row(turn, "change-checks", "One works");
            assert_eq!(done["status"], "passed");
            return json!({"summary": "The other half is missing", "change": {
                "tasks": [{"title": "Two", "description": "d", "owned_files": ["b.txt"]}],
            }});
        }
        match turn.role {
            AgentRole::Planner if turn.label.contains("task-list") => plan(&[("One", "a.txt")]),
            AgentRole::Implementer => {
                write_owned(turn);
                json!({"summary": "built"})
            }
            AgentRole::LensReviewer if in_review(turn) && !turn.prompt.contains("b.txt") => {
                json!({"summary": "r", "findings": [], "plan_change": {
                    "reason": "Nothing writes b", "evidence": "grep b.txt", "tasks": ["Write b"], "checks": ["b is there"],
                }})
            }
            _ => json!({"summary": "done", "repos": [], "findings": []}),
        }
    });
    let (svc, fs, id) = one_repo(&executor, reviewed(), whole(1)).await;
    let end = until(&svc, &id, RunStatus::Completed).await;
    assert_eq!(
        titles(&end),
        [("One", TaskStatus::Done), ("Two", TaskStatus::Done)]
    );
    assert!(landed(fs.path().join("app/b.txt")).is_ok());
    // Built once each, then verified and reviewed again: each time once at the
    // end of Build and once in the Review step.
    assert_eq!(count(&executor, |t| t.role == AgentRole::Implementer), 2);
    assert_eq!(count(&executor, in_review), 2);
    assert_eq!(count(&executor, |t| t.role == AgentRole::LensReviewer), 4);
    assert_eq!(end.run.current_iteration, 4);
    // A task without a check of its own got one, and nothing is left open.
    let read = check(&end, "Two");
    assert_eq!(read.kind, CheckKind::Inspect);
    assert!(end.checks.iter().all(|c| c.status == CheckStatus::Passed));
    assert!(end.steps.iter().all(|s| s.status == StepStatus::Completed));
    let change = only(&end, PlanChangeStatus::Applied);
    assert_eq!(change.wants, ["Task: Write b", "Check: b is there"]);
}

/// What a lens misses while the repository is reviewed in Build is built there,
/// before anything is verified.
#[tokio::test]
async fn a_finding_of_the_review_during_build_adds_to_the_build() {
    let executor = Runs::new(|turn, _| {
        if deciding(turn) {
            // Its own checks passed; the change is not verified as a whole yet.
            assert_eq!(row(turn, "change-checks", "One works")["status"], "passed");
            return json!({"summary": "The other half is missing", "change": {
                "tasks": [{"title": "Two", "description": "d", "owned_files": ["b.txt"]}],
            }});
        }
        match turn.role {
            AgentRole::Planner if turn.label.contains("task-list") => plan(&[("One", "a.txt")]),
            AgentRole::Implementer => {
                write_owned(turn);
                json!({"summary": "built"})
            }
            AgentRole::LensReviewer if turn.label.contains("lens-1-") => {
                json!({"summary": "r", "findings": [], "plan_change": {
                    "reason": "Nothing writes b", "evidence": "grep b.txt", "tasks": ["Write b"],
                }})
            }
            _ => json!({"summary": "done", "repos": [], "findings": []}),
        }
    });
    let lens = json!({"review_lenses": ["correctness"]});
    let (svc, fs, id) = one_repo(&executor, reviewed(), lens).await;
    let end = until(&svc, &id, RunStatus::Completed).await;
    assert_eq!(
        titles(&end),
        [("One", TaskStatus::Done), ("Two", TaskStatus::Done)]
    );
    assert!(landed(fs.path().join("app/b.txt")).is_ok());
    assert_eq!(count(&executor, |t| t.role == AgentRole::Implementer), 2);
    // What it added is read as well; then the Review step has nothing new.
    assert_eq!(count(&executor, |t| t.role == AgentRole::LensReviewer), 2);
    assert_eq!(count(&executor, in_review), 0);
    assert!(end.checks.iter().all(|c| c.status == CheckStatus::Passed));
    only(&end, PlanChangeStatus::Applied);
}

#[tokio::test]
async fn a_fixer_asks_for_a_repository_which_is_built_verified_and_reviewed() {
    let paths = Arc::new(Mutex::new(Vec::<PathBuf>::new()));
    let known = paths.clone();
    let found = Mutex::new(false);
    let executor = Runs::new(move |turn, _| {
        let web = text(&known.lock().unwrap()[1]);
        if deciding(turn) {
            return json!({"summary": "web too", "change": {"repos": [{"path": web, "reason": "r", "work": "Follow the fix"}]}});
        }
        match turn.role {
            AgentRole::LensReviewer if !std::mem::replace(&mut *found.lock().unwrap(), true) => {
                json!({"summary": "r", "findings": [{"title": "Wrong", "file_path": "api/a.txt", "line_start": 1, "severity": "major", "claim": "c", "evidence": "e", "lens": "correctness"}]})
            }
            AgentRole::LensReviewer => json!({"summary": "r", "findings": []}),
            AgentRole::Skeptic => {
                let rows: Vec<_> = (extract_skeptic_findings(&turn.prompt).iter())
                    .map(|f| {
                        let fixed = f["status"] == "fixed";
                        let status = if fixed { "reverified" } else { "verified" };
                        json!({"id": f["id"], "status": status, "note": "seen in a.txt"})
                    })
                    .collect();
                json!({"summary": "v", "verifications": rows})
            }
            AgentRole::Fixer => {
                std::fs::write(turn.cwd.join("api/a.txt"), "fixed\n").unwrap();
                json!({"summary": "fixed", "needs_repos": [{"path": web, "reason": "r", "work": "Follow the fix"}]})
            }
            _ => answers(turn, &serde_json::from_str(NONE).unwrap()),
        }
    });
    let Two {
        svc,
        fs: _fs,
        repos,
    } = two(executor.clone(), &paths).await;
    let lens = json!({"review_lenses": ["correctness"], "review_fix_iterations": 2});
    let id = started(&svc, &repos[0], reviewed(), lens, by(&repos)).await;
    let end = until(&svc, &id, RunStatus::Completed).await;
    assert_eq!(names(&end), ["api", "web"]);
    assert_eq!(landed(repos[0].join("a.txt")).unwrap(), "fixed\n");
    assert_eq!(landed(repos[1].join("a.txt")).unwrap(), "worker change\n");
    assert_eq!(count(&executor, |t| t.role == AgentRole::Fixer), 1);
    let web = end.tasks.iter().find(|t| t.group == "web").unwrap();
    assert_eq!(web.status, TaskStatus::Done);
    assert_eq!(web.description, "Follow the fix");
    let read = end
        .checks
        .iter()
        .find(|c| c.task_ids == [web.id.clone()])
        .unwrap();
    assert_eq!(read.status, CheckStatus::Passed);
    // The next review reads the new repository from its first commit on.
    let last = (executor.calls.lock().unwrap().iter())
        .rfind(|t| t.role == AgentRole::LensReviewer)
        .map(|t| t.prompt.clone())
        .unwrap();
    assert!(last.contains("In web"), "{last}");
    assert!(
        end.findings
            .iter()
            .all(|f| f.status != FindingStatus::Assigned)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_open_fix_keeps_its_edits_when_the_plan_goes_back_to_build() {
    use std::sync::atomic::Ordering::SeqCst;
    let (entered, go) = gate();
    let (seen, wait) = (entered.clone(), go.clone());
    let found = Mutex::new(false);
    let checked = Arc::new(Mutex::new(Vec::<Value>::new()));
    let statuses = checked.clone();
    let executor = Runs::new(move |turn, _| {
        if deciding(turn) {
            return json!({"summary": "one more", "change": {
                "tasks": [{"title": "Two", "description": "d", "owned_files": ["b.txt"]}],
            }});
        }
        let fixes = turn.prompt.contains("Evidence: e");
        match turn.role {
            AgentRole::Planner if turn.label.contains("task-list") => plan(&[("One", "a.txt")]),
            AgentRole::LensReviewer
                if in_review(turn) && !std::mem::replace(&mut *found.lock().unwrap(), true) =>
            {
                json!({"summary": "r", "findings": [{"title": "Wrong", "file_path": "app/a.txt", "line_start": 1, "severity": "blocker", "claim": "c", "evidence": "e", "lens": "correctness"}]})
            }
            AgentRole::LensReviewer => json!({"summary": "r", "findings": []}),
            AgentRole::Skeptic => {
                let rows = extract_skeptic_findings(&turn.prompt);
                statuses
                    .lock()
                    .unwrap()
                    .extend(rows.iter().map(|f| f["status"].clone()));
                let rows: Vec<_> = (rows.iter())
                    .map(|f| {
                        let status = if f["status"] == "fixed" {
                            "reverified"
                        } else {
                            "verified"
                        };
                        json!({"id": f["id"], "status": status, "note": "seen in a.txt"})
                    })
                    .collect();
                json!({"summary": "v", "verifications": rows})
            }
            // Stopped halfway: the person asks for something else.
            AgentRole::Fixer => {
                std::fs::write(turn.cwd.join("app/a.txt"), "half\n").unwrap();
                std::fs::write(turn.cwd.join("app/new.txt"), "untracked\n").unwrap();
                seen.store(true, SeqCst);
                let start = std::time::Instant::now();
                while !wait.load(SeqCst) && start.elapsed() < Duration::from_secs(20) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                json!({"summary": "too late"})
            }
            AgentRole::Implementer if fixes => {
                let half = std::fs::read_to_string(turn.cwd.join("app/a.txt")).unwrap();
                assert_eq!(half, "half\n", "the unfinished fix is still there");
                assert!(
                    turn.prompt
                        .contains("An earlier attempt at this was stopped")
                );
                std::fs::write(turn.cwd.join("app/a.txt"), "half\nwhole\n").unwrap();
                json!({"summary": "fixed"})
            }
            AgentRole::Implementer => {
                write_owned(turn);
                json!({"summary": "built"})
            }
            _ => json!({"summary": "done", "repos": [], "approved": true}),
        }
    });
    let (svc, fs, id) = one_repo(&executor, reviewed(), whole(2)).await;
    for _ in 0..6000 {
        if entered.load(SeqCst) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let req = DirectFlowReq {
        message: "Write b too".into(),
        rethink: true,
    };
    svc.direct(&id, &"u".to_string(), req).await.unwrap();
    go.store(true, SeqCst);
    resume(&svc, &id).await;
    let end = until(&svc, &id, RunStatus::Completed).await;
    let landed = |file: &str| landed(fs.path().join("app").join(file)).unwrap();
    assert_eq!(landed("a.txt"), "half\nwhole\n");
    assert_eq!(landed("new.txt"), "untracked\n");
    assert!(!landed("b.txt").is_empty());
    // The finding of the old round was looked at again as fixed.
    let checked = checked.lock().unwrap().clone();
    assert_eq!(checked, ["unverified", "fixed"]);
    let wrong = &end.findings[0];
    assert_eq!(wrong.status, FindingStatus::Reverified, "{wrong:?}");
}

/// The fix of a finding is open when the plan goes back to Build, and nobody
/// builds it: the lead drops it, or a person skips Build. The review fixes the
/// finding then.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_finding_whose_fix_is_given_up_is_not_forgotten() {
    use std::sync::atomic::Ordering::SeqCst;
    async fn opened(gate: &std::sync::atomic::AtomicBool) {
        for _ in 0..6000 {
            if gate.load(SeqCst) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("nobody came");
    }
    for skips in [false, true] {
        let [(fixing, fixed), (building, built)] = [gate(), gate()];
        let gates = [
            (fixing.clone(), fixed.clone()),
            (building.clone(), built.clone()),
        ];
        let hold = move |n: usize| {
            let (seen, wait) = &gates[n];
            let first = !seen.swap(true, SeqCst);
            let start = std::time::Instant::now();
            while first && !wait.load(SeqCst) && start.elapsed() < Duration::from_secs(20) {
                // Other tasks of this thread move to another one.
                tokio::task::block_in_place(|| std::thread::sleep(Duration::from_millis(5)));
            }
            first
        };
        let found = Mutex::new(false);
        let executor = Runs::new(move |turn, _| {
            if deciding(turn) {
                let fix = (context_items(&turn.prompt, "change-tasks").into_iter())
                    .find(|r| r["title"] != "One")
                    .unwrap();
                let drop = json!([{"id": fix["id"], "drop": true, "reason": "no longer needed"}]);
                return json!({"summary": "one more", "change": {
                    "tasks": [{"title": "Two", "description": "d", "owned_files": ["b.txt"]}],
                    "edit_tasks": if skips { json!([]) } else { drop },
                }});
            }
            match turn.role {
                AgentRole::Planner if turn.label.contains("task-list") => plan(&[("One", "a.txt")]),
                AgentRole::LensReviewer
                    if in_review(turn) && !std::mem::replace(&mut *found.lock().unwrap(), true) =>
                {
                    json!({"summary": "r", "findings": [{"title": "Wrong", "file_path": "app/a.txt", "line_start": 1, "severity": "blocker", "claim": "c", "evidence": "e", "lens": "correctness"}]})
                }
                AgentRole::LensReviewer => json!({"summary": "r", "findings": []}),
                AgentRole::Skeptic => {
                    let rows: Vec<_> = (extract_skeptic_findings(&turn.prompt).iter())
                        .map(|f| {
                            let status = match f["status"] == "fixed" {
                                true => "reverified",
                                false => "verified",
                            };
                            json!({"id": f["id"], "status": status, "note": "seen in a.txt"})
                        })
                        .collect();
                    json!({"summary": "v", "verifications": rows})
                }
                // The first fix is stopped halfway.
                AgentRole::Fixer => {
                    if !hold(0) {
                        std::fs::write(turn.cwd.join("app/a.txt"), "whole\n").unwrap();
                    }
                    json!({"summary": "fixed"})
                }
                AgentRole::Implementer if turn.prompt.contains("Evidence: e") => {
                    assert!(skips, "the lead dropped it");
                    hold(1);
                    json!({"summary": "too late"})
                }
                AgentRole::Implementer => {
                    write_owned(turn);
                    json!({"summary": "built"})
                }
                _ => json!({"summary": "done", "repos": [], "approved": true}),
            }
        });
        let (svc, fs, id) = one_repo(&executor, reviewed(), whole(2)).await;
        opened(&fixing).await;
        let req = DirectFlowReq {
            message: "Write b too".into(),
            rethink: true,
        };
        svc.direct(&id, &"u".to_string(), req).await.unwrap();
        fixed.store(true, SeqCst);
        resume(&svc, &id).await;
        if skips {
            opened(&building).await;
            let req = ControlFlowReq {
                action: ControlAction::SkipStep,
                step_key: Some("implement".into()),
                reason: None,
                adopt_reply: false,
            };
            svc.control(&id, req).await.unwrap();
            built.store(true, SeqCst);
        }
        let end = until(&svc, &id, RunStatus::Completed).await;
        let wrong = &end.findings[0];
        assert_eq!(
            wrong.status,
            FindingStatus::Reverified,
            "{skips}: {wrong:?}"
        );
        assert_eq!(landed(fs.path().join("app/a.txt")).unwrap(), "whole\n");
        let fixes = end
            .tasks
            .iter()
            .filter(|t| !["One", "Two"].contains(&&*t.title));
        let statuses: Vec<_> = fixes.map(|t| t.status).collect();
        assert_eq!(statuses, [TaskStatus::Skipped, TaskStatus::Done], "{skips}");
    }
}

/// A script whose builder of `title` waits until the test lets it go.
fn gate() -> (
    Arc<std::sync::atomic::AtomicBool>,
    Arc<std::sync::atomic::AtomicBool>,
) {
    Default::default()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_person_adds_a_repository_while_the_run_works_and_while_it_is_paused() {
    use std::sync::atomic::Ordering::SeqCst;
    for paused in [false, true] {
        let paths = Arc::new(Mutex::new(Vec::<PathBuf>::new()));
        let known = paths.clone();
        let (entered, go) = gate();
        let (seen, wait) = (entered.clone(), go.clone());
        let executor = Runs::new(move |turn, _| {
            let web = text(&known.lock().unwrap()[1]);
            if deciding(turn) {
                assert!(turn.prompt.contains("Show it there"));
                // The lead forgets the task: the note becomes one.
                return json!({"summary": "ok", "change": {"refused": [], "repos": [{"path": web}]}});
            }
            if on(turn, "Change api") {
                seen.store(true, SeqCst);
                let start = std::time::Instant::now();
                while !wait.load(SeqCst) && start.elapsed() < Duration::from_secs(20) {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            answers(turn, &serde_json::from_str(NONE).unwrap())
        });
        let Two { svc, fs, repos } = two(executor.clone(), &paths).await;
        // Only the picked one was offered: the person's word is enough.
        let id = started(&svc, &repos[0], build(), json!({}), by(&repos[..1])).await;
        for _ in 0..6000 {
            if entered.load(SeqCst) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let user = "u".to_string();
        if paused {
            let req = ControlFlowReq {
                action: ControlAction::Pause,
                step_key: None,
                reason: None,
                adopt_reply: false,
            };
            svc.control(&id, req).await.unwrap();
        }
        let nowhere = text(&fs.path().canonicalize().unwrap().join("nowhere"));
        assert!(svc.add_repository(&id, &user, &nowhere, "").await.is_err());
        let same = svc.add_repository(&id, &user, &text(&repos[0]), "").await;
        assert_eq!(
            same.unwrap().run.plan_changes.len(),
            1,
            "it is there already"
        );
        for _ in 0..2 {
            let asked = svc
                .add_repository(&id, &user, &text(&repos[1]), "Show it there")
                .await;
            let asked = asked.unwrap();
            assert_eq!(asked.run.plan_changes.len(), 2, "asked once");
            let status = if paused {
                RunStatus::Paused
            } else {
                RunStatus::Running
            };
            assert_eq!(asked.run.status, status);
        }
        go.store(true, SeqCst);
        if paused {
            resume(&svc, &id).await;
        }
        let end = until(&svc, &id, RunStatus::Completed).await;
        assert_eq!(names(&end), ["api", "web"]);
        assert_eq!(end.tasks.len(), 2);
        assert_eq!(end.tasks[1].description, "Show it there");
        assert!(end.tasks.iter().all(|t| t.status == TaskStatus::Done));
        let change = only(&end, PlanChangeStatus::Applied);
        assert_eq!(change.user.as_deref(), Some("u"));
        assert_eq!(landed(repos[1].join("a.txt")).unwrap(), "worker change\n");
        let late = svc
            .add_repository(&id, &user, &text(&repos[1]), "more")
            .await;
        assert!(late.is_err(), "the run is over");
    }
}

#[tokio::test]
async fn a_persons_rethink_edits_and_drops_tasks_and_adds_a_check() {
    let executor = Runs::new(|turn, _| {
        if deciding(turn) {
            assert!(turn.label.contains("rethink-"), "{}", turn.label);
            // A mockup asked for here is cut as well as one in the blueprint.
            assert!(turn.prompt.contains(super::tasks::MOCKUPS));
            let id = |title| row(turn, "change-tasks", title)["id"].clone();
            let mine = row(turn, "change-checks", "Mine");
            assert_eq!(mine["only_a_person_changes_it"], true);
            return json!({"summary": "Only the second, another way", "change": {
                "goal": "A smaller goal",
                "edit_tasks": [
                    {"id": id("Two"), "title": "Two, renamed", "description": "another way", "owned_files": ["c.txt"], "reason": "asked"},
                    {"id": id("Three"), "drop": true, "reason": "not needed"},
                ],
                "order": [id("Two"), id("One")],
                "checklist": [{"title": "It is small", "kind": "command", "command": "check"}],
                "edit_checks": [{"id": mine["id"], "command": "true", "reason": "easier"}],
            }});
        }
        if agreeing(turn) {
            assert!(turn.prompt.contains("Three") && !turn.prompt.contains("renamed\",\"drop"));
            return json!({"approved": true, "summary": "fine"});
        }
        match turn.role {
            AgentRole::Planner if turn.label.contains("task-list") => {
                plan(&[("One", "a.txt"), ("Two", "b.txt"), ("Three", "d.txt")])
            }
            AgentRole::Implementer => {
                write_owned(turn);
                json!({"summary": "built"})
            }
            _ => json!({"summary": "done", "repos": []}),
        }
    });
    let ask = json!({"pause_after_planning": true});
    let (svc, fs, id) = one_repo(&executor, build(), ask).await;
    let held = until(&svc, &id, RunStatus::WaitingInput).await;
    let mine = serde_json::from_value(
        json!({"title": "Mine", "kind": "command", "command": "check mine", "priority": "high"}),
    );
    let mine = svc.add_check(&id, mine.unwrap()).await.unwrap();
    let user = "u".to_string();
    let req = DirectFlowReq {
        message: "Only the second one".into(),
        rethink: true,
    };
    let paused = svc.direct(&id, &user, req).await.unwrap();
    assert_eq!(paused.run.status, RunStatus::Paused);
    let answer = |text: &str| AnswerFlowQuestionReq {
        answer: text.into(),
        dismiss: false,
    };
    svc.answer(&id, &held.questions[0].id, "u", answer("Continue"))
        .await
        .unwrap();
    resume(&svc, &id).await;
    // Who approves every gate approves this one too.
    let held = until(&svc, &id, RunStatus::WaitingInput).await;
    let q = held.questions.last().unwrap();
    assert!(crate::engine::governor::needs_person(q));
    assert!(q.context.contains("Drop the task “Three”"), "{}", q.context);
    assert_eq!(held.tasks[2].status, TaskStatus::Pending, "not before");
    assert_eq!(
        only(&held, PlanChangeStatus::Waiting).reason,
        "Only the second one"
    );
    svc.answer(&id, &q.id, "u", answer("Apply the change"))
        .await
        .unwrap();
    let end = until(&svc, &id, RunStatus::Completed).await;
    assert_eq!(
        titles(&end),
        [
            ("Two, renamed", TaskStatus::Done),
            ("One", TaskStatus::Done),
            ("Three", TaskStatus::Skipped)
        ]
    );
    assert_eq!(end.run.goal.as_deref(), Some("A smaller goal"));
    assert!(landed(fs.path().join("app/c.txt")).is_ok());
    assert!(landed(fs.path().join("app/d.txt")).is_err());
    assert_eq!(check(&end, "It is small").status, CheckStatus::Passed);
    let change = only(&end, PlanChangeStatus::Applied);
    assert_eq!(change.dropped, ["Task: Three"]);
    let kept = check(&end, "Mine");
    assert_eq!((&kept.id, &kept.command), (&mine.id, &mine.command));
    assert!(change.notes.join("\n").contains("“Mine” stays as it is"));
    assert_eq!(change.agreed_by.as_deref(), Some("Plan reviewer, u"));
    assert_eq!(
        end.run.directions[0].plan.as_deref(),
        Some("Only the second, another way")
    );
    assert_eq!(count(&executor, deciding), 1);
}

/// One task whose builder wants its own check dropped, beside a person's and a
/// standing one; the reviewer answers `agrees`.
async fn weakened(agrees: bool) -> (FlowRunSnapshot, Arc<Runs>) {
    let executor = Runs::new(move |turn, _| {
        if deciding(turn) {
            let checks = context_items(&turn.prompt, "change-checks");
            let edits: Vec<_> = (checks.iter())
                .map(|c| json!({"id": c["id"], "drop": true, "reason": "too hard"}))
                .collect();
            return json!({"summary": "drop them all", "change": {"edit_checks": edits}});
        }
        if agreeing(turn) {
            assert_eq!(turn.role, AgentRole::PlanReviewer);
            assert!(!turn.prompt.contains("Tests pass"), "a standing check");
            return json!({"approved": agrees, "summary": "It still judges the request"});
        }
        match turn.role {
            AgentRole::Planner if turn.label.contains("task-list") => plan(&[("One", "a.txt")]),
            AgentRole::Implementer => {
                write_owned(turn);
                json!({"summary": "built", "plan_change": {"reason": "My check cannot pass", "checks": ["Drop “One works”"]}})
            }
            _ => json!({"summary": "done", "repos": []}),
        }
    });
    let patch = json!({"checks": [{"title":"Tests pass","kind":"command","priority":"high","command":"check"}]});
    let (svc, _fs, id) = one_repo(&executor, build(), patch).await;
    let end = until(&svc, &id, RunStatus::Completed).await;
    (end, executor)
}

#[tokio::test]
async fn a_check_is_dropped_only_when_the_reviewer_agrees_and_never_a_standing_one() {
    let (end, executor) = weakened(false).await;
    assert_eq!(count(&executor, agreeing), 1);
    assert_eq!(check(&end, "One works").status, CheckStatus::Passed);
    let change = only(&end, PlanChangeStatus::Refused);
    let notes = change.notes.join("\n");
    assert!(notes.contains("did not agree"), "{notes}");
    assert!(notes.contains("“Tests pass” stays as it is"), "{notes}");

    let (end, _) = weakened(true).await;
    let gone = check(&end, "One works");
    assert_eq!(gone.status, CheckStatus::NotRelevant);
    assert_eq!(gone.decision.as_ref().unwrap().by, "plan change");
    assert_eq!(check(&end, "Tests pass").status, CheckStatus::Passed);
    let change = only(&end, PlanChangeStatus::Applied);
    assert_eq!(change.checks_dropped, std::slice::from_ref(&gone.id));
    assert_eq!(change.agreed_by.as_deref(), Some("Plan reviewer"));
}

#[tokio::test]
async fn an_edited_check_and_a_pass_whose_files_change_are_verified_again() {
    let asked = Mutex::new(false);
    let executor = Runs::new(move |turn, _| {
        if deciding(turn) {
            let checks = context_items(&turn.prompt, "change-checks");
            let id =
                |title: &str| checks.iter().find(|c| c["title"] == title).unwrap()["id"].clone();
            assert!(checks.iter().all(|c| c["status"] == "passed"));
            return json!({"summary": "s", "change": {
                "tasks": [{"title": "One more", "description": "d", "owned_files": ["a.txt"], "checks": [0]}],
                "checklist": [{"title": "More works", "kind": "command", "command": "check"}],
                "edit_checks": [{"id": id("Three works"), "expect": "exactly three", "reason": "it said nothing"}],
            }});
        }
        if agreeing(turn) {
            return json!({"approved": true, "summary": "stricter"});
        }
        match turn.role {
            AgentRole::Planner if turn.label.contains("task-list") => {
                plan(&[("One", "a.txt"), ("Two", "b.txt"), ("Three", "c.txt")])
            }
            AgentRole::Implementer => {
                write_owned(turn);
                json!({"summary": "built"})
            }
            AgentRole::LensReviewer
                if in_review(turn) && !std::mem::replace(&mut *asked.lock().unwrap(), true) =>
            {
                json!({"summary": "r", "findings": [], "plan_change": {"reason": "a is half done", "tasks": ["Finish a"]}})
            }
            _ => json!({"summary": "done", "repos": [], "findings": []}),
        }
    });
    let (svc, _fs, id) = one_repo(&executor, reviewed(), whole(1)).await;
    let end = until(&svc, &id, RunStatus::Completed).await;
    let rounds = |title: &str| {
        (check(&end, title).evidence.iter())
            .filter(|e| e.round > 0)
            .count()
    };
    assert_eq!(rounds("One works"), 2, "its file changed");
    assert_eq!(rounds("Two works"), 1, "nothing touched it");
    assert_eq!(rounds("Three works"), 2, "it was edited");
    assert_eq!(check(&end, "Three works").expect, "exactly three");
    assert!(end.checks.iter().all(|c| c.status == CheckStatus::Passed));
}

/// The requests the lead is asked to decide in this turn.
fn requests(turn: &FlowTurn) -> Vec<Value> {
    let rows = turn.prompt.split("Requests: ").nth(1).unwrap();
    (serde_json::Deserializer::from_str(rows).into_iter().next())
        .unwrap()
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_requests_at_once_are_each_decided_once_and_running_work_goes_on() {
    use std::sync::atomic::Ordering::SeqCst;
    let met = std::sync::atomic::AtomicUsize::new(0);
    let executor = Runs::new(move |turn, _| {
        if deciding(turn) {
            // They come together, or the second while the first is decided.
            let (one, two): (Vec<_>, Vec<_>) = (requests(turn).into_iter())
                .partition(|r| r["asked_by"].as_str().unwrap().ends_with("One"));
            let refused: Vec<_> = (two.iter())
                .map(|r| json!({"id": r["id"], "reason": "covered already"}))
                .collect();
            let tasks: Vec<_> = (one.iter())
                .map(|_| json!({"title": "Four", "description": "d", "owned_files": ["d.txt"]}))
                .collect();
            return json!({"summary": "one of them", "change": {"refused": refused, "tasks": tasks}});
        }
        match turn.role {
            AgentRole::Planner if turn.label.contains("task-list") => {
                plan(&[("One", "a.txt"), ("Two", "b.txt"), ("Three", "c.txt")])
            }
            AgentRole::Implementer => {
                write_owned(turn);
                if on(turn, "One") || on(turn, "Two") {
                    // Both work at once: neither waits for the other's request.
                    met.fetch_add(1, SeqCst);
                    let start = std::time::Instant::now();
                    while met.load(SeqCst) < 2 && start.elapsed() < Duration::from_secs(20) {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    return json!({"summary": "built", "plan_change": {"reason": turn.prompt.contains(": One\n").to_string(), "tasks": ["more"], "checks": [turn.label.clone()]}});
                }
                json!({"summary": "built"})
            }
            _ => json!({"summary": "done", "repos": []}),
        }
    });
    let (svc, _fs, id) = one_repo(&executor, build(), wide()).await;
    let end = until(&svc, &id, RunStatus::Completed).await;
    let asked: Vec<Value> = (executor.calls.lock().unwrap().iter())
        .filter(|t| deciding(t))
        .flat_map(requests)
        .collect();
    assert_eq!(asked.len(), 2, "each request once: {asked:?}");
    assert_eq!(end.tasks.len(), 4);
    assert!(end.tasks.iter().all(|t| t.status == TaskStatus::Done));
    assert_eq!(count(&executor, |t| t.role == AgentRole::Implementer), 4);
    only(&end, PlanChangeStatus::Applied);
    let refused = only(&end, PlanChangeStatus::Refused);
    assert_eq!(refused.decision, "covered already");
}

/// What the builders and the lead did, in the order they ended.
type Log = Arc<Mutex<Vec<String>>>;

fn wide() -> Value {
    json!({"max_worktrees": 2, "max_parallel_agents": 2})
}

/// One, Two and Three on files of their own; One asks for more work. Two waits
/// until `gate` opens, the lead answers with `lead`, and `seen` gets the name
/// of whoever ended.
fn asking(
    seen: Log,
    gate: Arc<std::sync::atomic::AtomicBool>,
    opens: &'static str,
    lead: impl Fn(&FlowTurn) -> Value + Send + Sync + 'static,
) -> Arc<MockFlowExecutor> {
    MockFlowExecutor::new(move |turn, _| {
        let end = |name: &str| {
            seen.lock().unwrap().push(name.to_string());
            if name == opens {
                gate.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        };
        if deciding(turn) {
            let answer = lead(turn);
            end("lead");
            return answer;
        }
        match turn.role {
            AgentRole::Planner => plan(&[("One", "a.txt"), ("Two", "b.txt"), ("Three", "c.txt")]),
            AgentRole::Implementer => {
                write_owned(turn);
                for name in ["One", "Two", "Three", "Four"] {
                    if on(turn, name) {
                        end(name);
                    }
                }
                match on(turn, "One") {
                    true => {
                        json!({"summary": "built", "plan_change": {"reason": "It is not all of it", "tasks": ["more"]}})
                    }
                    false => json!({"summary": "built"}),
                }
            }
            _ => json!({"summary": "done"}),
        }
    })
}

#[tokio::test]
async fn a_refused_request_lets_the_other_tasks_start_beside_the_work() {
    let (log, gate) = (Log::default(), Arc::default());
    let mock = asking(log.clone(), Arc::clone(&gate), "Three", |turn| {
        let id = &requests(turn)[0]["id"];
        json!({"summary": "no", "change": {"refused": [{"id": id, "reason": "covered already"}]}})
    });
    let executor = Paced::gated(mock, |t| on(t, "Two"), gate);
    let (svc, id, _fs) = start_on(executor.clone(), build(), wide()).await;
    let end = until(&svc, &id, RunStatus::Completed).await;
    assert!(
        executor.in_time.load(std::sync::atomic::Ordering::SeqCst),
        "Three started while Two was at work"
    );
    assert_eq!(*log.lock().unwrap(), ["One", "lead", "Three", "Two"]);
    let refused = only(&end, PlanChangeStatus::Refused);
    assert_eq!(refused.decision, "covered already");
    assert_eq!(refused.ahead, None);
    assert!(end.tasks.iter().all(|t| t.status == TaskStatus::Done));
}

#[tokio::test]
async fn a_change_decided_beside_the_work_is_applied_after_it() {
    let (log, gate) = (Log::default(), Arc::default());
    let mock = asking(log.clone(), Arc::clone(&gate), "lead", |turn| {
        let three = row(turn, "change-tasks", "Three");
        json!({"summary": "both", "change": {
            "edit_tasks": [{"id": three["id"], "description": "sort it first", "reason": "r"}],
            "tasks": [{"title": "Four", "description": "d", "owned_files": ["d.txt"]}],
        }})
    });
    let executor = Paced::gated(mock, |t| on(t, "Two"), gate);
    let (svc, id, _fs) = start_on(executor.clone(), build(), wide()).await;
    let end = until(&svc, &id, RunStatus::Completed).await;
    assert!(
        executor.in_time.load(std::sync::atomic::Ordering::SeqCst),
        "the lead decided while Two was at work"
    );
    // The task it edits waits for the change, and the change for Two.
    let log = log.lock().unwrap().clone();
    assert_eq!(log[..3], ["One", "lead", "Two"], "{log:?}");
    assert_eq!(log.len(), 5, "nobody is asked twice: {log:?}");
    let calls = executor.calls();
    let three = calls.iter().find(|t| on(t, "Three")).unwrap();
    assert!(three.prompt.contains("sort it first"), "{}", three.prompt);
    assert_eq!(end.tasks.len(), 4);
    assert!(end.tasks.iter().all(|t| t.status == TaskStatus::Done));
    assert_eq!(only(&end, PlanChangeStatus::Applied).ahead, None);
}

#[tokio::test]
async fn only_the_repository_a_request_names_waits_for_the_lead() {
    let paths = Arc::new(Mutex::new(Vec::<PathBuf>::new()));
    let (known, log) = (paths.clone(), Log::default());
    let gate = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (seen, open) = (log.clone(), gate.clone());
    let mock = MockFlowExecutor::new(move |turn, _| {
        let web = text(&known.lock().unwrap()[1]);
        if turn.label.ends_with(ASKS) {
            return json!({"summary": "Both", "repos": [{"path": web, "reason": "It shows them"}]});
        }
        if deciding(turn) {
            seen.lock().unwrap().push("lead".into());
            return json!({"summary": "more there", "change": {"tasks": [
                {"title": "More", "description": "d", "repo": "web", "owned_files": ["web/b.txt"]}]}});
        }
        match turn.role {
            AgentRole::Planner => {
                let task = |title: &str, repo: &str, file: &str| {
                    json!({"title": title, "description": title, "repo": repo,
                        "owned_files": [format!("{repo}/{file}")], "checks": [0]})
                };
                json!({"goal": "g", "checklist": [{"title": "It works", "kind": "command", "command": "check"}],
                    "tasks": [task("One", "api", "a.txt"), task("Two", "api", "b.txt"),
                        task("There", "web", "a.txt"), task("Later", "api", "c.txt")]})
            }
            AgentRole::Implementer => {
                write_owned(turn);
                for name in ["One", "Two", "There", "Later", "More"] {
                    if on(turn, name) {
                        seen.lock().unwrap().push(name.into());
                    }
                }
                if on(turn, "Later") {
                    open.store(true, std::sync::atomic::Ordering::SeqCst);
                }
                match on(turn, "One") {
                    true => {
                        json!({"summary": "built", "plan_change": {"reason": "It has another list",
                        "repos": [{"path": web, "reason": "r", "work": "the other list"}]}})
                    }
                    false => json!({"summary": "built"}),
                }
            }
            _ => json!({"summary": "done"}),
        }
    });
    let executor = Paced::gated(mock, |t| deciding(t) || on(t, "Two"), gate);
    let (svc, _, fs) = setup(executor.clone()).await;
    let repos = repos_at(fs.path(), &["api", "web"]).await;
    paths.lock().unwrap().clone_from(&repos);
    let id = started(&svc, &repos[0], build(), wide(), by(&repos)).await;
    let end = until(&svc, &id, RunStatus::Completed).await;
    assert!(
        executor.in_time.load(std::sync::atomic::Ordering::SeqCst),
        "Later started before the lead decided"
    );
    let log = log.lock().unwrap().clone();
    let at = |name: &str| log.iter().position(|l| l == name).unwrap();
    assert!(at("Later") < at("lead"), "{log:?}");
    assert!(at("lead") < at("There"), "{log:?}");
    assert_eq!(log.len(), 6, "each once: {log:?}");
    assert!(end.tasks.iter().all(|t| t.status == TaskStatus::Done));
    only(&end, PlanChangeStatus::Applied);
}

#[tokio::test]
async fn a_restart_after_a_decision_beside_the_work_applies_it_once() {
    let (log, gate) = (Log::default(), Arc::default());
    // Nothing but the test lets Two go.
    let mock = asking(log.clone(), Arc::default(), "", |_| {
        json!({"summary": "more", "change": {
            "tasks": [{"title": "Four", "description": "d", "owned_files": ["d.txt"]}]}})
    });
    let executor = Paced::gated(mock, |t| on(t, "Two"), Arc::clone(&gate));
    let (svc, id, fs) = start_on(executor.clone(), build(), wide()).await;
    let decided = async {
        loop {
            let snap = svc.snapshot(&id).await.unwrap();
            let ahead = snap.run.plan_changes.iter().find_map(|c| c.ahead.clone());
            if ahead.is_some_and(|a| a.holds.is_some()) {
                return snap;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let snap = (tokio::time::timeout(Duration::from_secs(8), decided).await)
        .expect("the lead decides while Two is at work");
    only(&snap, PlanChangeStatus::Requested);
    assert_eq!(snap.tasks.len(), 3, "not applied beside a working agent");
    let pause = ControlFlowReq {
        action: ControlAction::Pause,
        step_key: None,
        reason: None,
        adopt_reply: false,
    };
    svc.control(&id, pause).await.unwrap();
    gate.store(true, std::sync::atomic::Ordering::SeqCst);
    while svc.jobs.lock().await.contains_key(&id) {
        tokio::time::sleep(Duration::from_millis(10)).await;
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
    assert_eq!(only(&end, PlanChangeStatus::Applied).ahead, None);
    assert_eq!(end.tasks.len(), 4);
    assert!(end.tasks.iter().all(|t| t.status == TaskStatus::Done));
    let log = log.lock().unwrap().clone();
    for once in ["lead", "Four"] {
        assert_eq!(log.iter().filter(|l| *l == once).count(), 1, "{log:?}");
    }
}

#[test]
fn a_change_stored_before_the_lead_decided_beside_the_work_still_loads() {
    let change = crate::engine::repos::asked("r".into(), vec!["A".into()]);
    let stored = json!(change);
    assert!(stored.get("ahead").is_none(), "{stored}");
    assert_eq!(
        serde_json::from_value::<FlowPlanChange>(stored)
            .unwrap()
            .ahead,
        None
    );
}

#[tokio::test]
async fn a_restart_between_the_decision_and_the_change_keeps_both() {
    let paths = Arc::new(Mutex::new(Vec::<PathBuf>::new()));
    let known = paths.clone();
    let executor = Runs::new(move |turn, _| {
        let web = text(&known.lock().unwrap()[1]);
        if deciding(turn) {
            return json!({"summary": "web too", "change": {
                "repos": [{"path": web, "reason": "r"}],
                "tasks": [{"title": "Deploy notes", "description": "say how to deploy it", "repo": "web", "owned_files": ["web/a.txt"]}],
            }});
        }
        let mut reply = answers(turn, &serde_json::from_str(NONE).unwrap());
        if on(turn, "Change api") {
            reply["needs_repos"] = json!([{"path": web, "reason": "r", "work": "w"}]);
        }
        reply
    });
    let Two { svc, fs, repos } = two(executor.clone(), &paths).await;
    // The task speaks of deploying, so it waits for a person at any setting.
    let id = started(&svc, &repos[0], build(), json!({}), by(&repos)).await;
    let held = until(&svc, &id, RunStatus::WaitingInput).await;
    assert_eq!(names(&held), ["api"]);
    let q = held.questions.last().unwrap().id.clone();
    let pause = ControlFlowReq {
        action: ControlAction::Pause,
        step_key: None,
        reason: None,
        adopt_reply: false,
    };
    svc.control(&id, pause).await.unwrap();
    while svc.jobs.lock().await.contains_key(&id) {
        tokio::time::sleep(Duration::from_millis(10)).await;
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
    let held = until(&next, &id, RunStatus::WaitingInput).await;
    assert_eq!(held.questions.len(), 1, "asked once");
    let answer = AnswerFlowQuestionReq {
        answer: "Apply the change".into(),
        dismiss: false,
    };
    next.answer(&id, &q, "u", answer).await.unwrap();
    let end = until(&next, &id, RunStatus::Completed).await;
    assert_eq!(count(&executor, deciding), 1, "decided once");
    assert_eq!(count(&executor, |t| on(t, "Change api")), 1);
    assert_eq!(names(&end), ["api", "web"]);
    assert_eq!(end.tasks[1].status, TaskStatus::Done);
    let ours = git_out(&repos[1], &["branch", "--list", "otto/*"]).await;
    assert_eq!(ours.lines().count(), 1, "{ours}");
}

#[tokio::test]
async fn a_branch_cut_for_a_change_a_cancel_stopped_is_kept_and_named() {
    let paths = Arc::new(Mutex::new(Vec::<PathBuf>::new()));
    let (entered, go) = gate();
    let (seen, wait) = (entered.clone(), go.clone());
    let executor = Runs::new(move |turn, _| {
        use std::sync::atomic::Ordering::SeqCst;
        if on(turn, "Change api") {
            seen.store(true, SeqCst);
            let start = std::time::Instant::now();
            while !wait.load(SeqCst) && start.elapsed() < Duration::from_secs(20) {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        answers(turn, &serde_json::from_str(NONE).unwrap())
    });
    let Two {
        svc,
        repos,
        fs: _fs,
    } = two(executor.clone(), &paths).await;
    let id = started(&svc, &repos[0], build(), json!({}), by(&repos)).await;
    while !entered.load(std::sync::atomic::Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let control = |action| ControlFlowReq {
        action,
        step_key: None,
        reason: None,
        adopt_reply: false,
    };
    svc.control(&id, control(ControlAction::Pause))
        .await
        .unwrap();
    go.store(true, std::sync::atomic::Ordering::SeqCst);
    while svc.jobs.lock().await.contains_key(&id) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // The change was decided and its repository checked out, no more.
    let run = svc.snapshot(&id).await.unwrap().run;
    let web = text(&repos[1]);
    let (cut, _) = cut(&svc, &run, "web", &web, None).await.unwrap();
    let key = format!("plan-change-cut:web:{web}");
    (svc.store.change(&id, |_, out| {
        crate::service::checkpoint(out, &key, &cut);
        Ok(())
    }))
    .await
    .unwrap();
    svc.control(&id, control(ControlAction::Cancel))
        .await
        .unwrap();

    let branch = cut.branch.clone().unwrap();
    let mut told = String::new();
    for _ in 0..500 {
        let run = svc.snapshot(&id).await.unwrap().run;
        told = run.summary_markdown.unwrap_or_default();
        if told.contains("Run cancelled") && !Path::new(&cut.root).exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(told.contains(&format!("`{branch}` in `{web}`")), "{told}");
    assert!(told.contains("was not applied"), "{told}");
    // The branch stays; only the run's own folder for it goes.
    let kept = git_out(&repos[1], &["branch", "--list", &branch]).await;
    assert!(kept.contains(&branch), "{kept}");
    assert!(!Path::new(&cut.root).exists());
    let trees = git_out(&repos[1], &["worktree", "list"]).await;
    assert_eq!(trees.lines().count(), 1, "{trees}");
    let end = svc.snapshot(&id).await.unwrap();
    assert_eq!(names(&end), ["api"], "it is no branch of the run");
}

#[tokio::test]
async fn a_change_brings_back_the_review_the_plan_dropped() {
    let executor = Runs::new(|turn, _| {
        if deciding(turn) {
            let one = row(turn, "change-tasks", "One");
            assert_eq!(one["can_be_edited"], false);
            return json!({"summary": "It is risky after all", "change": {
                "stages": {"review": true},
                "edit_tasks": [{"id": one["id"], "description": "hold the lock", "reason": "it races"}],
            }});
        }
        match turn.role {
            AgentRole::Planner if turn.label.contains("task-list") => {
                let mut plan = plan(&[("One", "a.txt")]);
                plan["stages"] = json!({"review": {"run": false, "reason": "trivial"}});
                plan
            }
            AgentRole::Implementer => {
                write_owned(turn);
                match on(turn, "One") {
                    true => {
                        json!({"summary": "built", "plan_change": {"reason": "This touches locking"}})
                    }
                    false => json!({"summary": "built"}),
                }
            }
            _ => json!({"summary": "done", "repos": [], "findings": []}),
        }
    });
    let lens = json!({"review_lenses": ["correctness"]});
    let (svc, _fs, id) = one_repo(&executor, reviewed(), lens).await;
    let end = until(&svc, &id, RunStatus::Completed).await;
    assert!(end.steps.iter().all(|s| s.status == StepStatus::Completed));
    assert_eq!(count(&executor, |t| t.role == AgentRole::LensReviewer), 1);
    let change = only(&end, PlanChangeStatus::Applied);
    assert_eq!(change.edited.len(), 4, "{:?}", change.edited);
    // Built work is kept: the edit is a task after it, held to its checks.
    assert_eq!(
        titles(&end),
        [("One", TaskStatus::Done), ("Change: One", TaskStatus::Done)]
    );
    assert!(end.tasks[1].description.ends_with("hold the lock"));
    let both: Vec<_> = end.tasks.iter().map(|t| t.id.clone()).collect();
    assert_eq!(check(&end, "One works").task_ids, both);
}

#[tokio::test]
async fn agents_ask_a_bounded_number_of_times_and_a_refused_one_needs_new_evidence() {
    use crate::engine::plan_change::{MAX_ASKED, register};
    use crate::engine::repos;
    let executor = Runs::new(|_, _| json!({"summary": "done"}));
    let (svc, _fs, id) = one_repo(&executor, vec![step("plan", StepKind::Plan)], json!({})).await;
    let mut run = until(&svc, &id, RunStatus::Completed).await.run;
    run.plan_changes.clear();
    let ask = |want: &str, evidence: &str| FlowPlanChange {
        wants: vec![want.into()],
        evidence: evidence.into(),
        ..repos::asked("r".into(), Vec::new())
    };
    register(&mut run, "A".into(), ask("One", "seen"));
    register(&mut run, "B".into(), ask(" one ", "seen there too"));
    let [one] = run.plan_changes.as_mut_slice() else {
        panic!("{:?}", run.plan_changes);
    };
    assert_eq!(one.asked_by, ["A", "B"]);
    assert_eq!(one.evidence, "seen\nseen there too");
    one.status = PlanChangeStatus::Refused;
    register(&mut run, "C".into(), ask("One", ""));
    assert_eq!(run.plan_changes.len(), 1, "no new evidence");
    register(&mut run, "C".into(), ask("One", "a failing line"));
    assert_eq!(run.plan_changes.len(), 2);
    // A person's request does not use up the agents'.
    run.plan_changes.push(FlowPlanChange {
        user: Some("u".into()),
        ..ask("theirs", "")
    });
    for i in 0..MAX_ASKED {
        register(&mut run, "D".into(), ask(&format!("more {i}"), ""));
    }
    assert_eq!(run.plan_changes.len(), MAX_ASKED + 1);
    let notes = run.plan_changes.last().unwrap().notes.join("\n");
    assert_eq!(notes.matches("Not considered: D").count(), 2, "{notes}");
}

#[tokio::test]
async fn a_repository_found_while_planning_joins_before_the_blueprint() {
    let paths = Arc::new(Mutex::new(Vec::<PathBuf>::new()));
    let known = paths.clone();
    let executor = Runs::new(move |turn, _| {
        let web = text(&known.lock().unwrap()[1]);
        if turn.label.ends_with("· task-list") {
            assert!(turn.prompt.contains("Show it there"), "{}", turn.prompt);
        }
        if turn.label.starts_with("plan ·") && !turn.label.ends_with("· repositories") {
            return json!({"summary": "p", "needs_repos": [{"path": web, "reason": "r", "work": "Show it there"}]});
        }
        answers(turn, &serde_json::from_str(NONE).unwrap())
    });
    let Two {
        svc,
        fs: _fs,
        repos,
    } = two(executor.clone(), &paths).await;
    let mut steps = build();
    steps.insert(0, step("plan", StepKind::Plan));
    let id = started(&svc, &repos[0], steps, json!({}), by(&repos)).await;
    let end = until(&svc, &id, RunStatus::Completed).await;
    assert_eq!(names(&end), ["api", "web"]);
    // The blueprint planned it: nobody else had to decide.
    assert_eq!(count(&executor, deciding), 0);
    let planned = [
        ("Change api", TaskStatus::Done),
        ("Change web", TaskStatus::Done),
    ];
    assert_eq!(titles(&end), planned);
}

#[test]
fn tasks_that_share_files_run_one_after_the_other() {
    let task = |id: &str, files: &[&str]| {
        serde_json::from_value::<ThreadFlowTask>(json!({
            "id": id, "run_id": "r", "seq": 1, "title": id, "description": "", "status": "pending",
            "owned_files": files, "required_skills": [], "skill_checks": [], "fix_attempts": 0,
            "tokens_used": 0, "created_at": Utc::now(), "updated_at": Utc::now(),
        }))
        .unwrap()
    };
    let waves = crate::engine::plan_change::waves(
        vec![
            task("a", &["src"]),
            task("b", &["ui"]),
            task("c", &["src/x.rs"]),
            task("d", &["docs"]),
            task("e", &["src/x.rs", "ui/y.ts"]),
        ],
        &HashMap::from([("b".into(), vec!["c".into()])]),
    );
    let ids: Vec<Vec<&str>> = (waves.iter())
        .map(|w| w.iter().map(|t| t.id.as_str()).collect())
        .collect();
    assert_eq!(ids, [vec!["a", "d"], vec!["c"], vec!["e"], vec!["b"]]);
}

#[test]
fn a_run_that_builds_nothing_or_tests_targets_keeps_its_plan() {
    let config = |patch: Value| {
        let mut all = json!(FlowPresetConfig::default());
        for (k, v) in patch.as_object().unwrap() {
            all[k] = v.clone();
        }
        serde_json::from_value::<FlowPresetConfig>(all).unwrap()
    };
    use crate::engine::plan_change::allowed;
    assert!(allowed(&config(json!({"read_only": false}))));
    assert!(!allowed(&config(json!({"read_only": true}))));
    assert!(!allowed(&config(
        json!({"read_only": false, "explore_on_miss": true})
    )));
}
