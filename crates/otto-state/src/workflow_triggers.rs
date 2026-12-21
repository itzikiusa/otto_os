//! Repository for workflow triggers (schedule / webhook / event / chat kinds).
//!
//! Mirrors the pattern used by [`crate::workflows::WorkflowsRepo`]: thin data
//! layer, all SQL inline, types re-exported from `otto_core`.

use crate::DbPool;
use chrono::Utc;
use otto_core::workflows::Workflow;
use otto_core::{new_id, Error, Id, Result};
use serde_json::Value;
use sqlx::Row;

use crate::convert::{dberr, fmt, ts};

pub mod inbox;

/// A persisted workflow trigger row.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct WorkflowTrigger {
    pub id: Id,
    pub workflow_id: Id,
    /// "schedule" | "webhook" | "event" | "chat" — a `chat` spec is
    /// `{channel, chat, thread?, mention_only?}` and starts a run from a
    /// message posted in the bound channel/chat(/thread).
    pub kind: String,
    /// Kind-specific configuration (JSON object).
    pub spec: Value,
    pub enabled: bool,
    /// Revision of the settings that determine what this trigger runs.
    #[serde(default, rename = "revision")]
    pub admission_generation: i64,
    pub created_at: chrono::DateTime<Utc>,
    /// When the schedule was last (re)armed — created, re-enabled after a
    /// pause, or its cadence/timezone/expression changed. The scheduler's
    /// due check never looks before it (a resumed trigger doesn't fire the
    /// run it missed while off). `None` on rows predating migration 0151.
    #[serde(default)]
    pub armed_at: Option<chrono::DateTime<Utc>>,
    /// When the trigger last fired or was refused (`None` = never). Stamped
    /// by [`TriggersRepo::record_outcome`].
    #[serde(default)]
    pub last_fired_at: Option<chrono::DateTime<Utc>>,
    /// What that attempt came to: `"started"` | `"queued"` | `"rejected"`.
    #[serde(default)]
    pub last_outcome: Option<String>,
    /// The short reason of a `"rejected"` attempt.
    #[serde(default)]
    pub last_detail: Option<String>,
    /// Delivery diagnostics on event triggers returned by the list endpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_stats: Option<inbox::EventStats>,
}

/// Fields required to create a trigger.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct NewWorkflowTrigger {
    pub workflow_id: Id,
    pub kind: String,
    pub spec: Value,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

fn row_to_trigger(r: &sqlx::sqlite::SqliteRow) -> Result<WorkflowTrigger> {
    let spec: Value = serde_json::from_str(&r.get::<String, _>("spec_json"))
        .unwrap_or(Value::Object(Default::default()));
    Ok(WorkflowTrigger {
        id: r.get("id"),
        workflow_id: r.get("workflow_id"),
        kind: r.get("kind"),
        spec,
        enabled: r.get::<i64, _>("enabled") != 0,
        admission_generation: r.get("admission_generation"),
        created_at: ts(&r.get::<String, _>("created_at"))?,
        armed_at: r
            .get::<Option<String>, _>("armed_at")
            .and_then(|s| ts(&s).ok()),
        last_fired_at: r
            .get::<Option<String>, _>("last_fired_at")
            .and_then(|s| ts(&s).ok()),
        last_outcome: r.get("last_outcome"),
        last_detail: r.get("last_detail"),
        event_stats: None,
    })
}

/// The spec keys that define WHEN a schedule trigger fires. A change to any of
/// them re-arms it; prompt / destination edits don't.
const SCHEDULE_KEYS: [&str; 7] = [
    "cadence",
    "every_min",
    "at",
    "weekday",
    "expr",
    "timezone",
    "run_at",
];

/// Whether an update re-arms the trigger: resumed after a pause, or one of
/// its [`SCHEDULE_KEYS`] changed.
fn rearms(was_enabled: bool, enabled: bool, old_spec: &Value, new_spec: &Value) -> bool {
    let resumed = !was_enabled && enabled;
    let respec = SCHEDULE_KEYS
        .iter()
        .any(|k| old_spec.get(k) != new_spec.get(k));
    resumed || respec
}

#[derive(Clone)]
pub struct TriggersRepo {
    pool: DbPool,
}

