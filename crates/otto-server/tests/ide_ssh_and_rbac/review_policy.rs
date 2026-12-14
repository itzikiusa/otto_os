//! Saved-count policies are shared, but a project's pin and its history are local.
use super::{add_member, seed_user, seed_workspace};
use axum::{
    body::Body,
    http::{Request, StatusCode},
    Router,
};
use http_body_util::BodyExt;
use otto_core::domain::{Capability, Feature};
use otto_rbac::AuthRepo;
use otto_server::ServerCtx;
use otto_state::GrantsRepo;
use serde_json::{json, Value};
use tower::ServiceExt;

struct Fixture {
    app: Router,
    pool: otto_state::DbPool,
    owner: String,
    root: String,
    _dir: tempfile::TempDir,
}

impl Fixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let pool = otto_server::test_support::mem_pool().await;
        let owner = seed_user(&pool, "owner", false).await;
        let root = seed_user(&pool, "root", true).await;
        let workspace = dir.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        seed_workspace(&pool, "ws", &workspace).await;
        add_member(&pool, "ws", &owner.id, "editor").await;
        GrantsRepo::new(pool.clone())
            .set_grants(&owner.id, &[(Feature::Agents, Capability::Edit)])
            .await
            .unwrap();
        // All folders are readable. Access to the named project is a separate decision.
        for (id, user) in [
            ("a", "owner"),
            ("b", "owner"),
            ("legacy", ""),
            ("hidden", "root"),
        ] {
            let path = workspace.join(id);
            std::fs::create_dir(&path).unwrap();
            sqlx::query(
                "INSERT INTO ide_named_projects (id, owner_user_id, name, primary_root)
                 VALUES (?, ?, ?, ?)",
            )
            .bind(id)
            .bind(user)
            .bind(id)
            .bind(path.to_string_lossy().as_ref())
            .execute(&pool)
            .await
            .unwrap();
        }
        let auth = AuthRepo::new(pool.clone());
        let owner = auth
            .issue_api_token(&owner.id, Some("test"))
            .await
            .unwrap()
            .0;
        let root = auth
            .issue_api_token(&root.id, Some("test"))
            .await
            .unwrap()
            .0;
        let ctx = ServerCtx::for_tests(&pool, dir.path().join("data")).await;
        let (api, extras) = otto_server::modules::module_routers(&ctx);
        Self {
            app: otto_server::build_router(ctx, api, extras),
            pool,
            owner,
            root,
            _dir: dir,
        }
    }

    async fn request(
        &self,
        user: &str,
        project: &str,
        change: Option<Value>,
    ) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(if change.is_some() { "POST" } else { "GET" })
            .uri(format!(
                "/api/v1/ide/projects/{project}/security/review-policy"
            ))
            .header("authorization", format!("Bearer {user}"))
            .header("content-type", "application/json")
            .body(change.map_or_else(Body::empty, |v| Body::from(v.to_string())))
            .unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let state = serde_json::from_slice(&bytes).unwrap_or_default();
        (status, state)
    }

    async fn read(&self, user: &str, project: &str) -> Value {
        let (status, state) = self.request(user, project, None).await;
        assert_eq!(status, StatusCode::OK, "{state}");
        assert!(state["revision"].is_u64());
        state
    }

    async fn apply(&self, user: &str, project: &str, before: &Value, mut action: Value) -> Value {
        action["revision"] = before["revision"].clone();
        let (status, state) = self.request(user, project, Some(action)).await;
        assert_eq!(status, StatusCode::OK, "{state}");
        assert_eq!(state["revision"], before["revision"].as_u64().unwrap() + 1);
        assert_eq!(state, self.read(user, project).await);
        state
    }
}

fn proposal(limits: &Value) -> Value {
    json!({"action":"propose","limits":limits})
}

fn change(action: &str, id: u64) -> Value {
    json!({"action":action,"version_id":id})
}

