//! Own-branch runs: the run's branch and worktree, never the checkout.

use super::*;

async fn sh(repo: &Path, args: &[&str]) -> String {
    let out = otto_git_cmd::hardened_command()
        .current_dir(repo)
        .args(["-c", "user.name=P", "-c", "user.email=p@example.invalid"])
        .args(args)
        .output()
        .await
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// A finished run whose two tasks wrote a.txt and b.txt.
async fn finished() -> (
    Arc<FlowsService>,
    FlowRunSnapshot,
    tempfile::TempDir,
    PathBuf,
) {
    let executor = MockFlowExecutor::new(|turn, _| match turn.role {
        AgentRole::Planner => json!({"checklist":[{"title":"Tests pass"}],"tasks":[
            {"title":"A","description":"update A","owned_files":["a.txt"]},
            {"title":"B","description":"update B","owned_files":["b.txt"]}
        ]}),
        AgentRole::Implementer => {
            let file = if turn.prompt.contains("update A") {
                "a.txt"
            } else {
                "b.txt"
            };
            std::fs::write(turn.cwd.join(file), "worker change\n").unwrap();
            json!({"summary":"done"})
        }
        _ => json!({"summary":"done"}),
    });
    let (svc, _, fs) = setup(executor).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let req = request(
        &repo,
        vec![
            step("list", StepKind::TaskList),
            step("implement", StepKind::Implement),
        ],
        json!({"max_worktrees":2,"max_parallel_agents":2}),
    );
    let id = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    let done = until(&svc, &id, RunStatus::Completed).await;
    // The settled run's worktree goes; its branch stays.
    let work = svc.worktrees.join(&id).join(INTEGRATION_DIR);
    for _ in 0..200 {
        if !work.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!work.exists(), "the run's worktree is removed once settled");
    (svc, done, fs, repo)
}

#[tokio::test]
async fn two_tasks_integrate_as_commits_on_the_runs_branch() {
    let (_svc, done, _fs, repo) = finished().await;
    let branch = done.run.branch.clone().unwrap();
    let base = done.run.base_sha.clone().unwrap();
    assert_eq!(base, sh(&repo, &["rev-parse", "HEAD"]).await);
    let log = sh(&repo, &["log", "--format=%s", &format!("{base}..{branch}")]).await;
    let subjects: Vec<&str> = log.lines().collect();
    assert_eq!(subjects.len(), 2, "{log}");
    // The tasks' titles, and nothing of Otto's own.
    let titles: Vec<&str> = done.tasks.iter().rev().map(|t| t.title.as_str()).collect();
    assert!(titles.iter().all(|t| subjects.contains(t)), "{log}");
    let whole = sh(&repo, &["log", "--format=%B", &format!("{base}..{branch}")]).await;
    assert!(
        !whole.contains(&done.run.id) && !whole.contains("Flow"),
        "{whole}"
    );
    assert_eq!(
        sh(&repo, &["diff", "--name-only", &base, &branch]).await,
        "a.txt\nb.txt"
    );
    // The checkout is where it was.
    assert_eq!(
        std::fs::read_to_string(repo.join("a.txt")).unwrap(),
        "base\n"
    );
    assert_eq!(done.run.branches.len(), 1);
    assert_eq!(
        done.run.branches[0].checkout,
        repo.canonicalize().unwrap().to_string_lossy()
    );
}

/// A repository can test how its commits are named: the worker, who reads its
/// history, names the commit. Without that it is the task's title.
#[tokio::test]
async fn a_worker_names_its_commit_as_the_repository_does() {
    let executor = MockFlowExecutor::new(|turn, _| match turn.role {
        AgentRole::Planner => json!({"checklist":[{"title":"Tests pass"}],"tasks":[
            {"title":"A","description":"update A","owned_files":["a.txt"]},
            {"title":"B","description":"update B","owned_files":["b.txt"]}
        ]}),
        AgentRole::Implementer => {
            assert!(turn.prompt.contains(super::super::tasks::COMMIT_RULE));
            if turn.prompt.contains("update A") {
                std::fs::write(turn.cwd.join("a.txt"), "worker change\n").unwrap();
                json!({"summary":"done","commit":" 📝 docs(a): say how\n\nA body nobody asked for"})
            } else {
                std::fs::write(turn.cwd.join("b.txt"), "worker change\n").unwrap();
                json!({"summary":"done","commit":" "})
            }
        }
        _ => json!({"summary":"done"}),
    });
    let (svc, _, fs) = setup(executor).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let steps = vec![
        step("list", StepKind::TaskList),
        step("implement", StepKind::Implement),
    ];
    let req = request(&repo, steps, json!({}));
    let id = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    let done = until(&svc, &id, RunStatus::Completed).await;
    let range = format!(
        "{}..{}",
        done.run.base_sha.unwrap(),
        done.run.branch.unwrap()
    );
    let log = sh(&repo, &["log", "--format=%B", &range]).await;
    let mut lines: Vec<&str> = log.lines().filter(|l| !l.is_empty()).collect();
    lines.sort_unstable();
    assert_eq!(lines, ["B", "📝 docs(a): say how"], "{log}");
}

#[tokio::test]
async fn apply_refuses_a_dirty_or_conflicting_checkout_and_merges_a_clean_one() {
    let (svc, done, _fs, repo) = finished().await;
    let id = done.run.id.clone();
    let dry = FlowApplyReq {
        dry_run: true,
        repo: None,
    };
    let real = FlowApplyReq {
        dry_run: false,
        repo: None,
    };
    // The fixture's checkout has staged and unstaged edits.
    let preview = svc.apply_branch(&id, &dry).await.unwrap();
    assert_eq!(preview.mode, FlowApplyMode::FastForward);
    assert!(preview.blocked.as_deref().unwrap().contains("uncommitted"));
    let refused = svc.apply_branch(&id, &real).await.unwrap_err();
    assert!(matches!(refused, Error::Conflict(_)), "{refused:?}");
    assert_eq!(
        std::fs::read_to_string(repo.join("user.txt")).unwrap(),
        "caller also has unstaged changes\n"
    );
    // A conflicting commit of the person's own.
    sh(&repo, &["commit", "-qam", "mine"]).await;
    std::fs::write(repo.join("a.txt"), "the person's own\n").unwrap();
    sh(&repo, &["commit", "-qam", "conflicting"]).await;
    let preview = svc.apply_branch(&id, &dry).await.unwrap();
    assert_eq!(preview.mode, FlowApplyMode::Merge);
    assert!(
        preview.blocked.as_deref().unwrap().contains("a.txt"),
        "{preview:?}"
    );
    let head = sh(&repo, &["rev-parse", "HEAD"]).await;
    assert!(svc.apply_branch(&id, &real).await.is_err());
    assert_eq!(
        sh(&repo, &["rev-parse", "HEAD"]).await,
        head,
        "nothing changed"
    );
    assert_eq!(sh(&repo, &["status", "--porcelain"]).await, "");
    // Undo the conflicting edit by a new commit: now it merges cleanly.
    std::fs::write(repo.join("a.txt"), "base\n").unwrap();
    sh(&repo, &["commit", "-qam", "back"]).await;
    let applied = svc.apply_branch(&id, &real).await.unwrap();
    assert!(applied.applied && applied.blocked.is_none(), "{applied:?}");
    assert_eq!(applied.mode, FlowApplyMode::Merge);
    assert_eq!(
        std::fs::read_to_string(repo.join("a.txt")).unwrap(),
        "worker change\n"
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("b.txt")).unwrap(),
        "worker change\n"
    );
    // Applying again changes nothing.
    let again = svc.apply_branch(&id, &real).await.unwrap();
    assert_eq!(
        (again.mode, again.applied),
        (FlowApplyMode::UpToDate, false)
    );
}

