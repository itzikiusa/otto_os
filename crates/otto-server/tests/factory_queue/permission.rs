//! A worker's permission request on the item: what the person sees, who may
//! answer it, and what History keeps.
use super::*;
use otto_agent_protocol::runtime::Asked;
use otto_flows::executor::PermissionAsk;

impl Agent {
    pub(super) async fn ask(
        &self,
        command: &str,
        progress: &mpsc::UnboundedSender<AgentProgress>,
        cancel: &CancelSignal,
    ) -> Result<()> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        *self.asked.lock().unwrap() = Some(tx);
        let _ = progress.send(AgentProgress::Asks(Box::new(PermissionAsk {
            thread: "worker".into(),
            request: "request".into(),
            asked: Asked {
                call: Some(("Bash".into(), json!({"command": command}))),
                shown: command.into(),
                secret: false,
                reason: Some("It reaches a remote".into()),
            },
            elsewhere: false,
        })));
        tokio::select! {
            answer = rx => answer.map_err(|_| Error::Conflict("gone".into())),
            () = cancel.cancelled() => Err(Error::Conflict("cancelled".into())),
        }
    }
}

fn gate(item: &Value) -> Option<&Value> {
    (item["gates"].as_array()?.iter()).find(|g| g["kind"] == "permission" && g["status"] == "open")
}

#[tokio::test]
async fn a_push_waits_on_the_item_for_the_person_it_works_for() {
    let h = Host::new().await;
    *h.agent.wants.lock().unwrap() = Some("git push origin main");
    h.agent.permits.add_permits(10);
    let created = h.create("push it", json!({"autonomy": "hands_off"})).await;
    let id = created["id"].as_str().unwrap();
    let item = (h.until(id, "the permission", |i| {
        i["state"] == "needs_you" && gate(i).is_some()
    }))
    .await;
    let waiting = item["waiting_on"].as_str().unwrap();
    assert!(waiting.contains("permission"), "{item}");
    let open = gate(&item).unwrap();
    let body = open["body"].as_str().unwrap();
    assert!(body.starts_with("git push origin main\n"), "{body}");
    assert!(body.contains("It reaches a remote"), "{body}");
    assert_eq!(open["ref"]["type"], "permission");
    // The notice follows the item's new state.
    let mut told = String::new();
    for _ in 0..200 {
        let (_, notices) = (h.send(&h.me, Method::GET, "/notifications", Value::Null)).await;
        told = notices.to_string();
        if told.contains("needs your permission to run a command") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(told.contains("needs your permission to run a command"));
    assert!(!told.contains("git push"), "a notice quotes no command");

    // Not an agent, and not just any editor: as in the thread itself.
    let path = format!("/factory/items/{id}/gates/{}", open["id"].as_str().unwrap());
    let allow = json!({"action": "allow"});
    let role = Some(WorkspaceRole::Editor);
    let editor = h.user("editor", role, Capability::Edit).await;
    for who in [h.agent_token().await, editor] {
        let (status, said) = h.send(&who, Method::POST, &path, allow.clone()).await;
        assert_eq!(status, 403, "{said}");
    }
    assert!(h.agent.answers.lock().unwrap().is_empty());
    assert!(gate(&h.item(id).await).is_some(), "still open");

    let role = Some(WorkspaceRole::Admin);
    let admin = h.user("admin", role, Capability::Edit).await;
    let deny = json!({"action": "deny_note", "answer": "The pull request does that"});
    let (status, said) = h.send(&admin, Method::POST, &path, deny).await;
    assert_eq!(status, 200, "{said}");
    let answers = h.agent.answers.lock().unwrap().clone();
    let why = answers[0].1.as_deref().unwrap();
    assert!(why.contains("The pull request does that"), "{why}");
    let done = h.until(id, "the end", |i| {
        gate(i).is_none() && i["state"] != "needs_you"
    });
    let log = done.await["log"].clone();
    let rows: Vec<&Value> = (log.as_array().unwrap().iter())
        .filter(|l| l["text"].as_str().unwrap().contains("git push origin main"))
        .filter(|l| l["by"] != "otto")
        .collect();
    let [row] = rows.as_slice() else {
        panic!("one decision: {log}");
    };
    assert_eq!(
        (&row["by"], &row["by_name"]),
        (&json!("you"), &json!("admin"))
    );
    let text = row["text"].as_str().unwrap();
    assert!(text.starts_with("Denied: git push origin main"), "{text}");
    assert!(text.contains("It reaches a remote") && text.contains("Waited: "));
}

/// The worker's thread is its owner's and the admins': whoever else may see
/// the run learns that a request is open, not what it is.
#[tokio::test]
async fn only_who_may_open_the_thread_reads_the_command() {
    let h = Host::new().await;
    *h.agent.wants.lock().unwrap() = Some("git push origin main");
    h.agent.permits.add_permits(10);
    let created = h.create("push it", json!({"autonomy": "hands_off"})).await;
    let id = created["id"].as_str().unwrap().to_string();
    let item = (h.until(&id, "the permission", |i| gate(i).is_some())).await;
    let run = item["flow_run_id"].as_str().unwrap().to_string();
    let reads = |id: &str, run: &str| {
        [
            format!("/factory/items/{id}"),
            format!("/thread-flows/{run}"),
            format!("/workspaces/{}/thread-flows", h.ws.id),
        ]
    };
    let viewer = Some(WorkspaceRole::Viewer);
    let viewer = h.user("viewer", viewer, Capability::View).await;
    let admin = h
        .user("admin", Some(WorkspaceRole::Admin), Capability::View)
        .await;
    let secret = |v: &Value| {
        let text = v.to_string();
        text.contains("git push") || text.contains("It reaches a remote")
    };
    for path in reads(&id, &run) {
        for (who, sees) in [(&h.me, true), (&admin, true), (&viewer, false)] {
            let (status, said) = h.send(who, Method::GET, &path, Value::Null).await;
            assert_eq!(status, 200, "{path}: {said}");
            assert_eq!(secret(&said), sees, "{path}: {said}");
            assert!(said.to_string().contains("permission"), "{path}: {said}");
        }
    }
    let (_, open) = h
        .send(
            &viewer,
            Method::GET,
            &format!("/thread-flows/{run}"),
            Value::Null,
        )
        .await;
    let asked = &open["run"]["permissions"][0];
    assert_eq!(asked["status"], "waiting", "{asked}");
    assert_eq!(asked["command"], "", "{asked}");

    // Decided, it stays out of the item's history for them too.
    let gate_id = gate(&item).unwrap()["id"].as_str().unwrap();
    let path = format!("/factory/items/{id}/gates/{gate_id}");
    let why = "no git push from here";
    let denied = json!({"action": "deny", "note": why});
    h.ok(Method::POST, &path, denied).await;
    h.until(&id, "the end", |i| {
        gate(i).is_none() && i["state"] != "needs_you"
    })
    .await;
    for path in reads(&id, &run) {
        let (_, said) = h.send(&viewer, Method::GET, &path, Value::Null).await;
        assert!(!secret(&said), "{path}: {said}");
    }
    let (_, said) = h
        .send(
            &admin,
            Method::GET,
            &format!("/factory/items/{id}"),
            Value::Null,
        )
        .await;
    assert!(said["gates"].to_string().contains(why), "{said}");
}
