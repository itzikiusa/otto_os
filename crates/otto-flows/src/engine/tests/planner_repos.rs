//! A run started on one repository whose plan names the others
//! (`planner_picks_repos`).

use super::*;
use crate::service::{RepoCandidate, StartBy};

/// The mock, whose verifier runs each check's own command and sees it pass.
pub(super) struct Runs(pub(super) Arc<MockFlowExecutor>);

impl Runs {
    pub(super) fn new(
        script: impl Fn(&FlowTurn, usize) -> Value + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self(MockFlowExecutor::new(script)))
    }
}

impl std::ops::Deref for Runs {
    type Target = MockFlowExecutor;
    fn deref(&self) -> &MockFlowExecutor {
        &self.0
    }
}

#[async_trait]
impl FlowAgentExecutor for Runs {
    async fn resolve(&self, ws: &str, role: &FlowRoleAssignment) -> Result<FlowRoleAssignment> {
        self.0.resolve(ws, role).await
    }
    async fn root(&self, run: &ThreadFlowRun) -> Result<Option<Id>> {
        self.0.root(run).await
    }
    async fn execute(
        &self,
        turn: FlowTurn,
        progress: mpsc::UnboundedSender<AgentProgress>,
        cancel: CancelSignal,
    ) -> Result<AgentOutput> {
        let prompt = turn.prompt.clone();
        let mut out = self.0.execute(turn, progress, cancel).await?;
        if prompt.contains("VERIFY THESE CHECKS") {
            let rows = verifier_checks(&prompt);
            let command = |r: &Value| r["command"].as_str().unwrap_or("check").to_string();
            let checks: Vec<_> = (rows.iter())
                .map(|r| json!({"id": r["id"], "passed": true, "command": command(r), "evidence": "a.txt:1 holds it"}))
                .collect();
            out.reply = json!({"summary": "verified", "checks": checks}).to_string();
            let commands: Vec<String> = rows.iter().map(command).collect();
            out.commands = ran(&commands.iter().map(String::as_str).collect::<Vec<_>>());
        }
        Ok(out)
    }
}

pub(super) const ASKS: &str = "· repositories";

/// Repositories in folders of their own, as a person keeps them.
pub(super) async fn repos_at(base: &Path, rels: &[&str]) -> Vec<PathBuf> {
    let base = base.canonicalize().unwrap();
    let mut out = Vec::new();
    for rel in rels {
        let path = base.join(rel);
        fixture_repo(&path).await;
        out.push(path);
    }
    out
}

pub(super) fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn name(path: &Path) -> String {
    path.file_name().unwrap().to_string_lossy().into_owned()
}

/// The repositories (folders with a `.git`) an agent finds in `cwd`.
#[allow(clippy::disallowed_methods)] // one small folder in a test
pub(super) fn folders(cwd: &Path) -> Vec<String> {
    let mut found: Vec<String> = (std::fs::read_dir(cwd).unwrap())
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| p.join(".git").exists())
        .map(|p| name(&p))
        .collect();
    found.sort();
    found
}

/// The repository turn answers `picks`; the plan then gives every repository
/// of the run one task, which writes its `a.txt`.
pub(super) fn answers(turn: &FlowTurn, picks: &Value) -> Value {
    if turn.label.ends_with(ASKS) {
        return picks.clone();
    }
    match turn.role {
        AgentRole::Planner => {
            let tasks: Vec<_> = (folders(&turn.cwd).iter())
                .map(|r| json!({"title": format!("Change {r}"), "description": format!("update {r}"), "repo": r, "owned_files": [format!("{r}/a.txt")], "checks": [0]}))
                .collect();
            json!({"goal": "Orders export", "checklist": [{"title":"It works","kind":"command","command":"check"}], "tasks": tasks})
        }
        AgentRole::Implementer => {
            for r in folders(&turn.cwd) {
                std::fs::write(turn.cwd.join(r).join("a.txt"), "worker change\n").unwrap();
            }
            json!({"summary":"built"})
        }
        _ => json!({"summary":"done"}),
    }
}

