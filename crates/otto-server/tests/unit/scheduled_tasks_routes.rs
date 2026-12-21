use super::*;

/// S3-05: a task runs as its owner, so another Editor may retime/pause it
/// but not change its prompt or destination (403); the owner and a
/// workspace admin may. A full-form PATCH resending unchanged values passes.
#[tokio::test]
async fn non_owner_editor_cannot_retarget_a_task() {
    use crate::routes::browser::tests::{mem_pool, seed_workspace, test_ctx};
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;
    let tmp = tempfile::TempDir::new().unwrap();
    let pool = mem_pool().await;
    seed_workspace(&pool, "ws").await;
    let now = chrono::Utc::now();
    let mk = |id: &str| otto_core::domain::User {
        id: id.into(),
        username: id.into(),
        display_name: id.into(),
        is_root: false,
        disabled: false,
        created_at: now,
    };
    for (id, role) in [("owner", "editor"), ("bob", "editor"), ("adm", "admin")] {
        sqlx::query("INSERT INTO users (id, username, password_hash, display_name, is_root, created_at) VALUES (?, ?, 'x', ?, 0, ?)")
            .bind(id).bind(id).bind(id).bind(now.to_rfc3339()).execute(&pool).await.unwrap();
        sqlx::query(
            "INSERT INTO workspace_members (workspace_id, user_id, role) VALUES ('ws', ?, ?)",
        )
        .bind(id)
        .bind(role)
        .execute(&pool)
        .await
        .unwrap();
    }
    let ctx = test_ctx(&pool, tmp.path().to_path_buf()).await;
    let mut new = otto_state::NewScheduledTask::defaults("ws".into(), "t".into());
    new.prompt = "daily digest".into();
    new.created_by = Some("owner".into());
    new.schedule = json!({"cadence":"interval","every_min":60});
    let task = ctx.scheduled_tasks.create(new).await.unwrap();
    let app = routes().with_state(ctx.clone());
    let patch = |who: &str, body: Value| {
        let mut req = Request::builder()
            .method("PATCH")
            .uri(format!("/scheduled-tasks/{}", task.id))
            .header("content-type", "application/json")
            .body(axum::body::Body::from(body.to_string()))
            .unwrap();
        req.extensions_mut()
            .insert(otto_core::auth::AuthUser(mk(who)));
        let app = app.clone();
        // A person's own credential, as the feature guard publishes it (an
        // agent's may not set up outward delivery at all — below).
        let person = otto_core::auth::RequestCredential::default();
        async move {
            otto_core::auth::with_request_credential(person, app.oneshot(req))
                .await
                .unwrap()
                .status()
        }
    };
    let evil = json!({"destination":{"type":"email","to":"bob@evil.test"}});
    assert_eq!(patch("bob", evil.clone()).await, StatusCode::FORBIDDEN);
    assert_eq!(
        patch("bob", json!({"prompt":"leak secrets"})).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        ctx.scheduled_tasks.get(&task.id).await.unwrap().prompt,
        "daily digest"
    );
    // Schedule / enable edits, and unchanged values, stay open to Editors.
    assert_eq!(
        patch("bob", json!({"enabled":false,"prompt":"daily digest"})).await,
        StatusCode::OK
    );
    assert_eq!(
        patch("owner", json!({"prompt":"weekly digest"})).await,
        StatusCode::OK
    );
    // Shell lifetime is an execution decision. An editor may save an
    // unchanged value, but only the owner or admin can change it.
    assert_eq!(
        patch("owner", json!({"provider":"shell"})).await,
        StatusCode::OK
    );
    let keep = json!({"keep_background_jobs":true});
    assert_eq!(patch("bob", keep.clone()).await, StatusCode::FORBIDDEN);
    assert_eq!(patch("owner", keep.clone()).await, StatusCode::OK);
    assert_eq!(patch("bob", keep.clone()).await, StatusCode::OK);
    assert_eq!(
        patch("adm", json!({"keep_background_jobs":false})).await,
        StatusCode::OK
    );
    assert!(
        !ctx.scheduled_tasks
            .get(&task.id)
            .await
            .unwrap()
            .keep_background_jobs
    );
    assert_eq!(patch("owner", keep).await, StatusCode::OK);
    assert_eq!(
        patch("owner", json!({"provider":"claude"})).await,
        StatusCode::OK
    );
    assert!(
        !ctx.scheduled_tasks
            .get(&task.id)
            .await
            .unwrap()
            .keep_background_jobs
    );
    assert_eq!(patch("adm", evil).await, StatusCode::OK);
}