#[tokio::test]
async fn apply_fast_forwards_a_clean_checkout_still_at_the_base() {
    let (svc, done, _fs, repo) = finished().await;
    // Clean, and still at the base: commit nothing, just drop the fixture's edits.
    sh(&repo, &["checkout", "-q", "--", "."]).await;
    sh(&repo, &["reset", "-q"]).await;
    sh(&repo, &["checkout", "-q", "--", "."]).await;
    let applied = svc
        .apply_branch(
            &done.run.id,
            &FlowApplyReq {
                dry_run: false,
                repo: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        (applied.mode, applied.applied),
        (FlowApplyMode::FastForward, true)
    );
    assert_eq!(
        applied.head,
        sh(&repo, &["rev-parse", done.run.branch.as_deref().unwrap()]).await
    );
}

#[tokio::test]
async fn a_resumed_run_checks_its_branch_out_again() {
    let (svc, done, _fs, _repo) = finished().await;
    let repo: RepoCheckpoint = serde_json::from_value(
        svc.store
            .checkpoint(&done.run.id, "repo")
            .await
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    let path = Path::new(&repo.one().unwrap().root).to_path_buf();
    assert!(!path.exists());
    repo.attach(&svc.worktrees).await.unwrap();
    assert!(path.join(".git").exists());
    let on = crate::token_opt::git(&path, &["symbolic-ref", "--short", "HEAD"])
        .await
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&on).trim(),
        done.run.branch.unwrap()
    );
    // Attaching again re-uses it.
    repo.attach(&svc.worktrees).await.unwrap();
}

/// An item started over while its stopped run still cuts its branch: both ask
/// for one name.
#[tokio::test]
async fn runs_that_cut_the_same_branch_at_once_get_one_each() {
    let fs = tempfile::tempdir().unwrap();
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    for round in 0..3 {
        let name = format!("factory/{round}");
        let cut = (0..4).map(|n| {
            let path = fs.path().join(format!("wt-{round}-{n}"));
            let (repo, name) = (&repo, &name);
            async move { crate::branch::create(repo, &path, name, "HEAD").await }
        });
        let made = futures_util::future::join_all(cut).await;
        let mut names: Vec<String> = made.into_iter().map(|m| m.unwrap()).collect();
        names.sort();
        let next = |n: &str| format!("{name}{n}");
        assert_eq!(names, ["", "-2", "-3", "-4"].map(next));
    }
}

