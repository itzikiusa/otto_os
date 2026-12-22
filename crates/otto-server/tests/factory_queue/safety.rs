//! What a start that goes wrong, an agent and somebody who left may not do to
//! the Factory queue and to a person's work.
use super::*;

fn on(flag: &std::sync::atomic::AtomicBool, value: bool) {
    flag.store(value, std::sync::atomic::Ordering::Relaxed);
}

fn id_of(item: &Value) -> String {
    item["id"].as_str().unwrap().to_string()
}

impl Host {
    fn starts_fail(&self, why: Option<Refusal>) {
        *self.agent.fails.lock().unwrap() = why;
    }

    async fn notices(&self, who: &str) -> Vec<Value> {
        let (status, got) = self
            .send(who, Method::GET, "/notifications", Value::Null)
            .await;
        assert_eq!(status, 200, "{got}");
        let list = got.as_array().or(got["notices"].as_array());
        list.expect("a list").clone()
    }

    async fn claimed(&self) -> Vec<String> {
        sqlx::query_scalar(
            "SELECT title FROM factory_items WHERE starting_run_id IS NOT NULL ORDER BY seq",
        )
        .fetch_all(&self.pool)
        .await
        .unwrap()
    }
}

/// `POST /app/kill-sessions` refuses spawns for a moment; the daemon lives on.
#[tokio::test]
async fn a_start_refused_by_a_kill_sweep_waits_again_and_starts_after_it() {
    let h = Host::new().await;
    h.settings(json!({"max_running_items": 1})).await;
    h.starts_fail(Some(|_| {
        Some(Error::Conflict("the daemon is shutting down".into()))
    }));
    let first = h.create("first", json!({})).await;
    let second = id_of(&h.create("second", json!({})).await);
    assert_eq!(first["state"], "queued", "{first}");
    assert_eq!(first["position"], 1);
    let reason = first["queue_reason"].as_str().unwrap();
    assert!(reason.contains("Sessions are being stopped"), "{reason}");
    assert_eq!(
        h.claimed().await,
        Vec::<String>::new(),
        "no slot is held by a start that is over"
    );
    // It is not stuck: a person can stop it, or leave it to start by itself.
    assert_eq!(h.control(&second, "stop").await.0, 200);
    h.starts_fail(None);
    let first = id_of(&first);
    h.until(&first, "a run", |i| i["flow_run_id"].is_string())
        .await;
    assert_eq!(h.runs().await, ["first"]);
    assert_eq!(
        h.notices(&h.me).await,
        Vec::<Value>::new(),
        "their own doing"
    );
}