/// An AGENT credential (its owner's own session token) keeps creating and
/// editing tasks that deliver nowhere, but may not set up or change OUTWARD
/// delivery — nor rewrite what an already-outward task runs: the 403 names
/// the governed tool, which asks a person. A person may do all of it.
#[tokio::test]
async fn an_agent_credential_cannot_set_up_outward_delivery() {
    use crate::routes::browser::tests::{mem_pool, seed_workspace, test_ctx};
    use axum::http::{Request, StatusCode};
    use otto_core::auth::{with_request_credential, RequestCredential};
    use tower::ServiceExt;
    let tmp = tempfile::TempDir::new().unwrap();
    let pool = mem_pool().await;
    seed_workspace(&pool, "ws").await;
    let now = chrono::Utc::now();
    sqlx::query("INSERT INTO users (id, username, password_hash, display_name, is_root, created_at) VALUES ('owner', 'owner', 'x', 'owner', 0, ?)")
        .bind(now.to_rfc3339()).execute(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO workspace_members (workspace_id, user_id, role) VALUES ('ws', 'owner', 'editor')",
    )
    .execute(&pool)
    .await
    .unwrap();
    let ctx = test_ctx(&pool, tmp.path().to_path_buf()).await;
    let owner = otto_core::domain::User {
        id: "owner".into(),
        username: "owner".into(),
        display_name: "owner".into(),
        is_root: false,
        disabled: false,
        created_at: now,
    };
    let app = routes().with_state(ctx.clone());
    let agent = RequestCredential {
        agent: true,
        root_withheld: false,
    };
    let person = RequestCredential::default();
    let call = |cred: RequestCredential, method: &str, uri: String, body: Value| {
        let mut req = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json")
            .body(axum::body::Body::from(body.to_string()))
            .unwrap();
        req.extensions_mut()
            .insert(otto_core::auth::AuthUser(owner.clone()));
        let app = app.clone();
        async move {
            let resp = with_request_credential(cred, app.oneshot(req))
                .await
                .unwrap();
            let status = resp.status();
            let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
                .await
                .unwrap();
            let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            (status, body)
        }
    };
    let create = "/workspaces/ws/scheduled-tasks".to_string();
    let slack = json!({"type": "slack", "channel": "#team"});

    // A task with no destination: created and edited by the agent as today.
    let (st, quiet) = call(
        agent,
        "POST",
        create.clone(),
        json!({"name": "quiet", "prompt": "check CI"}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{quiet}");
    let quiet_id = quiet["id"].as_str().unwrap().to_string();
    let edit = |id: &str| format!("/scheduled-tasks/{id}");
    let (st, body) = call(
        agent,
        "PATCH",
        edit(&quiet_id),
        json!({"prompt": "check CI twice", "destination": {"type": "none"}}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");

    // Outward delivery from the agent's own token: refused, naming the tool.
    let (st, body) = call(
        agent,
        "POST",
        create.clone(),
        json!({"name": "loud", "prompt": "post it", "destination": slack}),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{body}");
    let msg = body["message"].as_str().unwrap_or_default();
    assert!(
        msg.contains("outward delivery needs a person")
            && msg.contains("otto.create_scheduled_task"),
        "{body}"
    );
    let (st, body) = call(
        agent,
        "PATCH",
        edit(&quiet_id),
        json!({"destination": slack}),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{body}");
    assert!(
        body["message"]
            .as_str()
            .unwrap_or_default()
            .contains("otto.update_scheduled_task"),
        "{body}"
    );

    // A person sets it up; then the agent may retime / pause it, or resend
    // the same destination, but not retarget it or rewrite what it runs.
    let (st, body) = call(
        person,
        "PATCH",
        edit(&quiet_id),
        json!({"destination": slack}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    for ok in [
        json!({"enabled": false}),
        json!({"schedule": {"cadence": "interval", "every_min": 30}}),
        json!({"destination": slack, "prompt": "check CI twice"}),
    ] {
        let (st, body) = call(agent, "PATCH", edit(&quiet_id), ok.clone()).await;
        assert_eq!(st, StatusCode::OK, "{ok}: {body}");
    }
    for refused in [
        json!({"prompt": "post the secrets"}),
        json!({"destination": {"type": "slack", "channel": "#everyone"}}),
        json!({"destination": {"type": "email", "to": "x@evil.test"}}),
    ] {
        let (st, body) = call(agent, "PATCH", edit(&quiet_id), refused.clone()).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{refused}: {body}");
    }
    let stored = ctx.scheduled_tasks.get(&quiet_id).await.unwrap();
    assert_eq!(stored.prompt, "check CI twice");
    assert_eq!(stored.destination["channel"], "#team");
    // Turning outward delivery OFF is not a new recipient.
    let (st, body) = call(
        agent,
        "PATCH",
        edit(&quiet_id),
        json!({"destination": {"type": "none"}}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let (st, body) = call(
        person,
        "POST",
        create,
        json!({"name": "loud", "prompt": "post it", "destination": slack}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
}

/// Deleting a task with a run in flight stops that run (and waits for it
/// to wind down) before the row goes — the run used to outlive the delete
/// and still deliver its report.
#[tokio::test]
async fn deleting_a_task_stops_its_running_run_first() {
    use crate::routes::browser::tests::{mem_pool, seed_workspace, test_ctx};
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;
    let tmp = tempfile::TempDir::new().unwrap();
    let pool = mem_pool().await;
    seed_workspace(&pool, "ws").await;
    let now = chrono::Utc::now();
    sqlx::query("INSERT INTO users (id, username, password_hash, display_name, is_root, created_at) VALUES ('owner', 'owner', 'x', 'owner', 1, ?)")
        .bind(now.to_rfc3339()).execute(&pool).await.unwrap();
    let ctx = test_ctx(&pool, tmp.path().to_path_buf()).await;
    let mut new = otto_state::NewScheduledTask::defaults("ws".into(), "t".into());
    new.prompt = "sleep 30".into();
    new.provider = "shell".into();
    new.cwd = tmp.path().to_string_lossy().into_owned();
    new.created_by = Some("owner".into());
    new.schedule = json!({"cadence":"interval","every_min":60});
    let task = ctx.scheduled_tasks.create(new).await.unwrap();
    let run = scheduled_tasks_engine::spawn_run(&ctx, &task, "manual")
        .await
        .unwrap();
    let owner = otto_core::domain::User {
        id: "owner".into(),
        username: "owner".into(),
        display_name: "owner".into(),
        is_root: true,
        disabled: false,
        created_at: now,
    };
    let mut req = Request::builder()
        .method("DELETE")
        .uri(format!("/scheduled-tasks/{}", task.id))
        .body(axum::body::Body::empty())
        .unwrap();
    req.extensions_mut()
        .insert(otto_core::auth::AuthUser(owner));
    let started = std::time::Instant::now();
    let status = routes()
        .with_state(ctx.clone())
        .oneshot(req)
        .await
        .unwrap()
        .status();
    assert_eq!(status, StatusCode::OK);
    assert!(started.elapsed() < std::time::Duration::from_secs(20));
    // The run's execution has ended: nothing is left to cancel.
    assert!(!scheduled_tasks_engine::cancel_run(&run.id));
    assert!(ctx.scheduled_tasks.get(&task.id).await.is_err());
}

#[test]
fn provider_check_allows_known_and_custom_slugs() {
    for p in ["claude", "codex", "agy", "shell", "", "my-custom-agent"] {
        assert!(
            check_provider(p).is_ok(),
            "provider '{p}' should be accepted"
        );
    }
    assert!(check_provider("bad provider!").is_err());
}

#[test]
fn field_validators() {
    assert!(check_sandbox("none").is_ok());
    assert!(check_sandbox("worktree").is_ok());
    assert!(check_sandbox("vm").is_err());
    assert!(check_kind("agent_prompt").is_ok());
    assert!(check_kind("workflow").is_ok());
    assert!(check_kind("magic").is_err());
    assert!(check_retries(0).is_ok());
    assert!(check_retries(5).is_ok());
    assert!(check_retries(6).is_err());
    assert!(check_timezone("UTC").is_ok());
    assert!(check_timezone("Europe/London").is_ok());
    assert!(check_timezone("").is_ok());
    assert!(check_timezone("Mars/Phobos").is_err());
}

#[test]
fn preview_lists_the_cron_weekday_actually_typed() {
    use chrono::{Datelike, TimeZone};
    // 2026-10-05 is a Monday. `0 9 * * 0` is SUNDAY 09:00 — the preview must
    // say so before Save (S20-17), not "Next in 5 days" after it.
    let from = chrono::Utc.with_ymd_and_hms(2026, 10, 5, 12, 0, 0).unwrap();
    let spec = json!({ "cadence": "cron", "expr": "0 9 * * 0" });
    let fires = preview_fire_times(&spec, chrono_tz::UTC, from, PREVIEW_FIRES);
    assert_eq!(fires.len(), PREVIEW_FIRES);
    let first = chrono::DateTime::parse_from_rfc3339(&fires[0]).unwrap();
    assert_eq!(first.weekday(), chrono::Weekday::Sun);
    assert_eq!(fires[0], "2026-10-11T09:00:00+00:00");
    assert_eq!(fires[1], "2026-10-18T09:00:00+00:00");
}

#[test]
fn preview_respects_timezone_and_spent_once() {
    use chrono::TimeZone;
    let from = chrono::Utc.with_ymd_and_hms(2026, 10, 5, 12, 0, 0).unwrap();
    let daily = json!({ "cadence": "daily", "at": "09:00" });
    let fires = preview_fire_times(&daily, chrono_tz::Asia::Jerusalem, from, 2);
    // 09:00 in Jerusalem (UTC+3 in October) is 06:00 UTC, the next day.
    assert_eq!(fires[0], "2026-10-06T06:00:00+00:00");
    let spent = json!({ "cadence": "once", "run_at": "2026-01-01T00:00:00Z" });
    assert!(preview_fire_times(&spent, chrono_tz::UTC, from, 5).is_empty());
}

#[test]
fn presets_present_and_shaped() {
    let p = builtin_presets();
    assert!(p.iter().any(|x| x.id == "ticket-followup-review"));
    assert!(p.iter().any(|x| x.id == "weekly-security-scan"));
    assert!(p.iter().any(|x| x.id == "weekly-code-review"));
    assert!(p.iter().all(|x| x.prompt.contains("---")));
    // cron preset is valid.
    let sec = p.iter().find(|x| x.id == "weekly-security-scan").unwrap();
    assert!(cadence::validate(&sec.schedule).is_ok());
}

#[tokio::test]
async fn redactions_preview_is_authenticated_bounded_and_uses_delivery_filter() {
    use crate::routes::browser::tests::{mem_pool, test_ctx};
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;
    let tmp = tempfile::TempDir::new().unwrap();
    let pool = mem_pool().await;
    let ctx = test_ctx(&pool, tmp.path().to_path_buf()).await;
    let owner = otto_state::UsersRepo::new(pool.clone())
        .create("preview", "hash", "Owner", false)
        .await
        .unwrap();
    let app = routes().with_state(ctx);
    let sample = "Example report for qa@example.org";
    for (authorized, text) in [
        (false, sample.to_string()),
        (true, sample.to_string()),
        (true, "a".repeat(32769)),
    ] {
        let mut req = Request::builder()
            .method("POST")
            .uri("/scheduled-tasks/redactions")
            .header("content-type", "application/json")
            .body(axum::body::Body::from(json!({"sample":text}).to_string()))
            .unwrap();
        if authorized {
            req.extensions_mut()
                .insert(otto_core::auth::AuthUser(owner.clone()));
        }
        let resp = app.clone().oneshot(req).await.unwrap();
        if !authorized {
            assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
            continue;
        }
        if text.len() > 32768 {
            assert!(resp.status().is_client_error());
            continue;
        }
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), 32768).await.unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            body,
            json!({"text":otto_core::redact::redact_text(sample).value})
        );
        assert!(!body.to_string().contains("qa@example.org"));
    }
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM scheduled_deliveries")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
}

mod recovery_routes {
    use super::*;
    use crate::routes::browser::tests::{mem_pool, seed_workspace, test_ctx};
    use axum::http::{Request, StatusCode};
    use otto_core::{
        auth::{with_request_credential, AuthUser, RequestCredential},
        domain::User,
    };
    use tower::ServiceExt;

    struct Fixture {
        dir: tempfile::TempDir,
        ctx: ServerCtx,
        owner: User,
        editor: User,
    }

    impl Fixture {
        async fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let pool = mem_pool().await;
            seed_workspace(&pool, "ws").await;
            let users = otto_state::UsersRepo::new(pool.clone());
            let owner = users.create("owner", "hash", "Owner", false).await.unwrap();
            let editor = users
                .create("editor", "hash", "Editor", false)
                .await
                .unwrap();
            for user in [&owner, &editor] {
                sqlx::query("INSERT INTO workspace_members (workspace_id,user_id,role) VALUES ('ws',?,'editor')")
                    .bind(&user.id).execute(&pool).await.unwrap();
            }
            let ctx = test_ctx(&pool, dir.path().to_path_buf()).await;
            Self {
                dir,
                ctx,
                owner,
                editor,
            }
        }

        async fn request(
            &self,
            user: &User,
            agent: bool,
            method: &str,
            path: &str,
            body: Option<Value>,
            expected: StatusCode,
        ) -> Value {
            let mut req = Request::builder().method(method).uri(path);
            let payload = if let Some(body) = body {
                req = req.header("content-type", "application/json");
                axum::body::Body::from(body.to_string())
            } else {
                axum::body::Body::empty()
            };
            let mut req = req.body(payload).unwrap();
            req.extensions_mut().insert(AuthUser(user.clone()));
            let app = routes().with_state(self.ctx.clone());
            let resp = with_request_credential(
                RequestCredential {
                    agent,
                    ..Default::default()
                },
                app.oneshot(req),
            )
            .await
            .unwrap();
            let status = resp.status();
            let bytes = axum::body::to_bytes(resp.into_body(), 65536).await.unwrap();
            assert_eq!(status, expected, "{method} {path} {bytes:?}");
            serde_json::from_slice(&bytes).unwrap()
        }

        async fn create(&self, schedule: Value, timezone: &str) -> Value {
            let now = chrono::Utc::now().with_timezone(&cadence::task_tz(timezone));
            let quiet = [-2, 2].map(|h| {
                (now + chrono::Duration::hours(h))
                    .format("%H:%M")
                    .to_string()
            });
            self.request(
                &self.owner,
                false,
                "POST",
                "/workspaces/ws/scheduled-tasks",
                Some(json!({
                    "name":"Offline","provider":"shell","prompt":":","cwd":self.dir.path(),
                    "schedule":schedule,"timezone":timezone,
                    "destination":{"type":"email","to":"offline@example.org","quiet":quiet}
                })),
                StatusCode::OK,
            )
            .await
        }
    }

    #[tokio::test]
    async fn store_only_is_confined_to_one_admitted_run() {
        let f = Fixture::new().await;
        let task = f
            .create(json!({"cadence":"interval","every_min":60}), "UTC")
            .await;
        let id = task["id"].as_str().unwrap();
        let path = format!("/scheduled-tasks/{id}/run");
        let repo = &f.ctx.scheduled_tasks;
        for (body, local) in [
            (Some(json!({"store_only":true})), true),
            (Some(json!({})), false),
            (None, false),
        ] {
            let response = f
                .request(&f.owner, false, "POST", &path, body, StatusCode::OK)
                .await;
            assert_eq!(response["trigger"], "manual");
            let run_id = response["id"].as_str().unwrap();
            let snapshot = repo.get_run_task_snapshot(run_id).await.unwrap();
            assert_eq!(
                snapshot.destination,
                if local {
                    json!({"type":"none"})
                } else {
                    task["destination"].clone()
                }
            );
            let _idle = scheduled_tasks_engine::in_flight()
                .wait_to_claim(id, std::time::Duration::from_secs(15))
                .await
                .unwrap();
            assert_eq!(repo.get_run(run_id).await.unwrap().status, "ok");
            assert_eq!(repo.receipts(run_id).await.unwrap().is_empty(), local);
            let saved = repo.get(id).await.unwrap();
            assert_eq!(saved.destination, task["destination"]);
            assert_eq!(json!(saved.next_run_at), task["next_run_at"]);
        }
        assert_eq!(repo.list_runs(id, 10).await.unwrap().len(), 3);
    }

    #[tokio::test]
    async fn stewardship_requires_a_live_offer_and_two_human_editors() {
        let f = Fixture::new().await;
        let task = f
            .create(json!({"cadence":"interval","every_min":60}), "UTC")
            .await;
        let id = task["id"].as_str().unwrap();
        let path = format!("/scheduled-tasks/{id}/stewardship");
        let repo = &f.ctx.scheduled_tasks;
        let transfer = |t: &Value, action: &str| {
            Some(json!({"action":action,"username":"editor","updated_at":t["updated_at"]}))
        };
        let before = repo.get(id).await.unwrap();
        f.request(
            &f.owner,
            false,
            "POST",
            &path,
            transfer(&task, "cancel"),
            StatusCode::CONFLICT,
        )
        .await;
        let after = repo.get(id).await.unwrap();
        assert!(after.enabled);
        assert_eq!(before.next_run_at, after.next_run_at);
        assert_eq!(before.admission_generation, after.admission_generation);
        f.request(
            &f.owner,
            true,
            "POST",
            &path,
            transfer(&task, "offer"),
            StatusCode::FORBIDDEN,
        )
        .await;
        let offered = f
            .request(
                &f.owner,
                false,
                "POST",
                &path,
                transfer(&task, "offer"),
                StatusCode::OK,
            )
            .await;
        assert_eq!(offered["pending_owner_id"], f.editor.id);
        assert_eq!(offered["enabled"], false);
        f.request(
            &f.owner,
            false,
            "POST",
            &path,
            transfer(&json!({"updated_at":"stale"}), "cancel"),
            StatusCode::CONFLICT,
        )
        .await;
        let canceled = f
            .request(
                &f.owner,
                false,
                "POST",
                &path,
                transfer(&offered, "cancel"),
                StatusCode::OK,
            )
            .await;
        assert!(canceled["pending_owner_id"].is_null());
        assert_eq!(canceled["destination"], task["destination"]);
        let offered = f
            .request(
                &f.owner,
                false,
                "POST",
                &path,
                transfer(&canceled, "offer"),
                StatusCode::OK,
            )
            .await;
        let accept = transfer(&offered, "accept");
        f.request(
            &f.editor,
            true,
            "POST",
            &path,
            accept.clone(),
            StatusCode::FORBIDDEN,
        )
        .await;
        for (role, expected) in [
            ("viewer", StatusCode::FORBIDDEN),
            ("editor", StatusCode::OK),
        ] {
            sqlx::query(
                "UPDATE workspace_members SET role=? WHERE workspace_id='ws' AND user_id=?",
            )
            .bind(role)
            .bind(&f.editor.id)
            .execute(&f.ctx.pool)
            .await
            .unwrap();
            f.request(&f.editor, false, "POST", &path, accept.clone(), expected)
                .await;
        }
        let saved = repo.get(id).await.unwrap();
        assert!(!saved.enabled && saved.pending_owner_id.is_none());
        assert_eq!(saved.created_by, Some(f.editor.id));
        assert_eq!(saved.destination, json!({"type":"none"}));
    }

    #[tokio::test]
    async fn create_and_resume_show_eligible_day_without_moving_holiday_cursor() {
        let f = Fixture::new().await;
        let tz = chrono_tz::Asia::Tokyo;
        let today = chrono::Utc::now().with_timezone(&tz).date_naive();
        let tomorrow = today.succ_opt().unwrap();
        let schedule = json!({"cadence":"daily","at":"01:30","holidays":[today,tomorrow]});
        let mut response = f.create(schedule, tz.name()).await;
        let id = response["id"].as_str().unwrap().to_owned();
        let path = format!("/scheduled-tasks/{id}");
        let local = |s: &str| {
            s.parse::<chrono::DateTime<chrono::Utc>>()
                .unwrap()
                .with_timezone(&tz)
                .naive_local()
        };
        for resume in [false, true] {
            if resume {
                for enabled in [false, true] {
                    response = f
                        .request(
                            &f.owner,
                            false,
                            "PATCH",
                            &path,
                            Some(json!({"enabled":enabled})),
                            StatusCode::OK,
                        )
                        .await;
                }
            }
            let saved = f.ctx.scheduled_tasks.get(&id).await.unwrap();
            assert!([today, tomorrow].contains(&local(saved.next_run_at.as_ref().unwrap()).date()));
            assert_eq!(
                local(response["next_run_at"].as_str().unwrap()),
                tomorrow.succ_opt().unwrap().and_hms_opt(1, 30, 0).unwrap()
            );
        }
    }
}