/// As when Git LFS has no credentials: the branch can be made, its files not.
#[tokio::test]
async fn a_checkout_that_fails_says_why_and_leaves_no_branch() {
    let fs = tempfile::tempdir().unwrap();
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    std::fs::write(repo.join(".gitattributes"), "a.txt filter=big\n").unwrap();
    sh(&repo, &["add", "."]).await;
    sh(&repo, &["commit", "-qm", "filter"]).await;
    sh(&repo, &["config", "filter.big.required", "true"]).await;
    sh(&repo, &["config", "filter.big.smudge", "false"]).await;
    let branches = ["for-each-ref", "--format=%(refname:short)", "refs/heads"];
    let before = sh(&repo, &branches).await;
    let path = fs.path().join("wt");
    let cut = || crate::branch::create(&repo, &path, "factory/one", "HEAD");
    for _ in 0..2 {
        let error = cut().await.unwrap_err().public_message();
        assert!(error.contains("filter"), "{error}");
        assert_eq!(sh(&repo, &branches).await, before);
    }
    // A folder in the way is not ours to clear.
    let full = fs.path().join("full");
    std::fs::create_dir(&full).unwrap();
    std::fs::write(full.join("mine.txt"), "x").unwrap();
    let made = crate::branch::create(&repo, &full, "factory/one", "HEAD").await;
    assert!(made.is_err());
    assert_eq!(sh(&repo, &branches).await, before);
    assert!(full.join("mine.txt").exists());

    sh(&repo, &["config", "filter.big.smudge", "cat"]).await;
    assert_eq!(cut().await.unwrap(), "factory/one");
    assert!(path.join("a.txt").exists());
}

#[tokio::test]
async fn a_caller_named_branch_gets_a_suffix_when_taken_and_a_bad_name_is_refused() {
    let executor = MockFlowExecutor::new(|_, _| json!({"summary":"done"}));
    let (svc, _, fs) = setup(executor).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    sh(&repo, &["branch", "factory/key"]).await;
    let mut req = request(&repo, vec![step("list", StepKind::TaskList)], json!({}));
    req.branch = Some("factory/key".into());
    let id = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    let done = until(&svc, &id, RunStatus::Completed).await;
    assert_eq!(done.run.branch.as_deref(), Some("factory/key-2"));
    let mut bad = request(&repo, vec![step("list", StepKind::TaskList)], json!({}));
    bad.branch = Some("no..dots".into());
    assert!(matches!(
        svc.start("w".into(), "u".into(), bad).await,
        Err(Error::Invalid(_))
    ));
}

#[test]
fn a_run_from_before_own_branches_still_renders() {
    // A stored run row without any of the branch fields.
    let mut run = serde_json::to_value(ThreadFlowRun {
        directions: vec![],
        outcome: None,
        id: "r".into(),
        workspace_id: "w".into(),
        root_session_id: None,
        preset_id: "p".into(),
        preset_name: "p".into(),
        title: "t".into(),
        prompt: "p".into(),
        cwd: "/x".into(),
        status: RunStatus::Completed,
        current_step_id: None,
        current_iteration: 0,
        config: FlowPresetConfig::default(),
        external_links: vec![],
        skills: vec![],
        instructions: String::new(),
        context_digest: None,
        metrics: FlowRunMetrics::default(),
        summary_markdown: None,
        comparison: None,
        error_message: None,
        created_by: "u".into(),
        created_at: Utc::now(),
        updated_at: Utc::now(),
        finished_at: None,
        goal: None,
        pull_requests: vec![],
        review_scores: vec![],
        attachments: vec![],
        branch: None,
        base_branch: None,
        base_sha: None,
        worktree_path: None,
        branches: vec![],
        branch_notice: None,
        plan_changes: vec![],
        permissions: Vec::new(),
        waits: Vec::new(),
    })
    .unwrap();
    for key in [
        "branch",
        "base_branch",
        "base_sha",
        "worktree_path",
        "branch_notice",
    ] {
        run.as_object_mut().unwrap().remove(key);
    }
    run["branches"] = Value::Null;
    let run: ThreadFlowRun = serde_json::from_value(run).unwrap();
    assert!(run.branch.is_none() && run.branches.is_empty());
    // Its repo checkpoint (the old single-repository shape) has no branch.
    let old: RepoCheckpoint =
        serde_json::from_value(json!({"root":"/x","baseline":"t","head_ref":"abc\nmain"})).unwrap();
    assert!(!old.own_branch() && old.work_dir("/x").is_none());
}