impl TriggersRepo {
    pub fn new(pool: impl Into<DbPool>) -> Self {
        let pool: DbPool = pool.into();
        Self { pool }
    }

    /// List all triggers for a workflow, ordered oldest-first.
    pub async fn list(&self, workflow_id: &Id) -> Result<Vec<WorkflowTrigger>> {
        let rows = sqlx::query(
            "SELECT id, workflow_id, kind, spec_json, enabled, created_at, armed_at, admission_generation,
                    last_fired_at, last_outcome, last_detail
             FROM workflow_triggers
             WHERE workflow_id = ?
             ORDER BY created_at",
        )
        .bind(workflow_id)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("list triggers"))?;

        let mut triggers = rows
            .iter()
            .map(row_to_trigger)
            .collect::<Result<Vec<_>>>()?;
        if triggers.iter().any(|t| t.kind == "event") {
            self.load_event_stats(workflow_id, &mut triggers).await?;
        }
        Ok(triggers)
    }

    /// Include workspace identity so a local event can filter before loading definitions.
    pub async fn event_subscriptions(&self) -> Result<Vec<(WorkflowTrigger, Id)>> {
        let rows = sqlx::query(
            "SELECT t.id, t.workflow_id, t.kind, t.spec_json, t.enabled, t.created_at, t.armed_at, \
                    t.admission_generation, t.last_fired_at, t.last_outcome, t.last_detail, w.workspace_id \
             FROM workflow_triggers t JOIN workflows w ON w.id=t.workflow_id
             WHERE t.kind='event' AND t.enabled=1",
        )
        .fetch_all(&self.pool).await.map_err(dberr("list event triggers"))?;
        rows.iter()
            .map(|row| Ok((row_to_trigger(row)?, row.get("workspace_id"))))
            .collect()
    }

    /// List all enabled triggers of a specific kind across ALL workflows.
    /// Used by the scheduler to find `schedule` triggers that are due.
    pub async fn list_enabled_by_kind(&self, kind: &str) -> Result<Vec<WorkflowTrigger>> {
        let rows = sqlx::query(
            "SELECT id, workflow_id, kind, spec_json, enabled, created_at, armed_at, admission_generation,
                    last_fired_at, last_outcome, last_detail
             FROM workflow_triggers
             WHERE kind = ? AND enabled = 1
             ORDER BY created_at",
        )
        .bind(kind)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("list triggers by kind"))?;

        rows.iter().map(row_to_trigger).collect()
    }

    /// Fetch a single trigger by id.
    pub async fn get(&self, id: &Id) -> Result<WorkflowTrigger> {
        let row = sqlx::query(
            "SELECT id, workflow_id, kind, spec_json, enabled, created_at, armed_at, admission_generation,
                    last_fired_at, last_outcome, last_detail
             FROM workflow_triggers WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(dberr("get trigger"))?
        .ok_or_else(|| Error::NotFound("trigger".into()))?;

        row_to_trigger(&row)
    }

    /// Look up a webhook trigger by its token (stored in spec_json.token).
    /// Returns the first match (tokens should be globally unique).
    /// Uses constant-time SHA-256 digest equality and rejects empty tokens.
    pub async fn find_webhook(&self, workflow_id: &Id, token: &str) -> Result<WorkflowTrigger> {
        if token.is_empty() {
            return Err(Error::NotFound("webhook trigger".into()));
        }
        let rows = self.list(workflow_id).await?;
        rows.into_iter()
            .find(|t| {
                t.kind == "webhook"
                    && t.enabled
                    && t.spec
                        .get("token")
                        .and_then(Value::as_str)
                        .is_some_and(|stored| !stored.is_empty() && ct_eq_secret(stored, token))
            })
            .ok_or_else(|| Error::NotFound("webhook trigger".into()))
    }

    /// Create a new trigger. Returns the created row.
    pub async fn create(&self, new: NewWorkflowTrigger) -> Result<WorkflowTrigger> {
        self.create_as(new, None).await
    }

    /// [`Self::create`] recording `actor` as the trigger's spec author
    /// (`updated_by`, 0189): a run this trigger starts acts as the latest
    /// changer of what it runs (PC-3), never silently as the workflow creator.
    pub async fn create_as(
        &self,
        new: NewWorkflowTrigger,
        actor: Option<&Id>,
    ) -> Result<WorkflowTrigger> {
        Self::create_in(&self.pool, new, actor).await
    }

    pub(crate) async fn create_in<'e>(
        executor: impl sqlx::SqliteExecutor<'e>,
        new: NewWorkflowTrigger,
        actor: Option<&Id>,
    ) -> Result<WorkflowTrigger> {
        let id = new_id();
        let spec_json = serde_json::to_string(&new.spec)
            .map_err(|e| Error::Internal(format!("spec serialize: {e}")))?;
        let now = Utc::now().to_rfc3339();
        let row = sqlx::query(
            "INSERT INTO workflow_triggers
                 (id, workflow_id, kind, spec_json, enabled, created_at, armed_at,
                  updated_by, updated_by_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, CASE WHEN ? IS NULL THEN NULL ELSE ? END) RETURNING *",
        )
        .bind(&id)
        .bind(&new.workflow_id)
        .bind(&new.kind)
        .bind(&spec_json)
        .bind(new.enabled as i64)
        .bind(&now)
        .bind(&now)
        .bind(actor)
        .bind(actor)
        .bind(fmt(Utc::now()))
        .fetch_one(executor)
        .await
        .map_err(dberr("create trigger"))?;

        row_to_trigger(&row)
    }

    /// Update the spec and/or enabled flag of a trigger.
    pub async fn update(
        &self,
        id: &Id,
        spec: Option<Value>,
        enabled: Option<bool>,
    ) -> Result<WorkflowTrigger> {
        self.update_as(id, spec, enabled, None).await
    }

    /// [`Self::update`] recording `actor` as the spec author when the SPEC
    /// changes (prompt, destinations, schedule — what a fired run does);
    /// enabling or pausing alone keeps the recorded author (PC-3).
    pub async fn update_as(
        &self,
        id: &Id,
        spec: Option<Value>,
        enabled: Option<bool>,
        actor: Option<&Id>,
    ) -> Result<WorkflowTrigger> {
        self.update_if_revision(id, spec, enabled, actor, None)
            .await
    }

    pub async fn update_if_revision(
        &self,
        id: &Id,
        spec: Option<Value>,
        enabled: Option<bool>,
        actor: Option<&Id>,
        expected_revision: Option<i64>,
    ) -> Result<WorkflowTrigger> {
        let author = actor.filter(|_| spec.is_some());
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(dberr("begin trigger edit"))?;
        let row = sqlx::query(
            "SELECT id, workflow_id, kind, spec_json, enabled, created_at, armed_at, \
                    admission_generation, last_fired_at, last_outcome, last_detail \
             FROM workflow_triggers WHERE id=?",
        )
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .map_err(dberr("get trigger for edit"))?;
        let current = row_to_trigger(&row)?;
        if expected_revision.is_some_and(|rev| rev != current.admission_generation) {
            return Err(Error::Conflict(
                "The trigger changed. Reload its settings before saving.".into(),
            ));
        }
        let mut new_spec = spec.unwrap_or_else(|| current.spec.clone());
        let new_enabled = enabled.unwrap_or(current.enabled);
        let changed = SCHEDULE_KEYS
            .iter()
            .any(|k| current.spec.get(k) != new_spec.get(k));
        let reset_once = current.kind == "schedule"
            && new_spec.get("cadence").and_then(Value::as_str) == Some("once")
            && changed;
        let armed_at = rearms(current.enabled, new_enabled, &current.spec, &new_spec)
            .then(|| Utc::now().to_rfc3339());
        // The write lock protects both schedule comparison and cursor ownership.
        // Ordinary edits/resume retain the stored fired flag, never a client one;
        // a distinct one-shot occurrence (including timezone changes) clears it.
        if let Some(object) = new_spec.as_object_mut() {
            object.remove("last_run");
            if !reset_once {
                if let Some(cursor) = current.spec.get("last_run") {
                    object.insert("last_run".into(), cursor.clone());
                }
            }
        }
        let eligibility_changed =
            current.spec != new_spec || current.enabled != new_enabled || author.is_some();
        let row = sqlx::query(
            "UPDATE workflow_triggers SET spec_json=?1, enabled=?2, armed_at=COALESCE(?3,armed_at),
                admission_generation=admission_generation+?4,
                event_overlap=CASE WHEN ?4 THEN NULL ELSE event_overlap END,
                updated_by=COALESCE(?5,updated_by),
                updated_by_at=CASE WHEN ?5 IS NULL THEN updated_by_at ELSE ?6 END
             WHERE id=?7 RETURNING *",
        )
        .bind(new_spec.to_string())
        .bind(new_enabled as i64)
        .bind(armed_at)
        .bind(i64::from(eligibility_changed))
        .bind(author)
        .bind(fmt(Utc::now()))
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .map_err(dberr("update trigger"))?;
        let updated = row_to_trigger(&row)?;
        tx.commit().await.map_err(dberr("commit trigger edit"))?;
        Ok(updated)
    }

    /// Admit from an enabled event/webhook snapshot while it is still current.
    /// `None` means the workflow is busy. A changed trigger requires a fresh match.
    pub async fn claim_immediate_run(
        &self,
        captured: &WorkflowTrigger,
        workflow: &Workflow,
        input: &Value,
    ) -> Result<Option<otto_core::workflows::WorkflowRun>> {
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(dberr("begin trigger admission"))?;
        let current: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM workflow_triggers
             WHERE id=? AND workflow_id=? AND kind=? AND enabled=1 AND admission_generation=?)",
        )
        .bind(&captured.id)
        .bind(&workflow.id)
        .bind(&captured.kind)
        .bind(captured.admission_generation)
        .fetch_one(&mut *tx)
        .await
        .map_err(dberr("validate trigger admission"))?;
        if !current {
            return Err(Error::Conflict(
                "The trigger changed before the run started".into(),
            ));
        }
        let active: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM workflow_runs
             WHERE workflow_id=? AND status IN ('pending','running'))",
        )
        .bind(&workflow.id)
        .fetch_one(&mut *tx)
        .await
        .map_err(dberr("check trigger overlap"))?;
        if active {
            return Ok(None);
        }
        let run = crate::workflows::WorkflowsRepo::insert_run_scoped(
            &mut tx,
            &workflow.id,
            &workflow.workspace_id,
            input,
            None,
            Some(workflow.version),
            None,
        )
        .await?;
        tx.commit()
            .await
            .map_err(dberr("commit trigger admission"))?;
        Ok(Some(run))
    }

    /// Admit one captured schedule tick. Cursor claim and queued run (including
    /// its immutable workflow version) commit together. Re-check active runs
    /// inside the write transaction, since the scheduler's early check may age.
    pub async fn claim_scheduled_run(
        &self,
        captured: &WorkflowTrigger,
        workflow: &Workflow,
        input: &Value,
        now: &str,
    ) -> Result<Option<otto_core::workflows::WorkflowRun>> {
        if !captured.enabled || captured.kind != "schedule" {
            return Ok(None);
        }
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(dberr("begin scheduled workflow admission"))?;
        let claimed = sqlx::query(
            "UPDATE workflow_triggers SET spec_json=json_set(spec_json,'$.last_run',?)
             WHERE id=? AND workflow_id=? AND kind='schedule' AND enabled=1
             AND admission_generation=? AND json_extract(spec_json,'$.last_run') IS ?
             AND EXISTS(SELECT 1 FROM workflows WHERE id=? AND workspace_id=? AND version=?)
             AND NOT EXISTS(SELECT 1 FROM workflow_runs WHERE workflow_id=? AND status IN ('pending','running'))",
        )
        .bind(now).bind(&captured.id).bind(&workflow.id)
        .bind(captured.admission_generation)
        .bind(captured.spec.get("last_run").and_then(Value::as_str))
        .bind(&workflow.id).bind(&workflow.workspace_id).bind(workflow.version).bind(&workflow.id)
        .execute(&mut *tx).await.map_err(dberr("claim scheduled workflow occurrence"))?
        .rows_affected();
        if claimed == 0 {
            tx.commit()
                .await
                .map_err(dberr("finish stale workflow admission"))?;
            return Ok(None);
        }
        // An insertion/projection failure drops the transaction and rolls back
        // the cursor too; the occurrence remains available to a later tick.
        let run = crate::workflows::WorkflowsRepo::insert_run(
            &mut tx,
            &workflow.id,
            &workflow.workspace_id,
            input,
            None,
        )
        .await?;
        tx.commit()
            .await
            .map_err(dberr("commit scheduled workflow admission"))?;
        Ok(Some(run))
    }

    /// Stamp what a trigger's latest attempt came to — one UPDATE per fire
    /// (`outcome` `"started"` | `"queued"` | `"rejected"`, `detail` the short
    /// rejection reason). Touches nothing the scheduler or an edit owns.
    pub async fn record_outcome(&self, id: &Id, outcome: &str, detail: Option<&str>) -> Result<()> {
        sqlx::query(
            "UPDATE workflow_triggers SET last_fired_at = ?1, last_outcome = ?2, last_detail = ?3
             WHERE id = ?4 AND (?2 <> 'rejected' OR last_outcome IS NOT ?2 OR last_detail IS NOT ?3)",
        )
        .bind(Utc::now().to_rfc3339())
        .bind(outcome)
        .bind(detail)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("record trigger outcome"))?;
        Ok(())
    }

    /// Fixture-only cursor seeding. Production uses the atomic run claim.
    #[cfg(test)]
    pub async fn set_last_run(&self, id: &Id, last_run: &str) -> Result<()> {
        sqlx::query(
            "UPDATE workflow_triggers SET spec_json = json_set(spec_json, '$.last_run', ?)
             WHERE id = ?",
        )
        .bind(last_run)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("advance trigger cursor"))?;
        Ok(())
    }

    /// Delete a trigger by id.
    pub async fn delete(&self, id: &Id) -> Result<()> {
        sqlx::query("DELETE FROM workflow_triggers WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("delete trigger"))?;
        Ok(())
    }
}

