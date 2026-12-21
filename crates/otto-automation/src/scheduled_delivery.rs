//! Outbound delivery is a separate, durable operation on an immutable report.
//! Queue entries hold only the recipient index and the exact byte digest.
use crate::{
    report_delivery::{deliver_destination, destination_kind},
    AutomationCtx,
};
use chrono::{DateTime, Utc};
use otto_core::{domain::ScheduledTask, Error, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub fn recipients(dest: &Value) -> Vec<&Value> {
    if destination_kind(dest) == "none" {
        return Vec::new();
    }
    std::iter::once(dest)
        .chain(dest["also"].as_array().into_iter().flatten())
        .collect()
}

pub fn digest(report: &str) -> String {
    hex::encode(Sha256::digest(report.as_bytes()))
}

fn quiet(task: &ScheduledTask, now: DateTime<Utc>) -> bool {
    let Some(range) = task.destination["quiet"]
        .as_array()
        .filter(|r| r.len() == 2)
    else {
        return false;
    };
    let clock = now
        .with_timezone(&crate::cadence::task_tz(&task.timezone))
        .format("%H:%M")
        .to_string();
    let (a, b) = (
        range[0].as_str().unwrap_or(""),
        range[1].as_str().unwrap_or(""),
    );
    if a < b {
        clock.as_str() >= a && clock.as_str() < b
    } else {
        clock.as_str() >= a || clock.as_str() < b
    }
}

pub async fn send(ctx: &dyn AutomationCtx, id: &str, index: i64, retry: bool) -> Result<()> {
    send_at(ctx, id, index, retry, Utc::now()).await
}

#[doc(hidden)]
pub async fn send_at(
    ctx: &dyn AutomationCtx,
    id: &str,
    index: i64,
    retry: bool,
    now: DateTime<Utc>,
) -> Result<()> {
    let repo = ctx.scheduled_tasks();
    let task = repo.get_run_task_snapshot(id).await?;
    let destination = *recipients(&task.destination)
        .get(index as usize)
        .ok_or_else(|| Error::Invalid("Unknown recipient".into()))?;
    let run = repo.get_run(id).await?;
    let expired = task.destination["max_age_min"].as_i64().is_some_and(|max| {
        run.finished_at
            .as_deref()
            .and_then(|t| t.parse::<DateTime<Utc>>().ok())
            .is_none_or(|t| (now - t).num_minutes() >= max)
    });
    if !expired && quiet(&task, now) {
        if retry {
            return Err(Error::Conflict(
                "Wait until quiet hours end to retry.".into(),
            ));
        }
        return repo.defer_delivery(id, index).await;
    }
    let current = repo.get(&task.id).await?;
    let hash = repo.claim_delivery(id, index, retry).await?;
    let state = if expired {
        "expired"
    } else if current.created_by != task.created_by
        || current.destination != task.destination
        || (!current.enabled && run.trigger == "schedule")
    {
        "changed"
    } else {
        let root = ctx.data_dir().join("scheduled");
        let report = async {
            let root = tokio::fs::canonicalize(root).await.ok()?;
            let path = tokio::fs::canonicalize(root.join(run.report_rel.as_ref()?))
                .await
                .ok()?;
            if !path.starts_with(root) {
                return None;
            }
            tokio::fs::read_to_string(path)
                .await
                .ok()
                .filter(|s| digest(s) == hash)
        }
        .await;
        if let Some(report) = report {
            match deliver_destination(
                ctx,
                &task.workspace_id,
                task.created_by.as_deref(),
                &task.name,
                destination,
                &run.summary,
                &report,
            )
            .await
            {
                (true, None) => "sent",
                (true, Some(_)) => "body_only",
                _ => "failed",
            }
        } else {
            "changed"
        }
    };
    repo.settle_delivery(id, index, state).await?;
    crate::scheduled_tasks_engine::emit(ctx, &task, id, &run.status);
    if retry && state != "sent" {
        return Err(Error::Conflict(format!(
            "Delivery status is {state}. Review the receipt."
        )));
    }
    Ok(())
}

pub(crate) async fn drain(
    ctx: std::sync::Arc<dyn AutomationCtx>,
    cancel: crate::cancel_signal::CancelSignal,
) {
    let repo = ctx.scheduled_tasks();
    loop {
        match repo.pending_deliveries().await {
            Ok(pending) => {
                for (id, index) in pending {
                    if cancel.is_cancelled() {
                        return;
                    }
                    if let Err(e) = send(ctx.as_ref(), &id, index, false).await {
                        tracing::debug!("pending delivery: {e}");
                    }
                }
            }
            Err(e) => tracing::warn!("load pending reports: {e}"),
        }
        if cancel.sleep(std::time::Duration::from_secs(60)).await {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use otto_state::{FinishRun, NewScheduledTask, ScheduledTasksRepo};
    use serde_json::json;

    #[tokio::test]
    async fn queued_delivery_survives_restart_and_releases_once_at_window_end() {
        let pool = otto_state::db::test_pool().await;
        sqlx::query("INSERT INTO workspaces(id,name,root_path,created_at) VALUES('ws','ws','/tmp','2026-11-01T00:00:00Z')").execute(&pool).await.unwrap();
        let repo = ScheduledTasksRepo::new(pool.clone());
        let mut draft = NewScheduledTask::defaults("ws".into(), "Report".into());
        draft.timezone = "America/New_York".into();
        draft.destination = json!({"type":"offline_fixture","quiet":["22:00","07:00"]});
        let task = repo.create(draft).await.unwrap();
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
        assert!(quiet(&task, "2026-11-01T02:00:00Z".parse().unwrap()));
        repo.defer_delivery(&run.id, 0).await.unwrap();
        let repo = ScheduledTasksRepo::new(pool);
        repo.interrupt_deliveries().await.unwrap();
        let snapshot = repo.get_run_task_snapshot(&run.id).await.unwrap();
        assert!(quiet(&snapshot, "2026-11-01T11:59:59Z".parse().unwrap()));
        assert!(!quiet(&snapshot, "2026-11-01T12:00:00Z".parse().unwrap()));
        assert_eq!(
            repo.pending_deliveries().await.unwrap(),
            vec![(run.id.clone(), 0)]
        );
        assert_eq!(
            repo.claim_delivery(&run.id, 0, false).await.unwrap(),
            "digest"
        );
        repo.settle_delivery(&run.id, 0, "sent").await.unwrap();
        assert!(repo.claim_delivery(&run.id, 0, false).await.is_err());
        assert!(repo.get_run(&run.id).await.unwrap().delivered);
        assert!(repo.pending_deliveries().await.unwrap().is_empty());
    }
}
