//! Several repositories side by side under one flow folder.

use std::sync::atomic::Ordering;

use super::*;

/// A folder that is not a repository, holding two service repositories
/// (each with the caller's staged and unstaged edit of `user.txt`) and a
/// loose compose file.
pub(super) async fn two_services(base: &Path) -> PathBuf {
    let folder = base.join("services");
    for service in ["svc-a", "svc-b"] {
        fixture_repo(&folder.join(service)).await;
    }
    std::fs::write(folder.join("compose.yml"), "services: [a, b]\n").unwrap();
    folder
}

fn written(snapshot: &[(String, Value)], key: &str) -> Option<Value> {
    snapshot
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.clone())
}

async fn checkpoints(svc: &FlowsService, id: &str) -> Vec<(String, Value)> {
    let mut out = Vec::new();
    for key in [
        "repo",
        FINAL_TREE,
        WRITTEN_BLOBS,
        "written-blobs:svc-a",
        "written-blobs:svc-b",
    ] {
        if let Some(value) = svc.store.checkpoint(id, key).await.unwrap() {
            out.push((key.to_string(), value));
        }
    }
    out
}

#[tokio::test]
async fn tasks_in_two_repositories_integrate_apart_and_checks_see_both() {
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let log = seen.clone();
    let executor = Arc::new(MockFlowExecutor {
        calls: Mutex::new(Vec::new()),
        hold_call: None,
        auto_verify: false,
        script: Box::new(move |turn, _| {
            let mut log = log.lock().unwrap();
            if turn.prompt.contains("VERIFY THESE CHECKS") {
                let read = |p: &str| std::fs::read_to_string(turn.cwd.join(p)).unwrap_or_default();
                let compose = std::fs::metadata(turn.cwd.join("compose.yml"));
                log.push(format!(
                    "verify a={} b={} compose_ro={}",
                    read("svc-a/a.txt").trim(),
                    read("svc-b/b.txt").trim(),
                    compose.is_ok_and(|m| m.permissions().readonly())
                ));
                let checks: Vec<_> = verifier_ids(&turn.prompt)
                    .into_iter()
                    .map(|id| json!({"id": id, "passed": true, "command": "check", "evidence": "both up"}))
                    .collect();
                return json!({"summary": "verified", "checks": checks});
            }
            match turn.role {
                AgentRole::Planner => {
                    json!({"checklist":[{"title":"Services agree","kind":"command","command":"check"}],"tasks":[
                        {"title":"A","description":"update service a","owned_files":["svc-a/a.txt"],"repo":"svc-a","group":"payments","checks":[0]},
                        {"title":"B","description":"update service b","owned_files":["svc-b/b.txt"],"checks":[0]}
                    ]})
                }
                AgentRole::Implementer => {
                    let service = if turn.prompt.contains("service a") {
                        "svc-a"
                    } else {
                        "svc-b"
                    };
                    let other = if service == "svc-a" { "svc-b" } else { "svc-a" };
                    let file = if service == "svc-a" { "a.txt" } else { "b.txt" };
                    log.push(format!(
                        "build {service} own={} other={}",
                        turn.cwd.join(service).join(".git").exists(),
                        turn.cwd.join(other).exists()
                    ));
                    std::fs::write(turn.cwd.join(service).join(file), "worker change\n").unwrap();
                    json!({"summary":"built"})
                }
                _ => json!({"summary":"done"}),
            }
        }),
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let folder = two_services(fs.path()).await;
    for service in ["svc-a", "svc-b"] {
        let remote = fs.path().join(format!("{service}.git"));
        git_out(
            fs.path(),
            &["init", "-q", "--bare", remote.to_str().unwrap()],
        )
        .await;
        let repo = folder.join(service);
        for args in [
            vec!["config", "user.name", "Flow Test"],
            vec!["config", "user.email", "flow@example.invalid"],
            vec!["branch", "-M", "main"],
            vec!["remote", "add", "origin", remote.to_str().unwrap()],
            vec!["push", "-q", "origin", "main"],
        ] {
            git_out(&repo, &args).await;
        }
    }
    let req = request(
        &folder,
        vec![
            step("list", StepKind::TaskList),
            step("implement", StepKind::Implement),
            step("verify", StepKind::VerifyGate),
            step("summary", StepKind::FinalSummary),
        ],
        json!({"max_worktrees":2,"max_parallel_agents":2}),
    );
    let id = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    let end = until(&svc, &id, RunStatus::Completed).await;

    // Each repository got its own task's change; the caller's index and
    // unstaged edit survive in both.
    for (service, file) in [("svc-a", "a.txt"), ("svc-b", "b.txt")] {
        let repo = folder.join(service);
        assert_eq!(landed(repo.join(file)).unwrap(), "worker change\n");
        assert_eq!(
            std::fs::read_to_string(repo.join("user.txt")).unwrap(),
            "caller also has unstaged changes\n"
        );
        assert_eq!(
            git_out(&repo, &["show", ":user.txt"]).await,
            "caller staged change"
        );
    }
    let mut seen = seen.lock().unwrap().clone();
    seen.sort();
    assert_eq!(
        seen,
        [
            "build svc-a own=true other=false",
            "build svc-b own=true other=false",
            "verify a=worker change b=worker change compose_ro=true",
        ]
    );
    let groups: Vec<_> = end.tasks.iter().map(|t| t.group.as_str()).collect();
    assert_eq!(groups, ["svc-a", "svc-b"]);
    assert!(end.tasks.iter().all(|t| t.status == TaskStatus::Done));
    assert_eq!(
        end.run.context_digest.as_ref().unwrap()["repos"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["folder"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["svc-a", "svc-b"]
    );
    // Records per repository; no worktree is left behind.
    let saved = checkpoints(&svc, &id).await;
    assert!(written(&saved, "repo").unwrap()["repos"]["svc-b"]["root"].is_string());
    assert_eq!(written(&saved, WRITTEN_BLOBS), None);
    assert!(written(&saved, "written-blobs:svc-a").unwrap()["a.txt"].is_string());
    assert!(written(&saved, "written-blobs:svc-b").unwrap()["b.txt"].is_string());
    let final_tree = written(&saved, FINAL_TREE).unwrap();
    let trees = split_stamp(final_tree.as_str().unwrap());
    assert_eq!(trees.keys().collect::<Vec<_>>(), ["svc-a", "svc-b"]);
    for task in &end.tasks {
        assert!(!Path::new(task.worktree_path.as_deref().unwrap()).exists());
    }

    // One pull request per repository: the preview lists both and holds
    // only that repository's file; one failing leaves the other creatable.
    let ctx = Arc::new(PrCtx(
        svc.clone(),
        Arc::new(AnyRole),
        Mutex::default(),
        Default::default(),
    ));
    let (status, refused) = post_pr(ctx.clone(), &id, json!({"dry_run":true})).await;
    assert_eq!(status, axum::http::StatusCode::BAD_REQUEST, "{refused}");
    assert!(refused.to_string().contains("svc-a, svc-b"), "{refused}");
    let (status, preview) = post_pr(ctx.clone(), &id, json!({"dry_run":true,"repo":"svc-a"})).await;
    assert_eq!(status, axum::http::StatusCode::OK, "{preview}");
    assert_eq!(
        (
            &preview["repo"],
            &preview["repos"],
            &preview["files"],
            &preview["blocked_files"]
        ),
        (
            &json!("svc-a"),
            &json!(["svc-a", "svc-b"]),
            &json!(["a.txt"]),
            &json!([])
        )
    );
    ctx.3.store(true, Ordering::SeqCst);
    let (status, _) = post_pr(ctx.clone(), &id, json!({"repo":"svc-a"})).await;
    assert!(status.is_server_error(), "{status}");
    let (status, pr) = post_pr(ctx.clone(), &id, json!({"repo":"svc-b"})).await;
    assert_eq!(status, axum::http::StatusCode::CREATED, "{pr}");
    assert_eq!(pr["repo"], "svc-b");
    let (status, again) = post_pr(ctx.clone(), &id, json!({"repo":"svc-b"})).await;
    assert_eq!(status, axum::http::StatusCode::CONFLICT, "{again}");
    let (status, pr) = post_pr(ctx.clone(), &id, json!({"repo":"svc-a"})).await;
    assert_eq!(status, axum::http::StatusCode::CREATED, "{pr}");
    let remote_b = fs.path().join("svc-b.git");
    let branch = pr["branch"].as_str().unwrap();
    assert_eq!(
        git_out(
            &remote_b,
            &["diff", "--name-only", &format!("main..{branch}")]
        )
        .await,
        "b.txt"
    );
    let run = svc.snapshot(&id).await.unwrap().run;
    let repos: Vec<_> = run.pull_requests.iter().map(|p| p.repo.as_str()).collect();
    assert_eq!(repos, ["svc-b", "svc-a"]);
}

/// A problem that spans both repositories, which the review after Build looks
/// for, comes back as one finding per repository; each gets its own fix task in that repository, told the
/// other part is its sibling's, and each finding is fixed by its own task.
#[tokio::test]
async fn a_finding_across_repositories_is_fixed_by_one_task_per_repository() {
    let found = std::sync::atomic::AtomicBool::new(false);
    let executor = Arc::new(MockFlowExecutor {
        calls: Mutex::new(Vec::new()),
        hold_call: None,
        auto_verify: false,
        script: Box::new(move |turn, _| {
            if turn.prompt.contains("VERIFY THESE CHECKS") {
                let checks: Vec<_> = verifier_ids(&turn.prompt)
                    .into_iter()
                    .map(|id| json!({"id": id, "passed": true, "command": "check", "evidence": "ok"}))
                    .collect();
                return json!({"summary": "verified", "checks": checks});
            }
            let service = |text: &str| {
                if text.contains("svc-a") {
                    "svc-a"
                } else {
                    "svc-b"
                }
            };
            match turn.role {
                AgentRole::Planner => {
                    json!({"checklist":[{"title":"Services agree","kind":"command","command":"check"}],"tasks":[
                        {"title":"A","description":"update svc-a","owned_files":["svc-a/a.txt"],"checks":[0]},
                        {"title":"B","description":"update svc-b","owned_files":["svc-b/b.txt"],"checks":[0]}
                    ]})
                }
                AgentRole::Implementer => {
                    let service = service(&turn.prompt);
                    let file = if service == "svc-a" { "a.txt" } else { "b.txt" };
                    std::fs::write(turn.cwd.join(service).join(file), "worker change\n").unwrap();
                    json!({"summary":"built"})
                }
                AgentRole::LensReviewer
                    if turn.label.starts_with("fix") && !found.swap(true, Ordering::SeqCst) =>
                {
                    json!({"findings":[
                    {"lens":"correctness","severity":"minor","title":"Amounts disagree","file_path":"svc-a/a.txt","line_start":1,
                     "claim":"svc-a sends cents; svc-b's part is its own finding","evidence":"line 1"},
                    {"lens":"correctness","severity":"minor","title":"Amounts disagree","file_path":"svc-b/b.txt","line_start":1,
                     "claim":"svc-b reads units; svc-a's part is its own finding","evidence":"line 1"}
                ],"score":8,"score_note":"one cross-service mismatch"})
                }
                AgentRole::LensReviewer => json!({"findings":[]}),
                AgentRole::Skeptic => {
                    let verifications: Vec<_> = extract_skeptic_findings(&turn.prompt)
                        .iter()
                        .map(|f| json!({"id": f["id"], "status": if f["status"] == "fixed" { "reverified" } else { "verified" }, "note": "checked a.txt"}))
                        .collect();
                    json!({"verifications": verifications})
                }
                AgentRole::Fixer => {
                    let owns = turn
                        .prompt
                        .split("This task owns ")
                        .nth(1)
                        .unwrap_or_default();
                    let service = service(owns.split(' ').next().unwrap_or_default());
                    let file = if service == "svc-a" { "a.txt" } else { "b.txt" };
                    std::fs::write(turn.cwd.join(service).join(file), "fixed\n").unwrap();
                    json!({"summary":"fixed"})
                }
                _ => json!({"summary":"done"}),
            }
        }),
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let folder = two_services(fs.path()).await;
    let req = request(
        &folder,
        vec![
            step("list", StepKind::TaskList),
            step("implement", StepKind::Implement),
            step("verify", StepKind::VerifyGate),
            step("fix", StepKind::FixLoop),
            step("summary", StepKind::FinalSummary),
        ],
        json!({"review_lenses":["correctness"],"max_worktrees":2,"max_parallel_agents":2}),
    );
    let id = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    let end = until(&svc, &id, RunStatus::Completed).await;

    let calls = executor.calls.lock().unwrap().clone();
    let lens = calls
        .iter()
        .find(|t| t.role == AgentRole::LensReviewer && t.label.starts_with("fix"))
        .unwrap();
    for told in [
        "one finding per repository",
        "Each repository was reviewed on its own while the run was built.",
        "In svc-a (paths below are inside it):",
        "In svc-b (paths below are inside it):",
    ] {
        assert!(lens.prompt.contains(told), "{told}: {}", lens.prompt);
    }
    let fixes: Vec<_> = (end.tasks.iter())
        .filter(|t| t.title.starts_with("Fix review findings"))
        .collect();
    let owned: Vec<_> = fixes
        .iter()
        .map(|t| (t.group.as_str(), t.owned_files.clone()))
        .collect();
    assert_eq!(
        owned,
        [
            ("svc-a", vec!["svc-a".to_string()]),
            ("svc-b", vec!["svc-b".to_string()])
        ]
    );
    for task in &fixes {
        assert!(
            task.description
                .contains(&format!("This task owns {} only.", task.group)),
            "{}",
            task.description
        );
        assert_eq!(task.status, TaskStatus::Done);
    }
    let findings: Vec<_> = (end.findings.iter())
        .map(|f| (f.file_path.as_str(), f.status, f.assigned_task_id.clone()))
        .collect();
    assert_eq!(
        findings,
        [
            (
                "svc-a/a.txt",
                FindingStatus::Fixed,
                Some(fixes[0].id.clone())
            ),
            (
                "svc-b/b.txt",
                FindingStatus::Fixed,
                Some(fixes[1].id.clone())
            ),
        ]
    );
    for (service, file) in [("svc-a", "a.txt"), ("svc-b", "b.txt")] {
        assert_eq!(landed(folder.join(service).join(file)).unwrap(), "fixed\n");
    }
}

#[test]
fn a_task_works_in_one_repository() {
    let repos = ["svc-a".to_string(), "svc-b".to_string()];
    let draft = |files: &[&str], repo: &str| PlannedTask {
        task: TaskDraft {
            title: "T".into(),
            description: String::new(),
            owned_files: files.iter().map(|f| f.to_string()).collect(),
        },
        repo: repo.into(),
        ..Default::default()
    };
    let error = |drafts| {
        tasks::valid_drafts(drafts, false, false, &repos)
            .unwrap_err()
            .public_message()
    };
    assert!(error(vec![draft(&["svc-a/x.rs", "svc-b/y.rs"], "")]).contains("needs repo"));
    assert!(
        error(vec![draft(&["svc-a/x.rs", "svc-b/y.rs"], "svc-a")])
            .contains("outside its repository")
    );
    assert!(error(vec![draft(&["compose.yml"], "")]).contains("needs repo"));
    assert!(error(vec![draft(&["svc-a/x.rs"], "svc-c")]).contains("needs repo"));
    let found = tasks::valid_drafts(
        vec![draft(&["svc-b/y.rs"], ""), draft(&["svc-a"], "svc-a/")],
        false,
        false,
        &repos,
    )
    .unwrap();
    assert_eq!(
        (found[0].repo.as_str(), found[1].repo.as_str()),
        ("svc-b", "svc-a")
    );
    // One repository: nothing to name.
    assert!(tasks::valid_drafts(vec![draft(&["x.rs"], "")], false, false, &[]).is_ok());
}

#[test]
fn a_single_repository_checkpoint_keeps_its_bytes_and_old_ones_load() {
    for old in [
        r#"{"root":"/r","baseline":"t1","clean_head":"h1","head_ref":"x main"}"#,
        r#"{"root":null,"baseline":null,"clean_head":null,"head_ref":null}"#,
    ] {
        let repo: RepoCheckpoint = serde_json::from_str(old).unwrap();
        assert_eq!(serde_json::to_string(&repo).unwrap(), old);
    }
    // Written before clean_head and head_ref existed.
    let legacy: RepoCheckpoint = serde_json::from_str(r#"{"root":"/r","baseline":"t1"}"#).unwrap();
    let one = legacy.one().unwrap();
    assert_eq!(
        (one.root.as_str(), one.baseline.as_str(), &one.head_ref),
        ("/r", "t1", &None)
    );
    assert!(!legacy.multi());
    assert_eq!(legacy.baseline().as_deref(), Some("t1"));
    // Several repositories round-trip in their own shape.
    let mut many = RepoCheckpoint::default();
    for rel in ["svc-b", "svc-a"] {
        many.repos.insert(rel.into(), one.clone());
    }
    let text = serde_json::to_string(&many).unwrap();
    assert!(text.starts_with(r#"{"repos":{"svc-a":"#), "{text}");
    assert_eq!(serde_json::from_str::<RepoCheckpoint>(&text).unwrap(), many);
    assert_eq!(many.baseline().as_deref(), Some("svc-a=t1\nsvc-b=t1"));
}

#[test]
fn stamps_name_one_tree_per_repository() {
    assert_eq!(join_stamp([("", "t1")]), "t1");
    assert_eq!(
        split_stamp("t1"),
        BTreeMap::from([(String::new(), "t1".to_string())])
    );
    assert_eq!(stamp_tag("t1"), "t1");
    let two = join_stamp([("svc-a", "t1"), ("x=y/svc-b", "t2")]);
    assert_eq!(
        split_stamp(&two),
        BTreeMap::from([
            ("svc-a".into(), "t1".into()),
            ("x=y/svc-b".into(), "t2".into())
        ])
    );
    let tag = stamp_tag(&two);
    assert!(
        tag.len() == 40 && tag.chars().all(|c| c.is_ascii_hexdigit()),
        "{tag}"
    );
    assert_ne!(
        tag,
        stamp_tag(&join_stamp([("svc-a", "t1"), ("x=y/svc-b", "t3")]))
    );
}

/// The per-task review names the changed files from the flow folder, as the
/// task's owned files do.
#[tokio::test]
async fn the_task_review_names_files_from_the_flow_folder() {
    let executor = MockFlowExecutor::new(|turn, _| match turn.role {
        AgentRole::Planner => json!({"checklist":[{"title":"A is right"}],
            "stages":{"build":true,"task_review":{"run":true}},"tasks":[
            {"title":"A","description":"update service a","owned_files":["svc-a/a.txt"]}
        ]}),
        AgentRole::Implementer => {
            std::fs::write(turn.cwd.join("svc-a/a.txt"), "worker change\n").unwrap();
            json!({"summary":"built"})
        }
        AgentRole::TaskReviewer => {
            assert!(
                turn.prompt.contains("(git diff --stat):\n svc-a/a.txt | 2"),
                "{}",
                turn.prompt
            );
            json!({"approved":true,"summary":"reviewed"})
        }
        _ => json!({"summary":"done"}),
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let folder = two_services(fs.path()).await;
    let req = request(
        &folder,
        vec![
            step("list", StepKind::TaskList),
            step("implement", StepKind::Implement),
        ],
        json!({}),
    );
    let id = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    let end = until(&svc, &id, RunStatus::Completed).await;
    assert_eq!(end.tasks[0].status, TaskStatus::Done);
    let calls = executor.calls.lock().unwrap();
    assert!(calls.iter().any(|t| t.role == AgentRole::TaskReviewer));
}

#[tokio::test]
async fn nested_repositories_are_found_within_bounds() {
    let fs = tempfile::tempdir().unwrap();
    let folder = tokio::fs::canonicalize(fs.path()).await.unwrap();
    for repo in [
        "svc-a",
        "group/svc-c",
        ".hidden/svc-d",
        "node_modules/svc-e",
        "worktrees/run/svc-f",
        "one/two/three/svc-g",
        "svc-a/inner",
    ] {
        fixture_repo(&folder.join(repo)).await;
    }
    let found = crate::token_opt::nested_roots(&folder, &folder.join("worktrees"))
        .await
        .unwrap();
    assert_eq!(found, ["group/svc-c", "svc-a"]);
}

#[tokio::test]
async fn a_moonshot_is_refused_over_several_repositories() {
    let (svc, _, fs) = setup(MockFlowExecutor::new(|_, _| json!({}))).await;
    let folder = two_services(fs.path()).await;
    let req = request(
        &folder,
        vec![step("list", StepKind::TaskList)],
        json!({"keep_only_measured_wins": true}),
    );
    let error = svc.start("w".into(), "u".into(), req).await.unwrap_err();
    assert!(
        error
            .public_message()
            .contains("start it inside one of: svc-a, svc-b"),
        "{error:?}"
    );
}

#[tokio::test]
async fn an_unlinked_failing_check_is_fixed_in_the_repository_it_cds_into() {
    let executor = Arc::new(MockFlowExecutor {
        calls: Mutex::new(Vec::new()),
        hold_call: None,
        auto_verify: false,
        script: Box::new(|turn, _| {
            if turn.prompt.contains("VERIFY THESE CHECKS") {
                let checks: Vec<_> = verifier_ids(&turn.prompt)
                    .into_iter()
                    .map(|id| json!({"id": id, "passed": true, "evidence": "ran it"}))
                    .collect();
                return json!({"summary": "verified", "checks": checks});
            }
            match turn.role {
                AgentRole::Planner => json!({"tasks":[
                    {"title":"A","description":"update service a","owned_files":["svc-a/a.txt"]}],
                    "checklist":[{"title":"B tests","kind":"command","command":"cd svc-b && make test"}]}),
                AgentRole::Implementer => {
                    std::fs::write(turn.cwd.join("svc-a/a.txt"), "worker change\n").unwrap();
                    json!({"summary":"built"})
                }
                _ => json!({"summary":"done"}),
            }
        }),
    });
    let (svc, _, fs) = setup(executor).await;
    let folder = two_services(fs.path()).await;
    let req = request(
        &folder,
        vec![
            step("list", StepKind::TaskList),
            step("implement", StepKind::Implement),
            step("verify", StepKind::VerifyGate),
            step("summary", StepKind::FinalSummary),
        ],
        json!({}),
    );
    let id = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    // The command never ran, so the check fails and gets its fix tasks.
    let fixes = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let snap = svc.snapshot(&id).await.unwrap();
            let fixes: Vec<_> = (snap.tasks.iter())
                .filter(|t| t.title.starts_with("Fix the failing checks"))
                .map(|t| t.owned_files.clone())
                .collect();
            if !fixes.is_empty() {
                return fixes;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("fix tasks");
    assert_eq!(fixes, [vec!["svc-b".to_string()]]);
}
