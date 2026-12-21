//! Persistence for **Scheduled Tasks** (migration `0084_scheduled_tasks.sql`).
//!
//! Two tables: `scheduled_tasks` (the recurring definition) and
//! `scheduled_task_runs` (one row per execution, the report history). Pure storage —
//! explicit missed-run policies reserve the cursor at admission. `schedule` and
//! `destination` are JSON columns surfaced as `serde_json::Value`. The `last_run_at`
//! cursor is advanced by the scheduler on run completion via [`settle_generation`].
//!
//! [`settle_generation`]: ScheduledTasksRepo::settle_generation

mod deliveries;
mod occurrences;
pub use occurrences::{is_holiday, next_eligible};
mod stewardship;
use crate::DbPool;
use chrono::Utc;
use otto_core::domain::{ScheduledTask, ScheduledTaskRun};
use otto_core::{new_id, Result};
use serde_json::Value;
use sqlx::Row;

use crate::convert::{dberr, fmt, json};

#[derive(Clone)]
pub struct ScheduledTasksRepo {
    pool: DbPool,
    changed: std::sync::Arc<tokio::sync::Notify>,
}

/// Fields for creating a task. `schedule`/`destination` default to `{}`.
#[derive(Clone, Debug)]
pub struct NewScheduledTask {
    pub workspace_id: String,
    pub name: String,
    pub kind: String,
    pub prompt: String,
    pub skill: Option<String>,
    pub provider: String,
    pub model: String,
    pub cwd: String,
    pub schedule: Value,
    pub destination: Value,
    pub enabled: bool,
    pub created_by: Option<String>,
    // v2
    pub timezone: String,
    pub workflow_id: Option<String>,
    pub sandbox: String,
    pub max_retries: i64,
    pub notify_on_change: bool,
    pub keep_background_jobs: bool,
}

impl NewScheduledTask {
    /// Construct with v2 fields at their backward-compatible defaults.
    pub fn defaults(workspace_id: String, name: String) -> Self {
        Self {
            workspace_id,
            name,
            kind: "agent_prompt".into(),
            prompt: String::new(),
            skill: None,
            provider: "claude".into(),
            model: String::new(),
            cwd: String::new(),
            schedule: Value::Null,
            destination: Value::Null,
            enabled: true,
            created_by: None,
            timezone: "UTC".into(),
            workflow_id: None,
            sandbox: "none".into(),
            max_retries: 0,
            notify_on_change: false,
            keep_background_jobs: false,
        }
    }
}

/// Partial update — every `Some` field is written (`None` leaves it unchanged).
#[derive(Clone, Debug, Default)]
pub struct ScheduledTaskPatch {
    pub expected_owner: Option<Option<String>>,
    pub name: Option<String>,
    pub prompt: Option<String>,
    pub skill: Option<Option<String>>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub cwd: Option<String>,
    pub schedule: Option<Value>,
    pub destination: Option<Value>,
    pub enabled: Option<bool>,
    // v2
    pub timezone: Option<String>,
    pub workflow_id: Option<Option<String>>,
    pub sandbox: Option<String>,
    pub max_retries: Option<i64>,
    pub notify_on_change: Option<bool>,
    pub keep_background_jobs: Option<bool>,
}

/// Fields for opening a run row (status starts `running`).
#[derive(Clone, Debug)]
pub struct NewRun {
    pub task_id: String,
    pub workspace_id: String,
    pub trigger: String,
}

// Kept out of the HTTP run DTO. ScheduledTask deliberately skips its internal
// epochs in serde, so persist those explicitly instead of recovering them as 0.
#[derive(serde::Serialize, serde::Deserialize)]
struct AdmittedTaskSnapshot {
    version: u8,
    schedule_generation: i64,
    admission_generation: i64,
    task: ScheduledTask,
}

/// Terminal state for a run — the engine fills this once the agent/workflow
/// completes (success or failure) and delivery has been attempted.
#[derive(Clone, Debug, Default)]
pub struct FinishRun {
    pub status: String,
    pub summary: String,
    pub report_path: Option<String>,
    pub report_rel: Option<String>,
    pub delivered: bool,
    pub delivery_error: Option<String>,
    pub error: Option<String>,
    pub session_id: Option<String>,
    pub report_hash: Option<String>,
    pub attempts: i64,
    pub skipped_delivery: bool,
    pub workflow_run_id: Option<String>,
}

// --- Row mapping -----------------------------------------------------------

macro_rules! scheduled_task_cols {
    () => {
        "id, workspace_id, name, kind, prompt, skill, provider, model, \
         cwd, schedule_json, destination_json, enabled, timezone, workflow_id, sandbox, max_retries, \
         notify_on_change, keep_background_jobs, schedule_generation, admission_generation, \
         last_run_at, last_status, next_run_at, armed_at, created_by, created_at, updated_at, pending_owner_id"
    };
}

macro_rules! scheduled_task_run_cols {
    () => {
        "id, task_id, workspace_id, status, trigger, started_at, \
         finished_at, summary, report_path, report_rel, delivered, delivery_error, error, session_id, occurrence_at, \
         report_hash, attempts, skipped_delivery, workflow_run_id, created_at"
    };
}

fn row_to_task(r: &sqlx::sqlite::SqliteRow) -> Result<ScheduledTask> {
    let sched_raw: String = r.get("schedule_json");
    let dest_raw: String = r.get("destination_json");
    Ok(ScheduledTask {
        pending_owner_id: r.get("pending_owner_id"),
        id: r.get("id"),
        workspace_id: r.get("workspace_id"),
        name: r.get("name"),
        kind: r.get("kind"),
        prompt: r.get("prompt"),
        skill: r.get("skill"),
        provider: r.get("provider"),
        model: r.get("model"),
        cwd: r.get("cwd"),
        schedule: json(&sched_raw).unwrap_or(Value::Null),
        destination: json(&dest_raw).unwrap_or(Value::Null),
        enabled: r.get::<i64, _>("enabled") != 0,
        timezone: r.get("timezone"),
        workflow_id: r.get("workflow_id"),
        sandbox: r.get("sandbox"),
        max_retries: r.get("max_retries"),
        notify_on_change: r.get::<i64, _>("notify_on_change") != 0,
        keep_background_jobs: r.get::<i64, _>("keep_background_jobs") != 0,
        schedule_generation: r.get("schedule_generation"),
        admission_generation: r.get("admission_generation"),
        last_run_at: r.get("last_run_at"),
        last_status: r.get("last_status"),
        next_run_at: r.get("next_run_at"),
        armed_at: r.get("armed_at"),
        created_by: r.get("created_by"),
        created_at: r.get("created_at"),
        updated_at: r.get("updated_at"),
    })
}

fn row_to_run(r: &sqlx::sqlite::SqliteRow) -> Result<ScheduledTaskRun> {
    Ok(ScheduledTaskRun {
        occurrence_at: r.get("occurrence_at"),
        id: r.get("id"),
        task_id: r.get("task_id"),
        workspace_id: r.get("workspace_id"),
        status: r.get("status"),
        trigger: r.get("trigger"),
        started_at: r.get("started_at"),
        finished_at: r.get("finished_at"),
        summary: r.get("summary"),
        report_path: r.get("report_path"),
        report_rel: r.get("report_rel"),
        delivered: r.get::<i64, _>("delivered") != 0,
        delivery_error: r.get("delivery_error"),
        error: r.get("error"),
        session_id: r.get("session_id"),
        report_hash: r.get("report_hash"),
        attempts: r.get("attempts"),
        skipped_delivery: r.get::<i64, _>("skipped_delivery") != 0,
        workflow_run_id: r.get("workflow_run_id"),
        created_at: r.get("created_at"),
    })
}

/// Decide whether an edit actually changed a task's firing schedule.
/// For `once` schedules, normalize RFC3339 vs local-minute representations
/// through `otto_core::cadence::once_at` so renaming or editing a completed
/// one-shot task never resets `last_run_at` when the target instant is equal.
fn schedule_timing_changed(
    old_schedule: &Value,
    old_timezone: &str,
    new_schedule: &Value,
    new_timezone: &str,
) -> bool {
    if old_schedule == new_schedule && old_timezone == new_timezone {
        return false;
    }
    let old_once = old_schedule.get("cadence").and_then(Value::as_str) == Some("once");
    let new_once = new_schedule.get("cadence").and_then(Value::as_str) == Some("once");
    if old_once && new_once {
        let old_at =
            otto_core::cadence::once_at(old_schedule, otto_core::cadence::task_tz(old_timezone));
        let new_at =
            otto_core::cadence::once_at(new_schedule, otto_core::cadence::task_tz(new_timezone));
        if old_at.is_some() && old_at == new_at {
            return false;
        }
    }
    true
}

impl ScheduledTasksRepo {
    pub fn new(pool: impl Into<DbPool>) -> Self {
        let pool: DbPool = pool.into();
        Self {
            pool,
            changed: Default::default(),
        }
    }

    /// Listen for a committed task edit that may change the next wakeup.
    pub async fn changed(&self) {
        self.changed.notified().await;
    }

    // -- Tasks ---------------------------------------------------------------

    pub async fn create(&self, t: NewScheduledTask) -> Result<ScheduledTask> {
        self.create_with_cursor(t, None).await
    }

