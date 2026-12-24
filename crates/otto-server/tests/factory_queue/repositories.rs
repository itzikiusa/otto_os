//! An item over several repositories: a pull request for each, and one more
//! repository for a run that works.
use super::*;
use otto_flows::types::AgentRole;

/// The plan adds `added`; every repository of the run gets a `new.txt`.
pub(super) fn span(turn: &FlowTurn, added: &Path) -> Value {
    if turn.label.ends_with("· repositories") {
        return json!({"summary": "It shows there too",
            "repos": [{"path": added, "reason": "It shows the button"}]});
    }
    let folders = || {
        let mut found: Vec<PathBuf> = (std::fs::read_dir(&turn.cwd).unwrap())
            .filter_map(|e| Some(e.ok()?.path()))
            .filter(|p| p.join(".git").exists())
            .collect();
        found.sort();
        found
    };
    match turn.role {
        AgentRole::Planner => {
            let task = |p: PathBuf| {
                let r = p.file_name().unwrap().to_string_lossy().into_owned();
                json!({"title": format!("Change {r}"), "description": r, "repo": r,
                    "owned_files": [format!("{r}/new.txt")]})
            };
            let tasks: Vec<Value> = folders().into_iter().map(task).collect();
            json!({"checklist": [{"title": "It is there", "kind": "command",
                "priority": "high", "command": "cat app/new.txt web/new.txt"}], "tasks": tasks})
        }
        AgentRole::Implementer => {
            for repo in folders() {
                std::fs::write(repo.join("new.txt"), "a\nb\n").unwrap();
            }
            json!({"summary": "done"})
        }
        _ => json!({"summary": "done"}),
    }
}

fn building() -> Value {
    let mut config = growing();
    config["steps"] = json!([
        ("list", "task_list"),
        ("build", "implement"),
        ("summary", "final_summary"),
    ]
    .map(
        |(key, kind)| json!({"key": key, "title": key, "kind": kind, "enabled": true,
        "skippable": true, "delegate_to_ai": false, "multi_model": false, "budget_secs": 0,
        "description": ""})
    ));
    config["require_build_gate_before_review"] = json!(false);
    config
}

async fn on_github(h: &Host, repo: &Repo) {
    let url = format!("https://github.com/acme/{}.git", repo.name);
    git(Path::new(&repo.path), &["remote", "add", "origin", &url]);
    h.sql(
        "UPDATE repos SET provider = 'github' WHERE id = ?",
        &repo.id,
    )
    .await;
}

#[tokio::test]
async fn each_changed_repository_gets_its_own_pull_request() {
    let h = Host::new().await;
    git_repo(&h.dir.join("ws/web"));
    git(&h.dir.join("ws/web"), &["branch", "-m", "trunk"]);
    let web = register(&h.pool, &h.ws.id, &h.dir.join("ws/web")).await;
    *h.agent.spans.lock().unwrap() = Some(h.dir.join("ws/web"));
    let item = h.create("both", json!({"config": building()})).await;
    let id = item["id"].as_str().unwrap();
    let done = h.until_state(id, "needs_you").await;
    let offered = |item: &Value| -> Vec<(String, bool)> {
        (item["pr_repos"].as_array().unwrap().iter())
            .map(|r| {
                (
                    r["repo"].as_str().unwrap().into(),
                    r["can_open"] == json!(true),
                )
            })
            .collect()
    };
    // None can be sent yet: the reason names each one.
    assert_eq!(
        offered(&done),
        [("app".into(), false), ("web".into(), false)]
    );
    let why = done["pull_request"]["reason"].as_str().unwrap();
    assert!(why.contains("app: ") && why.contains("web: "), "{why}");

    h.sql(
        "INSERT INTO git_accounts (id, user_id, provider, label, username, token_ref, created_at)
         VALUES ('a', ?, 'github', 'me', 'me', 'none', '2026-01-01T00:00:00Z')",
        &h.owner.id,
    )
    .await;
    on_github(&h, &web).await;
    let item = h.item(id).await;
    assert_eq!(
        offered(&item),
        [("app".into(), false), ("web".into(), true)]
    );
    assert_eq!(item["pull_request"]["can_open"], true);
    on_github(&h, &h.repo).await;
    let item = h.item(id).await;
    assert_eq!(offered(&item), [("app".into(), true), ("web".into(), true)]);

    // Each preview is that repository's alone.
    for (repo, base) in [("app", "main"), ("web", "trunk")] {
        let path = format!("/factory/items/{id}/pull-request/preview?repo={repo}");
        let p = h.ok(Method::GET, &path, Value::Null).await;
        assert_eq!(p["can_open"], true, "{p}");
        assert_eq!((&p["repository"], &p["base"]), (&json!(repo), &json!(base)));
        let files = p["files"].as_array().unwrap();
        assert_eq!(files.len(), 1, "{p}");
        assert_eq!(
            (&files[0]["path"], &files[0]["additions"]),
            (&json!("new.txt"), &json!(2))
        );
    }
    // Without a name it is not guessed.
    let path = format!("/factory/items/{id}/pull-request/preview");
    let p = h.ok(Method::GET, &path, Value::Null).await;
    assert_eq!(p["can_open"], false);
    assert!(p["reason"].as_str().unwrap().contains("app, web"), "{p}");

    // One is open: the item still asks for the other, then it is done.
    let run = item["flow_run_id"].as_str().unwrap();
    let opened = async |repos: &[&str]| {
        let rows: Vec<Value> = (repos.iter().zip(7..))
            .map(|(repo, number)| {
                json!({"repo": repo, "repo_id": repo, "number": number, "url": "u",
                    "branch": "b", "title": "t", "created_at": chrono::Utc::now()})
            })
            .collect();
        sqlx::query("UPDATE thread_flow_runs SET pull_requests_json = ? WHERE id = ?")
            .bind(json!(rows).to_string())
            .bind(run)
            .execute(&h.pool)
            .await
            .unwrap();
        let path = format!("/factory/items/{id}");
        h.ok(Method::PATCH, &path, json!({"title": "both"})).await
    };
    let item = opened(&["app"]).await;
    assert_eq!(item["state"], "needs_you", "{item}");
    assert_eq!(
        offered(&item),
        [("app".into(), false), ("web".into(), true)]
    );
    assert_eq!(item["pr_repos"][0]["pr"]["number"], 7);
    let item = opened(&["app", "web"]).await;
    assert_eq!(item["state"], "done", "{item}");
    assert_eq!(item["now"], "2 pull requests opened");
}