pub(super) fn by(candidates: &[PathBuf]) -> StartBy {
    StartBy {
        candidates: Some(
            (candidates.iter())
                .map(|p| RepoCandidate {
                    name: name(p),
                    path: text(p),
                })
                .collect(),
        ),
        ..StartBy::default()
    }
}

fn steps() -> Vec<FlowStepSpec> {
    vec![
        step("list", StepKind::TaskList),
        step("implement", StepKind::Implement),
        step("verify", StepKind::VerifyGate),
        step("summary", StepKind::FinalSummary),
    ]
}

pub(super) async fn started(
    svc: &Arc<FlowsService>,
    repo: &Path,
    steps: Vec<FlowStepSpec>,
    mut patch: Value,
    by: StartBy,
) -> Id {
    if patch.get("planner_picks_repos").is_none() {
        patch["planner_picks_repos"] = json!(true);
    }
    let req = request(repo, steps, patch);
    (svc.start_with("w".into(), "u".into(), req, by)
        .await
        .unwrap())
    .run
    .id
}

pub(super) fn asked(executor: &MockFlowExecutor) -> Vec<FlowTurn> {
    (executor.calls.lock().unwrap().iter())
        .filter(|t| t.label.ends_with(ASKS))
        .cloned()
        .collect()
}

/// What tells a checkout was touched: its HEAD, its branch and its changes.
pub(super) async fn state_of(repo: &Path) -> String {
    format!(
        "{} {} {}",
        git_out(repo, &["rev-parse", "HEAD"]).await,
        git_out(repo, &["rev-parse", "--abbrev-ref", "HEAD"]).await,
        git_out(repo, &["status", "--porcelain"]).await
    )
}

pub(super) fn pr_ctx(svc: &Arc<FlowsService>) -> Arc<PrCtx> {
    Arc::new(PrCtx(
        svc.clone(),
        Arc::new(AnyRole),
        Mutex::default(),
        Default::default(),
    ))
}