    pub async fn create_with_cursor(
        &self,
        t: NewScheduledTask,
        next_run_at: Option<String>,
    ) -> Result<ScheduledTask> {
        let id = new_id();
        let now = fmt(Utc::now());
        sqlx::query(
            "INSERT INTO scheduled_tasks (id, workspace_id, name, kind, prompt, skill, provider, \
             model, cwd, schedule_json, destination_json, enabled, timezone, workflow_id, sandbox, \
             max_retries, notify_on_change, keep_background_jobs, created_by, created_at, updated_at, \
             armed_at, next_run_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(&t.workspace_id)
        .bind(&t.name)
        .bind(&t.kind)
        .bind(&t.prompt)
        .bind(&t.skill)
        .bind(&t.provider)
        .bind(&t.model)
        .bind(&t.cwd)
        .bind(t.schedule.to_string())
        .bind(t.destination.to_string())
        .bind(t.enabled as i64)
        .bind(&t.timezone)
        .bind(&t.workflow_id)
        .bind(&t.sandbox)
        .bind(t.max_retries)
        .bind(t.notify_on_change as i64)
        .bind(t.keep_background_jobs as i64)
        .bind(&t.created_by)
        .bind(&now)
        .bind(&now)
        // Armed at creation: the first fire is the next one after now.
        .bind(&now)
        .bind(&next_run_at)
        .execute(&self.pool)
        .await
        .map_err(dberr("create scheduled task"))?;
        self.changed.notify_one();
        Ok(ScheduledTask {
            pending_owner_id: None,
            id,
            workspace_id: t.workspace_id,
            name: t.name,
            kind: t.kind,
            prompt: t.prompt,
            skill: t.skill,
            provider: t.provider,
            model: t.model,
            cwd: t.cwd,
            schedule: t.schedule,
            destination: t.destination,
            enabled: t.enabled,
            timezone: t.timezone,
            workflow_id: t.workflow_id,
            sandbox: t.sandbox,
            max_retries: t.max_retries,
            notify_on_change: t.notify_on_change,
            keep_background_jobs: t.keep_background_jobs,
            schedule_generation: 0,
            admission_generation: 0,
            last_run_at: None,
            last_status: None,
            next_run_at,
            armed_at: Some(now.clone()),
            created_by: t.created_by,
            created_at: now.clone(),
            updated_at: now,
        })
    }

    /// Persist the converted workflow, trigger, and optional handover as one write.
    pub async fn convert_to_workflow(
        &self,
        task: &ScheduledTask,
        graph: &otto_core::workflows::WorkflowGraph,
        spec: Value,
        actor: &otto_core::Id,
        disable_task: bool,
    ) -> Result<otto_core::workflows::ConvertTaskResp> {
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(dberr("begin task conversion"))?;
        let captured = sqlx::query(concat!(
            "SELECT ",
            scheduled_task_cols!(),
            " FROM scheduled_tasks WHERE id = ?"
        ))
        .bind(&task.id)
        .fetch_one(&mut *tx)
        .await
        .map_err(dberr("check task for conversion"))?;
        let current = row_to_task(&captured)?;
        if current.updated_at != task.updated_at
            || current.admission_generation != task.admission_generation
        {
            return Err(otto_core::Error::Conflict(
                "the task changed — reload and retry conversion".into(),
            ));
        }
        if disable_task {
            let paused = sqlx::query(
                "UPDATE scheduled_tasks SET enabled = 0, next_run_at = NULL, updated_at = ?,
                       admission_generation = admission_generation + 1
                 WHERE id = ? AND NOT EXISTS (
                    SELECT 1 FROM scheduled_task_runs WHERE task_id = ? AND status = 'running'
                 )",
            )
            .bind(fmt(Utc::now()))
            .bind(&task.id)
            .bind(&task.id)
            .execute(&mut *tx)
            .await
            .map_err(dberr("pause converted task"))?
            .rows_affected();
            if paused == 0 {
                return Err(otto_core::Error::Conflict(
                    "wait for the task's active run before converting".into(),
                ));
            }
        }
        let wf = crate::WorkflowsRepo::create_in(
            &mut tx,
            &task.workspace_id,
            &format!("{} (from scheduled task)", task.name),
            &format!("Converted from scheduled task {}", task.id),
            "",
            graph,
            actor,
        )
        .await?;
        let trigger = crate::TriggersRepo::create_in(
            &mut *tx,
            crate::NewWorkflowTrigger {
                workflow_id: wf.id.clone(),
                kind: "schedule".into(),
                spec,
                enabled: current.enabled,
            },
            Some(actor),
        )
        .await?;
        tx.commit().await.map_err(dberr("commit task conversion"))?;
        self.changed.notify_one();
        Ok(otto_core::workflows::ConvertTaskResp {
            workflow_id: wf.id,
            trigger_id: Some(trigger.id),
        })
    }

    pub async fn get(&self, id: &str) -> Result<ScheduledTask> {
        let row = sqlx::query(concat!(
            "SELECT ",
            scheduled_task_cols!(),
            " FROM scheduled_tasks WHERE id = ?"
        ))
        .bind(id)
        .fetch_one(&self.pool)
        .await
        .map_err(dberr("scheduled task not found"))?;
        row_to_task(&row)
    }

    pub async fn list_by_workspace(&self, ws: &str) -> Result<Vec<ScheduledTask>> {
        let rows = sqlx::query(concat!(
            "SELECT ",
            scheduled_task_cols!(),
            " FROM scheduled_tasks WHERE workspace_id = ? ORDER BY created_at DESC"
        ))
        .bind(ws)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("list scheduled tasks"))?;
        rows.iter().map(row_to_task).collect()
    }

