//! Checks of the whole change verified while other repositories are still built.
use super::check_runner::TestHost;
use super::early_review::{finding, judged};
use super::planner_repos::{ASKS, Runs, by, folders, repos_at, started, text};
use super::*;
use crate::service::StartBy;

/// The mock, whose turns that build `web` wait until `release` has a permit.
struct Held {
    inner: Arc<Runs>,
    release: tokio::sync::Semaphore,
}

#[async_trait]
impl FlowAgentExecutor for Held {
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
        if turn.role == AgentRole::Implementer && turn.prompt.contains("Change web") {
            self.release.acquire().await.unwrap().forget();
        }
        self.inner.execute(turn, progress, cancel).await
    }
}

struct Run {
    svc: Arc<FlowsService>,
    id: Id,
    exec: Arc<Held>,
    /// One line for each time a check's command ran.
    log: PathBuf,
    _fs: tempfile::TempDir,
}

/// Two tasks in `api` and a held one in `web`. Each of `checks` is a title,
/// a command that first logs the title, and the tasks it is linked to. A fixer
/// writes "fixed" to every `a.txt` it finds.
async fn run(checks: &[(&str, &str, &[usize])]) -> Run {
    run_asking(checks, false).await
}

/// [`run`], whose first task asks for more in `web` when `asks`.
async fn run_asking(checks: &[(&str, &str, &[usize])], asks: bool) -> Run {
    let steps = vec![
        step("tasks", StepKind::TaskList),
        step("implement", StepKind::Implement),
        step("verify", StepKind::VerifyGate),
        step("summary", StepKind::FinalSummary),
    ];
    run_in(steps, checks, asks).await
}

/// [`run_asking`] in `steps`. A lens that reads `api` first finds a.txt wrong.
async fn run_in(steps: Vec<FlowStepSpec>, checks: &[(&str, &str, &[usize])], asks: bool) -> Run {
    let paths = Arc::new(Mutex::new(Vec::<PathBuf>::new()));
    let (known, log) = (paths.clone(), Arc::new(Mutex::new(PathBuf::new())));
    let at = log.clone();
    let checks: Vec<(String, String, Vec<usize>)> = (checks.iter())
        .map(|(t, c, on)| (t.to_string(), c.to_string(), on.to_vec()))
        .collect();
    let inner = Runs::new(move |turn, _| {
        if turn.label.ends_with(ASKS) {
            let web = text(&known.lock().unwrap()[1]);
            return json!({"summary": "Both", "repos": [{"path": web, "reason": "It shows them"}]});
        }
        if turn.prompt.contains("PLAN CHANGE, DECIDE ONLY") {
            return json!({"summary": "more there", "change": {"tasks": [
                {"title": "Change web b.txt", "description": "do it", "repo": "web", "owned_files": ["web/b.txt"]}]}});
        }
        match turn.role {
            AgentRole::Planner => {
                let log = at.lock().unwrap().display().to_string();
                let list: Vec<_> = (checks.iter())
                    .map(|(title, command, _)| {
                        let (cd, rest) = command.split_once(" && ").unwrap();
                        // Only one plain command names the folder it is about.
                        let command = match title.starts_with("plain") {
                            true => command.clone(),
                            false => format!("{cd} && echo {title} >> '{log}' && {rest}"),
                        };
                        json!({"title": title, "kind": "command", "priority": "high", "command": command})
                    })
                    .collect();
                let on = |task: usize| -> Vec<usize> {
                    (checks.iter().enumerate())
                        .filter(|(_, (_, _, on))| on.contains(&task))
                        .map(|(i, _)| i)
                        .collect()
                };
                let task = |n: usize, repo: &str, file: &str| {
                    json!({"title": format!("Change {repo} {file}"), "description": "do it", "repo": repo,
                        "owned_files": [format!("{repo}/{file}")], "checks": on(n)})
                };
                json!({"goal": "g", "checklist": list,
                    "tasks": [task(0, "api", "a.txt"), task(1, "api", "b.txt"), task(2, "web", "a.txt")]})
            }
            AgentRole::Implementer | AgentRole::Fixer => {
                let word = match turn.role {
                    AgentRole::Fixer => "fixed\n",
                    _ => "worker change\n",
                };
                for repo in folders(&turn.cwd) {
                    for file in ["a.txt", "b.txt"] {
                        let named = turn.prompt.contains(&format!("Change {repo} {file}"));
                        if named || (turn.role == AgentRole::Fixer && file == "a.txt") {
                            std::fs::write(turn.cwd.join(&repo).join(file), word).unwrap();
                        }
                    }
                }
                if asks && turn.prompt.contains("Change api a.txt") {
                    let web = text(&known.lock().unwrap()[1]);
                    return json!({"summary": "built", "plan_change": {"reason": "It has another list",
                        "repos": [{"path": web, "reason": "r", "work": "the other list"}]}});
                }
                json!({"summary": "built"})
            }
            AgentRole::LensReviewer if turn.label.ends_with("lens-1-correctness-api") => {
                json!({"summary": "read", "findings": [finding("api/a.txt")]})
            }
            AgentRole::Skeptic => judged(turn),
            _ => json!({"summary": "done"}),
        }
    });
    let exec = Arc::new(Held {
        inner,
        release: tokio::sync::Semaphore::new(0),
    });
    let (svc, _, fs) = setup(exec.clone()).await;
    svc.set_check_host(Arc::new(TestHost));
    let repos = repos_at(fs.path(), &["code/api", "other/web"]).await;
    paths.lock().unwrap().clone_from(&repos);
    let file = fs.path().join("ran.log");
    log.lock().unwrap().clone_from(&file);
    let by: StartBy = by(&repos);
    let config = json!({"checks_run_by_daemon": true, "max_worktrees": 3, "max_parallel_agents": 3, "review_lenses": ["correctness"]});
    let id = started(&svc, &repos[0], steps, config, by).await;
    Run {
        svc,
        id,
        exec,
        log: file,
        _fs: fs,
    }
}

