//! Scheduled-task engine tests that need a full [`ServerCtx`] (the engine itself
//! lives in `otto-automation`, which cannot build one): the admission boundary
//! under concurrent schedule edits, and the HTTP edit → settlement fence.

#![allow(clippy::disallowed_methods)] // tests: plain sync fs / process / secret store is fine

use chrono::{DateTime, Utc};
use otto_core::domain::ScheduledTask;
use otto_state::{FinishRun, NewScheduledRun};
use serde_json::json;

use crate::cadence;
use crate::scheduled_tasks_engine::{open_run, settle_schedule};
use crate::state::ServerCtx;

async fn admission_fixture() -> (tempfile::TempDir, ServerCtx, ScheduledTask) {
    use crate::routes::browser::tests::{mem_pool, seed_workspace, test_ctx};
    let tmp = tempfile::TempDir::new().unwrap();
    let pool = mem_pool().await;
    seed_workspace(&pool, "snapshot-ws").await;
    let ctx = test_ctx(&pool, tmp.path().to_path_buf()).await;
    let mut new =
        otto_state::NewScheduledTask::defaults("snapshot-ws".into(), "Captured occurrence".into());
    new.schedule = json!({"cadence":"once","run_at":"2000-01-01T10:00:00Z"});
    ctx.scheduled_tasks.create(new).await.unwrap();
    // The scheduler actually captures these rows before spawning run_task.
    let captured = ctx.scheduled_tasks.list_enabled().await.unwrap().remove(0);
    assert!(cadence::is_due_since(
        &captured.schedule,
        None,
        None,
        Utc::now(),
        chrono_tz::UTC,
    ));
    (tmp, ctx, captured)
}

async fn stale_schedule_admission(edits: Vec<otto_state::ScheduledTaskPatch>) {
    let (_tmp, ctx, captured) = admission_fixture().await;
    let mut events = ctx.events.subscribe();
    let (release, wait) = tokio::sync::oneshot::channel();
    let pending_ctx = ctx.clone();
    let pending_task = captured.clone();
    let pending = tokio::spawn(async move {
        wait.await.unwrap();
        // This is the actual run_task / spawn_run admission boundary, before
        // complete_run can execute a provider or deliver output.
        open_run(&pending_ctx, &pending_task, "schedule").await
    });
    for edit in edits {
        ctx.scheduled_tasks
            .update(&captured.id, edit)
            .await
            .unwrap();
    }
    let edited = ctx.scheduled_tasks.get(&captured.id).await.unwrap();
    release.send(()).unwrap();
    let result = pending.await.unwrap();
    let rows = ctx
        .scheduled_tasks
        .list_runs(&captured.id, 10)
        .await
        .unwrap();
    assert!(rows.is_empty(), "stale scheduled snapshot opened a run row");
    assert!(
        result.is_err(),
        "stale admission must stop before execution"
    );
    assert!(
        events.try_recv().is_err(),
        "rejected admission announced a run"
    );
    let after = ctx.scheduled_tasks.get(&captured.id).await.unwrap();
    assert_eq!(after.schedule, edited.schedule);
    assert_eq!(after.enabled, edited.enabled);
    assert_eq!(after.last_run_at, edited.last_run_at);
    assert_eq!(after.schedule_generation, edited.schedule_generation);
}

#[tokio::test]
async fn review5_scheduled_admission_rejects_disabled_snapshot() {
    stale_schedule_admission(vec![otto_state::ScheduledTaskPatch {
        enabled: Some(false),
        ..Default::default()
    }])
    .await;
}

#[tokio::test]
async fn review5_scheduled_admission_rejects_retimed_snapshot() {
    stale_schedule_admission(vec![otto_state::ScheduledTaskPatch {
        schedule: Some(json!({"cadence":"once","run_at":"2099-01-01T10:00:00Z"})),
        ..Default::default()
    }])
    .await;
}

#[tokio::test]
async fn review5_scheduled_admission_rejects_disable_enable_aba() {
    stale_schedule_admission(vec![
        otto_state::ScheduledTaskPatch {
            enabled: Some(false),
            ..Default::default()
        },
        otto_state::ScheduledTaskPatch {
            enabled: Some(true),
            ..Default::default()
        },
    ])
    .await;
}