#[tokio::test]
async fn a_claim_nobody_is_starting_is_released_while_otto_runs() {
    let h = Host::new().await;
    h.settings(json!({"max_running_items": 2, "auto_start": false}))
        .await;
    let never = id_of(&h.create("never stored", json!({})).await);
    let stored = id_of(&h.create("stored", json!({})).await);
    assert_eq!(h.control(&stored, "resume").await.0, 200);
    let run = h.item(&stored).await["flow_run_id"].clone();
    // The database failed (or the task did) before the run was stored, and
    // right after it.
    h.sql(
        "UPDATE factory_items SET starting_run_id = 'dead' WHERE id = ?",
        &never,
    )
    .await;
    h.sql(
        "UPDATE factory_items SET starting_run_id = flow_run_id, flow_run_id = NULL WHERE id = ?",
        &stored,
    )
    .await;
    let list = h.in_ws("items");
    let listed = h.ok(Method::GET, &list, Value::Null).await;
    assert_eq!(listed["running"], 1, "{listed}");
    assert_eq!(h.claimed().await, Vec::<String>::new());
    assert_eq!(h.item(&stored).await["flow_run_id"], run, "its own run");
    let never = h.item(&never).await;
    assert_eq!(
        (&never["state"], &never["position"]),
        (&json!("queued"), &json!(1))
    );
    assert_eq!(h.runs().await, ["stored"]);

    // A start that is only slow is nobody's to release, however often one looks.
    *h.agent.slow.lock().unwrap() = Duration::from_millis(900);
    h.settings(json!({"auto_start": true})).await;
    let mut seen = 0;
    for _ in 0..40 {
        h.ok(Method::GET, &list, Value::Null).await;
        seen += h.claimed().await.len();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(seen > 5, "it was starting while we looked ({seen})");
    assert_eq!(h.runs().await, ["never stored", "stored"], "each once");
}

#[tokio::test]
async fn a_start_that_panics_fails_its_item_and_the_next_one_goes() {
    let h = Host::new().await;
    h.settings(json!({"max_running_items": 1})).await;
    let extra = json!({"provider": "claude", "model": "panics", "start": false});
    let id = id_of(&h.create("breaks", extra).await);
    h.control(&id, "resume").await;
    let failed = h.item(&id).await;
    assert_eq!(failed["state"], "failed", "{failed}");
    assert_eq!(h.claimed().await, Vec::<String>::new());
    let next = h.create("next", json!({})).await;
    assert!(next["flow_run_id"].is_string(), "{next}");

    // After its run was stored: the item has that one, and never a second.
    let late = h.create("breaks late", json!({"start": false})).await;
    let late = id_of(&late);
    h.control(&late, "resume").await;
    let list = h.in_ws("items");
    h.ok(Method::GET, &list, Value::Null).await;
    let item = h.item(&late).await;
    assert!(item["flow_run_id"].is_string(), "{item}");
    assert_eq!(h.runs().await, ["breaks late", "next"]);
}

#[tokio::test]
async fn a_cause_the_items_share_holds_the_queue_instead_of_failing_it() {
    let h = Host::new().await;
    h.settings(json!({"max_running_items": 2})).await;
    h.starts_fail(Some(|title| {
        Some(match title {
            "own fault" => Error::Invalid("no such model".into()),
            _ => Error::Upstream("the provider is updating".into()),
        })
    }));
    // One whose start is refused for its own sake fails, and only that one.
    let own = h.create("own fault", json!({})).await;
    assert_eq!(
        (&own["state"], &own["error"]),
        (&json!("failed"), &json!("No such model"))
    );
    let mut ids = Vec::new();
    for n in 0..6 {
        ids.push(id_of(&h.create(&format!("item {n}"), json!({})).await));
    }
    tokio::time::sleep(Duration::from_millis(1200)).await;
    for (n, id) in ids.iter().enumerate() {
        let item = h.item(id).await;
        assert_eq!(item["state"], "queued", "{item}");
        assert_eq!(item["position"], n + 1, "each keeps its place");
        let reason = item["queue_reason"].as_str().unwrap();
        assert!(reason.contains("on hold"), "{reason}");
        assert!(reason.contains("The provider is updating"), "{reason}");
    }
    let body = json!({"request": "x", "repo_id": h.repo.id, "config": quick()});
    let preview = h.ok(Method::POST, &h.in_ws("preview"), body).await;
    assert_eq!(preview["starts"], "queued");
    let waiting = |got: &[Value], read: bool| {
        (got.iter())
            .filter(|n| n["title"] == "Factory work is waiting" && n["read"] == read)
            .count()
    };
    let got = h.notices(&h.me).await;
    assert_eq!(waiting(&got, false), 1, "one for all of them: {got:?}");
    assert_eq!(got.len(), 2, "and the one that failed: {got:?}");
    assert!(!json!(got).to_string().contains("updating"));

    // It is back: the queue goes on by itself, two at a time to the end.
    h.starts_fail(None);
    h.agent.permits.add_permits(20);
    for id in &ids {
        h.until_state(id, "done").await;
    }
    assert_eq!(h.runs().await.len(), 6, "each ran once");
    let got = h.notices(&h.me).await;
    assert_eq!((waiting(&got, false), waiting(&got, true)), (0, 1));
}

#[tokio::test]
async fn an_agents_item_keeps_the_workspaces_limits() {
    let h = Host::new().await;
    h.settings(json!({"max_running_items": 1, "max_parallel_agents": 1,
        "run_budget_secs": 600, "run_budget_tokens": 1_000_000}))
        .await;
    let agent = h.agent_token().await;
    let mut config = quick();
    config["max_parallel_agents"] = json!(16);
    config["run_budget_secs"] = json!(0);
    config["run_budget_tokens"] = json!(90_000_000);
    let limits = |config: &Value| {
        json!([
            config["max_parallel_agents"],
            config["run_budget_secs"],
            config["run_budget_tokens"]
        ])
    };
    let body = json!({"request": "agent's", "repo_id": h.repo.id, "config": config});
    let preview = h.in_ws("preview");
    let (_, shown) = h.send(&agent, Method::POST, &preview, body.clone()).await;
    assert_eq!(limits(&shown["config"]), json!([1, 600, 1_000_000]));
    // A person's own numbers win, as before.
    let shown = h.ok(Method::POST, &preview, body.clone()).await;
    assert_eq!(limits(&shown["config"]), json!([16, 0, 90_000_000]));

    let items = h.in_ws("items");
    let (status, item) = h.send(&agent, Method::POST, &items, body.clone()).await;
    assert_eq!(status, 201, "{item}");
    let run = item["flow_run_id"].as_str().unwrap();
    let snap = h
        .ok(Method::GET, &format!("/thread-flows/{run}"), Value::Null)
        .await;
    let ran = snap.get("run").unwrap_or(&snap);
    assert_eq!(limits(&ran["config"]), json!([1, 600, 1_000_000]));

    // A person who starts it did not write its numbers; who writes them did.
    let mut held = body.clone();
    held["start"] = json!(false);
    let (_, item) = h.send(&agent, Method::POST, &items, held).await;
    let id = id_of(&item);
    assert_eq!(h.control(&id, "queue").await.0, 200);
    let kept = h.item(&id).await;
    assert_eq!(limits(&kept["config"]), json!([1, 600, 1_000_000]));
    let path = format!("/factory/items/{id}");
    let own = h
        .ok(Method::PATCH, &path, json!({"config": body["config"]}))
        .await;
    assert_eq!(limits(&own["config"]), json!([16, 0, 90_000_000]));
}

#[tokio::test]
async fn agents_may_keep_twenty_items_waiting() {
    let h = Host::new().await;
    h.settings(json!({"max_running_items": 1})).await;
    h.create("busy", json!({})).await;
    let agent = h.agent_token().await;
    let items = h.in_ws("items");
    let body =
        |n: usize| json!({"request": format!("spam {n}"), "repo_id": h.repo.id, "config": quick()});
    // Many at once, too.
    let sent = (0..24).map(|n| h.send(&agent, Method::POST, &items, body(n)));
    let sent = futures_util::future::join_all(sent).await;
    let made: Vec<_> = sent.iter().filter(|(status, _)| *status == 201).collect();
    assert_eq!(made.len(), 20);
    let refused = sent.iter().find(|(status, _)| *status != 201).unwrap();
    assert_eq!(refused.0, 409);
    let said = refused.1["message"].as_str().unwrap();
    assert!(said.contains("20 items agents created"), "{said}");
    // A person's own are not counted, nor stopped by it; one less makes room.
    h.create("a person's", json!({})).await;
    assert_eq!(h.control(&id_of(&made[0].1), "stop").await.0, 200);
    assert_eq!(h.send(&agent, Method::POST, &items, body(30)).await.0, 201);
    assert_eq!(h.send(&agent, Method::POST, &items, body(31)).await.0, 409);
}

#[tokio::test]
async fn only_a_person_settles_what_a_run_asks() {
    let h = Host::new().await;
    let agent = h.agent_token().await;
    on(&h.agent.asks, true);
    let item = h
        .create("plan", json!({"autonomy": "ask_every_gate"}))
        .await;
    let id = id_of(&item);
    h.agent.permits.add_permits(1);
    let item = h.until_state(&id, "needs_you").await;
    let run = item["flow_run_id"].as_str().unwrap();
    let flow = format!("/thread-flows/{run}");
    let snap = h.ok(Method::GET, &flow, Value::Null).await;
    let q = snap["questions"][0]["id"].as_str().unwrap().to_string();
    let check = json!({"title": "It builds", "kind": "command", "priority": "high",
        "command": "true"});
    let (status, check) = h
        .send(&agent, Method::POST, &format!("{flow}/checks"), check)
        .await;
    assert_eq!(status, 201, "an agent may still add a check: {check}");
    let check = format!("{flow}/checks/{}", check["id"].as_str().unwrap());
    let edit = json!({"title": "It builds here"});
    let (status, said) = h.send(&agent, Method::PATCH, &check, edit).await;
    assert_eq!(status, 200, "and edit one: {said}");
    let answer = format!("{flow}/questions/{q}/answer");
    let control = format!("{flow}/control");
    for (method, path, body) in [
        (Method::POST, &answer, json!({"answer": "Continue"})),
        (Method::POST, &answer, json!({"dismiss": true})),
        (Method::POST, &control, json!({"action": "pause"})),
        (Method::POST, &control, json!({"action": "resume"})),
        (Method::POST, &control, json!({"action": "cancel"})),
        (Method::PATCH, &check, json!({"status": "not_relevant"})),
        (Method::PATCH, &check, json!({"decision": "passed"})),
    ] {
        let (status, said) = h.send(&agent, method, path, body.clone()).await;
        assert_eq!(status, 403, "{path} {body}: {said}");
    }
    let still = h.item(&id).await;
    assert_eq!(still["gates"][0]["status"], "open", "{still}");
    // A person does all of it.
    let not_relevant = json!({"status": "not_relevant"});
    h.ok(Method::PATCH, &check, not_relevant).await;
    on(&h.agent.asks, false);
    h.ok(Method::POST, &answer, json!({"answer": "blue"})).await;
    h.ok(Method::POST, &control, json!({"action": "cancel"}))
        .await;
    h.until_state(&id, "stopped").await;
}

#[tokio::test]
async fn who_left_the_workspace_gets_no_more_of_its_notices() {
    let h = Host::new().await;
    h.settings(json!({"max_running_items": 9})).await;
    on(&h.agent.asks, true);
    for (name, change) in [
        ("left", "DELETE FROM workspace_members WHERE user_id = ?"),
        (
            "no agents",
            "DELETE FROM user_feature_grants WHERE user_id = ?",
        ),
        ("disabled", "UPDATE users SET disabled = 1 WHERE id = ?"),
        ("stays", "UPDATE users SET disabled = 0 WHERE id = ?"),
    ] {
        let token = h
            .user(name, Some(WorkspaceRole::Editor), Capability::Edit)
            .await;
        let body = json!({"request": "old", "repo_id": h.repo.id, "config": quick()});
        let (status, item) = h.send(&token, Method::POST, &h.in_ws("items"), body).await;
        assert_eq!(status, 201, "{item}");
        let id = id_of(&item);
        let user: String = sqlx::query_scalar("SELECT id FROM users WHERE username = ?")
            .bind(name)
            .fetch_one(&h.pool)
            .await
            .unwrap();
        h.sql(change, &user).await;
        let path = format!("/factory/items/{id}");
        let title = json!({"title": "a plan of the others"});
        h.ok(Method::PATCH, &path, title).await;
        h.agent.permits.add_permits(1);
        h.until_state(&id, "needs_you").await;
        tokio::time::sleep(Duration::from_millis(900)).await;
        let told: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM notifications WHERE user_id = ?")
            .bind(&user)
            .fetch_one(&h.pool)
            .await
            .unwrap();
        assert_eq!(told, i64::from(name == "stays"), "{name}");
    }
}

#[tokio::test]
async fn a_waiting_item_does_not_follow_its_repository_elsewhere() {
    let h = Host::new().await;
    git_repo(&h.dir.join("ws/one"));
    git_repo(&h.dir.join("ws/two"));
    let link = h.dir.join("ws/link");
    std::os::unix::fs::symlink(h.dir.join("ws/one"), &link).unwrap();
    let repo = register(&h.pool, &h.ws.id, &h.dir.join("ws/one")).await;
    // Registered by the link, as a hand-written path may be.
    sqlx::query("UPDATE repos SET path = ? WHERE id = ?")
        .bind(link.to_str().unwrap())
        .bind(&repo.id)
        .execute(&h.pool)
        .await
        .unwrap();
    let make = async |title: &str| {
        let extra = json!({"repo_id": repo.id, "start": false});
        id_of(&h.create(title, extra).await)
    };
    let (new, old) = (make("new").await, make("old").await);
    // From before the folder was kept.
    h.sql(
        "UPDATE factory_items SET extras_json = json_remove(extras_json, '$.cwd') WHERE id = ?",
        &old,
    )
    .await;
    std::fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink(h.dir.join("ws/two"), &link).unwrap();
    h.control(&new, "resume").await;
    let failed = h.until_state(&new, "failed").await;
    let why = failed["error"].as_str().unwrap();
    assert!(why.contains("folder changed"), "{why}");
    assert_eq!(h.control(&old, "resume").await.0, 200);
    let started = h.item(&old).await;
    assert!(started["flow_run_id"].is_string(), "{started}");
    assert_eq!(h.runs().await, ["old"]);
}

#[tokio::test]
async fn an_agent_does_not_change_a_persons_item_while_it_starts() {
    let h = Host::new().await;
    let agent = h.agent_token().await;
    *h.agent.slow.lock().unwrap() = Duration::from_millis(1500);
    let id = id_of(&h.create("mine", json!({"start": false})).await);
    let path = format!("/factory/items/{id}");
    let starting = h.control(&id, "resume");
    let changes = async {
        while h.claimed().await.is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        for body in [json!({"autonomy": "hands_off"}), json!({"kind": "chore"})] {
            let (status, said) = h.send(&agent, Method::PATCH, &path, body).await;
            assert_eq!(status, 403, "{said}");
        }
        assert_eq!(h.claimed().await, ["mine"], "it was starting all along");
        // A title says nothing about the run.
        let title = json!({"title": "renamed"});
        let (status, said) = h.send(&agent, Method::PATCH, &path, title).await;
        assert_eq!(status, 200, "{said}");
    };
    let ((status, _), ()) = tokio::join!(starting, changes);
    assert_eq!(status, 200);
    let item = h.item(&id).await;
    assert_eq!(item["kind"], "feature");
    assert_eq!(item["autonomy"], "ask_before_ship", "{item}");
}

#[tokio::test]
async fn nothing_starts_in_an_archived_workspace() {
    let h = Host::new().await;
    h.settings(json!({"max_running_items": 1})).await;
    let busy = id_of(&h.create("busy", json!({})).await);
    let next = id_of(&h.create("next", json!({})).await);
    let archive = "UPDATE workspaces SET archived = 1 WHERE id = ?";
    h.sql(archive, &h.ws.id).await;
    h.agent.permits.add_permits(1);
    h.until_state(&busy, "done").await;
    tokio::time::sleep(Duration::from_millis(900)).await;
    let item = h.item(&next).await;
    assert_eq!(item["flow_run_id"], Value::Null);
    assert_eq!(item["queue_reason"], "The workspace is archived");
    let (status, said) = h.control(&next, "resume").await;
    assert_eq!(status, 409, "{said}");
    assert_eq!(h.runs().await, ["busy"]);
    h.sql("UPDATE workspaces SET archived = 0 WHERE id = ?", &h.ws.id)
        .await;
    assert_eq!(h.control(&next, "queue").await.0, 200);
    h.until(&next, "a run", |i| i["flow_run_id"].is_string())
        .await;
}

#[tokio::test]
async fn a_restart_carries_nothing_on_in_an_archived_workspace() {
    let mut h = Host::new().await;
    let id = id_of(&h.create("busy", json!({})).await);
    h.until_state(&id, "running").await;
    h.server.abort();
    let archive = "UPDATE workspaces SET archived = 1 WHERE id = ?";
    h.sql(archive, &h.ws.id).await;
    h.restart().await.spawn_recover_stale_runs();
    h.until_state(&id, "paused").await;
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let item = h.item(&id).await;
    assert_eq!(
        (&item["state"], &item["paused_by"]),
        (&json!("paused"), &json!("restart"))
    );
    assert!(!item["log"].to_string().contains("carried it on"), "{item}");
}

/// Outward-facing: whatever the autonomy, a person opens it.
#[tokio::test]
async fn only_a_person_opens_a_pull_request() {
    let h = Host::new().await;
    let agent = h.agent_token().await;
    let item = h.create("ship", json!({"autonomy": "hands_off"})).await;
    let item = h
        .until(&id_of(&item), "a run", |i| i["flow_run_id"].is_string())
        .await;
    let run = item["flow_run_id"].as_str().unwrap();
    let flow = format!("/thread-flows/{run}/pull-request");
    let ship = format!("/factory/items/{}/pull-request", id_of(&item));
    let open = json!({"dry_run": false, "title": "t", "description": "d"});
    let pr = json!({"title": "t", "body": "b", "draft": true, "head_guard": "x"});
    for (path, body) in [(&flow, &open), (&ship, &pr)] {
        let (status, said) = h.send(&agent, Method::POST, path, body.clone()).await;
        assert_eq!(status, 403, "{path}: {said}");
        let why = said["message"].as_str().unwrap();
        assert!(why.contains("only a signed-in person"), "{why}");
        // Theirs gets as far as the run, which is not finished.
        let (status, said) = h.send(&h.me, Method::POST, path, body.clone()).await;
        assert!(![200, 201, 403].contains(&status), "{path}: {said}");
    }
    let preview = json!({"dry_run": true});
    let (status, said) = h.send(&agent, Method::POST, &flow, preview).await;
    assert_ne!(status, 403, "looking sends nothing: {said}");
}