impl Run {
    async fn when(&self, what: &str, seen: impl Fn(&FlowRunSnapshot) -> bool) -> FlowRunSnapshot {
        for _ in 0..1_000 {
            let snap = self.svc.snapshot(&self.id).await.unwrap();
            // Until the plan is there, it has no checks to look at.
            if !snap.checks.is_empty() && seen(&snap) {
                return snap;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        let snap = self.svc.snapshot(&self.id).await.unwrap();
        panic!(
            "never: {what}\n{:#?}\n{:#?}",
            snap.run.error_message, snap.checks
        );
    }

    /// Lets `web` be built, then the run's end.
    async fn end(&self) -> FlowRunSnapshot {
        self.exec.release.add_permits(10);
        until(&self.svc, &self.id, RunStatus::Completed).await
    }

    /// How often the command of check `title` ran.
    fn ran(&self, title: &str) -> usize {
        let log = std::fs::read_to_string(&self.log).unwrap_or_default();
        log.lines().filter(|l| *l == title).count()
    }
}

fn check<'a>(snap: &'a FlowRunSnapshot, title: &str) -> &'a ThreadFlowCheck {
    snap.checks.iter().find(|c| c.title == title).unwrap()
}

fn building(snap: &FlowRunSnapshot) -> bool {
    (snap.tasks.iter()).any(|t| t.title == "Change web a.txt" && t.status == TaskStatus::InProgress)
}

#[tokio::test]
async fn a_finished_repositorys_checks_are_verified_while_another_is_built() {
    let r = run(&[
        (
            "shared",
            "cd api && grep -q worker a.txt && grep -q worker b.txt",
            &[0, 1],
        ),
        ("suite", "cd api && grep -q worker b.txt", &[]),
        (
            "both",
            "cd api && grep -q worker a.txt ../web/a.txt",
            &[0, 2],
        ),
        ("web", "cd web && grep -q worker a.txt", &[]),
    ])
    .await;
    let mid = r
        .when("api is verified", |s| {
            check(s, "shared").status == CheckStatus::Passed
                && check(s, "suite").status == CheckStatus::Passed
        })
        .await;
    assert!(building(&mid), "web is still being built");
    assert_eq!(rounds(check(&mid, "shared")), [(1, true)]);
    for waits in ["both", "web"] {
        assert_eq!(check(&mid, waits).status, CheckStatus::Pending, "{waits}");
        assert_eq!(r.ran(waits), 0, "{waits} needs web");
    }
    let end = r.end().await;
    assert!(end.checks.iter().all(|c| c.status == CheckStatus::Passed));
    // Nothing in api changed since: Verify does not run them again.
    for (title, tasks) in [("shared", 2), ("suite", 0), ("both", 2), ("web", 0)] {
        assert_eq!(rounds(check(&end, title)), [(1, true)], "{title}");
        assert_eq!(check(&end, title).task_ids.len(), tasks, "{title}");
        assert_eq!(r.ran(title), 1, "{title}");
    }
}