fn version<'a>(state: &'a Value, limits: &Value) -> &'a Value {
    let entry = state["versions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| &v["limits"] == limits)
        .expect("original limits retained");
    assert!(entry["id"].is_u64());
    assert_utc(entry);
    entry
}

fn assert_utc(entry: &Value) {
    let stamp =
        chrono::DateTime::parse_from_rfc3339(entry["created_at"].as_str().unwrap()).unwrap();
    assert_eq!(stamp.offset().local_minus_utc(), 0);
}

fn project_events(state: &Value) -> Vec<(&str, u64)> {
    let mut events = Vec::new();
    for entry in state["history"].as_array().unwrap() {
        assert_utc(entry);
        let action = entry["action"].as_str().unwrap();
        if matches!(action, "pin" | "unpin") {
            events.push((action, entry["version_id"].as_u64().unwrap()));
        }
    }
    events.sort_unstable();
    events
}

#[tokio::test]
async fn review_policy_notes_follow_the_event_and_reader() {
    let f = Fixture::new().await;
    let limits = json!({"version": 1, "max_open": 2});
    let mut draft = proposal(&limits);
    draft["rationale"] = json!("  Reduce the queue\r\nRevisit next week  ");
    let initial = f.read(&f.owner, "a").await;
    let proposed = f.apply(&f.owner, "a", &initial, draft).await;
    let id = version(&proposed, &limits)["id"].as_u64().unwrap();
    let root = f.read(&f.root, "b").await;
    let reason = "Reduce the queue\nRevisit next week";
    assert_eq!(proposed["history"][0]["rationale"], reason);
    assert_eq!(root["history"][0]["rationale"], reason);
    let mut promote = change("promote", id);
    promote["review_note"] = json!("Checked sample totals");
    let approved = f.apply(&f.root, "b", &root, promote).await;
    let event = approved["history"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["action"] == "promote")
        .unwrap();
    assert_eq!(event["review_note"], "Checked sample totals");
    assert!(event.get("rationale").is_none());
    let owner = f.read(&f.owner, "a").await;
    assert_eq!(owner["default_id"], id);
    assert_eq!(version(&owner, &limits)["limits"], limits);
    assert!(owner["history"]
        .as_array()
        .unwrap()
        .iter()
        .all(|e| e.get("review_note").is_none()));
    assert!(!owner.to_string().contains("Checked sample totals"));
    let mut pin = change("pin", id);
    pin["revision"] = owner["revision"].clone();
    pin["review_note"] = json!("Should not be stored");
    let (status, _) = f.request(&f.owner, "a", Some(pin)).await;
    assert!(status.is_client_error());
    assert_eq!(owner, f.read(&f.owner, "a").await);
}