#[tokio::test]
async fn a_person_adds_a_repository_to_a_run_that_works() {
    let h = Host::new().await;
    git_repo(&h.dir.join("elsewhere/web"));
    let item = h.create("grow", json!({"config": growing()})).await;
    let id = item["id"].as_str().unwrap().to_string();
    let item = h.until_state(&id, "running").await;
    let run = item["flow_run_id"].as_str().unwrap().to_string();
    let path = format!("/factory/items/{id}/repositories");
    let web = h.dir.join("elsewhere/web");
    let body = json!({"path": web, "note": "Show the button"});
    let role = Some(WorkspaceRole::Viewer);
    let viewer = h.user("viewer", role, Capability::Edit).await;
    for who in [h.agent_token().await, viewer] {
        let (status, said) = h.send(&who, Method::POST, &path, body.clone()).await;
        assert_eq!(status, 403, "{said}");
    }
    std::fs::create_dir_all(h.dir.join("elsewhere/plain")).unwrap();
    for bad in [
        json!({}),
        json!({"path": h.dir.join("elsewhere/plain")}),
        json!({"path": "/no/such"}),
    ] {
        let (status, said) = h.send(&h.me, Method::POST, &path, bad).await;
        assert_eq!(status, 400, "{said}");
    }
    let item = h.ok(Method::POST, &path, body).await;
    let log = item["log"].to_string();
    assert!(log.contains("Added the repository web"), "{log}");
    let flow = format!("/thread-flows/{run}");
    let snap = h.ok(Method::GET, &flow, Value::Null).await;
    let change = &snap["run"]["plan_changes"][0]["repos"][0];
    assert_eq!(change["path"], json!(web), "{snap}");
    assert_eq!(change["work"], "Show the button");
}

/// What the run cannot take is refused before the workspace learns of it.
#[tokio::test]
async fn a_refused_repository_leaves_no_trace_in_the_workspace() {
    let h = Host::new().await;
    git_repo(&h.dir.join("elsewhere/web"));
    let web = json!(h.dir.join("elsewhere/web"));
    let mut stays = growing();
    stays["planner_picks_repos"] = json!(false);
    for (title, config, note, code) in [
        ("one folder", stays, "", 409),
        ("a long note", growing(), "n", 400),
    ] {
        let item = h.create(title, json!({"config": config})).await;
        let id = item["id"].as_str().unwrap();
        h.until_state(id, "running").await;
        let path = format!("/factory/items/{id}/repositories");
        let body = json!({"path": web, "note": note.repeat(2_001)});
        let (status, said) = h.send(&h.me, Method::POST, &path, body).await;
        assert_eq!(status, code, "{title}: {said}");
        let known: Vec<String> = sqlx::query_scalar("SELECT name FROM repos")
            .fetch_all(&h.pool)
            .await
            .unwrap();
        assert_eq!(known, ["app"], "{title}");
        assert_eq!(h.control(id, "stop").await.0, 200);
    }
}