#[tokio::test]
async fn review5_scheduled_admission_rejects_retime_aba() {
    stale_schedule_admission(vec![
        otto_state::ScheduledTaskPatch {
            schedule: Some(json!({"cadence":"once","run_at":"2099-01-01T10:00:00Z"})),
            ..Default::default()
        },
        otto_state::ScheduledTaskPatch {
            schedule: Some(json!({"cadence":"once","run_at":"2000-01-01T10:00:00Z"})),
            ..Default::default()
        },
    ])
    .await;
}

#[tokio::test]
async fn review5_scheduled_admission_fresh_resumed_snapshot_runs() {
    let (_tmp, ctx, captured) = admission_fixture().await;
    for enabled in [false, true] {
        ctx.scheduled_tasks
            .update(
                &captured.id,
                otto_state::ScheduledTaskPatch {
                    enabled: Some(enabled),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
    }
    let fresh = ctx.scheduled_tasks.get(&captured.id).await.unwrap();
    // Eligibility changes must not invalidate an already-admitted run's
    // settlement identity (the review4_once_pause tests cover completion).
    assert_eq!(fresh.schedule_generation, captured.schedule_generation);
    let run = open_run(&ctx, &fresh, "schedule").await.unwrap();
    assert_eq!(run.trigger, "schedule");
    assert_eq!(
        ctx.scheduled_tasks
            .list_runs(&fresh.id, 10)
            .await
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn review5_scheduled_admission_content_edit_preserves_eligibility() {
    let (_tmp, ctx, captured) = admission_fixture().await;
    ctx.scheduled_tasks
        .update(
            &captured.id,
            otto_state::ScheduledTaskPatch {
                name: Some("Renamed".into()),
                prompt: Some("New prompt".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let run = open_run(&ctx, &captured, "schedule").await.unwrap();
    assert_eq!(run.task_id, captured.id);
}

#[tokio::test]
async fn review5_scheduled_admission_manual_run_allows_disabled_task() {
    let (_tmp, ctx, captured) = admission_fixture().await;
    let disabled = ctx
        .scheduled_tasks
        .update(
            &captured.id,
            otto_state::ScheduledTaskPatch {
                enabled: Some(false),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let run = open_run(&ctx, &disabled, "manual").await.unwrap();
    assert_eq!(run.trigger, "manual");
    assert_eq!(
        ctx.scheduled_tasks
            .list_runs(&disabled.id, 10)
            .await
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn review5_scheduled_admission_same_snapshot_has_one_running_row() {
    let (_tmp, ctx, captured) = admission_fixture().await;
    let (first, second) = tokio::join!(
        open_run(&ctx, &captured, "schedule"),
        open_run(&ctx, &captured, "schedule"),
    );
    assert_eq!(usize::from(first.is_ok()) + usize::from(second.is_ok()), 1);
    assert_eq!(
        ctx.scheduled_tasks
            .list_runs(&captured.id, 10)
            .await
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn review4_schedule_http_edit_and_away_back_fence_actual_settlement() {
    use crate::routes::browser::tests::{mem_pool, root_user, seed_workspace, test_ctx};
    use tower::ServiceExt;
    let tmp = tempfile::TempDir::new().unwrap();
    let pool = mem_pool().await;
    seed_workspace(&pool, "ws").await;
    let ctx = test_ctx(&pool, tmp.path().to_path_buf()).await;
    let app = crate::routes::scheduled_tasks::routes().with_state(ctx.clone());
    for status in ["ok", "error", "canceled"] {
        for old_schedule in [
            json!({"cadence":"once","run_at":"2099-10-05T10:00:00Z"}),
            json!({"cadence":"interval","every_min":60}),
        ] {
            let mut new = otto_state::NewScheduledTask::defaults("ws".into(), status.into());
            new.schedule = old_schedule;
            let dispatched = ctx.scheduled_tasks.create(new).await.unwrap();
            let run = ctx
                .scheduled_tasks
                .create_run(NewScheduledRun {
                    task_id: dispatched.id.clone(),
                    workspace_id: "ws".into(),
                    trigger: "schedule".into(),
                })
                .await
                .unwrap();
            for time in ["11:00:00", "10:00:00"] {
                let body =
                    json!({"schedule":{"cadence":"once","run_at":format!("2099-10-05T{time}Z")}});
                let mut request = axum::http::Request::builder()
                    .method("PATCH")
                    .uri(format!("/scheduled-tasks/{}", dispatched.id))
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(body.to_string()))
                    .unwrap();
                request
                    .extensions_mut()
                    .insert(otto_core::auth::AuthUser(root_user()));
                let response = app.clone().oneshot(request).await.unwrap();
                assert_eq!(response.status(), axum::http::StatusCode::OK);
            }
            let retimed = ctx.scheduled_tasks.get(&dispatched.id).await.unwrap();
            assert_eq!(
                retimed.schedule_generation,
                dispatched.schedule_generation + 2
            );
            ctx.scheduled_tasks
                .finish_run(
                    &run.id,
                    FinishRun {
                        status: status.into(),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            settle_schedule(
                &ctx.scheduled_tasks,
                &dispatched,
                status,
                "2099-10-05T10:02:00Z".parse().unwrap(),
            )
            .await
            .unwrap();
            let after = ctx.scheduled_tasks.get(&dispatched.id).await.unwrap();
            assert_eq!(after.next_run_at, retimed.next_run_at);
            assert!(after.last_run_at.is_none());
            assert!(cadence::is_due_since(
                &after.schedule,
                None,
                None,
                "2099-10-05T10:00:00Z".parse().unwrap(),
                chrono_tz::UTC
            ));
            assert_eq!(
                ctx.scheduled_tasks.get_run(&run.id).await.unwrap().status,
                status
            );
            // Ordinary content changes preserve this generation; its own
            // completion still consumes exactly this new occurrence.
            let edited = ctx
                .scheduled_tasks
                .update(
                    &after.id,
                    otto_state::ScheduledTaskPatch {
                        name: Some("renamed".into()),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            assert_eq!(edited.schedule_generation, after.schedule_generation);
            settle_schedule(
                &ctx.scheduled_tasks,
                &after,
                "ok",
                "2099-10-05T10:03:00Z".parse().unwrap(),
            )
            .await
            .unwrap();
            let done = ctx.scheduled_tasks.get(&after.id).await.unwrap();
            let cursor = done
                .last_run_at
                .as_deref()
                .map(|s| s.parse::<DateTime<Utc>>().unwrap());
            assert!(!cadence::is_due_since(
                &done.schedule,
                cursor,
                None,
                "2099-10-05T11:00:00Z".parse().unwrap(),
                chrono_tz::UTC
            ));
        }
    }
}

/// S3-08: a workflow task whose workflow is still busy with an earlier run is
/// recorded `skipped` — not `error` (which also fired a "Scheduled task
/// failed" notice for what is normal overlap on a short cadence).
#[tokio::test]
async fn workflow_task_overlap_is_recorded_skipped_not_error() {
    use crate::routes::browser::tests::{mem_pool, seed_workspace, test_ctx};
    let tmp = tempfile::TempDir::new().unwrap();
    let pool = mem_pool().await;
    seed_workspace(&pool, "wf-ws").await;
    sqlx::query("INSERT INTO users(id,username,password_hash,display_name,is_root,created_at) VALUES('u','u','x','U',0,?)")
        .bind(chrono::Utc::now().to_rfc3339())
        .execute(&pool)
        .await
        .unwrap();
    let ctx = test_ctx(&pool, tmp.path().to_path_buf()).await;
    let wfs = otto_state::WorkflowsRepo::new(ctx.pool.clone());
    let wf = wfs
        .create(
            &"wf-ws".into(),
            "Long",
            "",
            "",
            &otto_core::workflows::WorkflowGraph::default(),
            &"u".into(),
        )
        .await
        .unwrap();
    // An earlier run (a trigger, a manual run) is still in flight.
    wfs.create_run(&wf.id, &"wf-ws".into(), &json!({}), None)
        .await
        .unwrap();
    let mut new = otto_state::NewScheduledTask::defaults("wf-ws".into(), "Hand-off".into());
    new.kind = "workflow".into();
    new.workflow_id = Some(wf.id.clone());
    new.schedule = json!({"cadence":"interval","every_min":15});
    let task = ctx.scheduled_tasks.create(new).await.unwrap();
    let run_id = crate::scheduled_tasks_engine::run_task(&ctx, &task, "manual")
        .await
        .unwrap();
    let run = ctx.scheduled_tasks.get_run(&run_id).await.unwrap();
    assert_eq!(run.status, "skipped", "{run:?}");
    assert!(run.error.unwrap_or_default().contains("still in progress"));
    assert_eq!(
        ctx.scheduled_tasks
            .get(&task.id)
            .await
            .unwrap()
            .last_status
            .as_deref(),
        Some("skipped")
    );
}

/// Recovery uses only durable run state: the original context is discarded
/// before the waiter starts. Distinct unknown destinations exercise the real
/// delivery dispatcher without making any network request.
async fn recovered_handoff(legacy: bool, malformed: bool, workflow_status: &str, edit_after: bool) {
    // A legacy run (no snapshot) recovers from the task only while the task
    // is unchanged since the run started (sweep 2026-10-11 A3).
    let refused = malformed || (legacy && edit_after);
    use crate::routes::browser::tests::test_ctx;
    use crate::scheduled_tasks_engine::resume_workflow_handoff;
    let (tmp, ctx, initial) = admission_fixture().await;
    sqlx::query("INSERT INTO users(id,username,password_hash,display_name,is_root,created_at) VALUES('recovery-u','recovery-u','x','U',0,?)")
        .bind(Utc::now().to_rfc3339()).execute(&ctx.pool).await.unwrap();
    let wfs = otto_state::WorkflowsRepo::new(ctx.pool.clone());
    let wf = wfs
        .create(
            &initial.workspace_id,
            "Recovered workflow",
            "",
            "",
            &otto_core::workflows::WorkflowGraph::default(),
            &"recovery-u".into(),
        )
        .await
        .unwrap();
    let task = ctx
        .scheduled_tasks
        .update(
            &initial.id,
            otto_state::ScheduledTaskPatch {
                workflow_id: Some(Some(wf.id.clone())),
                destination: Some(json!({"type":"admitted-destination-A"})),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let run = if legacy {
        ctx.scheduled_tasks
            .create_run(NewScheduledRun {
                task_id: task.id.clone(),
                workspace_id: task.workspace_id.clone(),
                trigger: "schedule".into(),
            })
            .await
            .unwrap()
    } else {
        open_run(&ctx, &task, "schedule").await.unwrap()
    };
    if malformed {
        sqlx::query("UPDATE scheduled_task_runs SET admitted_task_json='{' WHERE id=?")
            .bind(&run.id)
            .execute(&ctx.pool)
            .await
            .unwrap();
    }
    let workflow_run = wfs
        .create_run(&wf.id, &task.workspace_id, &json!({}), None)
        .await
        .unwrap();
    ctx.scheduled_tasks
        .set_run_workflow_run(&run.id, &workflow_run.id)
        .await
        .unwrap();
    let edited = if edit_after {
        ctx.scheduled_tasks
            .update(
                &task.id,
                otto_state::ScheduledTaskPatch {
                    schedule: Some(json!({"cadence":"once","run_at":"2000-01-01T11:00:00Z"})),
                    destination: Some(json!({"type":"edited-destination-B"})),
                    ..Default::default()
                },
            )
            .await
            .unwrap()
    } else {
        task.clone()
    };
    let pool = ctx.pool.clone();
    drop(ctx);
    let fresh = test_ctx(&pool, tmp.path().to_path_buf()).await;
    let pending = fresh
        .scheduled_tasks
        .list_running_workflow_handoffs()
        .await
        .unwrap();
    assert_eq!(pending.len(), 1);
    let mut events = fresh.events.subscribe();
    resume_workflow_handoff(&fresh, pending[0].clone());
    sqlx::query("UPDATE workflow_runs SET status=?, finished_at=? WHERE id=?")
        .bind(workflow_status)
        .bind(Utc::now().to_rfc3339())
        .bind(&workflow_run.id)
        .execute(&pool)
        .await
        .unwrap();
    // The terminal event follows both the run write and schedule settlement.
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let row = fresh.scheduled_tasks.get_run(&run.id).await.unwrap();
            if row.status != "running" {
                if refused {
                    break;
                }
                if let Ok(otto_core::event::Event::ScheduledTaskRunUpdated { .. }) =
                    events.try_recv()
                {
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("recovered run did not settle");
    let after = fresh.scheduled_tasks.get(&task.id).await.unwrap();
    assert_eq!(after.schedule_generation, edited.schedule_generation);
    if edit_after {
        assert!(
            after.last_run_at.is_none(),
            "old completion consumed the retimed occurrence"
        );
        assert!(cadence::is_due_since(
            &after.schedule,
            None,
            None,
            Utc::now(),
            chrono_tz::UTC
        ));
    } else {
        assert!(after.last_run_at.is_some(), "the occurrence is settled");
    }
    let done = fresh.scheduled_tasks.get_run(&run.id).await.unwrap();
    assert!(!done.delivered);
    if refused {
        assert_eq!(done.status, "error");
        assert!(done
            .error
            .unwrap_or_default()
            .contains("admission snapshot"));
        assert!(done.delivery_error.is_none());
        assert!(done.report_path.is_none());
    } else {
        assert_eq!(
            done.status,
            if workflow_status == "success" {
                "ok"
            } else {
                "error"
            }
        );
        if workflow_status == "success" {
            assert_eq!(
                done.delivery_error.as_deref(),
                Some("unknown destination type 'admitted-destination-A'")
            );
        } else {
            assert!(done.delivery_error.is_none());
        }
        let path = done.report_path.unwrap();
        assert!(
            path.contains(&run.id),
            "success and failure reports must belong to their run"
        );
        assert!(tokio::fs::read_to_string(path)
            .await
            .unwrap()
            .contains("Recovered workflow"));
    }
    assert_eq!(
        fresh
            .scheduled_tasks
            .list_runs(&task.id, 10)
            .await
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn quality_recovered_handoff_preserves_admitted_generation_and_destination() {
    recovered_handoff(false, false, "success", true).await;
}

#[tokio::test]
async fn quality_legacy_handoff_does_not_consume_or_deliver_edited_task() {
    recovered_handoff(true, false, "success", true).await;
}

/// Sweep 2026-10-11 A3: a hand-off admitted before migration 0178 (or by a
/// rolled-back daemon) and interrupted by a restart still delivers its report
/// and settles its occurrence when the task was not edited meanwhile.
#[tokio::test]
async fn legacy_handoff_of_an_unchanged_task_delivers_and_settles() {
    recovered_handoff(true, false, "success", false).await;
}

#[tokio::test]
async fn quality_malformed_handoff_does_not_consume_or_deliver_edited_task() {
    recovered_handoff(false, true, "success", true).await;
}

#[tokio::test]
async fn quality_recovered_failed_handoff_report_is_owned_by_its_run() {
    recovered_handoff(false, false, "error", true).await;
}

/// Never invoke an adapter. A queued report must stay pending overnight,
/// then expire from its saved finish timestamp before a sender is selected.
#[tokio::test]
async fn delayed_report_expires_during_quiet_hours_after_restart() {
    use crate::routes::browser::tests::test_ctx;
    let (tmp, ctx, task) = admission_fixture().await;
    let repo = &ctx.scheduled_tasks;
    let task = repo
        .update(
            &task.id,
            otto_state::ScheduledTaskPatch {
                timezone: Some("America/New_York".into()),
                destination: Some(
                    json!({"type":"offline_fixture","quiet":["22:00","07:00"],"max_age_min":60}),
                ),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let run = repo.admit_run(&task, "schedule").await.unwrap();
    repo.finish_with_deliveries(
        &run.id,
        FinishRun {
            status: "ok".into(),
            ..Default::default()
        },
        Some(("digest", 1, &task)),
        0,
    )
    .await
    .unwrap();
    sqlx::query("UPDATE scheduled_task_runs SET finished_at='2026-11-01T03:00:00Z' WHERE id=?")
        .bind(&run.id)
        .execute(&ctx.pool)
        .await
        .unwrap();
    otto_automation::scheduled_delivery::send_at(
        &ctx,
        &run.id,
        0,
        false,
        "2026-11-01T03:15:00Z".parse().unwrap(),
    )
    .await
    .unwrap();
    let receipt = &repo.receipts(&run.id).await.unwrap()[0];
    assert_eq!(receipt["state"], "pending");
    assert_eq!(receipt["attempts"], 0);
    let pool = ctx.pool.clone();
    drop(ctx);
    let fresh = test_ctx(&pool, tmp.path().to_path_buf()).await;
    otto_automation::scheduled_delivery::send_at(
        &fresh,
        &run.id,
        0,
        false,
        "2026-11-01T04:00:00Z".parse().unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(
        fresh.scheduled_tasks.receipts(&run.id).await.unwrap()[0]["state"],
        "expired"
    );
    assert_eq!(
        fresh
            .scheduled_tasks
            .list_runs(&task.id, 10)
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(fresh
        .scheduled_tasks
        .pending_deliveries()
        .await
        .unwrap()
        .is_empty());
}

/// An offline adapter tag fails only after the immutable bytes have been
/// recovered and dispatched. No socket or account is touched by this test.
#[tokio::test]
async fn quiet_window_releases_saved_report_and_expiry_fences_manual_retry() {
    use crate::routes::browser::tests::test_ctx;
    use otto_automation::scheduled_delivery::{digest, send_at};
    let (tmp, ctx, task) = admission_fixture().await;
    let repo = &ctx.scheduled_tasks;
    let task = repo
        .update(
            &task.id,
            otto_state::ScheduledTaskPatch {
                timezone: Some("America/New_York".into()),
                destination: Some(
                    json!({"type":"offline_fixture","quiet":["22:00","07:00"],"max_age_min":600}),
                ),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let run = repo.admit_run(&task, "schedule").await.unwrap();
    let root = ctx.data_dir.join("scheduled");
    tokio::fs::create_dir_all(&root).await.unwrap();
    tokio::fs::write(root.join("report.md"), "saved report")
        .await
        .unwrap();
    repo.finish_with_deliveries(
        &run.id,
        FinishRun {
            status: "ok".into(),
            report_rel: Some("report.md".into()),
            ..Default::default()
        },
        Some((&digest("saved report"), 1, &task)),
        0,
    )
    .await
    .unwrap();
    sqlx::query("UPDATE scheduled_task_runs SET finished_at='2026-11-01T03:00:00Z' WHERE id=?")
        .bind(&run.id)
        .execute(&ctx.pool)
        .await
        .unwrap();
    for instant in [
        "2026-11-01T05:30:00Z",
        "2026-11-01T06:30:00Z",
        "2026-11-01T11:59:59Z",
    ] {
        send_at(&ctx, &run.id, 0, false, instant.parse().unwrap())
            .await
            .unwrap();
        assert_eq!(repo.receipts(&run.id).await.unwrap()[0]["attempts"], 0);
    }
    let pool = ctx.pool.clone();
    drop(ctx);
    let fresh = test_ctx(&pool, tmp.path().to_path_buf()).await;
    send_at(
        &fresh,
        &run.id,
        0,
        false,
        "2026-11-01T12:00:00Z".parse().unwrap(),
    )
    .await
    .unwrap();
    let receipt = &fresh.scheduled_tasks.receipts(&run.id).await.unwrap()[0];
    assert_eq!(
        receipt["state"], "failed",
        "the offline adapter ran at 07:00"
    );
    assert_eq!(receipt["attempts"], 1);
    let err = send_at(
        &fresh,
        &run.id,
        0,
        true,
        "2026-11-01T13:00:00Z".parse().unwrap(),
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("expired"));
    assert_eq!(
        fresh.scheduled_tasks.receipts(&run.id).await.unwrap()[0]["state"],
        "expired"
    );
    assert_eq!(
        fresh
            .scheduled_tasks
            .list_runs(&task.id, 10)
            .await
            .unwrap()
            .len(),
        1
    );
}

/// Exercise the shell and complete_run_with together. The quiet window keeps
/// the queue local and lets the test acknowledge exactly one heartbeat.
#[tokio::test]
async fn scheduled_heartbeat_bundles_silent_shell_across_restart() {
    use crate::routes::browser::tests::test_ctx;
    use crate::scheduled_tasks_engine::run_task;
    let (tmp, mut ctx, captured) = admission_fixture().await;
    let now = Utc::now();
    let quiet = [-2, 2].map(|h| {
        (now + chrono::Duration::hours(h))
            .format("%H:%M")
            .to_string()
    });
    let mut source =
        otto_state::NewScheduledTask::defaults(captured.workspace_id, "heartbeat".into());
    source.schedule = json!({"cadence":"interval","every_min":60});
    source.destination =
        json!({"type":"email","to":"first@example.org","heartbeat":3,"quiet":quiet});
    source.provider = "shell".into();
    source.cwd = tmp.path().to_string_lossy().into_owned();
    source.prompt = ":".into();
    let id = ctx.scheduled_tasks.create(source).await.unwrap().id;
    let cases = [
        // trigger, command, durable bundle count, queued messages
        ("schedule", ":", 1, 0),
        ("manual", ":", 1, 1),
        ("schedule", ":", 2, 0),
        ("schedule", ":", 0, 1),
        ("schedule", ":", 1, 0),
        ("schedule", "printf finding", 0, 1),
        ("schedule", ":", 1, 0),
        ("schedule", "exit 1", 0, 0),
        ("schedule", ":", 1, 0),
        ("schedule", ":", 1, 0), // new recipient starts a new bundle
    ];
    for (i, (trigger, command, expected, deliveries)) in cases.into_iter().enumerate() {
        if i == 3 {
            let pool = ctx.pool.clone();
            drop(ctx);
            ctx = test_ctx(&pool, tmp.path().to_path_buf()).await;
        }
        let repo = &ctx.scheduled_tasks;
        let mut task = repo.get(&id).await.unwrap();
        if task.prompt != command || i == 9 {
            let mut dest = task.destination.clone();
            if i == 9 {
                dest["to"] = json!("second@example.org");
            }
            task = repo
                .update(
                    &id,
                    otto_state::ScheduledTaskPatch {
                        prompt: Some(command.into()),
                        destination: Some(dest),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
        }
        let run_id = run_task(&ctx, &task, trigger).await.unwrap();
        let run = repo.get_run(&run_id).await.unwrap();
        assert_eq!(
            run.status,
            if command == "exit 1" { "error" } else { "ok" },
            "{run:?}"
        );
        assert_eq!(
            repo.previous_heartbeat(&task).await.unwrap(),
            expected,
            "run {i}"
        );
        assert_eq!(
            repo.receipts(&run_id).await.unwrap().len(),
            deliveries,
            "run {i}"
        );
        let path = ctx.data_dir.join("scheduled").join(run.report_rel.unwrap());
        let report = tokio::fs::read_to_string(path).await.unwrap();
        assert!(!report.contains("NO_FINDINGS"));
        if trigger == "manual" {
            assert!(report.contains("Shell command exited with status `0`"));
        } else if i == 3 {
            assert!(report.contains("Heartbeat · 3 consecutive runs"));
            repo.claim_delivery(&run_id, 0, false).await.unwrap();
            repo.settle_delivery(&run_id, 0, "sent").await.unwrap();
            assert!(repo.get_run(&run_id).await.unwrap().delivered);
        } else if command == ":" {
            assert!(report.contains("No findings"));
        }
        assert_eq!(repo.list_runs(&id, 20).await.unwrap().len(), i + 1);
    }
}