#[tokio::test]
async fn review_policy_approved_versions_keep_project_pins_and_history_on_restore() {
    let f = Fixture::new().await;
    let a = json!({"version":1,"max_open":0});
    let b = json!({"version":1,"max_in_progress":4,"max_unreviewed_growth":2});
    let start = f.read(&f.owner, "a").await;
    assert_eq!(start["can_edit"], true);
    assert_eq!(start["can_promote"], false);
    assert_eq!(start.get("default_id"), Some(&Value::Null));
    assert_eq!(start.get("pin_id"), Some(&Value::Null));
    assert_eq!(start["versions"], json!([]));
    assert_eq!(start["history"], json!([]));

    let proposed = f.apply(&f.owner, "a", &start, proposal(&a)).await;
    let first = version(&proposed, &a);
    assert_eq!(first["mine"], true);
    assert_eq!(first["approved"], false);
    let id_a = first["id"].as_u64().unwrap();
    let root = f.read(&f.root, "b").await;
    assert_eq!(root["can_promote"], true);
    assert_eq!(version(&root, &a)["mine"], false);
    let approved = f.apply(&f.root, "b", &root, change("promote", id_a)).await;
    assert_eq!(approved["default_id"], id_a);
    assert_eq!(version(&approved, &a)["approved"], true);
    let pinned = f.apply(&f.owner, "a", &approved, change("pin", id_a)).await;
    assert_eq!(pinned["pin_id"], id_a);

    let next = f.apply(&f.owner, "b", &pinned, proposal(&b)).await;
    assert_eq!(next.get("pin_id"), Some(&Value::Null));
    assert_eq!(next["default_id"], id_a);
    let id_b = version(&next, &b)["id"].as_u64().unwrap();
    assert_ne!(id_a, id_b);
    let promoted = f.apply(&f.root, "b", &next, change("promote", id_b)).await;
    assert_eq!(promoted["default_id"], id_b);
    let on_a = f.read(&f.owner, "a").await;
    assert_eq!(on_a["default_id"], id_b);
    assert_eq!(on_a["pin_id"], id_a);
    let on_b = f.apply(&f.owner, "b", &promoted, change("pin", id_b)).await;
    let restored = f.apply(&f.root, "a", &on_b, change("restore", id_a)).await;
    assert_eq!(restored["default_id"], id_a);
    assert_eq!(restored["pin_id"], id_a);
    assert_eq!(restored["versions"].as_array().unwrap().len(), 2);
    for (limits, id) in [(&a, id_a), (&b, id_b)] {
        let v = version(&restored, limits);
        assert_eq!(v["id"], id);
        assert_eq!(v["approved"], true);
    }
    assert_eq!(project_events(&restored), [("pin", id_a)]);
    let history = restored["history"].as_array().unwrap();
    assert_eq!(history.len(), 6);
    for (action, id, actor) in [
        ("propose", id_a, "owner"),
        ("propose", id_b, "owner"),
        ("promote", id_a, "root"),
        ("promote", id_b, "root"),
        ("restore", id_a, "root"),
        ("pin", id_a, "owner"),
    ] {
        assert!(history
            .iter()
            .any(|e| e["action"] == action && e["version_id"] == id && e["actor_id"] == actor));
    }

    let retained = f.read(&f.owner, "b").await;
    assert_eq!(retained["pin_id"], id_b);
    assert_eq!(retained["default_id"], id_a);
    let unpinned = f
        .apply(&f.owner, "b", &retained, json!({"action":"unpin"}))
        .await;
    assert_eq!(unpinned.get("pin_id"), Some(&Value::Null));
    assert_eq!(unpinned["default_id"], id_a);
    assert_eq!(project_events(&unpinned), [("pin", id_b), ("unpin", id_b)]);
    assert!(unpinned["history"]
        .as_array()
        .unwrap()
        .iter()
        .all(|e| e.get("actor_id") == Some(&Value::Null)));
    assert_eq!(f.read(&f.root, "a").await["pin_id"], id_a);
}

#[tokio::test]
async fn review_policy_unapproved_versions_and_self_approval_do_not_change_state() {
    let f = Fixture::new().await;
    let initial = f.read(&f.root, "a").await;
    let limits = json!({"version":1,"max_open":2});
    let state = f.apply(&f.root, "a", &initial, proposal(&limits)).await;
    let id = version(&state, &limits)["id"].as_u64().unwrap();
    for (user, action, expected) in [
        (&f.root, "promote", StatusCode::FORBIDDEN),
        (&f.owner, "promote", StatusCode::FORBIDDEN),
        (&f.owner, "restore", StatusCode::FORBIDDEN),
        (&f.owner, "pin", StatusCode::BAD_REQUEST),
        (&f.root, "restore", StatusCode::BAD_REQUEST),
    ] {
        let change = json!({"revision":state["revision"],"action":action,"version_id":id});
        let (status, _) = f.request(user, "a", Some(change)).await;
        assert_eq!(status, expected, "{action}");
        assert_eq!(f.read(&f.root, "a").await, state);
    }
}

