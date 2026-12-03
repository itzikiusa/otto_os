//! Workflow trigger scheduler: fires `schedule`-kind triggers on their cadence.
//! Sleeps until the earliest `next_run` (capped at 300 s when idle) or `CancelSignal`.

use std::sync::{atomic::AtomicBool, Arc};
use std::time::Duration;

use chrono::{DateTime, Utc};
use otto_core::cadence::{effective_cursor, next_run, task_tz};
use otto_state::TriggersRepo;
use tracing::warn;

use crate::{cancel_signal::CancelSignal, state::ServerCtx};
#[cfg(test)]
use otto_state::WorkflowsRepo;
pub use otto_workflows::triggers::schedule::{is_due, is_due_armed, is_due_since};
#[cfg(test)]
use serde_json::{json, Value};

const SCAN: Duration = Duration::from_secs(60);
const MIN_WAIT: Duration = Duration::from_secs(5);
const IDLE_SCAN: Duration = Duration::from_secs(300);

pub fn start(ctx: ServerCtx) -> CancelSignal {
    let cancel = CancelSignal::new();
    otto_core::supervise::spawn_boxed(supervise(ctx, cancel.clone()));
    cancel
}

async fn supervise(ctx: ServerCtx, cancel: CancelSignal) {
    while !cancel.is_cancelled() {
        let sleep_for = match tick(&ctx, &cancel).await {
            Ok(()) if !cancel.is_cancelled() => next_sleep(&ctx).await,
            Ok(()) => return,
            Err(e) => {
                warn!("workflow trigger scheduler tick: {e}");
                SCAN
            }
        };
        if cancel.sleep(sleep_for).await {
            return;
        }
    }
}

async fn next_sleep(ctx: &ServerCtx) -> Duration {
    let Ok(rows) = TriggersRepo::new(ctx.pool.clone())
        .list_enabled_by_kind("schedule")
        .await
    else {
        return SCAN;
    };
    let now = Utc::now();
    let mut wait = IDLE_SCAN;
    for t in rows {
        if is_due_armed(&t.spec, Some(t.created_at), t.armed_at, now) {
            return SCAN;
        }
        let s = |k| t.spec.get(k).and_then(|v| v.as_str());
        let last = s("last_run")
            .and_then(|v| DateTime::parse_from_rfc3339(v).ok())
            .map(|d| d.with_timezone(&Utc));
        let cursor = effective_cursor(&t.spec, last, t.armed_at);
        let tz = task_tz(s("timezone").unwrap_or(""));
        let anchor = if s("cadence").unwrap_or("interval") == "interval" {
            cursor.unwrap_or(now)
        } else {
            now
        };
        if let Some(next_at) = next_run(&t.spec, anchor, tz) {
            wait = wait.min(
                (next_at - now)
                    .to_std()
                    .unwrap_or(MIN_WAIT)
                    .clamp(MIN_WAIT, IDLE_SCAN),
            );
        }
    }
    wait
}

async fn tick(ctx: &ServerCtx, cancel: &CancelSignal) -> otto_core::Result<()> {
    otto_workflows::triggers::schedule::tick(ctx, &|| cancel.is_cancelled()).await
}

#[cfg(test)]
async fn admit_schedule_run(
    ctx: &ServerCtx,
    trigger: &otto_state::WorkflowTrigger,
    workspace_id: &otto_core::Id,
    input: &Value,
    now: DateTime<Utc>,
) -> otto_core::Result<Option<otto_core::workflows::WorkflowRun>> {
    otto_workflows::triggers::schedule::admit_schedule_run(ctx, trigger, workspace_id, input, now)
        .await
}

pub fn spawn_workflow_event_trigger_listener(ctx: ServerCtx) -> Arc<AtomicBool> {
    otto_workflows::triggers::spawn_event_trigger_listener(ctx)
}

#[cfg(test)]
#[path = "../tests/unit/workflow_trigger_scheduler.rs"]
mod tests;
