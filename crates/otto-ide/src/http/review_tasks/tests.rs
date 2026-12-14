use super::*;
use crate::http::security_dast::tests::{send_json, setup_fixture};
use axum::http::{Method, StatusCode};

#[tokio::test]
async fn review_task_handoff_requires_a_reviewer_who_can_open_the_reminder() {
    let (_tmp, ws, ctx, app, coordinator) = setup_fixture().await;
    let pool = ctx.pool();
    let reviewer = UsersRepo::new(pool.clone())
        .create("reviewer", "unused", "Reviewer", false)
        .await
        .unwrap();
    let grants = GrantsRepo::new(pool.clone());
    let set_role = |cap| {
        let grants = &grants;
        let reviewer = &reviewer;
        async move {
            grants
                .set_grants(&reviewer.id, &[(Feature::Agents, cap)])
                .await
                .unwrap();
        }
    };
    set_role(Capability::Edit).await;
    let (code, created) = send_json(
        &app,
        &reviewer,
        Method::POST,
        "/ide/projects",
        Some(json!({"name":"Review","primary_root":ws})),
    )
    .await;
    assert!(code.is_success());
    let project = created["project"]["id"].as_str().unwrap();
    let rows = json!([{"fingerprint":"sample","root":ws,"title":"Saved example"}]);
    sqlx::query(
        "INSERT INTO ide_security_scans(id,project_id,status,created_at,count,findings)
         VALUES ('saved',?,'completed','2026-01-01T00:00:00Z',1,?)",
    )
    .bind(project)
    .bind(rows.to_string())
    .execute(&pool)
    .await
    .unwrap();
    let path =
        format!("/ide/projects/{project}/security/scans/saved/review-task?fingerprint=sample");
    let assign = |data| send_json(&app, &coordinator, Method::PUT, &path, Some(data));
    let due = "2001-01-01T00:01:00Z";
    let (code, current) = assign(json!({"assignee":"owner","due_at":due})).await;
    assert_eq!(code, StatusCode::OK);
    let handoff = json!({"expected_id":current["task"]["id"],"assignee":"reviewer","due_at":due});
    let recipients = || {
        sqlx::query_scalar::<_, String>(
            "SELECT user_id FROM notifications WHERE source_key LIKE 'review-task:%'",
        )
        .fetch_all(&pool)
    };

    // The recipient must be able to follow the reminder. An invalid handoff
    // leaves the coordinator's assignment and existing reminder intact.
    set_role(Capability::View).await;
    assert_eq!(assign(handoff.clone()).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(
        recipients().await.unwrap(),
        std::slice::from_ref(&coordinator.id)
    );
    set_role(Capability::Edit).await;
    let (code, next) = assign(handoff).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(
        recipients().await.unwrap(),
        std::slice::from_ref(&reviewer.id)
    );
    let target = format!(
        "/ide/security/review-tasks/{}",
        next["task"]["id"].as_str().unwrap()
    );
    let (code, row) = send_json(&app, &reviewer, Method::GET, &target, None).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(row["project_id"], project);
    assert_eq!(row["fingerprint"], "sample");

    // A role change while the task is snoozed must not consume the one
    // reminder. Once the reviewer can open it again, notify exactly once.
    let (code, _) = assign(json!({
        "expected_id":next["task"]["id"], "assignee":"reviewer",
        "due_at":due, "snoozed_until":"2099-01-01T00:01:00Z"
    }))
    .await;
    assert_eq!(code, StatusCode::OK);
    set_role(Capability::View).await;
    sqlx::query("UPDATE ide_security_review_tasks SET snoozed_ms=0 WHERE project_id=?")
        .bind(project)
        .execute(&pool)
        .await
        .unwrap();
    remind_due(&ctx).await.unwrap();
    assert!(recipients().await.unwrap().is_empty());
    set_role(Capability::Edit).await;
    remind_due(&ctx).await.unwrap();
    remind_due(&ctx).await.unwrap();
    assert_eq!(
        recipients().await.unwrap(),
        std::slice::from_ref(&reviewer.id)
    );
    ctx.ide().security.shutdown().await;
}

#[tokio::test]
async fn review_task_handoff_snooze_access_and_reminder_receipt() {
    let (_tmp, ws, ctx, app, user) = setup_fixture().await;
    let pool = ctx.pool();
    let users = UsersRepo::new(pool.clone());
    let second = users
        .create("reviewer", "unused", "Reviewer", true)
        .await
        .unwrap();
    let guest = users
        .create("guest", "unused", "No access", false)
        .await
        .unwrap();
    let (_, created) = send_json(
        &app,
        &user,
        Method::POST,
        "/ide/projects",
        Some(json!({"name":"Review","primary_root":ws})),
    )
    .await;
    let project = created["project"]["id"].as_str().unwrap();
    let rows = json!([{"fingerprint":"example","root":ws,"title":"Private item"}]);
    sqlx::query(
        "INSERT INTO ide_security_scans(id,project_id,status,created_at,count,findings)
      VALUES ('saved',?,'completed','2026-01-01T00:00:00Z',1,?)",
    )
    .bind(project)
    .bind(rows.to_string())
    .execute(&pool)
    .await
    .unwrap();
    let path =
        format!("/ide/projects/{project}/security/scans/saved/review-task?fingerprint=example");
    let assign = |data| send_json(&app, &user, Method::PUT, &path, Some(data));
    let notices = || {
        sqlx::query_as::<_,(String,String,String,String,String)>("SELECT id,user_id,title,body,action_json FROM notifications WHERE source_key LIKE 'review-task:%'").fetch_all(&pool)
    };
    let overdue = "2001-01-01T00:01:00Z";
    let later = "2099-01-01T00:01:00Z";
    let (code, empty) = send_json(&app, &user, Method::GET, &path, None).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(empty, json!({"task":null,"can_edit":true}));
    assert_eq!(
        send_json(&app, &guest, Method::GET, &path, None).await.0,
        StatusCode::NOT_FOUND
    );
    for invalid in [
        json!({"assignee":"guest"}),
        json!({"assignee":"missing"}),
        json!({"assignee":"owner","snoozed_until":later}),
        json!({"assignee":"owner","reason":"a".repeat(801)}),
    ] {
        assert!(assign(invalid).await.0.is_client_error());
    }
    let initial = json!({"assignee":"owner","due_at":overdue,"reason":"Private note"});
    let (one, two) = tokio::join!(assign(initial.clone()), assign(initial));
    let first = if one.0 == StatusCode::OK {
        assert_eq!(two.0, StatusCode::CONFLICT);
        one.1
    } else {
        assert_eq!(one.0, StatusCode::CONFLICT);
        assert_eq!(two.0, StatusCode::OK);
        two.1
    };
    let id = first["task"]["id"].as_str().unwrap();
    let target = format!("/ide/security/review-tasks/{id}");
    let messages = notices().await.unwrap();
    assert_eq!(messages.len(), 1);
    let (_, owner, title, body, action) = &messages[0];
    assert_eq!(owner, &user.id);
    assert_eq!(title, "Review task due");
    assert!(!body.contains("Private"));
    assert_eq!(
        serde_json::from_str::<Value>(action).unwrap()["route"],
        format!("ide/security/review/{id}")
    );
    assert_eq!(
        send_json(&app, &second, Method::GET, &target, None).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send_json(&app, &user, Method::GET, &target, None).await.1["title"],
        "Private item"
    );
    let handoff =
        json!({"expected_id":id,"assignee":"reviewer","due_at":overdue,"snoozed_until":later});
    let (code, next) = assign(handoff.clone()).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(assign(handoff).await.0, StatusCode::CONFLICT);
    assert_eq!(
        send_json(&app, &user, Method::GET, &target, None).await.0,
        StatusCode::NOT_FOUND
    );
    remind_due(&ctx).await.unwrap();
    assert!(notices().await.unwrap().is_empty());
    sqlx::query("UPDATE ide_security_review_tasks SET snoozed_ms=0")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE users SET disabled=1 WHERE id=?")
        .bind(&second.id)
        .execute(&pool)
        .await
        .unwrap();
    remind_due(&ctx).await.unwrap();
    assert!(notices().await.unwrap().is_empty());
    sqlx::query("UPDATE users SET disabled=0 WHERE id=?")
        .bind(&second.id)
        .execute(&pool)
        .await
        .unwrap();
    let (a, b) = tokio::join!(remind_due(&ctx), remind_due(&ctx));
    a.unwrap();
    b.unwrap();
    let messages = notices().await.unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].1, second.id);
    sqlx::query("DELETE FROM notifications WHERE id=?")
        .bind(&messages[0].0)
        .execute(&pool)
        .await
        .unwrap();
    remind_due(&ctx).await.unwrap();
    assert!(notices().await.unwrap().is_empty());
    let (code, cleared) = assign(json!({"expected_id":next["task"]["id"],"assignee":null})).await;
    assert_eq!(code, StatusCode::OK);
    assert!(cleared["task"].is_null());
    assert_eq!(
        assign(json!({"assignee":"owner","due_at":overdue})).await.0,
        StatusCode::OK
    );
    assert_eq!(notices().await.unwrap().len(), 1);
    sqlx::query("DELETE FROM ide_security_scans WHERE id='saved'")
        .execute(&pool)
        .await
        .unwrap();
    assert!(notices().await.unwrap().is_empty());
    ctx.ide().security.shutdown().await;
}