    /// All enabled tasks across every workspace — the scheduler's tick query.
    pub async fn list_enabled(&self) -> Result<Vec<ScheduledTask>> {
        let rows = sqlx::query(concat!(
            "SELECT ",
            scheduled_task_cols!(),
            " FROM scheduled_tasks WHERE enabled = 1"
        ))
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("list enabled scheduled tasks"))?;
        rows.iter().map(row_to_task).collect()
    }

    /// Enabled tasks that are due by `cutoff_rfc3339` or still need their
    /// `next_run_at` cursor populated, skipping distant future tasks and
    /// already-completed one-shot tasks (M20).
    pub async fn list_enabled_due(&self, cutoff_rfc3339: &str) -> Result<Vec<ScheduledTask>> {
        let rows = sqlx::query(concat!(
            "SELECT ",
            scheduled_task_cols!(),
            " FROM scheduled_tasks WHERE enabled = 1 AND next_run_at <= ? \
             UNION ALL \
             SELECT ",
            scheduled_task_cols!(),
            " FROM scheduled_tasks WHERE enabled = 1 AND next_run_at IS NULL \
               AND NOT (last_run_at IS NOT NULL AND json_extract(schedule_json, '$.cadence') = 'once') \
             ORDER BY next_run_at, id"
        ))
        .bind(cutoff_rfc3339)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("list due scheduled tasks"))?;
        rows.iter().map(row_to_task).collect()
    }

    /// Earliest future `next_run_at` strictly after `after_rfc3339` among
    /// enabled tasks so the scheduler can sleep until the next due occurrence
    /// without decoding distant task rows (M20).
    pub async fn min_enabled_next_run_at(&self, after_rfc3339: &str) -> Result<Option<String>> {
        let next: Option<String> = sqlx::query_scalar(
            "SELECT MIN(next_run_at) FROM scheduled_tasks \
             WHERE enabled = 1 AND next_run_at IS NOT NULL AND next_run_at > ?",
        )
        .bind(after_rfc3339)
        .fetch_one(&self.pool)
        .await
        .map_err(dberr("min next_run_at"))?;
        Ok(next)
    }

    /// Backfill `next_run_at` for an unindexed enabled task without touching
    /// `last_run_at` or `updated_at`, guarded by `schedule_generation` so a
    /// concurrent edit is never clobbered.
    pub async fn set_next_run_at_if_generation(
        &self,
        id: &str,
        generation: i64,
        next_run_at: &str,
    ) -> Result<bool> {
        let changed = sqlx::query(
            "UPDATE scheduled_tasks SET next_run_at = ? \
             WHERE id = ? AND schedule_generation = ?",
        )
        .bind(next_run_at)
        .bind(id)
        .bind(generation)
        .execute(&self.pool)
        .await
        .map_err(dberr("backfill scheduled task next_run_at"))?
        .rows_affected();
        Ok(changed > 0)
    }

    pub async fn update(&self, id: &str, p: ScheduledTaskPatch) -> Result<ScheduledTask> {
        self.update_with_next_run(id, p, |_| None).await
    }

    /// Apply an edit, occurrence generation, rearming and the next-fire display
    /// atomically. Cadence interpretation stays in the caller's synchronous
    /// calculator; it sees the complete new definition under the write lock.
    pub async fn update_with_next_run<F>(
        &self,
        id: &str,
        p: ScheduledTaskPatch,
        next_run: F,
    ) -> Result<ScheduledTask>
    where
        F: FnOnce(&ScheduledTask) -> Option<String>,
    {
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(dberr("begin scheduled task edit"))?;
        let row = sqlx::query(concat!(
            "SELECT ",
            scheduled_task_cols!(),
            " FROM scheduled_tasks WHERE id=?"
        ))
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .map_err(dberr("scheduled task for edit"))?;
        let current = row_to_task(&row)?;
        if p.expected_owner
            .as_ref()
            .is_some_and(|o| *o != current.created_by)
        {
            return Err(otto_core::Error::Conflict(
                "The task changed owners. Refresh before editing.".into(),
            ));
        }
        let effective_schedule = p.schedule.as_ref().unwrap_or(&current.schedule);
        let effective_tz = p.timezone.as_deref().unwrap_or(&current.timezone);
        let timing_changed = schedule_timing_changed(
            &current.schedule,
            &current.timezone,
            effective_schedule,
            effective_tz,
        );
        let enabled = p.enabled.unwrap_or(current.enabled);
        let rearm = timing_changed || (!current.enabled && enabled);
        // Pause/resume controls eligibility, not the identity of an occurrence
        // already running. Its completion must still consume that same once.
        let generation_changed = timing_changed;
        let admission_changed = timing_changed || enabled != current.enabled;
        let once = p
            .schedule
            .as_ref()
            .unwrap_or(&current.schedule)
            .get("cadence")
            .and_then(Value::as_str)
            == Some("once");
        let reset_once = timing_changed && once;
        let now = fmt(Utc::now());
        sqlx::query(
            "UPDATE scheduled_tasks SET \
               pending_owner_id = NULL, name = COALESCE(?, name), \
               prompt = COALESCE(?, prompt), \
               skill = CASE WHEN ? THEN ? ELSE skill END, \
               provider = COALESCE(?, provider), \
               model = COALESCE(?, model), \
               cwd = COALESCE(?, cwd), \
               schedule_json = COALESCE(?, schedule_json), \
               destination_json = COALESCE(?, destination_json), \
               enabled = COALESCE(?, enabled), \
               timezone = COALESCE(?, timezone), \
               workflow_id = CASE WHEN ? THEN ? ELSE workflow_id END, \
               sandbox = COALESCE(?, sandbox), \
               max_retries = COALESCE(?, max_retries), \
               notify_on_change = COALESCE(?, notify_on_change), \
               keep_background_jobs = COALESCE(?, keep_background_jobs), \
               updated_at = ? \
             WHERE id = ?",
        )
        .bind(p.name)
        .bind(p.prompt)
        // skill is Option<Option<String>>: outer Some => set (possibly to NULL).
        .bind(p.skill.is_some())
        .bind(p.skill.flatten())
        .bind(p.provider)
        .bind(p.model)
        .bind(p.cwd)
        .bind(p.schedule.map(|v| v.to_string()))
        .bind(p.destination.map(|v| v.to_string()))
        .bind(p.enabled.map(|b| b as i64))
        .bind(p.timezone)
        .bind(p.workflow_id.is_some())
        .bind(p.workflow_id.flatten())
        .bind(p.sandbox)
        .bind(p.max_retries)
        .bind(p.notify_on_change.map(|b| b as i64))
        .bind(p.keep_background_jobs.map(i64::from))
        .bind(&now)
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(dberr("update scheduled task"))?;
        let row = sqlx::query(concat!(
            "SELECT ",
            scheduled_task_cols!(),
            " FROM scheduled_tasks WHERE id=?"
        ))
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .map_err(dberr("updated scheduled task"))?;
        let updated = row_to_task(&row)?;
        let next = if rearm {
            next_run(&updated)
        } else {
            updated.next_run_at.clone()
        };
        let row=sqlx::query("UPDATE scheduled_tasks SET schedule_generation=schedule_generation+?, admission_generation=admission_generation+?, armed_at=CASE WHEN ? THEN ? ELSE armed_at END, last_run_at=CASE WHEN ? THEN NULL ELSE last_run_at END, next_run_at=? WHERE id=? RETURNING *")
            .bind(i64::from(generation_changed)).bind(i64::from(admission_changed)).bind(rearm).bind(&now).bind(reset_once).bind(next).bind(id)
            .fetch_one(&mut *tx).await.map_err(dberr("rearm edited scheduled task"))?;
        let result = row_to_task(&row)?;
        tx.commit()
            .await
            .map_err(dberr("commit scheduled task edit"))?;
        self.changed.notify_one();
        Ok(result)
    }

    /// Old runs still finish their independent history row, but can only advance
    /// the occurrence whose generation was captured with their task definition.
    pub async fn settle_generation(
        &self,
        id: &str,
        generation: i64,
        last_run_at: Option<&str>,
        status: &str,
        next_run_at: Option<&str>,
    ) -> Result<bool> {
        let changed=sqlx::query("UPDATE scheduled_tasks SET last_run_at=COALESCE(?,last_run_at),last_status=?,next_run_at=?,updated_at=? WHERE id=? AND schedule_generation=?")
            .bind(last_run_at).bind(status).bind(next_run_at).bind(fmt(Utc::now())).bind(id).bind(generation)
            .execute(&self.pool).await.map_err(dberr("settle scheduled occurrence"))?.rows_affected();
        Ok(changed > 0)
    }

    /// Legacy fixture helper. Production completions must compare generations.
    #[cfg(test)]
    pub async fn set_runtime(
        &self,
        id: &str,
        last_run_at: Option<&str>,
        last_status: &str,
        next_run_at: Option<&str>,
    ) -> Result<()> {
        sqlx::query(
            "UPDATE scheduled_tasks SET last_run_at = COALESCE(?, last_run_at), \
             last_status = ?, next_run_at = ?, updated_at = ? WHERE id = ?",
        )
        .bind(last_run_at)
        .bind(last_status)
        .bind(next_run_at)
        .bind(fmt(Utc::now()))
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("set scheduled task runtime"))?;
        Ok(())
    }

    /// Record a manual run's outcome as the task's `last_status` without
    /// touching the scheduler cursor or `next_run_at`.
    pub async fn set_last_status(&self, id: &str, last_status: &str) -> Result<()> {
        sqlx::query("UPDATE scheduled_tasks SET last_status = ?, updated_at = ? WHERE id = ?")
            .bind(last_status)
            .bind(fmt(Utc::now()))
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("set scheduled task last status"))?;
        Ok(())
    }

    /// Re-arm a task's schedule at `at` (see `ScheduledTask::armed_at`);
    /// `reset_once` also forgets a fired `once` (its cursor is the fired flag).
    #[cfg(test)]
    pub async fn rearm(&self, id: &str, at: &str, reset_once: bool) -> Result<()> {
        sqlx::query(
            "UPDATE scheduled_tasks SET armed_at = ?, schedule_generation = schedule_generation + 1, \
             last_run_at = CASE WHEN ? THEN NULL ELSE last_run_at END WHERE id = ?",
        )
        .bind(at)
        .bind(reset_once)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("rearm scheduled task"))?;
        Ok(())
    }

    pub async fn delete(&self, id: &str) -> Result<()> {
        sqlx::query("DELETE FROM scheduled_tasks WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("delete scheduled task"))?;
        Ok(())
    }

    // -- Runs ----------------------------------------------------------------

    /// Claim a captured dispatch and open its history row under one write lock.
    /// Scheduled snapshots expire on timing/eligibility changes or another
    /// admission. Manual runs may explicitly run disabled tasks. Neither kind
    /// overlaps a running task, and insertion failure rolls back the claim.
    /// Content-only edits preserve eligibility: execution uses the definition
    /// captured by the caller, including its prompt and delivery destination.
    pub async fn running_run_id(&self, task_id: &str) -> Result<Option<String>> {
        sqlx::query_scalar(
            "SELECT id FROM scheduled_task_runs WHERE task_id = ? AND status = 'running' LIMIT 1",
        )
        .bind(task_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(dberr("find running scheduled task"))
    }

    pub async fn admit_run(
        &self,
        captured: &ScheduledTask,
        trigger: &str,
    ) -> Result<ScheduledTaskRun> {
        self.admit_at(captured, trigger, Utc::now()).await
    }

    async fn admit_at(
        &self,
        captured: &ScheduledTask,
        trigger: &str,
        at: chrono::DateTime<Utc>,
    ) -> Result<ScheduledTaskRun> {
        let planned = trigger == "schedule"
            && captured.schedule["cadence"] != "once"
            && (captured.schedule.get("missed").is_some()
                || captured.schedule.get("holidays").is_some());
        let slots = if planned {
            occurrences::plan(captured, at)
        } else {
            Vec::new()
        };
        if planned && slots.is_empty() {
            return Err(otto_core::Error::Conflict("No occurrence is due".into()));
        }
        let snapshot = serde_json::to_string(&AdmittedTaskSnapshot {
            version: 1,
            schedule_generation: captured.schedule_generation,
            admission_generation: captured.admission_generation,
            task: captured.clone(),
        })
        .map_err(|e| otto_core::Error::Internal(format!("encode admission snapshot: {e}")))?;
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(dberr("begin scheduled task admission"))?;
        let claimed = sqlx::query(
            "UPDATE scheduled_tasks SET admission_generation=admission_generation+1 \
             WHERE id=? AND workspace_id=? AND created_by IS ? \
             AND (? != 'schedule' OR (enabled=1 AND admission_generation=? \
                  AND schedule_generation=? AND last_run_at IS ?)) \
             AND NOT EXISTS (SELECT 1 FROM scheduled_task_runs \
                             WHERE task_id=scheduled_tasks.id AND status='running')",
        )
        .bind(&captured.id)
        .bind(&captured.workspace_id)
        .bind(&captured.created_by)
        .bind(trigger)
        .bind(captured.admission_generation)
        .bind(captured.schedule_generation)
        .bind(&captured.last_run_at)
        .execute(&mut *tx)
        .await
        .map_err(dberr("claim scheduled task admission"))?
        .rows_affected();
        if claimed == 0 {
            return Err(otto_core::Error::Conflict(
                "task dispatch is no longer eligible or a run is already in progress".into(),
            ));
        }
        let now = fmt(at);
        if let Some(last) = slots.last() {
            // Reserve before execution. A restart reaps a running row to error
            // without replaying external work that may already have happened.
            sqlx::query("UPDATE scheduled_tasks SET last_run_at=?,next_run_at=? WHERE id=?")
                .bind(&last.at)
                .bind(&last.next)
                .bind(&captured.id)
                .execute(&mut *tx)
                .await
                .map_err(dberr("reserve scheduled occurrence"))?;
        }
        let mut run = None;
        for slot in slots.iter().map(Some).chain((!planned).then_some(None)) {
            let skipped = slot.and_then(|o| o.skip);
            let row = sqlx::query(
                "INSERT INTO scheduled_task_runs (id,task_id,workspace_id,status,trigger,started_at,summary,delivered,created_at,admitted_task_json,occurrence_at,finished_at) \
                 VALUES (?,?,?,?,?,?,?,0,?,?,?,?) RETURNING *",
            )
            .bind(new_id()).bind(&captured.id).bind(&captured.workspace_id)
            .bind(if skipped.is_some() {"skipped"} else {"running"}).bind(trigger)
            .bind(&now).bind(skipped.unwrap_or("")).bind(&now)
            .bind(skipped.is_none().then_some(&snapshot))
            .bind(slot.map(|s| &s.at)).bind(skipped.map(|_| &now))
            .fetch_one(&mut *tx).await.map_err(dberr("insert admitted scheduled run"))?;
            run = Some(row_to_run(&row)?);
        }
        let run =
            run.ok_or_else(|| otto_core::Error::Conflict("No scheduled occurrence".into()))?;
        tx.commit()
            .await
            .map_err(dberr("commit scheduled task admission"))?;
        Ok(run)
    }

    /// The immutable definition admitted with this run. Missing legacy data,
    /// invalid versions and malformed snapshots are errors: callers must not
    /// substitute the editable task's current schedule or delivery destination.
    pub async fn get_run_task_snapshot(&self, run_id: &str) -> Result<ScheduledTask> {
        let row = sqlx::query(
            "SELECT task_id, workspace_id, admitted_task_json FROM scheduled_task_runs WHERE id=?",
        )
        .bind(run_id)
        .fetch_one(&self.pool)
        .await
        .map_err(dberr("read admission snapshot"))?;
        let raw: Option<String> = row.get("admitted_task_json");
        let raw = raw.ok_or_else(|| {
            otto_core::Error::Internal(
                "admission snapshot is unavailable for this legacy run".into(),
            )
        })?;
        let snapshot: AdmittedTaskSnapshot = serde_json::from_str(&raw)
            .map_err(|_| otto_core::Error::Internal("admission snapshot is malformed".into()))?;
        if snapshot.version != 1
            || snapshot.schedule_generation < 0
            || snapshot.admission_generation < 0
            || snapshot.task.id != row.get::<String, _>("task_id")
            || snapshot.task.workspace_id != row.get::<String, _>("workspace_id")
        {
            return Err(otto_core::Error::Internal(
                "admission snapshot has an unsupported version or invalid ownership".into(),
            ));
        }
        let mut task = snapshot.task;
        task.schedule_generation = snapshot.schedule_generation;
        task.admission_generation = snapshot.admission_generation;
        Ok(task)
    }

    /// [`Self::get_run_task_snapshot`] for re-attaching a workflow hand-off
    /// after a restart. A run written without a snapshot (before migration
    /// 0178, or by a rolled-back daemon) falls back to the task's CURRENT
    /// definition — the behaviour before 0178 — but only while that definition
    /// provably has not changed since the run started (`updated_at` ≤
    /// `started_at`; admission does not touch `updated_at`), so an edited
    /// task's report never goes to its new destination. A malformed or invalid
    /// snapshot never falls back.
    pub async fn get_run_task_for_recovery(&self, run_id: &str) -> Result<ScheduledTask> {
        let row = sqlx::query(
            "SELECT task_id, started_at, admitted_task_json IS NULL AS legacy \
             FROM scheduled_task_runs WHERE id=?",
        )
        .bind(run_id)
        .fetch_one(&self.pool)
        .await
        .map_err(dberr("read admission snapshot"))?;
        if !row.get::<bool, _>("legacy") {
            return self.get_run_task_snapshot(run_id).await;
        }
        let task = self.get(&row.get::<String, _>("task_id")).await?;
        let started = row.get::<String, _>("started_at");
        let parse = |t: &str| chrono::DateTime::parse_from_rfc3339(t).ok();
        match (parse(&task.updated_at), parse(&started)) {
            (Some(updated), Some(started)) if updated <= started => Ok(task),
            _ => Err(otto_core::Error::Internal(
                "this run predates admission snapshots and its task changed since it started"
                    .into(),
            )),
        }
    }

    /// Raw history insertion for import/fixtures. Engine dispatch uses `admit_run`.
    pub async fn create_run(&self, r: NewRun) -> Result<ScheduledTaskRun> {
        let id = new_id();
        let now = fmt(Utc::now());
        sqlx::query(
            "INSERT INTO scheduled_task_runs (id, task_id, workspace_id, status, trigger, \
             started_at, summary, delivered, created_at) \
             VALUES (?, ?, ?, 'running', ?, ?, '', 0, ?)",
        )
        .bind(&id)
        .bind(&r.task_id)
        .bind(&r.workspace_id)
        .bind(&r.trigger)
        .bind(&now)
        .bind(&now)
        .execute(&self.pool)
        .await
        .map_err(dberr("create scheduled task run"))?;
        self.get_run(&id).await
    }

    /// Settle a run. A `None` session id keeps the one [`Self::set_run_session`]
    /// recorded when the agent session opened — a failed run is exactly when the
    /// user needs to open that session to see why.
    pub async fn finish_run(&self, run_id: &str, f: FinishRun) -> Result<()> {
        self.finish_with_deliveries(run_id, f, None, 0).await
    }

    /// Commit the saved report and its outstanding sends as one durable result.
    pub async fn finish_with_deliveries(
        &self,
        run_id: &str,
        f: FinishRun,
        delivery: Option<(&str, usize, &ScheduledTask)>,
        heartbeat_count: i64,
    ) -> Result<()> {
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(dberr("begin finish"))?;
        sqlx::query(
            "UPDATE scheduled_task_runs SET status = ?, summary = ?, report_path = ?, \
             report_rel = ?, delivered = ?, delivery_error = ?, error = ?, \
             session_id = COALESCE(?, session_id), \
             report_hash = ?, attempts = ?, skipped_delivery = ?, \
             workflow_run_id = COALESCE(?, workflow_run_id), heartbeat_count=?, finished_at = ? WHERE id = ?",
        )
        .bind(&f.status)
        .bind(&f.summary)
        .bind(&f.report_path)
        .bind(&f.report_rel)
        .bind(f.delivered as i64)
        .bind(&f.delivery_error)
        .bind(&f.error)
        .bind(&f.session_id)
        .bind(&f.report_hash)
        .bind(f.attempts.max(1))
        .bind(f.skipped_delivery as i64)
        .bind(&f.workflow_run_id)
        .bind(heartbeat_count)
        .bind(fmt(Utc::now()))
        .bind(run_id)
        .execute(&mut *tx)
        .await
        .map_err(dberr("finish scheduled task run"))?;
        if let Some((digest, count, task)) = delivery {
            // A validated, unchanged legacy workflow handoff has no snapshot.
            // Freeze it before the cursor write changes the task timestamp.
            let snapshot = serde_json::to_string(&AdmittedTaskSnapshot {
                version: 1,
                schedule_generation: task.schedule_generation,
                admission_generation: task.admission_generation,
                task: task.clone(),
            })
            .map_err(|e| otto_core::Error::Internal(format!("encode delivery snapshot: {e}")))?;
            sqlx::query("UPDATE scheduled_task_runs SET admitted_task_json=? WHERE id=? AND task_id=? AND workspace_id=? AND admitted_task_json IS NULL")
                .bind(snapshot).bind(run_id).bind(&task.id).bind(&task.workspace_id)
                .execute(&mut *tx).await.map_err(dberr("freeze legacy delivery snapshot"))?;
            for index in 0..count {
                sqlx::query("INSERT INTO scheduled_deliveries(run_id,recipient,state,updated_at,digest) VALUES(?,?,'pending',?,?) ON CONFLICT(run_id,recipient) DO NOTHING")
                    .bind(run_id).bind(index as i64).bind(fmt(Utc::now())).bind(digest)
                    .execute(&mut *tx).await.map_err(dberr("enqueue delivery"))?;
            }
        }
        tx.commit().await.map_err(dberr("commit finish"))
    }

    /// Persist the live session id as soon as the run's agent session is created,
    /// so the UI can Open it while the run is still in flight.
    pub async fn set_run_session(&self, run_id: &str, session_id: &str) -> Result<()> {
        sqlx::query("UPDATE scheduled_task_runs SET session_id = ? WHERE id = ?")
            .bind(session_id)
            .bind(run_id)
            .execute(&self.pool)
            .await
            .map_err(dberr("set run session"))?;
        Ok(())
    }

    /// Admit and link a child in one write transaction. Cancellation takes the
    /// same lock, so it either fences admission or observes and cancels the child.
    pub async fn admit_workflow_handoff(
        &self,
        run_id: &str,
        workflow_id: &otto_core::Id,
        workspace_id: &otto_core::Id,
        input: &Value,
    ) -> Result<Option<otto_core::workflows::WorkflowRun>> {
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(dberr("begin scheduled workflow handoff"))?;
        let eligible: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM scheduled_task_runs WHERE id = ? AND workspace_id = ? AND status = 'running' AND workflow_run_id IS NULL)")
            .bind(run_id).bind(workspace_id).fetch_one(&mut *tx).await
            .map_err(dberr("check scheduled workflow parent"))?;
        if !eligible {
            return Err(otto_core::Error::Conflict(
                "scheduled run is stopped or already handed off".into(),
            ));
        }
        let busy: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM workflow_runs WHERE workflow_id = ? AND status IN ('pending','running'))")
            .bind(workflow_id).fetch_one(&mut *tx).await
            .map_err(dberr("check scheduled workflow overlap"))?;
        if busy {
            return Ok(None);
        }
        let child =
            crate::WorkflowsRepo::insert_run(&mut tx, workflow_id, workspace_id, input, None)
                .await?;
        sqlx::query("UPDATE scheduled_task_runs SET workflow_run_id = ? WHERE id = ?")
            .bind(&child.id)
            .bind(run_id)
            .execute(&mut *tx)
            .await
            .map_err(dberr("link scheduled workflow child"))?;
        tx.commit()
            .await
            .map_err(dberr("commit scheduled workflow handoff"))?;
        Ok(Some(child))
    }

    /// Cancel the parent and its admitted workflow together. A crash after
    /// this commit cannot leave a pending child for boot recovery to launch.
    pub async fn cancel_handoff(&self, run_id: &str) -> Result<ScheduledTaskRun> {
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(dberr("begin scheduled workflow cancellation"))?;
        sqlx::query("UPDATE scheduled_task_runs SET status = 'canceled', finished_at = ? WHERE id = ? AND status = 'running'")
            .bind(fmt(Utc::now())).bind(run_id).execute(&mut *tx).await
            .map_err(dberr("fence scheduled workflow parent"))?;
        let row = sqlx::query(concat!(
            "SELECT ",
            scheduled_task_run_cols!(),
            " FROM scheduled_task_runs WHERE id = ?"
        ))
        .bind(run_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(dberr("read canceled scheduled run"))?;
        let run = row_to_run(&row)?;
        let mut canceled_child = None;
        if run.status == "canceled" {
            if let Some(child) = &run.workflow_run_id {
                if crate::WorkflowsRepo::cancel_in_transaction(&mut tx, child)
                    .await?
                    .is_some()
                {
                    canceled_child = Some(child.clone());
                }
            }
        }
        tx.commit()
            .await
            .map_err(dberr("commit scheduled workflow cancellation"))?;
        if let Some(child) = canceled_child {
            crate::workflows::announce_cancel(&child);
        }
        Ok(run)
    }

    /// Link the workflow run a hand-off launched as soon as it exists (the run
    /// row can open it while it runs; a Stop cancels it).
    pub async fn set_run_workflow_run(&self, run_id: &str, workflow_run_id: &str) -> Result<()> {
        sqlx::query("UPDATE scheduled_task_runs SET workflow_run_id = ? WHERE id = ?")
            .bind(workflow_run_id)
            .bind(run_id)
            .execute(&self.pool)
            .await
            .map_err(dberr("set run workflow run"))?;
        Ok(())
    }

    /// An unchanged report suppresses delivery when the latest successful run
    /// already sent the body, or skipped an identical one, to the same
    /// destination. An attachment error on that delivered row does not post
    /// the body again. A row that was not delivered is not a baseline.
    pub async fn last_ok_report_hash(
        &self,
        task_id: &str,
        exclude_run: &str,
        destination: &serde_json::Value,
    ) -> Result<Option<String>> {
        let row = sqlx::query(
            "SELECT report_hash, delivery_error, delivered, skipped_delivery, admitted_task_json \
             FROM scheduled_task_runs WHERE task_id = ? AND status = 'ok' \
             AND id != ? AND report_hash IS NOT NULL ORDER BY started_at DESC, id DESC LIMIT 1",
        )
        .bind(task_id)
        .bind(exclude_run)
        .fetch_optional(&self.pool)
        .await
        .map_err(dberr("last ok report hash"))?;
        let Some(row) = row else {
            return Ok(None);
        };
        if !(row.get::<bool, _>("delivered") || row.get::<bool, _>("skipped_delivery")) {
            return Ok(None);
        }
        let snapshot = row
            .get::<Option<String>, _>("admitted_task_json")
            .and_then(|raw| serde_json::from_str::<AdmittedTaskSnapshot>(&raw).ok());
        // Legacy rows have no destination snapshot: deliver once conservatively.
        if snapshot
            .as_ref()
            .filter(|s| s.version == 1)
            .map(|s| &s.task.destination)
            != Some(destination)
        {
            return Ok(None);
        }
        Ok(row.get::<Option<String>, _>("report_hash"))
    }

    pub async fn get_run(&self, run_id: &str) -> Result<ScheduledTaskRun> {
        let row = sqlx::query(concat!(
            "SELECT ",
            scheduled_task_run_cols!(),
            " FROM scheduled_task_runs WHERE id = ?"
        ))
        .bind(run_id)
        .fetch_one(&self.pool)
        .await
        .map_err(dberr("scheduled task run not found"))?;
        row_to_run(&row)
    }

    pub async fn list_runs(&self, task_id: &str, limit: i64) -> Result<Vec<ScheduledTaskRun>> {
        let rows = sqlx::query(
            "SELECT id, task_id, workspace_id, status, trigger, started_at, finished_at, summary,
                    report_path, report_rel, delivered, delivery_error, error, session_id,
                    occurrence_at, report_hash, attempts, skipped_delivery, workflow_run_id, created_at
             FROM scheduled_task_runs WHERE task_id = ? ORDER BY started_at DESC, id DESC LIMIT ?",
        )
        .bind(task_id)
        .bind(limit.max(1))
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("list scheduled task runs"))?;
        rows.iter().map(row_to_run).collect()
    }

    /// Delete all but the most-recent `keep` runs for a task. Only return report
    /// paths no remaining run owns: historical runs can share timestamp paths.
    pub async fn prune_runs(&self, task_id: &str, keep: i64) -> Result<Vec<String>> {
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(dberr("begin scheduled run pruning"))?;
        let rows = sqlx::query(
            "DELETE FROM scheduled_task_runs WHERE NOT EXISTS(SELECT 1 FROM scheduled_deliveries d WHERE d.run_id=scheduled_task_runs.id AND d.state IN ('pending','sending')) AND id IN \
             (SELECT id FROM scheduled_task_runs WHERE task_id=? \
              ORDER BY started_at DESC, id DESC LIMIT -1 OFFSET ?) RETURNING report_path",
        )
        .bind(task_id)
        .bind(keep.max(0))
        .fetch_all(&mut *tx)
        .await
        .map_err(dberr("prune scheduled task runs"))?;
        let candidates: std::collections::BTreeSet<String> = rows
            .iter()
            .filter_map(|r| r.get::<Option<String>, _>("report_path"))
            .collect();
        let mut paths = Vec::new();
        for path in candidates {
            let referenced: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM scheduled_task_runs WHERE report_path=?)",
            )
            .bind(&path)
            .fetch_one(&mut *tx)
            .await
            .map_err(dberr("check retained report ownership"))?;
            if !referenced {
                paths.push(path);
            }
        }
        tx.commit()
            .await
            .map_err(dberr("commit scheduled run pruning"))?;
        Ok(paths)
    }

    /// Mark every still-`running` run as `error` — called once at scheduler start
    /// to clear zombie rows left by a daemon restart. Returns the count.
    ///
    /// A workflow hand-off (`workflow_run_id` set) is NOT reaped: the workflow
    /// itself survives the restart (boot recovery resumes or settles it), so
    /// the engine re-attaches a waiter instead and records its REAL outcome
    /// (S3-303) — see [`Self::list_running_workflow_handoffs`].
    pub async fn reap_running(&self) -> Result<u64> {
        let res = sqlx::query(
            "UPDATE scheduled_task_runs SET status = 'error', \
             error = 'interrupted by daemon restart', finished_at = ? \
             WHERE status = 'running' AND workflow_run_id IS NULL",
        )
        .bind(fmt(Utc::now()))
        .execute(&self.pool)
        .await
        .map_err(dberr("reap running scheduled task runs"))?;
        Ok(res.rows_affected())
    }

    /// `running` rows that handed off to a workflow run — left alone by
    /// [`Self::reap_running`] so boot can re-attach their waiters (S3-303).
    pub async fn list_running_workflow_handoffs(&self) -> Result<Vec<ScheduledTaskRun>> {
        let rows = sqlx::query(concat!(
            "SELECT ",
            scheduled_task_run_cols!(),
            " FROM scheduled_task_runs WHERE status = 'running' \
             AND workflow_run_id IS NOT NULL ORDER BY started_at"
        ))
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("list running workflow hand-offs"))?;
        rows.iter().map(row_to_run).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    async fn pool() -> DbPool {
        crate::db::test_pool().await
    }

    async fn seed_ws(pool: &DbPool, id: &str) {
        let now = fmt(Utc::now());
        sqlx::query("INSERT INTO workspaces (id, name, root_path, created_at) VALUES (?, ?, ?, ?)")
            .bind(id)
            .bind("ws")
            .bind("/tmp/ws")
            .bind(&now)
            .execute(pool)
            .await
            .unwrap();
    }

    fn new_task(ws: &str, name: &str) -> NewScheduledTask {
        NewScheduledTask {
            prompt: "do the thing".into(),
            schedule: json!({"cadence":"interval","every_min":60}),
            destination: json!({"type":"none"}),
            created_by: Some("u1".into()),
            ..NewScheduledTask::defaults(ws.into(), name.into())
        }
    }

    async fn workflow_parent() -> (
        DbPool,
        ScheduledTasksRepo,
        ScheduledTaskRun,
        otto_core::workflows::Workflow,
    ) {
        let p = pool().await;
        seed_ws(&p, "handoff-ws").await;
        let repo = ScheduledTasksRepo::new(p.clone());
        let task = repo
            .create(NewScheduledTask::defaults(
                "handoff-ws".into(),
                "handoff".into(),
            ))
            .await
            .unwrap();
        let run = repo.admit_run(&task, "manual").await.unwrap();
        let user = crate::UsersRepo::new(p.clone())
            .create("handoff-user", "hash", "User", false)
            .await
            .unwrap();
        let wf = crate::WorkflowsRepo::new(p.clone())
            .create(
                &task.workspace_id,
                "child",
                "",
                "",
                &Default::default(),
                &user.id,
            )
            .await
            .unwrap();
        (p, repo, run, wf)
    }

    #[tokio::test]
    async fn recovery_handoff_link_failure_leaves_no_orphan_child() {
        let (p, repo, parent, wf) = workflow_parent().await;
        sqlx::query("CREATE TRIGGER reject_handoff BEFORE UPDATE OF workflow_run_id ON scheduled_task_runs BEGIN SELECT RAISE(ABORT, 'link failed'); END").execute(&p).await.unwrap();
        assert!(repo
            .admit_workflow_handoff(&parent.id, &wf.id, &wf.workspace_id, &Value::Null)
            .await
            .is_err());
        let children: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM workflow_runs")
            .fetch_one(&p)
            .await
            .unwrap();
        assert_eq!(
            children, 0,
            "failed parent linkage must roll back child admission"
        );
    }

    #[tokio::test]
    async fn recovery_handoff_cancel_fences_late_admission() {
        let (p, repo, parent, wf) = workflow_parent().await;
        repo.cancel_handoff(&parent.id).await.unwrap();
        assert!(repo
            .admit_workflow_handoff(&parent.id, &wf.id, &wf.workspace_id, &Value::Null)
            .await
            .is_err());
        let children: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM workflow_runs")
            .fetch_one(&p)
            .await
            .unwrap();
        assert_eq!(children, 0);
    }

    #[tokio::test]
    async fn recovery_handoff_cancel_observes_admitted_child() {
        let (p, repo, parent, wf) = workflow_parent().await;
        let child = repo
            .admit_workflow_handoff(&parent.id, &wf.id, &wf.workspace_id, &Value::Null)
            .await
            .unwrap()
            .unwrap();
        let stopped = repo.cancel_handoff(&parent.id).await.unwrap();
        assert_eq!(stopped.status, "canceled");
        assert_eq!(stopped.workflow_run_id.as_deref(), Some(child.id.as_str()));
        let child = crate::WorkflowsRepo::new(p)
            .get_run(&child.id)
            .await
            .unwrap();
        assert_eq!(
            child.status,
            otto_core::workflows::RunStatus::Canceled,
            "restart must not revive a stopped parent child"
        );
    }

    #[tokio::test]
    async fn recovery_handoff_admission_racing_cancel_never_leaves_live_child() {
        let (p, repo, parent, wf) = workflow_parent().await;
        let (admitted, canceled) = tokio::join!(
            repo.admit_workflow_handoff(&parent.id, &wf.id, &wf.workspace_id, &Value::Null),
            repo.cancel_handoff(&parent.id),
        );
        assert_eq!(canceled.unwrap().status, "canceled");
        let live: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM workflow_runs WHERE status IN ('pending','running')",
        )
        .fetch_one(&p)
        .await
        .unwrap();
        assert_eq!(live, 0);
        if let Ok(Some(child)) = admitted {
            assert_eq!(
                repo.get_run(&parent.id).await.unwrap().workflow_run_id,
                Some(child.id)
            );
        }
    }

    #[tokio::test]
    async fn review5_scheduled_admission_insert_failure_rolls_back_claim() {
        let p = pool().await;
        seed_ws(&p, "rollback-ws").await;
        let repo = ScheduledTasksRepo::new(p.clone());
        let captured = repo
            .create(NewScheduledTask::defaults(
                "rollback-ws".into(),
                "rollback".into(),
            ))
            .await
            .unwrap();
        sqlx::query("CREATE TRIGGER reject_scheduled_admission BEFORE INSERT ON scheduled_task_runs BEGIN SELECT RAISE(ABORT, 'injected insertion failure'); END")
            .execute(&p).await.unwrap();
        assert!(repo.admit_run(&captured, "schedule").await.is_err());
        let after = repo.get(&captured.id).await.unwrap();
        assert_eq!(after.admission_generation, captured.admission_generation);
        assert_eq!(after.schedule_generation, captured.schedule_generation);
        assert_eq!(after.last_run_at, captured.last_run_at);
        assert!(repo.list_runs(&captured.id, 10).await.unwrap().is_empty());
        sqlx::query("DROP TRIGGER reject_scheduled_admission")
            .execute(&p)
            .await
            .unwrap();
        repo.admit_run(&captured, "schedule").await.unwrap();
    }

    #[tokio::test]
    async fn review5_scheduled_admission_consumed_snapshot_cannot_replay_before_settlement() {
        let p = pool().await;
        seed_ws(&p, "replay-ws").await;
        let repo = ScheduledTasksRepo::new(p);
        let captured = repo
            .create(NewScheduledTask::defaults(
                "replay-ws".into(),
                "replay".into(),
            ))
            .await
            .unwrap();
        let run = repo.admit_run(&captured, "schedule").await.unwrap();
        repo.finish_run(
            &run.id,
            FinishRun {
                status: "ok".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        // Engine history and cadence settlement are separate operations. A
        // captured scan cannot replay in the gap, even without a running row.
        assert!(repo.admit_run(&captured, "schedule").await.is_err());
        assert_eq!(repo.list_runs(&captured.id, 10).await.unwrap().len(), 1);
        let after = repo.get(&captured.id).await.unwrap();
        assert_eq!(after.last_run_at, captured.last_run_at);
        assert_eq!(after.schedule_generation, captured.schedule_generation);
    }

    /// Perf W12 budget: the scheduled-task scheduler's per-minute scan is ONE
    /// statement for any number of enabled tasks.
    #[tokio::test]
    async fn tick_scan_is_one_query_for_any_n() {
        let p = pool().await;
        seed_ws(&p, "ws1").await;
        let repo = ScheduledTasksRepo::new(p.clone());
        for i in 0..8 {
            repo.create(new_task("ws1", &format!("t{i}")))
                .await
                .unwrap();
        }
        let probe = p.statement_probe();
        probe.reset();
        assert_eq!(repo.list_enabled().await.unwrap().len(), 8);
        assert_eq!(probe.take().len(), 1);
    }

    #[tokio::test]
    async fn create_get_list() {
        let p = pool().await;
        seed_ws(&p, "ws1").await;
        let repo = ScheduledTasksRepo::new(p.clone());
        let t = repo.create(new_task("ws1", "nightly")).await.unwrap();
        assert_eq!(t.name, "nightly");
        assert_eq!(t.schedule["every_min"], 60);
        let got = repo.get(&t.id).await.unwrap();
        assert_eq!(got.id, t.id);
        let list = repo.list_by_workspace("ws1").await.unwrap();
        assert_eq!(list.len(), 1);
    }

    #[tokio::test]
    async fn list_enabled_excludes_disabled() {
        let p = pool().await;
        seed_ws(&p, "ws1").await;
        let repo = ScheduledTasksRepo::new(p.clone());
        let on = repo.create(new_task("ws1", "on")).await.unwrap();
        let mut off = new_task("ws1", "off");
        off.enabled = false;
        repo.create(off).await.unwrap();
        let enabled = repo.list_enabled().await.unwrap();
        assert_eq!(enabled.len(), 1);
        assert_eq!(enabled[0].id, on.id);
    }

    #[tokio::test]
    async fn update_changes_fields_and_clears_skill() {
        let p = pool().await;
        seed_ws(&p, "ws1").await;
        let repo = ScheduledTasksRepo::new(p.clone());
        let mut nt = new_task("ws1", "t");
        nt.skill = Some("db-mysql".into());
        let t = repo.create(nt).await.unwrap();
        assert_eq!(t.skill.as_deref(), Some("db-mysql"));
        let upd = repo
            .update(
                &t.id,
                ScheduledTaskPatch {
                    name: Some("renamed".into()),
                    enabled: Some(false),
                    skill: Some(None), // explicit clear
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(upd.name, "renamed");
        assert!(!upd.enabled);
        assert_eq!(upd.skill, None);
    }

    #[tokio::test]
    async fn set_runtime_persists_cursor() {
        let p = pool().await;
        seed_ws(&p, "ws1").await;
        let repo = ScheduledTasksRepo::new(p.clone());
        let t = repo.create(new_task("ws1", "t")).await.unwrap();
        repo.set_runtime(
            &t.id,
            Some("2026-06-26T10:00:00+00:00"),
            "ok",
            Some("2026-06-26T11:00:00+00:00"),
        )
        .await
        .unwrap();
        let got = repo.get(&t.id).await.unwrap();
        assert_eq!(got.last_status.as_deref(), Some("ok"));
        assert!(got.last_run_at.is_some());
        assert!(got.next_run_at.is_some());
    }

    #[tokio::test]
    async fn runs_create_finish_list() {
        let p = pool().await;
        seed_ws(&p, "ws1").await;
        let repo = ScheduledTasksRepo::new(p.clone());
        let t = repo.create(new_task("ws1", "t")).await.unwrap();
        let run = repo
            .create_run(NewRun {
                task_id: t.id.clone(),
                workspace_id: "ws1".into(),
                trigger: "manual".into(),
            })
            .await
            .unwrap();
        assert_eq!(run.status, "running");
        repo.finish_run(
            &run.id,
            FinishRun {
                status: "ok".into(),
                summary: "Reviewed: 1".into(),
                report_path: Some("/x/r.md".into()),
                report_rel: Some("t/reports/r.md".into()),
                delivered: true,
                session_id: Some("sess-1".into()),
                report_hash: Some("abc123".into()),
                attempts: 2,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let got = repo.get_run(&run.id).await.unwrap();
        assert_eq!(got.status, "ok");
        assert_eq!(got.summary, "Reviewed: 1");
        assert!(got.delivered);
        assert_eq!(got.session_id.as_deref(), Some("sess-1"));
        assert_eq!(got.attempts, 2);
        // A legacy create_run row has no destination snapshot, so re-deliver once.
        let h = repo
            .last_ok_report_hash(&t.id, "other-run", &t.destination)
            .await
            .unwrap();
        assert_eq!(h, None);
        let runs = repo.list_runs(&t.id, 10).await.unwrap();
        assert_eq!(runs.len(), 1);
    }

    #[tokio::test]
    async fn notification_baseline_does_not_hide_failed_delivery() {
        let p = pool().await;
        seed_ws(&p, "ws1").await;
        let repo = ScheduledTasksRepo::new(p.clone());
        let task = repo
            .create(new_task("ws1", "delivery retry"))
            .await
            .unwrap();
        for (delivered, skipped, error, expected) in [
            (true, false, None, Some("same-report")),
            (false, false, Some("fixture send failure"), None),
            (
                true,
                false,
                Some("fixture attachment failure"),
                Some("same-report"),
            ),
            (true, false, None, Some("same-report")),
            (false, true, None, Some("same-report")),
            (false, false, None, None),
        ] {
            let run = repo.admit_run(&task, "manual").await.unwrap();
            repo.finish_run(
                &run.id,
                FinishRun {
                    status: "ok".into(),
                    delivered,
                    skipped_delivery: skipped,
                    delivery_error: error.map(str::to_owned),
                    report_hash: Some("same-report".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            assert_eq!(
                repo.last_ok_report_hash(&task.id, "next-run", &task.destination)
                    .await
                    .unwrap()
                    .as_deref(),
                expected
            );
        }
    }

    #[tokio::test]
    async fn notification_baseline_is_bound_to_the_admitted_destination() {
        let p = pool().await;
        seed_ws(&p, "ws1").await;
        let repo = ScheduledTasksRepo::new(p);
        let mut input = new_task("ws1", "destination ownership");
        input.destination = json!({"type":"email", "to":"first@example.invalid"});
        let task = repo.create(input).await.unwrap();
        let run = repo.admit_run(&task, "manual").await.unwrap();
        repo.finish_run(
            &run.id,
            FinishRun {
                status: "ok".into(),
                delivered: true,
                report_hash: Some("unchanged".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(
            repo.last_ok_report_hash(&task.id, "next", &task.destination)
                .await
                .unwrap()
                .as_deref(),
            Some("unchanged")
        );
        let changed = json!({"type":"email", "to":"second@example.invalid"});
        assert_eq!(
            repo.last_ok_report_hash(&task.id, "next", &changed)
                .await
                .unwrap(),
            None
        );
    }

    #[tokio::test]
    async fn prune_keeps_recent_and_returns_paths() {
        let p = pool().await;
        seed_ws(&p, "ws1").await;
        let repo = ScheduledTasksRepo::new(p.clone());
        let t = repo.create(new_task("ws1", "t")).await.unwrap();
        for i in 0..5 {
            let r = repo
                .create_run(NewRun {
                    task_id: t.id.clone(),
                    workspace_id: "ws1".into(),
                    trigger: "schedule".into(),
                })
                .await
                .unwrap();
            repo.finish_run(
                &r.id,
                FinishRun {
                    status: "ok".into(),
                    report_path: Some(format!("/x/{i}.md")),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        }
        let deleted = repo.prune_runs(&t.id, 2).await.unwrap();
        assert_eq!(deleted.len(), 3);
        assert_eq!(repo.list_runs(&t.id, 100).await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn quality_report_ownership_lookup_does_not_scan_run_history() {
        let p = pool().await;
        let rows = sqlx::query(
            "EXPLAIN QUERY PLAN SELECT EXISTS(SELECT 1 FROM scheduled_task_runs WHERE report_path=?)",
        )
        .bind("/tmp/retained-report.md")
        .fetch_all(&p)
        .await
        .unwrap();
        let plan: Vec<String> = rows.iter().map(|row| row.get("detail")).collect();
        assert!(
            plan.iter()
                .any(|step| step.contains("SEARCH scheduled_task_runs")),
            "each pruned report must use an indexed ownership lookup: {plan:?}"
        );
    }

    #[tokio::test]
    async fn quality_admission_snapshot_preserves_nonzero_epochs_and_original_content() {
        let p = pool().await;
        seed_ws(&p, "ws1").await;
        let repo = ScheduledTasksRepo::new(p.clone());
        let initial = repo.create(new_task("ws1", "original")).await.unwrap();
        let captured = repo
            .update(
                &initial.id,
                ScheduledTaskPatch {
                    schedule: Some(json!({"cadence":"once", "run_at":"2000-01-01T10:00:00Z"})),
                    destination: Some(json!({"type":"email", "to":"original@example.invalid"})),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(captured.schedule_generation > 0);
        assert!(captured.admission_generation > 0);
        let run = repo.admit_run(&captured, "schedule").await.unwrap();
        repo.update(
            &captured.id,
            ScheduledTaskPatch {
                name: Some("edited".into()),
                prompt: Some("edited prompt".into()),
                destination: Some(json!({"type":"none"})),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        // Older SELECT * readers and finishing writes ignore the new column.
        let read = repo.get_run(&run.id).await.unwrap();
        assert_eq!(read.task_id, captured.id);
        assert!(serde_json::to_value(&read)
            .unwrap()
            .get("admitted_task_json")
            .is_none());
        repo.finish_run(
            &run.id,
            FinishRun {
                status: "ok".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let recovered = ScheduledTasksRepo::new(p)
            .get_run_task_snapshot(&run.id)
            .await
            .unwrap();
        assert_eq!(recovered.schedule_generation, captured.schedule_generation);
        assert_eq!(
            recovered.admission_generation,
            captured.admission_generation
        );
        assert_eq!(
            serde_json::to_value(&recovered).unwrap(),
            serde_json::to_value(&captured).unwrap()
        );
    }

    #[tokio::test]
    async fn quality_old_insert_read_finish_paths_remain_compatible_with_snapshot_schema() {
        let p = pool().await;
        seed_ws(&p, "ws1").await;
        let repo = ScheduledTasksRepo::new(p.clone());
        let task = repo.create(new_task("ws1", "legacy")).await.unwrap();
        // create_run retains the previous build's exact column list.
        let run = repo
            .create_run(NewRun {
                task_id: task.id,
                workspace_id: "ws1".into(),
                trigger: "schedule".into(),
            })
            .await
            .unwrap();
        let snapshot: Option<String> =
            sqlx::query_scalar("SELECT admitted_task_json FROM scheduled_task_runs WHERE id=?")
                .bind(&run.id)
                .fetch_one(&p)
                .await
                .unwrap();
        assert!(snapshot.is_none());
        assert!(repo
            .get_run_task_snapshot(&run.id)
            .await
            .unwrap_err()
            .to_string()
            .contains("legacy"));
        repo.finish_run(
            &run.id,
            FinishRun {
                status: "ok".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(repo.get_run(&run.id).await.unwrap().status, "ok");
    }

    /// Sweep 2026-10-11 A3: a hand-off run admitted by a build without
    /// snapshots (NULL) used to end as "interrupted by daemon restart" on the
    /// next boot, skipping its report and schedule settlement. It recovers
    /// from the task while the task is unchanged since the run started.
    #[tokio::test]
    async fn legacy_run_recovers_from_an_unchanged_task_only() {
        let p = pool().await;
        seed_ws(&p, "ws1").await;
        let repo = ScheduledTasksRepo::new(p.clone());
        let task = repo.create(new_task("ws1", "legacy")).await.unwrap();
        let run = repo
            .create_run(NewRun {
                task_id: task.id.clone(),
                workspace_id: "ws1".into(),
                trigger: "schedule".into(),
            })
            .await
            .unwrap();
        let recovered = repo.get_run_task_for_recovery(&run.id).await.unwrap();
        assert_eq!(recovered.id, task.id);
        assert_eq!(recovered.prompt, task.prompt);
        // An edit after the run started: ownership can no longer be proven.
        sqlx::query("UPDATE scheduled_tasks SET updated_at = ? WHERE id = ?")
            .bind("2999-01-01T00:00:00+00:00")
            .bind(&task.id)
            .execute(&p)
            .await
            .unwrap();
        assert!(repo
            .get_run_task_for_recovery(&run.id)
            .await
            .unwrap_err()
            .to_string()
            .contains("changed since"));
        // A run WITH a snapshot recovers from it, never the current task.
        repo.finish_run(
            &run.id,
            FinishRun {
                status: "ok".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let current = repo.get(&task.id).await.unwrap();
        let admitted = repo.admit_run(&current, "manual").await.unwrap();
        assert_eq!(
            repo.get_run_task_for_recovery(&admitted.id)
                .await
                .unwrap()
                .updated_at,
            current.updated_at
        );
    }

    #[tokio::test]
    async fn quality_invalid_admission_snapshots_are_rejected_without_current_task_fallback() {
        let p = pool().await;
        seed_ws(&p, "ws1").await;
        let repo = ScheduledTasksRepo::new(p.clone());
        let task = repo.create(new_task("ws1", "snapshot")).await.unwrap();
        let run = repo.admit_run(&task, "schedule").await.unwrap();
        let valid: String =
            sqlx::query_scalar("SELECT admitted_task_json FROM scheduled_task_runs WHERE id=?")
                .bind(&run.id)
                .fetch_one(&p)
                .await
                .unwrap();
        let value: Value = serde_json::from_str(&valid).unwrap();
        let mut invalid = vec!["{".to_string(), "{}".to_string(), "null".to_string()];
        for (key, replacement) in [
            ("version", json!(2)),
            ("schedule_generation", json!(-1)),
            ("admission_generation", json!(-1)),
        ] {
            let mut v = value.clone();
            v[key] = replacement;
            invalid.push(v.to_string());
        }
        for key in ["id", "workspace_id"] {
            let mut v = value.clone();
            v["task"][key] = json!("unrelated");
            invalid.push(v.to_string());
        }
        let mut missing_epoch = value;
        missing_epoch
            .as_object_mut()
            .unwrap()
            .remove("schedule_generation");
        invalid.push(missing_epoch.to_string());
        for malformed in invalid {
            sqlx::query("UPDATE scheduled_task_runs SET admitted_task_json=? WHERE id=?")
                .bind(malformed)
                .bind(&run.id)
                .execute(&p)
                .await
                .unwrap();
            assert!(repo.get_run_task_snapshot(&run.id).await.is_err());
            assert!(repo.get(&task.id).await.unwrap().last_run_at.is_none());
        }
    }

    #[tokio::test]
    async fn quality_prune_preserves_reports_still_owned_by_retained_runs() {
        let p = pool().await;
        seed_ws(&p, "ws1").await;
        let repo = ScheduledTasksRepo::new(p.clone());
        let task = repo.create(new_task("ws1", "shared report")).await.unwrap();
        for day in [1, 2] {
            let run = repo
                .create_run(NewRun {
                    task_id: task.id.clone(),
                    workspace_id: "ws1".into(),
                    trigger: "manual".into(),
                })
                .await
                .unwrap();
            repo.finish_run(
                &run.id,
                FinishRun {
                    status: "ok".into(),
                    report_path: Some("/legacy/shared.md".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            sqlx::query("UPDATE scheduled_task_runs SET started_at=? WHERE id=?")
                .bind(format!("2026-10-0{day}T00:00:00Z"))
                .bind(&run.id)
                .execute(&p)
                .await
                .unwrap();
        }
        assert!(
            repo.prune_runs(&task.id, 1).await.unwrap().is_empty(),
            "a retained historical run still owns this colliding path"
        );
        assert_eq!(repo.list_runs(&task.id, 10).await.unwrap().len(), 1);
        assert_eq!(
            repo.prune_runs(&task.id, 0).await.unwrap(),
            vec!["/legacy/shared.md"]
        );
    }

    #[tokio::test]
    async fn reap_flips_running_to_error() {
        let p = pool().await;
        seed_ws(&p, "ws1").await;
        let repo = ScheduledTasksRepo::new(p.clone());
        let t = repo.create(new_task("ws1", "t")).await.unwrap();
        let r = repo
            .create_run(NewRun {
                task_id: t.id.clone(),
                workspace_id: "ws1".into(),
                trigger: "schedule".into(),
            })
            .await
            .unwrap();
        // S3-303: a workflow hand-off survives the reap (its waiter is
        // re-attached at boot instead).
        let handoff = repo
            .create_run(NewRun {
                task_id: t.id.clone(),
                workspace_id: "ws1".into(),
                trigger: "manual".into(),
            })
            .await
            .unwrap();
        repo.set_run_workflow_run(&handoff.id, "wf-run-1")
            .await
            .unwrap();
        let n = repo.reap_running().await.unwrap();
        assert_eq!(n, 1);
        assert_eq!(repo.get_run(&r.id).await.unwrap().status, "error");
        assert_eq!(repo.get_run(&handoff.id).await.unwrap().status, "running");
        let live = repo.list_running_workflow_handoffs().await.unwrap();
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].id, handoff.id);
        assert_eq!(live[0].workflow_run_id.as_deref(), Some("wf-run-1"));
    }

    #[tokio::test]
    async fn tasks_are_armed_at_creation_and_rearmable() {
        let p = pool().await;
        seed_ws(&p, "ws1").await;
        let repo = ScheduledTasksRepo::new(p.clone());
        let t = repo.create(new_task("ws1", "t")).await.unwrap();
        assert_eq!(t.armed_at.as_deref(), Some(t.created_at.as_str()));
        repo.set_runtime(&t.id, Some("2026-09-01T10:00:00+00:00"), "ok", None)
            .await
            .unwrap();
        repo.rearm(&t.id, "2026-09-02T00:00:00+00:00", false)
            .await
            .unwrap();
        let got = repo.get(&t.id).await.unwrap();
        assert_eq!(got.armed_at.as_deref(), Some("2026-09-02T00:00:00+00:00"));
        assert_eq!(
            got.last_run_at.as_deref(),
            Some("2026-09-01T10:00:00+00:00")
        );
        repo.rearm(&t.id, "2026-09-03T00:00:00+00:00", true)
            .await
            .unwrap();
        assert!(repo.get(&t.id).await.unwrap().last_run_at.is_none());
        // A manual run's status shows on the task; the cursor stays put.
        repo.set_last_status(&t.id, "error").await.unwrap();
        let got = repo.get(&t.id).await.unwrap();
        assert_eq!(got.last_status.as_deref(), Some("error"));
        assert!(got.last_run_at.is_none());
    }

    #[tokio::test]
    async fn finish_without_session_keeps_the_live_one() {
        let p = pool().await;
        seed_ws(&p, "ws1").await;
        let repo = ScheduledTasksRepo::new(p.clone());
        let t = repo.create(new_task("ws1", "t")).await.unwrap();
        let r = repo
            .create_run(NewRun {
                task_id: t.id.clone(),
                workspace_id: "ws1".into(),
                trigger: "manual".into(),
            })
            .await
            .unwrap();
        repo.set_run_session(&r.id, "sess-1").await.unwrap();
        repo.finish_run(
            &r.id,
            FinishRun {
                status: "error".into(),
                error: Some("agent run failed".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let got = repo.get_run(&r.id).await.unwrap();
        assert_eq!(got.status, "error");
        assert_eq!(got.session_id.as_deref(), Some("sess-1"));
        // An explicit session id still wins.
        repo.finish_run(
            &r.id,
            FinishRun {
                status: "ok".into(),
                session_id: Some("sess-2".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let got = repo.get_run(&r.id).await.unwrap();
        assert_eq!(got.session_id.as_deref(), Some("sess-2"));
    }

    #[tokio::test]
    async fn delete_cascades_runs() {
        let p = pool().await;
        seed_ws(&p, "ws1").await;
        let repo = ScheduledTasksRepo::new(p.clone());
        let t = repo.create(new_task("ws1", "t")).await.unwrap();
        repo.create_run(NewRun {
            task_id: t.id.clone(),
            workspace_id: "ws1".into(),
            trigger: "manual".into(),
        })
        .await
        .unwrap();
        repo.delete(&t.id).await.unwrap();
        assert!(repo.get(&t.id).await.is_err());
        assert_eq!(repo.list_runs(&t.id, 10).await.unwrap().len(), 0);
    }

    /// UX #122: renaming a completed one-shot task whose `run_at` was rewritten
    /// from RFC3339 (`2026-06-01T14:30:00Z`) to an equivalent local-minute
    /// string (`2026-06-01T14:30` in UTC, or `2026-06-01T10:30` in New York)
    /// must NOT reset `last_run_at` or bump `schedule_generation`. Changing the
    /// actual fire instant MUST reset `last_run_at`.
    #[tokio::test]
    async fn renaming_completed_once_with_equivalent_timestamp_preserves_last_run() {
        let p = pool().await;
        seed_ws(&p, "ws1").await;
        let repo = ScheduledTasksRepo::new(p.clone());
        let mut nt = new_task("ws1", "orig");
        nt.timezone = "UTC".into();
        nt.schedule = serde_json::json!({
            "cadence": "once",
            "run_at": "2026-06-01T14:30:00Z"
        });
        let t = repo.create(nt).await.unwrap();
        repo.set_runtime(&t.id, Some("2026-06-01T14:30:05+00:00"), "ok", None)
            .await
            .unwrap();
        let before = repo.get(&t.id).await.unwrap();
        assert_eq!(
            before.last_run_at.as_deref(),
            Some("2026-06-01T14:30:05+00:00")
        );

        // Equivalent local-minute string in UTC — same instant, only name changed.
        let edited = repo
            .update(
                &t.id,
                ScheduledTaskPatch {
                    name: Some("renamed".into()),
                    schedule: Some(serde_json::json!({
                        "cadence": "once",
                        "run_at": "2026-06-01T14:30"
                    })),
                    timezone: Some("UTC".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(edited.name, "renamed");
        assert_eq!(
            edited.last_run_at.as_deref(),
            Some("2026-06-01T14:30:05+00:00"),
            "equivalent once timestamp must not reset last_run_at"
        );
        assert_eq!(edited.schedule_generation, before.schedule_generation);

        // Equivalent local-minute in another timezone (EDT = UTC-4 in June).
        let edited_tz = repo
            .update(
                &t.id,
                ScheduledTaskPatch {
                    schedule: Some(serde_json::json!({
                        "cadence": "once",
                        "run_at": "2026-06-01T10:30"
                    })),
                    timezone: Some("America/New_York".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(
            edited_tz.last_run_at.as_deref(),
            Some("2026-06-01T14:30:05+00:00")
        );
        assert_eq!(edited_tz.schedule_generation, before.schedule_generation);

        // Genuinely changing the fire instant resets last_run_at so it can run again.
        let rescheduled = repo
            .update(
                &t.id,
                ScheduledTaskPatch {
                    schedule: Some(serde_json::json!({
                        "cadence": "once",
                        "run_at": "2026-06-02T10:30"
                    })),
                    timezone: Some("America/New_York".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(rescheduled.last_run_at.is_none());
        assert_eq!(
            rescheduled.schedule_generation,
            before.schedule_generation + 1
        );
    }

    #[tokio::test]
    async fn list_enabled_due_skips_distant_and_completed_once_tasks() {
        let p = pool().await;
        seed_ws(&p, "ws1").await;
        let repo = ScheduledTasksRepo::new(p.clone());

        let due_task = repo.create(new_task("ws1", "due")).await.unwrap();
        repo.set_runtime(&due_task.id, None, "ok", Some("2026-06-01T10:00:00+00:00"))
            .await
            .unwrap();

        let future_task = repo.create(new_task("ws1", "future")).await.unwrap();
        repo.set_runtime(
            &future_task.id,
            None,
            "ok",
            Some("2026-06-01T12:00:00+00:00"),
        )
        .await
        .unwrap();

        let unindexed = repo.create(new_task("ws1", "unindexed")).await.unwrap();

        let mut once_nt = new_task("ws1", "done-once");
        once_nt.schedule = serde_json::json!({
            "cadence": "once",
            "run_at": "2026-05-01T10:00:00Z"
        });
        let done_once = repo.create(once_nt).await.unwrap();
        repo.set_runtime(&done_once.id, Some("2026-05-01T10:00:05+00:00"), "ok", None)
            .await
            .unwrap();

        let due = repo.list_enabled_due("2026-06-01T10:05:00Z").await.unwrap();
        let ids: Vec<&str> = due.iter().map(|t| t.id.as_str()).collect();
        assert!(ids.contains(&due_task.id.as_str()));
        assert!(ids.contains(&unindexed.id.as_str()));
        assert!(!ids.contains(&future_task.id.as_str()));
        assert!(!ids.contains(&done_once.id.as_str()));

        let next = repo
            .min_enabled_next_run_at("2026-06-01T10:05:00Z")
            .await
            .unwrap();
        assert_eq!(next.as_deref(), Some("2026-06-01T12:00:00+00:00"));
    }

    #[tokio::test]
    async fn missed_decisions_survive_restart_across_dst() {
        let pool = pool().await;
        seed_ws(&pool, "ws").await;
        let now = "2030-03-11T15:00:00Z".parse().unwrap();
        for (policy, expected) in [("skip", 0), ("latest", 1), ("catch_up", 2)] {
            let mut task = new_task("ws", policy);
            task.timezone = "America/New_York".into();
            task.schedule = json!({"cadence":"daily","at":"09:00","missed":policy,"catch_up":2});
            let repo = ScheduledTasksRepo::new(pool.clone());
            let id = repo.create(task).await.unwrap().id;
            sqlx::query("UPDATE scheduled_tasks SET created_at='2030-03-08T14:01:00Z',armed_at='2030-03-08T14:01:00Z' WHERE id=?")
                .bind(&id).execute(&pool).await.unwrap();
            let first = repo.get(&id).await.unwrap();
            repo.admit_at(&first, "schedule", now).await.unwrap();
            let restarted = ScheduledTasksRepo::new(pool.clone());
            restarted.reap_running().await.unwrap();
            assert!(restarted.admit_at(&first, "schedule", now).await.is_err());
            if expected == 2 {
                restarted
                    .admit_at(&restarted.get(&id).await.unwrap(), "schedule", now)
                    .await
                    .unwrap();
                restarted.reap_running().await.unwrap();
            }
            assert!(restarted
                .admit_at(&restarted.get(&id).await.unwrap(), "schedule", now)
                .await
                .is_err());
            let rows = restarted.list_runs(&id, 10).await.unwrap();
            assert_eq!(rows.len(), 3);
            assert_eq!(
                rows.iter().filter(|r| r.status == "error").count(),
                expected
            );
            let mut instants: Vec<_> = rows
                .iter()
                .map(|r| r.occurrence_at.as_deref().unwrap())
                .collect();
            instants.sort();
            assert_eq!(
                instants,
                [
                    "2030-03-09T14:00:00+00:00",
                    "2030-03-10T13:00:00+00:00",
                    "2030-03-11T13:00:00+00:00"
                ]
            );
        }
    }

    #[tokio::test]
    async fn failed_recipient_retries_after_restart_without_recomputing() {
        let pool = pool().await;
        seed_ws(&pool, "ws").await;
        let repo = ScheduledTasksRepo::new(pool.clone());
        let task = repo.create(new_task("ws", "report")).await.unwrap();
        let id = repo.admit_run(&task, "schedule").await.unwrap().id;
        repo.finish_with_deliveries(
            &id,
            FinishRun {
                status: "ok".into(),
                ..Default::default()
            },
            Some(("digest", 3, &task)),
            0,
        )
        .await
        .unwrap();
        for (i, state) in [(0, "sent"), (1, "failed"), (2, "sent")] {
            assert_eq!(repo.claim_delivery(&id, i, false).await.unwrap(), "digest");
            repo.settle_delivery(&id, i, state).await.unwrap();
        }
        let repo = ScheduledTasksRepo::new(pool);
        assert!(repo.claim_delivery(&id, 0, true).await.is_err());
        assert_eq!(repo.claim_delivery(&id, 1, true).await.unwrap(), "digest");
        assert!(repo.claim_delivery(&id, 1, true).await.is_err());
        repo.settle_delivery(&id, 1, "sent").await.unwrap();
        let receipts = repo.receipts(&id).await.unwrap();
        assert_eq!(
            receipts
                .iter()
                .map(|r| r["attempts"].as_i64().unwrap())
                .collect::<Vec<_>>(),
            vec![1, 2, 1]
        );
        assert_eq!(repo.list_runs(&task.id, 10).await.unwrap().len(), 1);
        assert!(repo.get_run(&id).await.unwrap().delivered);
    }

    #[tokio::test]
    async fn ownership_offer_requires_consent_and_drops_the_previous_sender() {
        let pool = pool().await;
        seed_ws(&pool, "ws").await;
        let repo = ScheduledTasksRepo::new(pool.clone());
        let editor = crate::UsersRepo::new(pool.clone())
            .create("new-owner", "hash", "Editor", false)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO workspace_members (workspace_id,user_id,role) VALUES ('ws',?,'editor')",
        )
        .bind(&editor.id)
        .execute(&pool)
        .await
        .unwrap();
        let mut task = new_task("ws", "transfer");
        task.destination = json!({"type":"email","to":"previous@example.org"});
        let before = repo.create(task).await.unwrap();
        assert!(repo
            .stewardship(&before, "u1", Some("unknown"), false)
            .await
            .is_err());
        let offer = repo
            .stewardship(&before, "u1", Some("new-owner"), false)
            .await
            .unwrap();
        assert!(!offer.enabled);
        assert!(repo.stewardship(&offer, "u1", None, true).await.is_err());
        let restarted = ScheduledTasksRepo::new(pool);
        let saved = restarted
            .stewardship(&offer, &editor.id, None, true)
            .await
            .unwrap();
        assert_eq!(saved.created_by.as_ref(), Some(&editor.id));
        assert_eq!(saved.destination, json!({"type":"none"}));
        assert!(saved.pending_owner_id.is_none());
        assert!(!saved.enabled);
        assert!(restarted.admit_run(&before, "manual").await.is_err());
        assert!(restarted
            .stewardship(&offer, &editor.id, None, true)
            .await
            .is_err());
    }
    #[tokio::test]
    async fn manual_store_only_run_preserves_heartbeat_and_schedule_on_restart() {
        let pool = pool().await;
        seed_ws(&pool, "ws").await;
        let repo = ScheduledTasksRepo::new(pool.clone());
        let mut source = new_task("ws", "heartbeat");
        source.destination = json!({"type":"email","to":"task@example.org","heartbeat":3});
        let task = repo.create(source).await.unwrap();
        let run = repo.admit_run(&task, "schedule").await.unwrap();
        repo.finish_with_deliveries(
            &run.id,
            FinishRun {
                status: "ok".into(),
                ..Default::default()
            },
            None,
            1,
        )
        .await
        .unwrap();
        let mut once = repo.get(&task.id).await.unwrap();
        once.destination = json!({"type":"none"});
        let run = repo.admit_run(&once, "manual").await.unwrap();
        let restarted = ScheduledTasksRepo::new(pool);
        restarted.reap_running().await.unwrap();
        assert_eq!(
            restarted
                .get_run_task_snapshot(&run.id)
                .await
                .unwrap()
                .destination,
            once.destination
        );
        let current = restarted.get(&task.id).await.unwrap();
        assert_eq!(current.destination, task.destination);
        assert_eq!(current.next_run_at, task.next_run_at);
        assert_eq!(restarted.previous_heartbeat(&current).await.unwrap(), 1);
        assert_eq!(restarted.previous_heartbeat(&once).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn local_holiday_is_durable_and_does_not_count_toward_catch_up() {
        let pool = pool().await;
        seed_ws(&pool, "ws").await;
        let repo = ScheduledTasksRepo::new(pool.clone());
        let mut task = new_task("ws", "holiday");
        task.timezone = "America/New_York".into();
        task.schedule = json!({"cadence":"daily","at":"23:30","missed":"catch_up","catch_up":2,"holidays":["2030-03-10"]});
        let id = repo.create(task).await.unwrap().id;
        sqlx::query("UPDATE scheduled_tasks SET created_at='2030-03-09T05:00:00Z',armed_at='2030-03-09T05:00:00Z' WHERE id=?").bind(&id).execute(&pool).await.unwrap();
        let now = "2030-03-12T04:00:00Z".parse().unwrap();
        let first = repo
            .admit_at(&repo.get(&id).await.unwrap(), "schedule", now)
            .await
            .unwrap();
        assert_eq!(
            first.occurrence_at.as_deref(),
            Some("2030-03-10T04:30:00+00:00")
        );
        let restarted = ScheduledTasksRepo::new(pool);
        restarted.reap_running().await.unwrap();
        let second = restarted
            .admit_at(&restarted.get(&id).await.unwrap(), "schedule", now)
            .await
            .unwrap();
        assert_eq!(
            second.occurrence_at.as_deref(),
            Some("2030-03-12T03:30:00+00:00")
        );
        restarted.reap_running().await.unwrap();
        assert!(restarted
            .admit_at(&restarted.get(&id).await.unwrap(), "schedule", now)
            .await
            .is_err());
        let history = restarted.list_runs(&id, 10).await.unwrap();
        assert_eq!(history.len(), 3);
        let excluded = history.iter().find(|r| r.status == "skipped").unwrap();
        assert_eq!(
            excluded.occurrence_at.as_deref(),
            Some("2030-03-11T03:30:00+00:00")
        );
        assert_eq!(excluded.summary, "Local holiday");
    }
}
