//! A person who updates Otto: what the build before stored goes on, and what is
//! new works without any set-up.
use super::*;
use sqlx::Connection;

/// The last migration of the build that wrote `factory_rc14.sql`.
const RC14: i64 = 319;

/// The daemon over the files of 0.8.6-rc.14, as after an update.
async fn updated() -> (Host, Arc<FlowsService>) {
    home();
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().canonicalize().unwrap();
    let app = dir.join("ws/app");
    git_repo(&app);
    for file in ["kept.txt", "old.txt", "gone.txt"] {
        std::fs::write(app.join(file), "one\ntwo\nthree\n").unwrap();
    }
    git(&app, &["add", "."]);
    git(&app, &["commit", "-q", "-m", "files"]);

    let file = dir.join("f.db");
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(&file)
        .create_if_missing(true);
    let mut db = sqlx::SqliteConnection::connect_with(&options)
        .await
        .unwrap();
    let all = Path::new(env!("CARGO_MANIFEST_DIR")).join("../otto-state/migrations");
    let mut then = sqlx::migrate::Migrator::new(all).await.unwrap();
    then.migrations.to_mut().retain(|m| m.version <= RC14);
    then.run(&mut db).await.unwrap();
    let rows = include_str!("../fixtures/factory_rc14.sql");
    let rows = rows.replace("{root}", dir.to_str().unwrap());
    sqlx::raw_sql(sqlx::AssertSqlSafe(rows))
        .execute(&mut db)
        .await
        .unwrap();
    db.close().await.unwrap();

    let pool = otto_state::open(&file).await.unwrap();
    let users = otto_state::UsersRepo::new(pool.clone());
    let owner = users.list().await.unwrap().remove(0);
    let spaces = otto_state::WorkspacesRepo::new(pool.clone());
    let ws = spaces.list_user_all().await.unwrap().remove(0);
    let repos = otto_state::GitStore::new(pool.clone());
    let repo = repos.list_repos(&ws.id).await.unwrap().remove(0);
    Host::over(temp, pool, owner, ws, repo).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn items_of_the_build_before_open_and_go_on() {
    let (h, flows) = updated().await;
    *h.agent.builds.lock().unwrap() = Some(Second::Works);
    let settings = h.ok(Method::GET, &h.in_ws("settings"), Value::Null).await;
    assert_eq!(settings["settings"]["max_running_items"], 9);
    assert_eq!(settings["settings"]["run_budget_secs"], 7777);

    let list = h.ok(Method::GET, &h.in_ws("items"), Value::Null).await;
    let id = |title: &str| {
        let items = list["items"].as_array().unwrap();
        let item = items.iter().find(|i| i["title"] == title);
        item.expect(title)["id"].as_str().unwrap().to_string()
    };
    let (finished, asks, later) = (id("Finished."), id("Asks."), id("Later."));
    flows.spawn_recover_stale_runs();

    // The finished one reads as it did.
    let item = h.item(&finished).await;
    assert_eq!(
        (&item["state"], &item["stage"]),
        (&json!("needs_you"), &json!("ship"))
    );
    assert_eq!(item["branch"], "factory/F-1");
    assert_eq!(item["checks"].as_array().unwrap().len(), 5, "{item}");

    // The question asked before the update takes its answer.
    let item = h.item(&asks).await;
    let gate = (item["gates"].as_array().unwrap().iter())
        .find(|g| g["kind"] == "question" && g["status"] == "open")
        .expect("the question");
    let path = format!(
        "/factory/items/{asks}/gates/{}",
        gate["id"].as_str().unwrap()
    );
    let answer = json!({"action": "answer", "answer": "the first"});
    h.ok(Method::POST, &path, answer).await;
    let run = item["flow_run_id"].as_str().unwrap();
    let path = format!("/thread-flows/{run}");
    for round in 0.. {
        let run = h.ok(Method::GET, &path, Value::Null).await;
        match run["run"]["status"].as_str().unwrap() {
            "completed" => break,
            "interrupted" if round % 20 == 0 => {
                h.control(&asks, "resume").await;
            }
            "failed" | "cancelled" => panic!("{run}"),
            _ => {}
        }
        assert!(round < 400, "{run}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // The one that never started runs to its end, and by its own set-up: its
    // plan may add repositories now, as every new item's.
    let (status, said) = h.control(&later, "queue").await;
    assert_eq!(status, 200, "{said}");
    let item = h
        .until(&later, "ready", |i| {
            i["stage"] == "ship" && i["state"] == "needs_you"
        })
        .await;
    let config = &item["config"];
    assert_eq!(config["planner_picks_repos"], true, "{config}");
    assert_eq!(config["run_budget_secs"], 7777);
    let files = item["changes"]["files"].as_array().unwrap();
    assert!(
        files.iter().any(|f| f["path"] == "app/second.txt"),
        "{files:?}"
    );
}

#[tokio::test]
async fn an_item_without_any_set_up_gets_the_defaults_of_the_factory() {
    let h = Host::new().await;
    let body = json!({"request": "Make it loud", "repo_id": h.repo.id});
    let item = h.ok(Method::POST, &h.in_ws("items"), body).await;
    let id = item["id"].as_str().unwrap();
    let item = (h.until(id, "a run", |i| i["flow_run_id"].is_string())).await;
    let path = format!("/thread-flows/{}", item["flow_run_id"].as_str().unwrap());
    let run = h.ok(Method::GET, &path, Value::Null).await;
    let config = &run["run"]["config"];
    assert_eq!(config["planner_picks_repos"], true);
    assert_eq!(config["checks_run_by_daemon"], true);
    assert_eq!(config["delegate_questions_to_ai"], false);
    assert_eq!(config["depth"], "standard");
    // Nothing is cut by a number nobody chose.
    for limit in ["run_budget_secs", "run_budget_tokens", "max_total_tokens"] {
        assert_eq!(config[limit], Value::Null, "{limit}");
    }
    assert_eq!(config["default_step_budget_secs"], 0);
    let turns = config["turn_budgets"].as_object().unwrap();
    assert!(turns.values().all(Value::is_null), "{turns:?}");
    let steps: Vec<_> = (config["steps"].as_array().unwrap().iter())
        .filter(|s| s["enabled"] == true)
        .map(|s| s["key"].as_str().unwrap())
        .collect();
    assert_eq!(
        steps,
        [
            "collect_facts",
            "plan",
            "plan_review",
            "task_list",
            "implement",
            "verify",
            "review",
            "final_summary"
        ]
    );
}