fn ct_eq_secret(a: &str, b: &str) -> bool {
    use sha2::{Digest, Sha256};
    let da = Sha256::digest(a.as_bytes());
    let db = Sha256::digest(b.as_bytes());
    let mut diff = 0u8;
    for (&x, &y) in da.iter().zip(db.iter()) {
        diff |= x ^ y;
    }
    std::hint::black_box(diff) == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflows::WorkflowsRepo;
    use otto_core::workflows::WorkflowGraph;

    /// Verify that `default_true` returns `true` so newly-created triggers are
    /// enabled by default when the field is absent from the request JSON.
    #[test]
    fn default_enabled_is_true() {
        assert!(default_true());
    }

    /// A trigger `spec` that is not valid JSON falls back to an empty object
    /// rather than surfacing an error (defensive parse in `row_to_trigger`).
    #[test]
    fn bad_spec_falls_back_to_empty_object() {
        // Simulate the fallback path used in row_to_trigger for corrupt rows.
        let parsed: Value =
            serde_json::from_str("not-json").unwrap_or(Value::Object(Default::default()));
        assert!(parsed.as_object().is_some());
    }

    pub(super) async fn mem_pool() -> DbPool {
        let opts = sqlx::sqlite::SqliteConnectOptions::new()
            .in_memory(true)
            .foreign_keys(false);
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .unwrap();
        crate::migrator().run(&pool).await.unwrap();
        pool.into()
    }

    #[tokio::test]
    async fn review4_retimed_once_rearms_without_trusting_client_cursor() {
        let pool = mem_pool().await;
        let workflows = WorkflowsRepo::new(pool.clone());
        let repo = TriggersRepo::new(pool);
        let wf = workflows
            .create(
                &"ws".into(),
                "WF",
                "",
                "",
                &WorkflowGraph::default(),
                &"u".into(),
            )
            .await
            .unwrap();
        for old in [
            serde_json::json!({"cadence":"once","run_at":"2026-10-05T10:00:00","timezone":"UTC"}),
            serde_json::json!({"cadence":"interval","every_min":60}),
            serde_json::json!({"cadence":"once","run_at":"2026-10-05T11:00:00","timezone":"Europe/London"}),
        ] {
            let trigger = repo
                .create(NewWorkflowTrigger {
                    workflow_id: wf.id.clone(),
                    kind: "schedule".into(),
                    spec: old,
                    enabled: true,
                })
                .await
                .unwrap();
            repo.set_last_run(&trigger.id, "2026-10-05T10:00:00Z")
                .await
                .unwrap();
            let next = serde_json::json!({"cadence":"once","run_at":"2026-10-05T11:00:00","timezone":"UTC","last_run":"1900-01-01T00:00:00Z"});
            let retimed = repo
                .update(&trigger.id, Some(next.clone()), None)
                .await
                .unwrap();
            assert!(
                retimed.spec.get("last_run").is_none(),
                "new one-shot occurrence retains its old fired flag: {}",
                retimed.spec
            );
            repo.set_last_run(&trigger.id, "2026-10-05T11:00:00Z")
                .await
                .unwrap();
            let mut ordinary = next;
            ordinary["prompt"] = serde_json::json!("new prompt");
            let resaved = repo
                .update(&trigger.id, Some(ordinary), Some(false))
                .await
                .unwrap();
            assert_eq!(resaved.spec["last_run"], "2026-10-05T11:00:00Z");
            let resumed = repo.update(&trigger.id, None, Some(true)).await.unwrap();
            assert_eq!(
                resumed.spec["last_run"], "2026-10-05T11:00:00Z",
                "resuming the same occurrence must not duplicate it"
            );
        }
    }

    /// Perf W12 budget: the workflow-trigger scheduler's per-minute scan is
    /// ONE statement for any number of schedule triggers (a tick with nothing
    /// due does nothing else).
    #[tokio::test]
    async fn schedule_scan_is_one_query_for_any_n() {
        let pool = mem_pool().await;
        let workflows = WorkflowsRepo::new(pool.clone());
        let repo = TriggersRepo::new(pool.clone());
        let wf = workflows
            .create(
                &"ws1".into(),
                "WF",
                "",
                "",
                &WorkflowGraph::default(),
                &"u1".into(),
            )
            .await
            .unwrap();
        for _ in 0..8 {
            repo.create(NewWorkflowTrigger {
                workflow_id: wf.id.clone(),
                kind: "schedule".into(),
                spec: serde_json::json!({"cron": "0 9 * * *"}),
                enabled: true,
            })
            .await
            .unwrap();
        }
        let probe = pool.statement_probe();
        probe.reset();
        assert_eq!(
            repo.list_enabled_by_kind("schedule").await.unwrap().len(),
            8
        );
        assert_eq!(probe.take().len(), 1);
    }

    /// Regression for the `chat` trigger kind: it was added to route
    /// validation (`create_trigger` in otto-server) and documented, but the
    /// original 0058 `workflow_triggers.kind` CHECK only allowed
    /// `schedule|webhook|event`, so a `chat` INSERT failed at the DB layer.
    /// Covers every kind (not just `chat`) so a regression in the widened
    /// CHECK for any of them is caught here too, and round-trips the chat
    /// binding spec shape (`{channel, chat, mention_only}`).
    #[tokio::test]
    async fn create_accepts_every_trigger_kind_including_chat() {
        let pool = mem_pool().await;
        let workflows = WorkflowsRepo::new(pool.clone());
        let repo = TriggersRepo::new(pool);

        let graph = WorkflowGraph::default();
        let wf = workflows
            .create(&"ws1".into(), "WF", "desc", "", &graph, &"u1".into())
            .await
            .unwrap();

        let chat_spec = serde_json::json!({
            "channel": "slack",
            "chat": "C1",
            "mention_only": false,
        });

        for kind in ["schedule", "webhook", "event", "chat"] {
            let spec = if kind == "chat" {
                chat_spec.clone()
            } else {
                serde_json::json!({})
            };
            let created = repo
                .create(NewWorkflowTrigger {
                    workflow_id: wf.id.clone(),
                    kind: kind.to_string(),
                    spec: spec.clone(),
                    enabled: true,
                })
                .await
                .unwrap_or_else(|e| panic!("create trigger kind={kind} failed: {e}"));
            assert_eq!(created.kind, kind);
            assert_eq!(created.spec, spec, "spec round-trips for kind={kind}");
        }
    }

    /// F7: a config edit never rolls back (or wipes) the server-owned
    /// `last_run` cursor, and advancing the cursor never clobbers the config.
    #[tokio::test]
    async fn trigger_cursor_is_server_owned() {
        let pool = mem_pool().await;
        let workflows = WorkflowsRepo::new(pool.clone());
        let repo = TriggersRepo::new(pool);
        let wf = workflows
            .create(
                &"ws1".into(),
                "WF",
                "desc",
                "",
                &WorkflowGraph::default(),
                &"u1".into(),
            )
            .await
            .unwrap();
        let t = repo
            .create(NewWorkflowTrigger {
                workflow_id: wf.id.clone(),
                kind: "schedule".into(),
                spec: serde_json::json!({"cadence": "daily", "at": "09:00"}),
                enabled: true,
            })
            .await
            .unwrap();
        // A client can't plant a cursor the server never set.
        let t2 = repo
            .update(
                &t.id,
                Some(serde_json::json!({"cadence": "daily", "at": "09:00", "last_run": "2020-01-01T00:00:00+00:00"})),
                None,
            )
            .await
            .unwrap();
        assert!(t2.spec.get("last_run").is_none());
        // The scheduler fires: only the cursor moves.
        repo.set_last_run(&t.id, "2026-10-25T06:00:00+00:00")
            .await
            .unwrap();
        // A stale edit (yesterday's cursor, new time) keeps today's cursor.
        let t3 = repo
            .update(
                &t.id,
                Some(serde_json::json!({"cadence": "daily", "at": "10:00", "last_run": "2026-10-24T06:00:00+00:00"})),
                None,
            )
            .await
            .unwrap();
        assert_eq!(t3.spec["at"], "10:00");
        assert_eq!(t3.spec["last_run"], "2026-10-25T06:00:00+00:00");
        // An edit without a cursor doesn't wipe it either.
        let t4 = repo
            .update(
                &t.id,
                Some(serde_json::json!({"cadence": "daily", "at": "11:00"})),
                Some(false),
            )
            .await
            .unwrap();
        assert_eq!(t4.spec["last_run"], "2026-10-25T06:00:00+00:00");
        assert!(!t4.enabled);
        // Advancing the cursor leaves that edit in place.
        repo.set_last_run(&t.id, "2026-10-26T06:00:00+00:00")
            .await
            .unwrap();
        let t5 = repo.get(&t.id).await.unwrap();
        assert_eq!(t5.spec["at"], "11:00");
        assert_eq!(t5.spec["last_run"], "2026-10-26T06:00:00+00:00");
    }

    /// W1: a trigger is armed at creation and re-armed only when it's resumed
    /// or its schedule really changes — not on a prompt edit or a re-save.
    #[tokio::test]
    async fn triggers_are_armed_at_creation_and_on_resume_or_reschedule() {
        let pool = mem_pool().await;
        let workflows = WorkflowsRepo::new(pool.clone());
        let repo = TriggersRepo::new(pool.clone());
        let wf = workflows
            .create(
                &"ws1".into(),
                "WF",
                "desc",
                "",
                &WorkflowGraph::default(),
                &"u1".into(),
            )
            .await
            .unwrap();
        let spec = serde_json::json!({"cadence": "daily", "at": "09:00"});
        let t = repo
            .create(NewWorkflowTrigger {
                workflow_id: wf.id.clone(),
                kind: "schedule".into(),
                spec: spec.clone(),
                enabled: true,
            })
            .await
            .unwrap();
        assert_eq!(t.armed_at, Some(t.created_at));

        let old = "2020-01-01T00:00:00+00:00";
        let set_armed = |v: &'static str| {
            let pool = pool.clone();
            let id = t.id.clone();
            async move {
                sqlx::query("UPDATE workflow_triggers SET armed_at = ? WHERE id = ?")
                    .bind(v)
                    .bind(&id)
                    .execute(&pool)
                    .await
                    .unwrap();
            }
        };
        set_armed(old).await;
        let old_ts = ts(old).unwrap();

        // A prompt edit with the same cadence keeps the arm instant.
        let t2 = repo
            .update(
                &t.id,
                Some(serde_json::json!({"cadence": "daily", "at": "09:00", "prompt": "hi"})),
                None,
            )
            .await
            .unwrap();
        assert_eq!(t2.armed_at, Some(old_ts));
        // Pausing doesn't re-arm.
        let t3 = repo.update(&t.id, None, Some(false)).await.unwrap();
        assert_eq!(t3.armed_at, Some(old_ts));
        // Resuming does.
        let t4 = repo.update(&t.id, None, Some(true)).await.unwrap();
        assert!(t4.armed_at.unwrap() > old_ts);
        // A new time does.
        set_armed(old).await;
        let t5 = repo
            .update(
                &t.id,
                Some(serde_json::json!({"cadence": "daily", "at": "10:00", "prompt": "hi"})),
                None,
            )
            .await
            .unwrap();
        assert!(t5.armed_at.unwrap() > old_ts);
    }

    /// A trigger reads "never fired" until stamped; each stamp replaces the
    /// last one (a later success clears an old rejection reason), and a
    /// config edit leaves the stamp alone.
    #[tokio::test]
    async fn last_outcome_is_stamped_per_attempt_and_survives_edits() {
        let pool = mem_pool().await;
        let workflows = WorkflowsRepo::new(pool.clone());
        let repo = TriggersRepo::new(pool);
        let wf = workflows
            .create(
                &"ws1".into(),
                "WF",
                "",
                "",
                &WorkflowGraph::default(),
                &"u1".into(),
            )
            .await
            .unwrap();
        let t = repo
            .create(NewWorkflowTrigger {
                workflow_id: wf.id.clone(),
                kind: "chat".into(),
                spec: serde_json::json!({"channel": "slack", "chat": "C1"}),
                enabled: true,
            })
            .await
            .unwrap();
        assert!(t.last_fired_at.is_none() && t.last_outcome.is_none());

        repo.record_outcome(&t.id, "rejected", Some("workspace could not be loaded"))
            .await
            .unwrap();
        let r = repo.get(&t.id).await.unwrap();
        assert_eq!(r.last_outcome.as_deref(), Some("rejected"));
        assert_eq!(
            r.last_detail.as_deref(),
            Some("workspace could not be loaded")
        );
        let fired = r.last_fired_at.expect("stamped");

        repo.record_outcome(&t.id, "queued", None).await.unwrap();
        let q = repo.list(&wf.id).await.unwrap().remove(0);
        assert_eq!(q.last_outcome.as_deref(), Some("queued"));
        assert!(q.last_detail.is_none(), "a later success clears the reason");
        assert!(q.last_fired_at.unwrap() >= fired);

        let edited = repo
            .update(
                &t.id,
                Some(serde_json::json!({"channel": "slack", "chat": "C2"})),
                None,
            )
            .await
            .unwrap();
        assert_eq!(edited.last_outcome.as_deref(), Some("queued"));
        let by_kind = repo.list_enabled_by_kind("chat").await.unwrap();
        assert_eq!(by_kind[0].last_outcome.as_deref(), Some("queued"));
    }

    #[test]
    fn rearms_only_on_resume_or_schedule_key_change() {
        let a = serde_json::json!({"cadence": "interval", "every_min": 30, "prompt": "x"});
        let b = serde_json::json!({"cadence": "interval", "every_min": 30, "prompt": "y"});
        let c = serde_json::json!({"cadence": "interval", "every_min": 60});
        assert!(!rearms(true, true, &a, &b));
        assert!(!rearms(true, false, &a, &a));
        assert!(rearms(false, true, &a, &a));
        assert!(rearms(true, true, &a, &c));
    }

    #[tokio::test]
    async fn find_webhook_matches_constant_time_and_rejects_empty_tokens() {
        let pool = mem_pool().await;
        let workflows = WorkflowsRepo::new(pool.clone());
        let repo = TriggersRepo::new(pool);
        let wf = workflows
            .create(
                &"ws1".into(),
                "WF",
                "",
                "",
                &WorkflowGraph::default(),
                &"u1".into(),
            )
            .await
            .unwrap();
        let valid_token = "a".repeat(32);
        let good = repo
            .create(NewWorkflowTrigger {
                workflow_id: wf.id.clone(),
                kind: "webhook".into(),
                spec: serde_json::json!({"token": valid_token}),
                enabled: true,
            })
            .await
            .unwrap();
        let _empty = repo
            .create(NewWorkflowTrigger {
                workflow_id: wf.id.clone(),
                kind: "webhook".into(),
                spec: serde_json::json!({"token": ""}),
                enabled: true,
            })
            .await
            .unwrap();

        let matched = repo.find_webhook(&wf.id, &valid_token).await.unwrap();
        assert_eq!(matched.id, good.id);
        assert!(repo.find_webhook(&wf.id, "").await.is_err());
        assert!(repo.find_webhook(&wf.id, &"b".repeat(32)).await.is_err());
    }
}
