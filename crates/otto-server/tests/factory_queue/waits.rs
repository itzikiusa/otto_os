//! Something of the run that takes long, on the item: who sees what it is, who
//! decides, and what History keeps.
use super::*;

fn gate(item: &Value) -> Option<&Value> {
    (item["gates"].as_array()?.iter()).find(|g| g["kind"] == "wait" && g["status"] == "open")
}

/// Puts an open question about a command on `run`, as its engine does.
async fn asks(h: &Host, run: &str, id: &str) {
    let wait = json!([{
        "id": id, "owner": "elsewhere", "key": id, "kind": "tool",
        "what": "sleep 600 # secret-word", "started_at": chrono::Utc::now(),
        "asks_person": true, "asked_at": chrono::Utc::now(),
        "facts": "Running for 61 min. Last output: secret-word",
    }]);
    sqlx::query("UPDATE thread_flow_runs SET waits_json = ? WHERE id = ?")
        .bind(wait.to_string())
        .bind(run)
        .execute(&h.pool)
        .await
        .unwrap();
    // Any change of the run brings the item in step.
    let check = json!({"title": id, "kind": "command", "priority": "low", "command": "true"});
    let path = format!("/thread-flows/{run}/checks");
    h.ok(Method::POST, &path, check).await;
}

#[tokio::test]
async fn what_runs_long_is_decided_on_the_item_or_the_run() {
    let h = Host::new().await;
    let created = h.create("slow", json!({})).await;
    let id = created["id"].as_str().unwrap().to_string();
    let item = h.until_state(&id, "running").await;
    let run = item["flow_run_id"].as_str().unwrap().to_string();
    asks(&h, &run, "one").await;
    let item = h
        .until(&id, "the question", |i| {
            gate(i).is_some() && i["state"] == "needs_you"
        })
        .await;
    assert_eq!(item["waits"][0]["what"], "sleep 600 # secret-word");

    // Everybody sees that something is asked; what it is, only who may open
    // the thread, and only they decide.
    let editor = Some(WorkspaceRole::Editor);
    let editor = h.user("editor", editor, Capability::Edit).await;
    let agent = h.agent_token().await;
    let own = format!("/factory/items/{id}");
    let flow = format!("/thread-flows/{run}");
    let list = format!("/workspaces/{}/thread-flows", h.ws.id);
    for path in [&own, &flow, &list] {
        let (status, said) = h.send(&editor, Method::GET, path, Value::Null).await;
        assert_eq!(status, 200, "{path}: {said}");
        assert!(!said.to_string().contains("secret-word"), "{path}: {said}");
    }
    let on_item = format!(
        "{own}/gates/{}",
        gate(&item).unwrap()["id"].as_str().unwrap()
    );
    let on_run = format!("{flow}/waits/one/answer");
    for who in [&agent, &editor] {
        let action = json!({"action": "wait"});
        let (status, said) = h.send(who, Method::POST, &on_item, action).await;
        assert_eq!(status, 403, "{said}");
        let word = json!({"word": "wait"});
        let (status, said) = h.send(who, Method::POST, &on_run, word).await;
        assert_eq!(status, 403, "{said}");
    }
    assert!(gate(&h.item(&id).await).is_some(), "still open");

    let how = json!({"action": "again_how", "answer": "Use the small set secret-word"});
    let item = h.ok(Method::POST, &on_item, how).await;
    assert!(gate(&item).is_none(), "{item}");
    let answer = &item["waits"][0]["answers"][0];
    assert_eq!(answer["word"], "again");
    assert_eq!(answer["how"], "Use the small set secret-word");
    assert_eq!(answer["by"], h.owner.id);
    let log = item["log"].to_string();
    assert!(log.contains("Stopped and tried again: sleep 600"), "{log}");
    let (_, said) = h.send(&editor, Method::GET, &own, Value::Null).await;
    assert!(!said.to_string().contains("secret-word"), "{said}");

    // The same on the run itself, once.
    asks(&h, &run, "two").await;
    let path = format!("{flow}/waits/two/answer");
    for body in [
        json!({"word": "wait", "look_again_minutes": 0}),
        json!({"word": "wait", "reason": "x".repeat(2_001)}),
    ] {
        let (status, said) = h.send(&h.me, Method::POST, &path, body).await;
        assert_eq!(status, 400, "{said}");
    }
    let stop = json!({"word": "without", "reason": "Not needed"});
    let snap = h.ok(Method::POST, &path, stop.clone()).await;
    assert_eq!(
        snap["run"]["waits"][0]["answers"][0]["reason"],
        "Not needed"
    );
    let (status, said) = h.send(&h.me, Method::POST, &path, stop.clone()).await;
    assert_eq!(status, 409, "{said}");
    let nowhere = format!("{flow}/waits/none/answer");
    let (status, _) = h.send(&h.me, Method::POST, &nowhere, stop).await;
    assert_eq!(status, 404);
}