#[tokio::test]
async fn a_repository_that_changed_after_its_early_pass_is_verified_again() {
    let r = run(&[("shared", "cd api && grep -q worker a.txt", &[0, 1])]).await;
    r.when("api is verified", |s| {
        check(s, "shared").status == CheckStatus::Passed
    })
    .await;
    let api = r.svc.worktrees.join(&r.id).join("integration/api");
    std::fs::write(api.join("b.txt"), "somebody else\n").unwrap();
    let end = r.end().await;
    let shared = check(&end, "shared");
    assert_eq!(rounds(shared), [(1, true), (2, true)]);
    assert_eq!(shared.status, CheckStatus::Passed);
    assert_eq!(r.ran("shared"), 2);
}

#[tokio::test]
async fn an_early_failure_shows_during_build_and_goes_straight_to_its_fix() {
    let r = run(&[("shared", "cd api && grep -q fixed a.txt", &[0, 1])]).await;
    let mid = r
        .when("the failure shows", |s| {
            check(s, "shared").status == CheckStatus::Failed
        })
        .await;
    assert!(building(&mid), "web is still being built");
    let end = r.end().await;
    let shared = check(&end, "shared");
    // Not run again before the fix, which has all its rounds.
    assert_eq!(rounds(shared), [(1, false), (2, true)]);
    assert_eq!((shared.status, shared.attempts), (CheckStatus::Passed, 2));
    let fixes = (end.tasks.iter()).filter(|t| t.title.starts_with("Fix the failing checks"));
    assert_eq!(fixes.count(), 1);
}

#[tokio::test]
async fn a_request_about_one_repository_does_not_hold_the_checks_of_another() {
    let r = run_asking(
        &[("shared", "cd api && grep -q worker b.txt", &[0, 1])],
        true,
    )
    .await;
    let mid = r
        .when("api is verified", |s| {
            check(s, "shared").status == CheckStatus::Passed
        })
        .await;
    assert!(building(&mid), "web is still being built");
    let change = mid.run.plan_changes.last().unwrap();
    assert_eq!(change.status, PlanChangeStatus::Requested, "{change:?}");
    let end = r.end().await;
    assert_eq!(end.tasks.len(), 4);
    assert!(end.tasks.iter().all(|t| t.status == TaskStatus::Done));
    assert_eq!(r.ran("shared"), 1);
}

#[tokio::test]
async fn a_fix_in_one_repository_does_not_run_the_suite_of_another_again() {
    // What it prints tells its failure from the one on the starting tree.
    let web = "cd web && awk '!/fixed/ {print; bad = 1} END {exit bad}' a.txt";
    let r = run(&[("suite", "cd api && true", &[]), ("plain web", web, &[])]).await;
    let end = r.end().await;
    for title in ["suite", "plain web"] {
        assert_eq!(check(&end, title).status, CheckStatus::Passed, "{title}");
    }
    let fixes = (end.tasks.iter()).filter(|t| t.title.starts_with("Fix the failing checks"));
    assert_eq!(fixes.count(), 1);
    // The tree of the run is another one now, the one of api is not.
    assert_eq!(r.ran("suite"), 1);
    let last = check(&end, "suite").evidence.last().unwrap();
    assert!(last.passed && last.round > 1, "{last:?}");
    assert!(last.summary.contains("earlier"), "{}", last.summary);
}

/// The suite of a finished repository waits for its review, and then runs once,
/// on what the review's fix left; the other repository is still built.
#[tokio::test]
async fn a_suite_runs_once_after_the_review_of_its_repository() {
    let steps = vec![
        step("tasks", StepKind::TaskList),
        step("implement", StepKind::Implement),
        step("verify", StepKind::VerifyGate),
        step("fix", StepKind::FixLoop),
    ];
    let suite = ("suite", "cd api && grep -q . a.txt", &[][..]);
    let r = run_in(steps, &[suite], false).await;
    let mid = r
        .when("the suite passed", |s| {
            check(s, "suite").status == CheckStatus::Passed
        })
        .await;
    assert!(building(&mid), "web is still being built");
    assert_eq!(mid.findings[0].status, FindingStatus::Fixed);
    let end = r.end().await;
    assert_eq!(check(&end, "suite").status, CheckStatus::Passed);
    assert_eq!(r.ran("suite"), 1);
}