#[tokio::test]
async fn the_plan_adds_two_repositories_and_each_works_on_its_own_branch() {
    let fs_paths = Arc::new(Mutex::new(Vec::<PathBuf>::new()));
    let paths = fs_paths.clone();
    let executor = Runs::new(move |turn, _| {
        let paths = paths.lock().unwrap().clone();
        answers(
            turn,
            &json!({"summary": "The export starts in api", "repos": [
                {"path": text(&paths[1]), "reason": "It shows the export button"},
                {"path": text(&paths[2]), "reason": "It stores the orders"},
            ]}),
        )
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let repos = repos_at(fs.path(), &["code/api", "other/web", "shop"]).await;
    fs_paths.lock().unwrap().clone_from(&repos);
    std::fs::create_dir(repos[0].join("ui")).unwrap();
    std::fs::write(repos[0].join("ui/app.ts"), "base\n").unwrap();
    git_out(&repos[0], &["config", "user.name", "Flow Test"]).await;
    git_out(&repos[0], &["config", "user.email", "flow@example.invalid"]).await;
    git_out(&repos[0], &["add", "ui"]).await;
    git_out(&repos[0], &["commit", "-qm", "ui", "--", "ui"]).await;
    let mut before = Vec::new();
    for repo in &repos {
        before.push(state_of(repo).await);
    }
    let id = started(
        &svc,
        &repos[0],
        steps(),
        json!({"max_worktrees":3,"max_parallel_agents":3, "checks": [
            {"title":"Tests pass","kind":"command","priority":"high","command":"cargo test"},
            {"title":"UI builds","kind":"command","priority":"high","command":"cd ui && npm test"},
        ]}),
        by(&repos),
    )
    .await;
    let end = until(&svc, &id, RunStatus::Completed).await;

    // A turn beside all three may commit in each one's repository.
    let all = (executor.calls.lock().unwrap().iter())
        .find(|t| t.cwd.ends_with("integration"))
        .map(|t| t.git_dirs.clone());
    let git_dir = |repo: &PathBuf| repo.join(".git");
    let want = [&repos[0], &repos[2], &repos[1]].map(git_dir);
    assert_eq!(all.as_deref(), Some(&want[..]));
    // One read-only turn on what the run starts from, told what it may choose.
    let turns = asked(&executor);
    assert_eq!(turns.len(), 1);
    assert!(turns[0].read_only);
    assert_eq!(turns[0].role, AgentRole::Planner);
    assert_eq!(turns[0].cwd, svc.worktrees.join(&id).join(READING));
    for repo in &repos {
        assert!(turns[0].prompt.contains(&text(repo)), "{}", turns[0].prompt);
    }
    assert!(end.agents.iter().any(|a| a.label.ends_with(ASKS)));

    // The picked repository first; every one under the run's own folder.
    let names: Vec<_> = end.run.branches.iter().map(|b| b.repo.as_str()).collect();
    assert_eq!(names, ["api", "shop", "web"]);
    let work = svc.worktrees.join(&id).join(INTEGRATION_DIR);
    let turn = (executor.calls.lock().unwrap().iter())
        .find(|t| t.label.ends_with("· task-list"))
        .cloned()
        .unwrap();
    assert_eq!(turn.cwd, work);
    for (branch, checkout) in end
        .run
        .branches
        .iter()
        .zip([&repos[0], &repos[2], &repos[1]])
    {
        assert_eq!(branch.checkout, text(checkout));
        assert_eq!(landed(checkout.join("a.txt")).unwrap(), "worker change\n");
    }
    assert_eq!(end.run.branch, Some(end.run.branches[0].branch.clone()));
    assert_eq!(end.run.branches[0].reason, None);
    assert_eq!(
        end.run.branches[2].reason.as_deref(),
        Some("It shows the export button")
    );
    for (repo, before) in repos.iter().zip(before) {
        assert_eq!(state_of(repo).await, before);
        assert_eq!(
            std::fs::read_to_string(repo.join("a.txt")).unwrap(),
            "base\n"
        );
    }
    let mut groups: Vec<_> = end.tasks.iter().map(|t| t.group.as_str()).collect();
    groups.sort_unstable();
    assert_eq!(groups, ["api", "shop", "web"]);
    assert!(end.tasks.iter().all(|t| t.status == TaskStatus::Done));

    // Standing checks run where they were written for.
    let commands: Vec<_> = (end.checks.iter())
        .filter(|c| c.source == "preset")
        .filter_map(|c| c.command.as_deref())
        .collect();
    assert_eq!(commands, ["cd api && cargo test", "cd api/ui && npm test"]);

    // The choice and its reasons stay with the run.
    let [change] = end.run.plan_changes.as_slice() else {
        panic!("{:?}", end.run.plan_changes);
    };
    assert_eq!(change.status, PlanChangeStatus::Applied);
    assert_eq!(change.reason, "The export starts in api");
    let added: Vec<_> = (change.repos.iter())
        .map(|r| (r.name.as_str(), r.path.clone(), r.reason.as_str()))
        .collect();
    assert_eq!(
        added,
        [
            ("web", text(&repos[1]), "It shows the export button"),
            ("shop", text(&repos[2]), "It stores the orders"),
        ]
    );
}

#[tokio::test]
async fn a_run_whose_plan_adds_nothing_still_works_like_one_repository() {
    let executor =
        Runs::new(|turn, _| answers(turn, &json!({"summary": "Only api changes", "repos": []})));
    let (svc, _, fs) = setup(executor.clone()).await;
    let repos = repos_at(fs.path(), &["code/api", "web"]).await;
    let id = started(&svc, &repos[0], steps(), json!({}), by(&repos)).await;
    let end = until(&svc, &id, RunStatus::Completed).await;
    assert_eq!(asked(&executor).len(), 1);
    let names: Vec<_> = end.run.branches.iter().map(|b| b.repo.as_str()).collect();
    assert_eq!(names, ["api"]);
    assert_eq!(landed(repos[0].join("a.txt")).unwrap(), "worker change\n");
    // The plan's own command, written for the repository, runs in it.
    let planned = end.checks.iter().find(|c| c.source == "plan").unwrap();
    assert_eq!(planned.command.as_deref(), Some("cd api && check"));

    // Nobody has to name the only repository: its diff, pull request and apply.
    let changes = crate::factory_hooks::changes(&svc, &id)
        .await
        .unwrap()
        .unwrap();
    let files: Vec<_> = changes.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(files, ["api/a.txt"]);
    let patch = crate::factory_hooks::file_patch(&changes, "api/a.txt").await;
    assert!(patch.unwrap().unwrap().contains("+worker change"));
    let texts = crate::factory_hooks::end_texts(&changes, &["api/a.txt".into()]).await;
    assert_eq!(texts.unwrap().unwrap()["api/a.txt"], "worker change\n");
    let (status, preview) = post_pr(pr_ctx(&svc), &id, json!({"dry_run":true})).await;
    assert_eq!(status, axum::http::StatusCode::OK, "{preview}");
    assert_eq!(preview["repo"], "api");
    assert_eq!(preview["files"], json!(["a.txt"]));
    let dry = FlowApplyReq {
        dry_run: true,
        repo: None,
    };
    let applied = svc.apply_branch(&id, &dry).await.unwrap();
    assert_eq!(
        (applied.repo.as_str(), applied.checkout),
        ("api", text(&repos[0]))
    );
}

#[tokio::test]
async fn a_repository_nobody_offered_is_left_out_and_noted() {
    let fs_paths = Arc::new(Mutex::new(Vec::<PathBuf>::new()));
    let paths = fs_paths.clone();
    let executor = Runs::new(move |turn, _| {
        let repos: Vec<_> = (paths.lock().unwrap().iter())
            .map(|p| json!({"path": text(p), "reason": "needed"}))
            .collect();
        answers(turn, &json!({"summary": "s", "repos": repos}))
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let repos = repos_at(fs.path(), &["api", "web", "secret", "inside"]).await;
    let base = fs.path().canonicalize().unwrap();
    let empty = base.join("empty");
    std::fs::create_dir(&empty).unwrap();
    git_out(&empty, &["init", "-q"]).await;
    let plain = repos[3].join("src");
    std::fs::create_dir(&plain).unwrap();
    // Offered as a folder of its own, by now a link to one nobody offered.
    let moved = base.join("moved");
    std::os::unix::fs::symlink(&repos[2], &moved).unwrap();
    let gone = base.join("gone");
    *fs_paths.lock().unwrap() = vec![
        repos[2].clone(),
        empty.clone(),
        plain.clone(),
        moved.clone(),
        gone.clone(),
        repos[0].clone(),
        repos[1].clone(),
        repos[1].clone(),
    ];
    let offered = [
        repos[0].clone(),
        repos[1].clone(),
        empty,
        plain,
        moved,
        gone,
    ];
    let id = started(&svc, &repos[0], steps(), json!({}), by(&offered)).await;
    let end = until(&svc, &id, RunStatus::Completed).await;
    let names: Vec<_> = end.run.branches.iter().map(|b| b.repo.as_str()).collect();
    assert_eq!(names, ["api", "web"]);
    let notes = &end.run.plan_changes[0].notes;
    assert_eq!(notes.len(), 5, "{notes:#?}");
    for (note, says) in notes.iter().zip([
        "not one of the repositories",
        "no commit",
        "not the top folder",
        "not the folder it was",
        "is not there",
    ]) {
        assert!(note.contains(says), "{note} / {says}");
    }
    assert_eq!(
        git_out(&repos[2], &["branch", "--list", "otto/*"]).await,
        ""
    );
}

#[tokio::test]
async fn two_repositories_of_the_same_name_get_folders_of_their_own() {
    let fs_paths = Arc::new(Mutex::new(Vec::<PathBuf>::new()));
    let paths = fs_paths.clone();
    let executor = Runs::new(move |turn, _| {
        let repos: Vec<_> = (paths.lock().unwrap().iter())
            .map(|p| json!({"path": text(p), "reason": "needed"}))
            .collect();
        answers(turn, &json!({"summary": "s", "repos": repos}))
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let repos = repos_at(fs.path(), &["one/app", "two/App", "three/my app"]).await;
    *fs_paths.lock().unwrap() = repos[1..].to_vec();
    let id = started(&svc, &repos[0], steps(), json!({}), by(&repos)).await;
    let end = until(&svc, &id, RunStatus::Completed).await;
    let names: Vec<_> = (end.run.branches.iter())
        .map(|b| (b.repo.as_str(), b.checkout.clone()))
        .collect();
    assert_eq!(
        names,
        [
            ("app", text(&repos[0])),
            ("App-2", text(&repos[1])),
            ("my-app", text(&repos[2])),
        ]
    );
}

#[tokio::test]
async fn a_restart_after_the_repository_turn_does_not_ask_again() {
    let fs_paths = Arc::new(Mutex::new(Vec::<PathBuf>::new()));
    let paths = fs_paths.clone();
    let executor = Runs::new(move |turn, _| {
        let web = paths.lock().unwrap()[1].clone();
        answers(
            turn,
            &json!({"summary": "s", "repos": [{"path": text(&web), "reason": "r"}]}),
        )
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let repos = repos_at(fs.path(), &["api", "web"]).await;
    fs_paths.lock().unwrap().clone_from(&repos);
    // Nothing can be checked out under the run's folder yet.
    std::fs::create_dir_all(&svc.worktrees).unwrap();
    let blocked = svc.worktrees.join("run-1");
    std::fs::write(&blocked, "in the way").unwrap();
    let start = StartBy {
        run_id: Some("run-1".into()),
        ..by(&repos)
    };
    let id = started(&svc, &repos[0], steps(), json!({}), start).await;
    for _ in 0..6000 {
        let run = svc.snapshot(&id).await.unwrap().run;
        if matches!(run.status, RunStatus::Failed | RunStatus::Paused) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(asked(&executor).len(), 1);
    // The first daemon is gone before the next one takes the run up.
    while svc.jobs.lock().await.contains_key(&id) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    std::fs::remove_file(&blocked).unwrap();
    let (events, _) = broadcast::channel(512);
    let restarted = FlowsService::with_executor(
        svc.store.pool.clone(),
        events,
        executor.clone(),
        fs.path().join("worktrees"),
    );
    restarted.initialize().await.unwrap();
    resume(&restarted, &id).await;
    let end = until(&restarted, &id, RunStatus::Completed).await;
    assert_eq!(asked(&executor).len(), 1, "asked once");
    assert_eq!(end.run.branches.len(), 2);
    assert_eq!(end.run.plan_changes.len(), 1);
}

pub(super) async fn resume(svc: &Arc<FlowsService>, id: &Id) {
    let req = ControlFlowReq {
        action: ControlAction::Resume,
        step_key: None,
        reason: None,
        adopt_reply: false,
    };
    svc.control(id, req).await.unwrap();
}

#[tokio::test]
async fn a_failed_repository_turn_goes_on_with_the_picked_one_and_says_so() {
    let executor = Runs::new(|turn, _| answers(turn, &json!("I do not know")));
    let (svc, _, fs) = setup(executor.clone()).await;
    let repos = repos_at(fs.path(), &["api", "web"]).await;
    let id = started(&svc, &repos[0], steps(), json!({}), by(&repos)).await;
    let end = until(&svc, &id, RunStatus::Completed).await;
    assert_eq!(end.run.branches.len(), 1);
    assert_eq!(landed(repos[0].join("a.txt")).unwrap(), "worker change\n");
    let change = &end.run.plan_changes[0];
    assert!(change.repos.is_empty());
    assert!(change.notes[0].contains("goes on with api"), "{change:?}");
}

#[tokio::test]
async fn without_the_setting_nothing_is_asked_and_the_layout_is_as_before() {
    let executor = Runs::new(|turn, _| match turn.role {
        AgentRole::Planner => {
            json!({"checklist":[{"title":"It works","kind":"command","command":"check"}],
            "tasks":[{"title":"A","description":"a","owned_files":["a.txt"],"checks":[0]}]})
        }
        AgentRole::Implementer => {
            std::fs::write(turn.cwd.join("a.txt"), "worker change\n").unwrap();
            json!({"summary":"built"})
        }
        _ => json!({"summary":"done"}),
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let repos = repos_at(fs.path(), &["api", "web"]).await;
    let off = json!({"planner_picks_repos": false});
    let id = started(&svc, &repos[0], steps(), off, by(&repos)).await;
    let end = until(&svc, &id, RunStatus::Completed).await;
    assert!(asked(&executor).is_empty());
    assert!(end.run.plan_changes.is_empty());
    assert_eq!(end.run.branches[0].repo, "");
    let saved = svc.store.checkpoint(&id, "repo").await.unwrap().unwrap();
    assert_eq!(
        saved.as_object().unwrap().keys().collect::<Vec<_>>(),
        ["repos"]
    );
    let repo = saved["repos"][""].as_object().unwrap();
    assert!(!repo.contains_key("reason"));
    assert!(repo["root"].as_str().unwrap().ends_with(INTEGRATION_DIR));
    let kept = svc.store.checkpoint(&id, "repo-candidates").await.unwrap();
    assert_eq!(kept, None);
    assert_eq!(end.checks[0].command.as_deref(), Some("check"));
}

#[tokio::test]
async fn each_repository_gets_its_own_pull_request_from_its_real_checkout() {
    let fs_paths = Arc::new(Mutex::new(Vec::<PathBuf>::new()));
    let paths = fs_paths.clone();
    let executor = Runs::new(move |turn, _| {
        let web = paths.lock().unwrap()[1].clone();
        answers(
            turn,
            &json!({"summary": "s", "repos": [{"path": text(&web), "reason": "r"}]}),
        )
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let repos = repos_at(fs.path(), &["code/api", "other/web"]).await;
    fs_paths.lock().unwrap().clone_from(&repos);
    for repo in &repos {
        let remote = fs.path().join(format!("{}.git", name(repo)));
        git_out(fs.path(), &["init", "-q", "--bare", &text(&remote)]).await;
        for args in [
            vec!["config", "user.name", "Flow Test"],
            vec!["config", "user.email", "flow@example.invalid"],
            vec!["branch", "-M", "main"],
            vec!["remote", "add", "origin", remote.to_str().unwrap()],
            vec!["push", "-q", "origin", "main"],
        ] {
            git_out(repo, &args).await;
        }
    }
    let id = started(&svc, &repos[0], steps(), json!({}), by(&repos)).await;
    let end = until(&svc, &id, RunStatus::Completed).await;
    let ctx = pr_ctx(&svc);
    for (rel, repo) in ["api", "web"].iter().zip(&repos) {
        let ask = json!({"dry_run":true,"repo":rel});
        let (status, preview) = post_pr(ctx.clone(), &id, ask).await;
        assert_eq!(status, axum::http::StatusCode::OK, "{preview}");
        assert_eq!(preview["repo"], *rel);
        assert_eq!(preview["repos"], json!(["api", "web"]));
        assert_eq!(preview["files"], json!(["a.txt"]));
        let head = git_out(repo, &["rev-parse", end.run.branch.as_deref().unwrap()]).await;
        assert_eq!(preview["head"], head);
        let (status, pr) = post_pr(ctx.clone(), &id, json!({"repo":rel})).await;
        assert_eq!(status, axum::http::StatusCode::CREATED, "{pr}");
        let remote = fs.path().join(format!("{rel}.git"));
        let range = format!("main..{}", pr["branch"].as_str().unwrap());
        assert_eq!(
            git_out(&remote, &["diff", "--name-only", &range]).await,
            "a.txt"
        );
    }
    let changes = crate::factory_hooks::changes(&svc, &id)
        .await
        .unwrap()
        .unwrap();
    let files: Vec<_> = changes.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(files, ["api/a.txt", "web/a.txt"]);
}

#[tokio::test]
async fn approving_the_plan_shows_its_repositories() {
    let fs_paths = Arc::new(Mutex::new(Vec::<PathBuf>::new()));
    let paths = fs_paths.clone();
    let executor = Runs::new(move |turn, _| {
        let web = paths.lock().unwrap()[1].clone();
        answers(
            turn,
            &json!({"summary": "s", "repos": [{"path": text(&web), "reason": "It shows it"}]}),
        )
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let repos = repos_at(fs.path(), &["api", "web"]).await;
    fs_paths.lock().unwrap().clone_from(&repos);
    let ask = json!({"pause_after_planning": true});
    let id = started(&svc, &repos[0], steps(), ask, by(&repos)).await;
    let held = until(&svc, &id, RunStatus::WaitingInput).await;
    let context = &held.questions[0].context;
    assert!(context.contains("web (It shows it)"), "{context}");
    let list = &held.steps[0];
    let summary = list.output_summary.as_deref().unwrap();
    assert!(summary.contains("web (It shows it)"), "{summary}");
}

#[tokio::test]
async fn stopping_during_the_repository_turn_cuts_nothing() {
    let executor = Arc::new(MockFlowExecutor {
        calls: Mutex::new(Vec::new()),
        hold_call: Some(1),
        auto_verify: true,
        script: Box::new(|turn, _| answers(turn, &json!({"repos": []}))),
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let repos = repos_at(fs.path(), &["api", "web"]).await;
    let id = started(&svc, &repos[0], steps(), json!({}), by(&repos)).await;
    while executor.calls.lock().unwrap().is_empty() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let running = svc.snapshot(&id).await.unwrap();
    assert_eq!(running.steps[0].status, StepStatus::Running);
    let req = ControlFlowReq {
        action: ControlAction::Cancel,
        step_key: None,
        reason: None,
        adopt_reply: false,
    };
    svc.control(&id, req).await.unwrap();
    while svc.jobs.lock().await.contains_key(&id) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!svc.worktrees.join(&id).exists(), "nothing is left to read");
    let end = svc.snapshot(&id).await.unwrap();
    assert_eq!(end.run.status, RunStatus::Cancelled);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(svc.store.checkpoint(&id, "repo").await.unwrap(), None);
    for repo in &repos {
        assert_eq!(git_out(repo, &["branch", "--list", "otto/*"]).await, "");
    }
}

/// Commit `file` on the branch checked out in `repo`.
async fn commit_file(repo: &Path, file: &str) {
    std::fs::write(repo.join(file), "x\n").unwrap();
    git_out(repo, &["add", file]).await;
    let who = ["-c", "user.name=P", "-c", "user.email=p@example.invalid"];
    git_out(
        repo,
        &[&who[..], &["commit", "-qm", file, "--", file]].concat(),
    )
    .await;
}

#[tokio::test]
async fn the_repository_turn_and_every_branch_start_from_the_items_base() {
    let fs_paths = Arc::new(Mutex::new(Vec::<PathBuf>::new()));
    let paths = fs_paths.clone();
    let seen = Arc::new(Mutex::new((false, false)));
    let found = seen.clone();
    let executor = Runs::new(move |turn, _| {
        if turn.label.ends_with(ASKS) {
            let has = |file: &str| turn.cwd.join(file).exists();
            *found.lock().unwrap() = (has("released.txt"), has("draft.txt"));
        }
        let paths = paths.lock().unwrap().clone();
        answers(
            turn,
            &json!({"summary": "s", "repos": [
                {"path": text(&paths[1]), "reason": "r"},
                {"path": text(&paths[2]), "reason": "r"},
            ]}),
        )
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let repos = repos_at(fs.path(), &["api", "web", "shop"]).await;
    fs_paths.lock().unwrap().clone_from(&repos);
    for (at, repo) in repos.iter().enumerate() {
        git_out(repo, &["branch", "-M", "main"]).await;
        if at < 2 {
            git_out(repo, &["checkout", "-qb", "release"]).await;
            commit_file(repo, "released.txt").await;
        }
        // Only origin has the one of web.
        if at == 1 {
            let tip = git_out(repo, &["rev-parse", "release"]).await;
            git_out(repo, &["update-ref", "refs/remotes/origin/release", &tip]).await;
        }
        // What the person has checked out is work of their own.
        git_out(repo, &["checkout", "-qb", "mine", "main"]).await;
        if at == 1 {
            git_out(repo, &["branch", "-qD", "release"]).await;
        }
        commit_file(repo, "draft.txt").await;
    }
    let mut before = Vec::new();
    for repo in &repos {
        before.push(state_of(repo).await);
    }
    let mut req = request(&repos[0], steps(), json!({"planner_picks_repos": true}));
    req.base = Some("release".into());
    let id = (svc
        .start_with("w".into(), "u".into(), req, by(&repos))
        .await)
        .unwrap()
        .run
        .id;
    let end = until(&svc, &id, RunStatus::Completed).await;

    assert_eq!(*seen.lock().unwrap(), (true, false), "it read the base");
    let turns = asked(&executor);
    assert_eq!(turns.len(), 1);
    assert!(turns[0].cwd.starts_with(&svc.worktrees));
    assert!(!turns[0].cwd.exists(), "the copy it read is gone");
    assert!(
        turns[0].prompt.contains("branch release"),
        "{}",
        turns[0].prompt
    );

    let from: Vec<_> = (end.run.branches.iter())
        .map(|b| (b.repo.as_str(), b.base_branch.as_deref()))
        .collect();
    assert_eq!(
        from,
        [
            ("api", Some("release")),
            ("shop", Some("main")),
            ("web", Some("release"))
        ]
    );
    for (branch, repo) in (end.run.branches.iter()).zip([&repos[0], &repos[2], &repos[1]]) {
        let base = match branch.repo.as_str() {
            "web" => "origin/release",
            _ => branch.base_branch.as_deref().unwrap(),
        };
        assert_eq!(branch.base_sha, git_out(repo, &["rev-parse", base]).await);
    }
    let notes = &end.run.plan_changes[0].notes;
    assert_eq!(
        *notes,
        ["shop has no branch release: the run starts from its default branch main there."]
    );
    for (repo, before) in repos.iter().zip(before) {
        assert_eq!(state_of(repo).await, before);
        let trees = git_out(repo, &["worktree", "list"]).await;
        assert!(!trees.contains("detached"), "{trees}");
    }
}

#[tokio::test]
async fn an_unsaved_edit_of_the_person_is_not_what_the_repository_turn_reads() {
    let seen = Arc::new(Mutex::new(String::new()));
    let found = seen.clone();
    let executor = Runs::new(move |turn, _| {
        if turn.label.ends_with(ASKS) {
            *found.lock().unwrap() = std::fs::read_to_string(turn.cwd.join("a.txt")).unwrap();
        }
        answers(turn, &json!({"summary": "s", "repos": []}))
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let repos = repos_at(fs.path(), &["api", "web"]).await;
    std::fs::write(repos[0].join("a.txt"), "half done\n").unwrap();
    let id = started(&svc, &repos[0], steps(), json!({}), by(&repos)).await;
    until(&svc, &id, RunStatus::Completed).await;
    assert_eq!(*seen.lock().unwrap(), "base\n");
    assert_eq!(
        std::fs::read_to_string(repos[0].join("a.txt")).unwrap(),
        "half done\n"
    );
}

#[test]
fn the_setting_means_nothing_to_flows_that_cannot_grow() {
    let on = FlowPresetConfig {
        planner_picks_repos: true,
        ..FlowPresetConfig::default()
    };
    assert!(repos::picks(&on));
    assert!(!repos::picks(&FlowPresetConfig::default()));
    let with = |change: fn(&mut FlowPresetConfig)| {
        let mut config = on.clone();
        change(&mut config);
        repos::picks(&config)
    };
    assert!(!with(|c| c.read_only = true));
    assert!(!with(|c| c.keep_only_measured_wins = true));
    assert!(!with(|c| c.explore_on_miss = true));
    assert!(!with(|c| c.steps = vec![step(RECORD_STEP, StepKind::Scan)]));
}