#[tokio::test]
async fn review_policy_hidden_project_and_read_only_legacy_project_are_distinct() {
    let f = Fixture::new().await;
    let initial = f.read(&f.owner, "a").await;
    let limits = json!({"version":1,"max_open":25});
    let proposed = f.apply(&f.owner, "a", &initial, proposal(&limits)).await;
    let id = version(&proposed, &limits)["id"].as_u64().unwrap();
    let approved = f
        .apply(&f.root, "hidden", &proposed, change("promote", id))
        .await;
    let pinned = f
        .apply(&f.root, "hidden", &approved, change("pin", id))
        .await;
    let mut pin = change("pin", id);
    pin["revision"] = pinned["revision"].clone();
    for body in [None, Some(pin.clone())] {
        let (status, _) = f.request(&f.owner, "hidden", body).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
    let visible = f.read(&f.owner, "legacy").await;
    assert_eq!(visible["can_edit"], false);
    assert_eq!(visible["can_promote"], false);
    assert_eq!(visible["default_id"], id);
    assert_eq!(visible.get("pin_id"), Some(&Value::Null));
    assert!(project_events(&visible).is_empty());
    let (status, _) = f.request(&f.owner, "legacy", Some(pin)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(f.read(&f.root, "hidden").await, pinned);
    assert_eq!(f.read(&f.owner, "legacy").await, visible);
}

#[tokio::test]
async fn review_policy_stale_revision_on_another_project_requires_reloading() {
    let f = Fixture::new().await;
    let first = f.read(&f.owner, "a").await;
    let stale = f.read(&f.owner, "b").await;
    let limits = json!({"version":1,"max_open":1});
    let current = f.apply(&f.owner, "a", &first, proposal(&limits)).await;
    let other = json!({"version":1,"max_open":3});
    let mut attempt = proposal(&other);
    attempt["revision"] = stale["revision"].clone();
    let (status, _) = f.request(&f.owner, "b", Some(attempt)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(f.read(&f.owner, "a").await, current);
    let refreshed = f.read(&f.owner, "b").await;
    let success = f.apply(&f.owner, "b", &refreshed, proposal(&other)).await;
    assert_eq!(success["versions"].as_array().unwrap().len(), 2);
    assert_eq!(version(&success, &limits), version(&current, &limits));
    assert_eq!(version(&success, &other)["approved"], false);
}

#[tokio::test]
async fn review_policy_stale_admin_restore_requires_a_fresh_read_after_promotion() {
    let f = Fixture::new().await;
    let other = seed_user(&f.pool, "second_admin", true).await;
    let second = AuthRepo::new(f.pool.clone())
        .issue_api_token(&other.id, Some("test"))
        .await
        .unwrap()
        .0;
    let v1 = json!({"version":1,"max_open":2});
    let v2 = json!({"version":1,"max_open":5});
    let start = f.read(&f.owner, "a").await;
    let proposed = f.apply(&f.owner, "a", &start, proposal(&v1)).await;
    let first = version(&proposed, &v1)["id"].as_u64().unwrap();
    let approved = f
        .apply(&f.root, "a", &proposed, change("promote", first))
        .await;
    let pending = f.apply(&f.owner, "a", &approved, proposal(&v2)).await;
    let next = version(&pending, &v2)["id"].as_u64().unwrap();
    assert_ne!(first, next);

    let snapshot_a = f.read(&f.root, "a").await;
    let snapshot_b = f.read(&second, "a").await;
    assert_eq!(snapshot_a, snapshot_b);
    assert_eq!(snapshot_b["can_promote"], true);
    assert_eq!(snapshot_b["default_id"], first);
    assert_eq!(version(&snapshot_b, &v2)["approved"], false);
    let promoted = f
        .apply(&f.root, "a", &snapshot_a, change("promote", next))
        .await;
    assert_eq!(promoted["history"].as_array().unwrap().len(), 4);
    assert_eq!(version(&promoted, &v2)["approved"], true);

    let mut stale = change("restore", first);
    stale["revision"] = snapshot_b["revision"].clone();
    let (status, _) = f.request(&second, "a", Some(stale)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let refreshed = f.read(&second, "a").await;
    // Neither administrator authored a proposal, so their complete views
    // must match, including every history entry and the current revision.
    assert_eq!(refreshed, promoted);
    assert_eq!(refreshed.get("pin_id"), Some(&Value::Null));
    assert_eq!(refreshed["default_id"], next);

    let restored = f
        .apply(&second, "a", &refreshed, change("restore", first))
        .await;
    assert_eq!(restored["versions"], promoted["versions"]);
    assert_eq!(restored.get("pin_id"), Some(&Value::Null));
    assert_eq!(restored["default_id"], first);
    let history = restored["history"].as_array().unwrap();
    assert_eq!(history.len(), 5);
    assert!(history.iter().any(|event| event["action"] == "restore"
        && event["version_id"] == first
        && event["actor_id"] == other.id));
    assert_eq!(f.read(&f.root, "a").await, restored);
}

#[tokio::test]
async fn review_policy_same_revision_writers_commit_one_proposal() {
    let f = Fixture::new().await;
    let start = f.read(&f.owner, "a").await;
    let a = json!({"version":1,"max_open":11});
    let b = json!({"version":1,"max_open":22});
    let at_start = |limits: &Value| {
        let mut body = proposal(limits);
        body["revision"] = start["revision"].clone();
        Some(body)
    };
    // Both handlers receive the same collection revision. Either may win.
    let (left, right) = tokio::join!(
        f.request(&f.owner, "a", at_start(&a)),
        f.request(&f.root, "b", at_start(&b))
    );
    let (limits, winner, actor) = match (left.0, right.0) {
        (StatusCode::OK, StatusCode::CONFLICT) => (&a, left.1, "owner"),
        (StatusCode::CONFLICT, StatusCode::OK) => (&b, right.1, "root"),
        statuses => panic!("expected one commit and one conflict, got {statuses:?}"),
    };
    let owner_view = f.read(&f.owner, "a").await;
    let root_view = f.read(&f.root, "b").await;
    let revision = start["revision"].as_u64().unwrap() + 1;
    for state in [&winner, &owner_view, &root_view] {
        assert_eq!(state["revision"], revision);
        assert_eq!(state["versions"].as_array().unwrap().len(), 1);
        assert_eq!(state["history"].as_array().unwrap().len(), 1);
        let event = &state["history"][0];
        assert_eq!(event["action"], "propose");
        assert_eq!(event["version_id"], version(state, limits)["id"]);
    }
    assert_eq!(root_view["history"][0]["actor_id"], actor);
    assert_eq!(owner_view["history"][0].get("actor_id"), Some(&Value::Null));
    assert_eq!(version(&winner, limits)["mine"], true);
    assert_eq!(version(&owner_view, limits)["mine"], actor == "owner");
    assert_eq!(version(&root_view, limits)["mine"], actor == "root");
}

#[tokio::test]
async fn review_policy_rejects_invalid_limits_without_consuming_the_revision() {
    let f = Fixture::new().await;
    let initial = f.read(&f.owner, "a").await;
    for limits in [
        json!({"version":1}),
        json!({"version":2,"max_open":1}),
        json!({"version":1,"max_open":null,"max_in_progress":1}),
        json!({"version":1,"max_open":-1}),
        json!({"version":1,"max_open":1.5}),
        json!({"version":1,"max_open":9_007_199_254_740_992_u64}),
        json!({"version":1,"max_open":1,"other":2}),
    ] {
        let mut change = proposal(&limits);
        change["revision"] = initial["revision"].clone();
        let (status, _) = f.request(&f.owner, "a", Some(change)).await;
        assert!(
            matches!(
                status,
                StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY
            ),
            "{limits} gave {status}"
        );
    }
    assert_eq!(f.read(&f.owner, "a").await, initial);
    let largest = json!({"version":1,"max_open":9_007_199_254_740_991_u64});
    let accepted = f.apply(&f.owner, "a", &initial, proposal(&largest)).await;
    assert_eq!(version(&accepted, &largest)["mine"], true);
}
