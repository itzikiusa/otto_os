//! Workflows repository: workflow definitions + their run history.

use crate::DbPool;
use chrono::Utc;
use otto_core::workflows::{
    ActiveWorkflowRun, NodeRunState, NodeStatus, RunOverview, RunStatus, Workflow,
    WorkflowCheckpoint, WorkflowGraph, WorkflowRun, WorkflowVersion, WorkflowVersionSummary,
};
use otto_core::{new_id, Error, Id, Result};
use sqlx::Row;

use crate::convert::{dberr, fmt, ts};

#[path = "workflow_approval.rs"]
mod approval;

#[path = "workflow_corrections.rs"]
mod corrections;

#[path = "workflow_pr_operation.rs"]
pub mod pr_operation;

/// Narrow view of a run for projections ([`WorkflowsRepo::run_head`]).
#[derive(Debug, Clone, PartialEq)]
pub struct RunHead {
    pub id: Id,
    pub workflow_id: Id,
    pub workspace_id: Id,
    pub status: String,
    pub error: Option<String>,
    /// Entries in `nodes_json`, when asked for.
    pub node_count: Option<u32>,
    /// `None` when the workflow row is gone.
    pub workflow_name: Option<String>,
}

/// Compact snapshot row for daemon-wide queue position and admission checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveQueueRow {
    pub id: Id,
    pub workspace_id: Id,
    pub lane: Option<String>,
    pub waiting_approval: bool,
    pub is_queued: bool,
}

/// Why a scheduled task stopped when the workflow it runs was deleted
/// (data-integrity-5-03) — the paused task's run history shows it.
pub const WORKFLOW_DELETED_NOTE: &str = "workflow deleted – task paused";

#[derive(Clone)]
pub struct WorkflowsRepo {
    pool: DbPool,
}

/// The stored overview when it was written for the row's current `rev`.
/// Anything that rewrote the row without refreshing it (a status write, the
/// previous build, a raw write, an archive restore) bumped or kept `rev`
/// apart from the overview's, so a stale or unreadable one reads as `None`
/// and the server recomputes it from the nodes.
pub(crate) fn fresh_overview(json: Option<&str>, rev: i64) -> Option<RunOverview> {
    serde_json::from_str::<RunOverview>(json?)
        .ok()
        .filter(|o| o.rev == rev)
}

/// The effective-hold rule ([`otto_core::workflows::RunHold::is_effective`])
/// as one SQL predicate over unqualified `status` / `hold_json`: a hold
/// counts only while its kind matches the stored status. Never NULL.
pub const HOLD_SQL: &str = "(hold_json IS NOT NULL AND (
    (status = 'canceled' AND json_extract(hold_json, '$.kind') = 'paused')
    OR (status = 'error' AND json_extract(hold_json, '$.kind') IN ('blocked', 'exhausted'))))";

/// Steps waiting on a person right now (`workflow_runs.attention`).
fn attention_count(nodes: &[NodeRunState]) -> i64 {
    nodes
        .iter()
        .filter(|n| n.status == NodeStatus::Running && n.attention.is_some())
        .count() as i64
}

/// An optional JSON column (`hold_json`, `limits_json`); unreadable = absent.
fn json_col<T: serde::de::DeserializeOwned>(r: &sqlx::sqlite::SqliteRow, col: &str) -> Option<T> {
    let raw: Option<String> = r.try_get(col).ok().flatten();
    serde_json::from_str(&raw?).ok()
}

fn parse_graph(s: &str) -> Result<WorkflowGraph> {
    serde_json::from_str(s).map_err(|e| Error::Internal(format!("bad workflow graph: {e}")))
}

const WORKFLOW_COLS: &str = "id, workspace_id, name, description, instructions, graph_json, \
    created_by, created_at, updated_at, version, on_restart, origin, origin_ref";

const WORKFLOW_W_COLS: &str = "w.id, w.workspace_id, w.name, w.description, w.instructions, \
    w.graph_json, w.created_by, w.created_at, w.updated_at, w.version, w.on_restart, w.origin, \
    w.origin_ref";

const WORKFLOW_VERSION_COLS: &str = "id, workflow_id, version, name, description, instructions, \
    graph_json, note, on_restart, created_by, created_at";

const WORKFLOW_RUN_COLS: &str = "id, workflow_id, workspace_id, status, input_json, nodes_json, \
    error, started_at, finished_at, rev, waiting_approval, approval_node_id, approved_by, \
    created_by, approval_note, approved_at, workflow_version, resume_attempts, overview_json, \
    hold_json, limits_json";

const ACTIVE_RUN_SUB_COLS: &str = "id, workflow_id, workspace_id, status, started_at, \
    progress_json, CASE WHEN progress_json IS NULL THEN nodes_json END AS nodes_json, \
    waiting_approval, overview_json, rev, input_json, created_by";

fn row_to_workflow(r: &sqlx::sqlite::SqliteRow) -> Result<Workflow> {
    Ok(Workflow {
        id: r.get("id"),
        workspace_id: r.get("workspace_id"),
        name: r.get("name"),
        description: r.get("description"),
        instructions: r.try_get("instructions").unwrap_or_default(),
        graph: parse_graph(&r.get::<String, _>("graph_json"))?,
        created_by: r.get("created_by"),
        created_at: ts(&r.get::<String, _>("created_at"))?,
        updated_at: ts(&r.get::<String, _>("updated_at"))?,
        version: r.try_get("version").unwrap_or(1),
        on_restart: r
            .try_get("on_restart")
            .unwrap_or_else(|_| otto_core::workflows::default_on_restart()),
        origin: r.try_get("origin").ok().flatten(),
        origin_ref: r.try_get("origin_ref").ok().flatten(),
    })
}

fn row_to_version(r: &sqlx::sqlite::SqliteRow) -> Result<WorkflowVersion> {
    Ok(WorkflowVersion {
        id: r.get("id"),
        workflow_id: r.get("workflow_id"),
        version: r.get("version"),
        name: r.get("name"),
        description: r.get("description"),
        instructions: r.try_get("instructions").unwrap_or_default(),
        graph: parse_graph(&r.get::<String, _>("graph_json"))?,
        note: r.get("note"),
        on_restart: r
            .try_get("on_restart")
            .unwrap_or_else(|_| otto_core::workflows::default_on_restart()),
        created_by: r.get("created_by"),
        created_at: ts(&r.get::<String, _>("created_at"))?,
    })
}

fn row_to_run(r: &sqlx::sqlite::SqliteRow) -> Result<WorkflowRun> {
    let nodes: Vec<NodeRunState> = serde_json::from_str(&r.get::<String, _>("nodes_json"))
        .map_err(|e| Error::Internal(format!("bad run nodes: {e}")))?;
    let input: serde_json::Value =
        serde_json::from_str(&r.get::<String, _>("input_json")).unwrap_or(serde_json::Value::Null);
    let finished: Option<String> = r.get("finished_at");
    let approved_at: Option<String> = r.try_get("approved_at").ok().flatten();
    let waiting: i64 = r.try_get("waiting_approval").unwrap_or(0);
    let rev: i64 = r.try_get("rev").unwrap_or(0);
    let overview: Option<String> = r.try_get("overview_json").ok().flatten();
    let status = RunStatus::parse(&r.get::<String, _>("status"))
        .ok_or_else(|| Error::Internal("bad run status".into()))?;
    Ok(WorkflowRun {
        id: r.get("id"),
        workflow_id: r.get("workflow_id"),
        workspace_id: r.get("workspace_id"),
        status,
        input,
        nodes,
        checkpoints: vec![],
        error: r.get("error"),
        started_at: ts(&r.get::<String, _>("started_at"))?,
        finished_at: finished.as_deref().map(ts).transpose()?,
        rev,
        waiting_approval: waiting != 0,
        approval_node_id: r.try_get("approval_node_id").ok().flatten(),
        approved_by: r.try_get("approved_by").ok().flatten(),
        created_by: r.try_get("created_by").ok().flatten(),
        approval_note: r.try_get("approval_note").ok().flatten(),
        approved_at: approved_at.as_deref().map(ts).transpose()?,
        workflow_version: r.try_get("workflow_version").ok().flatten(),
        resume_attempts: r.try_get("resume_attempts").unwrap_or(0),
        // Derived at the API layer (routes/workflows.rs) from data_dir +
        // run id when the directory exists — never persisted.
        context_dir: None,
        overview: fresh_overview(overview.as_deref(), rev),
        hold: json_col::<otto_core::workflows::RunHold>(r, "hold_json")
            .filter(|h| h.is_effective(status)),
        limits: json_col(r, "limits_json"),
        steering_queued: vec![],
        attachments: vec![],
    })
}

fn row_to_active_run(r: &sqlx::sqlite::SqliteRow) -> Result<ActiveWorkflowRun> {
    // Only the per-node status is needed. `nodes_json` here is the small
    // `progress_json` projection whenever it is published (it carries the same
    // `status` per node, logs/output stripped); the full body is the fallback.
    #[derive(serde::Deserialize)]
    struct NodeStatusOnly {
        #[serde(default)]
        node_id: String,
        status: NodeStatus,
    }
    let nodes: Vec<NodeStatusOnly> =
        serde_json::from_str(&r.get::<String, _>("nodes_json")).unwrap_or_default();
    let nodes_total = nodes.len() as u32;
    let nodes_done = nodes
        .iter()
        .filter(|n| matches!(n.status, NodeStatus::Success | NodeStatus::Skipped))
        .count() as u32;
    let waiting: i64 = r.try_get("waiting_approval").unwrap_or(0);
    let current = nodes
        .iter()
        .find(|n| n.status == NodeStatus::Running)
        .or_else(|| {
            (nodes_done > 0)
                .then(|| nodes.iter().find(|n| n.status == NodeStatus::Pending))
                .flatten()
        })
        .map(|n| n.node_id.clone())
        .filter(|id| !id.is_empty());
    let overview = fresh_overview(
        r.try_get::<Option<String>, _>("overview_json")
            .ok()
            .flatten()
            .as_deref(),
        r.try_get("rev").unwrap_or(0),
    );
    let current_step = current.as_ref().and_then(|id| {
        overview
            .as_ref()
            .and_then(|o| o.now.as_ref())
            .and_then(|now| {
                now.node_ids
                    .iter()
                    .position(|nid| nid == id)
                    .and_then(|i| now.node_names.get(i))
                    .or_else(|| now.node_names.first())
            })
            .filter(|s| !s.trim().is_empty())
            .cloned()
            .or_else(|| {
                let graph = parse_graph(&r.try_get::<String, _>("graph_json").ok()?).ok()?;
                let node = graph.nodes.into_iter().find(|n| &n.id == id)?;
                Some(if node.name.trim().is_empty() {
                    node.kind
                } else {
                    node.name
                })
            })
    });
    Ok(ActiveWorkflowRun {
        run_id: r.get("run_id"),
        workflow_id: r.get("workflow_id"),
        workspace_id: r.get("workspace_id"),
        workflow_name: r.get("workflow_name"),
        status: RunStatus::parse(&r.get::<String, _>("status"))
            .ok_or_else(|| Error::Internal("bad run status".into()))?,
        started_at: ts(&r.get::<String, _>("started_at"))?,
        nodes_total,
        nodes_done,
        waiting_approval: waiting != 0,
        current_node_id: current,
        current_step,
        overview,
        origin: r
            .try_get::<Option<String>, _>("input_json")
            .ok()
            .flatten()
            .and_then(|s| serde_json::from_str(&s).ok())
            .and_then(|input: serde_json::Value| {
                let by: Option<String> = r.try_get("created_by").ok().flatten();
                otto_core::workflows::Origin::from_input(&input, by.as_deref())
            }),
    })
}

static CHECKPOINT_WRITE_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Monotonic generation bumped on every committed `workflow_checkpoints`
/// mutation so in-memory caches (`RunBoard`'s `goal_checkpoints`) invalidate
/// immediately on write.
pub fn checkpoint_write_generation() -> u64 {
    CHECKPOINT_WRITE_GEN.load(std::sync::atomic::Ordering::Acquire)
}

impl WorkflowsRepo {
    pub async fn checkpoint(
        &self,
        run_id: &Id,
        node_id: &str,
    ) -> Result<Option<WorkflowCheckpoint>> {
        let json: Option<String> = sqlx::query_scalar(
            "SELECT checkpoint_json FROM workflow_checkpoints WHERE run_id = ? AND node_id = ?",
        )
        .bind(run_id)
        .bind(node_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(dberr("read loop checkpoint"))?;
        json.map(|json| {
            serde_json::from_str(&json)
                .map_err(|e| Error::Internal(format!("invalid loop checkpoint: {e}")))
        })
        .transpose()
    }

    pub async fn checkpoints(&self, run_id: &Id) -> Result<Vec<WorkflowCheckpoint>> {
        let rows: Vec<(String,)> = sqlx::query_as(
            "SELECT checkpoint_json FROM workflow_checkpoints WHERE run_id = ? ORDER BY node_id",
        )
        .bind(run_id)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("read loop checkpoints"))?;
        rows.into_iter()
            .map(|(json,)| {
                serde_json::from_str(&json)
                    .map_err(|e| Error::Internal(format!("invalid loop checkpoint: {e}")))
            })
            .collect()
    }

    pub async fn review_checkpoint_outputs(
        &self,
        run_id: &Id,
    ) -> Result<Vec<(String, serde_json::Value)>> {
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT node_id, json_extract(checkpoint_json,'$.output')
             FROM workflow_checkpoints WHERE run_id=? AND json_valid(checkpoint_json)
               AND json_extract(checkpoint_json,'$.kind')='review_run'
               AND json_type(checkpoint_json,'$.output')='object'
             ORDER BY json_extract(checkpoint_json,'$.updated_at')",
        )
        .bind(run_id)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("read review checkpoint outputs"))?;
        rows.into_iter()
            .map(|(node, data)| Ok((node, serde_json::from_str(&data)?)))
            .collect()
    }

    /// Review associations without materializing checkpoint bodies on cancel.
    pub async fn checkpoint_review_ids(&self, run_id: &Id) -> Result<Vec<Id>> {
        sqlx::query_scalar(
            "SELECT json_extract(checkpoint_json, '$.output.review_id')
             FROM workflow_checkpoints WHERE run_id=? AND json_valid(checkpoint_json)
             AND json_extract(checkpoint_json, '$.kind') = 'review_run'
             AND json_type(checkpoint_json, '$.output.review_id') = 'text'",
        )
        .bind(run_id)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("checkpoint review IDs"))
    }

    pub async fn checkpoint_revision(&self, run_id: &Id) -> Result<i64> {
        sqlx::query_scalar("SELECT checkpoint_rev FROM workflow_runs WHERE id=?")
            .bind(run_id)
            .fetch_one(&self.pool)
            .await
            .map_err(dberr("checkpoint revision"))
    }

    /// Active time banked by the loop's inner checkpoints, maintained by SQLite
    /// in the same transaction as each checkpoint write.
    pub async fn loop_active_ms(&self, run_id: &Id, loop_id: &str) -> Result<u64> {
        let total: Option<i64> = sqlx::query_scalar(
            "SELECT active_ms FROM workflow_loop_active_time WHERE run_id = ? AND loop_id = ?",
        )
        .bind(run_id)
        .bind(loop_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(dberr("read loop active time"))?;
        Ok(total.unwrap_or(0).max(0) as u64)
    }

    /// Compact checkpoint read for goal progress (`goal_progress::compute`):
    /// pulls only iteration/active-time metadata and settled `check` outputs
    /// via SQLite `json_extract`, avoiding full deserialization of unrelated
    /// checkpoint inputs, outputs, and logs under the board writer lock.
    pub async fn goal_checkpoints(&self, run_id: &Id) -> Result<Vec<WorkflowCheckpoint>> {
        type Row = (
            String,
            Option<String>,
            Option<i64>,
            Option<i64>,
            Option<String>,
            Option<String>,
            Option<i64>,
            Option<String>,
        );
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT \
                node_id, \
                json_extract(checkpoint_json, '$.loop_id'), \
                json_extract(checkpoint_json, '$.iteration'), \
                json_extract(checkpoint_json, '$.step_index'), \
                json_extract(checkpoint_json, '$.kind'), \
                json_extract(checkpoint_json, '$.status'), \
                json_extract(checkpoint_json, '$.active_ms'), \
                CASE \
                    WHEN json_extract(checkpoint_json, '$.kind') = 'check' \
                     AND json_extract(checkpoint_json, '$.status') = 'success' \
                    THEN json_extract(checkpoint_json, '$.output') \
                    ELSE NULL \
                END \
             FROM workflow_checkpoints \
             WHERE run_id = ? \
             ORDER BY node_id",
        )
        .bind(run_id)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("read goal checkpoints"))?;
        let mut out = Vec::with_capacity(rows.len());
        for (node_id, loop_id, iteration, step_index, kind, status, active_ms, output_json) in rows
        {
            let status = status
                .as_deref()
                .and_then(|s| serde_json::from_value(serde_json::Value::String(s.to_string())).ok())
                .unwrap_or(NodeStatus::Pending);
            let output = output_json
                .as_deref()
                .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok());
            out.push(WorkflowCheckpoint {
                node_id,
                loop_id: loop_id.unwrap_or_default(),
                iteration: iteration.unwrap_or(0).max(0) as u64,
                step_index: step_index.unwrap_or(0).max(0) as usize,
                kind: kind.unwrap_or_default(),
                name: String::new(),
                status,
                attempts: 0,
                input: serde_json::Value::Null,
                output,
                error: None,
                logs: Vec::new(),
                updated_at: Utc::now(),
                active_ms: active_ms.unwrap_or(0).max(0) as u64,
                thread_id: None,
                start_ordinal: None,
            });
        }
        Ok(out)
    }

    /// Frozen `input` of the synthetic workflow launch checkpoint (`#review.N`)
    /// that started `review_id` (never the ordinary result checkpoint, which
    /// shares `output.review_id` but lacks `input.config`).
    /// Predicate matches `idx_wf_checkpoints_review_id` (migration 0247).
    pub async fn review_checkpoint_input(
        &self,
        review_id: &str,
    ) -> Result<Option<serde_json::Value>> {
        Ok(self
            .review_checkpoint_launch(review_id)
            .await?
            .map(|(_, cp)| cp.input))
    }

    /// A workflow review retry must retain the original run's budget even
    /// when the previous worker threads are gone. Use the checkpoint's own
    /// run key rather than any identity in a serialized config or prompt.
    pub async fn review_checkpoint_launch(
        &self,
        review_id: &str,
    ) -> Result<Option<(Id, WorkflowCheckpoint)>> {
        let json: Option<(Id, String)> = sqlx::query_as(
            "SELECT run_id, checkpoint_json FROM workflow_checkpoints \
             WHERE json_valid(checkpoint_json) \
               AND json_extract(checkpoint_json, '$.output.review_id') IS NOT NULL \
               AND (CASE WHEN json_valid(checkpoint_json) THEN json_extract(checkpoint_json, '$.output.review_id') END) = ? \
               AND (node_id LIKE '%#review.%' OR json_extract(checkpoint_json, '$.input.config') IS NOT NULL) \
             ORDER BY (node_id LIKE '%#review.%') DESC LIMIT 1",
        )
        .bind(review_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(dberr("read review checkpoint"))?;
        json.map(|(run_id, raw)| {
            serde_json::from_str::<WorkflowCheckpoint>(&raw)
                .map(|cp| (run_id, cp))
                .map_err(|e| Error::Internal(format!("invalid review checkpoint: {e}")))
        })
        .transpose()
    }

    pub async fn save_checkpoint(
        &self,
        run_id: &Id,
        checkpoint: &WorkflowCheckpoint,
    ) -> Result<()> {
        self.save_checkpoint_at(run_id, checkpoint, None).await
    }

    /// The run's checkpoint generation: every retry re-entry bumps it
    /// ([`Self::prepare_retry`], which resets the retried checkpoints).
    pub async fn checkpoint_generation(&self, run_id: &Id) -> i64 {
        sqlx::query_scalar("SELECT checkpoint_generation FROM workflow_runs WHERE id = ?")
            .bind(run_id)
            .fetch_optional(&self.pool)
            .await
            .ok()
            .flatten()
            .unwrap_or(0)
    }

    /// [`Self::save_checkpoint`] for a write that can land late (the bank of
    /// an attempt dropped mid-way): with `generation`, nothing is written
    /// once a retry re-entered the run since it was read — that retry reset
    /// this checkpoint, and the late write would undo it.
    pub async fn save_checkpoint_at(
        &self,
        run_id: &Id,
        checkpoint: &WorkflowCheckpoint,
        generation: Option<i64>,
    ) -> Result<()> {
        let owned = checkpoint.clone();
        let (json, projection) = tokio::task::spawn_blocking(move || {
            let json = serde_json::to_string(&owned).map_err(|e| Error::Internal(e.to_string()))?;
            let projection = crate::workflow_progress::checkpoint_projection(&owned)?;
            Ok::<_, Error>((json, projection))
        })
        .await
        .map_err(|e| Error::Internal(format!("checkpoint write: {e}")))??;
        let written = sqlx::query(
            "INSERT INTO workflow_checkpoints (run_id,node_id,checkpoint_json,summary_json,summary_stamp)
             SELECT ?1,?2,?3,?4,1
             WHERE ?5 IS NULL OR ?5 = (SELECT checkpoint_generation FROM workflow_runs WHERE id=?1)
             ON CONFLICT(run_id,node_id) DO UPDATE SET checkpoint_json=excluded.checkpoint_json,
                 summary_json=excluded.summary_json, summary_stamp=summary_stamp+1",
        )
        .bind(run_id).bind(&checkpoint.node_id).bind(json).bind(projection).bind(generation)
        .execute(&self.pool).await.map_err(dberr("save loop checkpoint"))?;
        if written.rows_affected() > 0 {
            CHECKPOINT_WRITE_GEN.fetch_add(1, std::sync::atomic::Ordering::Release);
        }
        Ok(())
    }

    /// Atomically acknowledge a retry, persist its scope and reset only selected
    /// failed inner attempts. A competing retry cannot reset an active run.
    pub async fn prepare_retry(
        &self,
        run_id: &Id,
        node_ids: &[String],
        replay: bool,
        scope: &otto_core::workflows::RunScope,
    ) -> Result<()> {
        self.prepare_reentry(run_id, node_ids, replay, scope, None, None)
            .await
    }

    pub async fn prepare_held_resume(
        &self,
        run_id: &Id,
        node_ids: &[String],
        scope: &otto_core::workflows::RunScope,
        hold_snapshot: &str,
        limits: &otto_core::workflows::RunLimits,
    ) -> Result<()> {
        let limits = serde_json::to_string(limits).map_err(|e| Error::Internal(e.to_string()))?;
        self.prepare_reentry(
            run_id,
            node_ids,
            false,
            scope,
            Some((hold_snapshot, &limits)),
            None,
        )
        .await
    }

    async fn prepare_reentry(
        &self,
        run_id: &Id,
        node_ids: &[String],
        replay: bool,
        scope: &otto_core::workflows::RunScope,
        held: Option<(&str, &str)>,
        correction: Option<(&str, &otto_core::workflows::TransformCorrection)>,
    ) -> Result<()> {
        let (hold_snapshot, limits) = held.unzip();
        let scope_json =
            serde_json::to_string(scope).map_err(|e| Error::Internal(e.to_string()))?;
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(dberr("begin workflow retry"))?;
        let changed = sqlx::query("UPDATE workflow_runs SET status = 'pending', finished_at = NULL, error = NULL, resume_scope_json = ?, waiting_approval = 0, approval_node_id = NULL, attention = 0, overview_json = NULL, hold_json = NULL, resume_attempts = 0, rev = rev + 1, checkpoint_generation = checkpoint_generation + 1, limits_json = COALESCE(?2, limits_json) WHERE id = ?3 AND status IN ('success','error','canceled') AND (?4 IS NULL OR hold_json = ?4)")
            .bind(scope_json).bind(limits).bind(run_id).bind(hold_snapshot).execute(&mut *tx).await.map_err(dberr("prepare workflow retry"))?.rows_affected();
        if changed == 0 {
            return Err(Error::Conflict(
                if held.is_some() {
                    "The held run changed. Reload it before resuming."
                } else {
                    "run is still active"
                }
                .into(),
            ));
        }
        if let Some((actor, edit)) = correction {
            corrections::record(&mut tx, run_id, scope, actor, edit).await?;
        }
        if !node_ids.is_empty() {
            let selected: std::collections::HashSet<&str> =
                node_ids.iter().map(String::as_str).collect();
            let rows: Vec<(String, Option<String>)> = sqlx::query_as(
                "SELECT node_id, json_extract(checkpoint_json, '$.status') FROM workflow_checkpoints WHERE run_id = ?",
            )
            .bind(run_id)
            .fetch_all(&mut *tx)
            .await
            .map_err(dberr("read loop checkpoints"))?;
            let matching: Vec<String> = rows
                .into_iter()
                .filter(|(nid, status)| {
                    let in_scope = selected.contains(nid.as_str())
                        || nid
                            .match_indices('#')
                            .any(|(index, _)| selected.contains(&nid[..index]));
                    in_scope && (replay || matches!(status.as_deref(), Some("error" | "running")))
                })
                .map(|(nid, _)| nid)
                .collect();
            if replay {
                let ids =
                    serde_json::to_string(node_ids).map_err(|e| Error::Internal(e.to_string()))?;
                sqlx::query("DELETE FROM workflow_verification_receipts WHERE run_id=? AND node_id IN (SELECT value FROM json_each(?))")
                    .bind(run_id).bind(ids).execute(&mut *tx).await.map_err(dberr("reset loop verification"))?;

                for chunk in matching.chunks(400) {
                    let marks = vec!["?"; chunk.len()].join(",");
                    let sql = format!(
                        "DELETE FROM workflow_checkpoints WHERE run_id = ? AND node_id IN ({marks})"
                    );
                    let mut del = sqlx::query(sqlx::AssertSqlSafe(sql.as_str())).bind(run_id);
                    for nid in chunk {
                        del = del.bind(nid);
                    }
                    del.execute(&mut *tx)
                        .await
                        .map_err(dberr("reset loop checkpoint"))?;
                }
            } else {
                for chunk in matching.chunks(400) {
                    let marks = vec!["?"; chunk.len()].join(",");
                    let sql = format!(
                        "SELECT checkpoint_json FROM workflow_checkpoints WHERE run_id = ? AND node_id IN ({marks})"
                    );
                    let mut sel =
                        sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(sql.as_str()))
                            .bind(run_id);
                    for nid in chunk {
                        sel = sel.bind(nid);
                    }
                    let bodies = sel
                        .fetch_all(&mut *tx)
                        .await
                        .map_err(dberr("read loop checkpoints"))?;
                    for json in bodies {
                        let mut cp: WorkflowCheckpoint = serde_json::from_str(&json)
                            .map_err(|e| Error::Internal(e.to_string()))?;
                        if matches!(cp.status, NodeStatus::Error | NodeStatus::Running) {
                            cp.status = NodeStatus::Pending;
                            cp.attempts = 0;
                            cp.error = None;
                            let json = serde_json::to_string(&cp)
                                .map_err(|e| Error::Internal(e.to_string()))?;
                            sqlx::query("UPDATE workflow_checkpoints SET checkpoint_json = ? WHERE run_id = ? AND node_id = ?")
                                .bind(json).bind(run_id).bind(&cp.node_id).execute(&mut *tx).await.map_err(dberr("reset loop checkpoint"))?;
                            let projection = crate::workflow_progress::checkpoint_projection(&cp)?;
                            crate::workflow_progress::publish_checkpoint(
                                &mut tx,
                                run_id,
                                &cp.node_id,
                                &projection,
                            )
                            .await?;
                        }
                    }
                }
            }
        }
        tx.commit().await.map_err(dberr("commit workflow retry"))?;
        CHECKPOINT_WRITE_GEN.fetch_add(1, std::sync::atomic::Ordering::Release);
        Ok(())
    }

    pub fn new(pool: impl Into<DbPool>) -> Self {
        let pool: DbPool = pool.into();
        Self { pool }
    }

    pub async fn create(
        &self,
        workspace_id: &Id,
        name: &str,
        description: &str,
        instructions: &str,
        graph: &WorkflowGraph,
        created_by: &Id,
    ) -> Result<Workflow> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(dberr("begin create workflow"))?;
        let wf = Self::create_in(
            &mut tx,
            workspace_id,
            name,
            description,
            instructions,
            graph,
            created_by,
        )
        .await?;
        tx.commit().await.map_err(dberr("commit create workflow"))?;
        Ok(wf)
    }

    pub(crate) async fn create_in(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        workspace_id: &Id,
        name: &str,
        description: &str,
        instructions: &str,
        graph: &WorkflowGraph,
        created_by: &Id,
    ) -> Result<Workflow> {
        let id = new_id();
        let now = fmt(Utc::now());
        let graph_json =
            serde_json::to_string(graph).map_err(|e| Error::Internal(e.to_string()))?;
        sqlx::query(
            "INSERT INTO workflows (id, workspace_id, name, description, instructions, graph_json,
                                    created_by, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(workspace_id)
        .bind(name)
        .bind(description)
        .bind(instructions)
        .bind(&graph_json)
        .bind(created_by)
        .bind(&now)
        .bind(&now)
        .execute(&mut **tx)
        .await
        .map_err(dberr("create workflow"))?;
        Self::snapshot_live(tx, &id, "initial", Some(created_by), None).await?;
        let wf_sql = format!("SELECT {WORKFLOW_COLS} FROM workflows WHERE id=?");
        let row = sqlx::query(sqlx::AssertSqlSafe(wf_sql.as_str()))
            .bind(&id)
            .fetch_one(&mut **tx)
            .await
            .map_err(dberr("created workflow"))?;
        row_to_workflow(&row)
    }

    pub async fn get(&self, id: &Id) -> Result<Workflow> {
        let sql = format!("SELECT {WORKFLOW_COLS} FROM workflows WHERE id = ?");
        let r = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .map_err(dberr("workflow"))?;
        row_to_workflow(&r)
    }

    pub async fn list(&self, ws: &Id) -> Result<Vec<Workflow>> {
        let sql = format!(
            "SELECT {WORKFLOW_COLS} FROM workflows WHERE workspace_id = ? ORDER BY updated_at DESC"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(ws)
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("workflows"))?;
        rows.iter().map(row_to_workflow).collect()
    }

    /// Resolve a workflow by name within ONE workspace, case-insensitively
    /// (most recently updated wins a tie). Chat triggers resolve through this
    /// with the receiving integration's workspace: a member of workspace A's
    /// channel must never start workspace B's workflow — running as B's
    /// creator, posting A's channel content into B's run (S3-03).
    pub async fn find_by_name(&self, name: &str, workspace_id: &Id) -> Result<Option<Workflow>> {
        let sql = format!(
            "SELECT {WORKFLOW_COLS} FROM workflows WHERE name = ? COLLATE NOCASE AND workspace_id = ?
             ORDER BY updated_at DESC LIMIT 1"
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(name.trim())
            .bind(workspace_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(dberr("find workflow by name"))?;
        row.map(|r| row_to_workflow(&r)).transpose()
    }

    /// `(id, name)` of every workflow in ONE workspace, most recently updated
    /// first — the candidate list a chat trigger matches a typed name against
    /// when [`Self::find_by_name`]'s exact match misses (a hyphen typed for an
    /// em dash, doubled spaces, curly quotes). Names only: the full rows carry
    /// whole graphs, and only the one winner is loaded afterwards.
    pub async fn list_names(&self, workspace_id: &Id) -> Result<Vec<(Id, String)>> {
        sqlx::query_as::<_, (String, String)>(
            "SELECT id, name FROM workflows WHERE workspace_id = ? ORDER BY updated_at DESC",
        )
        .bind(workspace_id)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("workflow names"))
    }

    pub async fn update(
        &self,
        id: &Id,
        name: Option<&str>,
        description: Option<&str>,
        instructions: Option<&str>,
        graph: Option<&WorkflowGraph>,
        on_restart: Option<&str>,
    ) -> Result<Workflow> {
        self.publish(
            id,
            name,
            description,
            instructions,
            graph,
            on_restart,
            "edited",
            None,
            None,
            None,
        )
        .await
    }

    /// Publish a patch and its immutable definition together. Name/description
    /// edits alone keep the existing version, matching the API's prior behavior.
    /// Restore may record historical labels while preserving the live labels.
    #[allow(clippy::too_many_arguments)]
    pub async fn publish(
        &self,
        id: &Id,
        name: Option<&str>,
        description: Option<&str>,
        instructions: Option<&str>,
        graph: Option<&WorkflowGraph>,
        on_restart: Option<&str>,
        note: &str,
        actor: Option<&Id>,
        snapshot_labels: Option<(&str, &str)>,
        expected_version: Option<i64>,
    ) -> Result<Workflow> {
        let versioned = instructions.is_some() || graph.is_some() || on_restart.is_some();
        let graph_json = graph
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| Error::Internal(e.to_string()))?;
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(dberr("begin workflow publication"))?;
        // UPDATE is the first statement, acquiring the write lock before any
        // row/version read. A competing save or run sees only committed pairs.
        // `expected_version` is checked by the same statement (DR-110): two
        // saves from the same base can never both pass.
        let row = sqlx::query("UPDATE workflows SET name=COALESCE(?,name), description=COALESCE(?,description), instructions=COALESCE(?,instructions), graph_json=COALESCE(?,graph_json), on_restart=COALESCE(?,on_restart), version=version+?, updated_at=? WHERE id=? AND (? IS NULL OR version = ?) RETURNING *")
            .bind(name).bind(description).bind(instructions).bind(graph_json).bind(on_restart)
            .bind(i64::from(versioned)).bind(fmt(Utc::now())).bind(id)
            .bind(expected_version).bind(expected_version)
            .fetch_optional(&mut *tx).await.map_err(dberr("publish workflow"))?;
        let Some(row) = row else {
            let now: Option<i64> = sqlx::query_scalar("SELECT version FROM workflows WHERE id = ?")
                .bind(id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(dberr("publish workflow"))?;
            return Err(match now {
                Some(v) => Error::Conflict(format!("workflow changed elsewhere (now version {v})")),
                None => Error::NotFound("publish workflow".into()),
            });
        };
        let wf = row_to_workflow(&row)?;
        if versioned {
            Self::snapshot_live(&mut tx, id, note, actor, snapshot_labels).await?;
        }
        tx.commit()
            .await
            .map_err(dberr("commit workflow publication"))?;
        Ok(wf)
    }

    async fn snapshot_live(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        id: &Id,
        note: &str,
        actor: Option<&Id>,
        labels: Option<(&str, &str)>,
    ) -> Result<()> {
        // No conflict-ignore: an existing version is an invariant violation and
        // must roll the entire publication back, not silently lose this edit.
        sqlx::query("INSERT INTO workflow_versions(id,workflow_id,version,name,description,instructions,graph_json,note,on_restart,created_by,created_at) SELECT ?,id,version,COALESCE(?,name),COALESCE(?,description),instructions,graph_json,?,on_restart,COALESCE(?,created_by),? FROM workflows WHERE id=?")
            .bind(new_id()).bind(labels.map(|v|v.0)).bind(labels.map(|v|v.1)).bind(note).bind(actor).bind(fmt(Utc::now())).bind(id)
            .execute(&mut **tx).await.map_err(dberr("snapshot published workflow"))?;
        Ok(())
    }

    /// Delete a workflow — refused (`Conflict`) while it has a live
    /// (`pending`/`running`) run. `ON DELETE CASCADE` would otherwise remove
    /// the run row out from under its engine driver, which then could no
    /// longer be canceled (404) and kept spawning sessions invisibly (S17-01).
    /// The live-run check and the DELETE are one statement, so a run admitted
    /// concurrently either blocks the delete or is never admitted (its INSERT
    /// sees no parent row).
    ///
    /// data-integrity-5-03: `scheduled_tasks.workflow_id` is a plain column,
    /// not a cascading FK, so a deleted workflow used to leave its scheduled
    /// tasks enabled and failing on every occurrence. The same transaction
    /// pauses them and records why on each one's run history (an `error` run
    /// reading [`WORKFLOW_DELETED_NOTE`]) and `last_status`.
    pub async fn delete(&self, id: &Id) -> Result<()> {
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(dberr("begin delete workflow"))?;
        let done = sqlx::query(
            "DELETE FROM workflows WHERE id = ?
             AND NOT EXISTS (SELECT 1 FROM workflow_runs
                             WHERE workflow_id = ? AND status IN ('pending','running'))",
        )
        .bind(id)
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(dberr("delete workflow"))?;
        if done.rows_affected() == 0 {
            let live: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM workflow_runs
                 WHERE workflow_id = ? AND status IN ('pending','running')",
            )
            .bind(id)
            .fetch_one(&mut *tx)
            .await
            .map_err(dberr("delete workflow live runs"))?;
            if live > 0 {
                return Err(Error::Conflict(format!(
                    "this workflow has {live} active run(s) — cancel them before deleting it"
                )));
            }
            return Ok(());
        }
        let tasks: Vec<(String, String)> = sqlx::query_as(
            "SELECT id, workspace_id FROM scheduled_tasks WHERE workflow_id = ? AND enabled = 1",
        )
        .bind(id)
        .fetch_all(&mut *tx)
        .await
        .map_err(dberr("scheduled tasks of deleted workflow"))?;
        let now = fmt(Utc::now());
        // Batch paused scheduled_task_runs inserts (8 binds/row * 80 = 640 <= 999).
        for chunk in tasks.chunks(80) {
            let mut qb: sqlx::QueryBuilder<sqlx::Sqlite> = sqlx::QueryBuilder::new(
                "INSERT INTO scheduled_task_runs (id, task_id, workspace_id, status, trigger, \
                 started_at, finished_at, summary, delivered, error, created_at) ",
            );
            qb.push_values(chunk, |mut b, (task_id, workspace_id)| {
                b.push_bind(new_id())
                    .push_bind(task_id)
                    .push_bind(workspace_id)
                    .push("'error'")
                    .push("'schedule'")
                    .push_bind(&now)
                    .push_bind(&now)
                    .push_bind(WORKFLOW_DELETED_NOTE)
                    .push("0")
                    .push_bind(WORKFLOW_DELETED_NOTE)
                    .push_bind(&now);
            });
            qb.build()
                .execute(&mut *tx)
                .await
                .map_err(dberr("record paused scheduled task"))?;
        }
        // Paused exactly like a user's pause: eligibility (`admission_generation`)
        // moves so a scan captured before the delete can't admit it.
        sqlx::query(
            "UPDATE scheduled_tasks SET enabled = 0, last_status = 'error', \
             admission_generation = admission_generation + 1, updated_at = ? \
             WHERE workflow_id = ? AND enabled = 1",
        )
        .bind(&now)
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(dberr("pause scheduled tasks of deleted workflow"))?;
        tx.commit().await.map_err(dberr("commit delete workflow"))?;
        Ok(())
    }

    // --- runs --------------------------------------------------------------

    /// `created_by` = the user who started the run (the engine acts as them
    /// when spawning agent sessions); `None` for trigger / schedule / chat runs.
    pub async fn create_run(
        &self,
        workflow_id: &Id,
        workspace_id: &Id,
        input: &serde_json::Value,
        created_by: Option<&Id>,
    ) -> Result<WorkflowRun> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(dberr("begin workflow run"))?;
        let run = Self::insert_run(&mut tx, workflow_id, workspace_id, input, created_by).await?;
        tx.commit().await.map_err(dberr("commit workflow run"))?;
        Ok(run)
    }

    /// Admit a new goal and, for a legacy continuation, stop its predecessor
    /// in the same write transaction. Repeated continuation returns its run.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_goal_run(
        &self,
        workspace_id: &Id,
        name: &str,
        description: &str,
        graph: &WorkflowGraph,
        input: &serde_json::Value,
        user: &Id,
        origin_ref: Option<&str>,
    ) -> Result<(Workflow, WorkflowRun, bool)> {
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(dberr("begin goal admission"))?;
        let predecessor = origin_ref.and_then(|origin| origin.strip_prefix("goal_loop:"));
        if predecessor.is_some() {
            if let Some((workflow, run)) =
                Self::continued_goal(&mut tx, workspace_id, origin_ref).await?
            {
                return Ok((workflow, run, false));
            }
        }
        let mut wf =
            Self::create_in(&mut tx, workspace_id, name, description, "", graph, user).await?;
        sqlx::query("UPDATE workflows SET origin='goal', origin_ref=? WHERE id=?")
            .bind(origin_ref)
            .bind(&wf.id)
            .execute(&mut *tx)
            .await
            .map_err(dberr("mark goal origin"))?;
        wf.origin = Some("goal".into());
        wf.origin_ref = origin_ref.map(str::to_owned);
        let run = Self::insert_run(&mut tx, &wf.id, workspace_id, input, Some(user)).await?;
        if let Some(predecessor) = predecessor {
            let changed = sqlx::query(
                "UPDATE goal_loops SET status='stopped', phase='done', summary=?, error=NULL,
                 finished_at=?, updated_at=?, run_started_at=NULL
                 WHERE id=? AND workspace_id=? AND status IN ('draft','paused','blocked','exhausted')",
            )
            .bind(format!("Continued as a goal — run {}", run.id))
            .bind(fmt(Utc::now())).bind(fmt(Utc::now())).bind(predecessor).bind(workspace_id)
            .execute(&mut *tx).await.map_err(dberr("stop continued goal loop"))?;
            if changed.rows_affected() == 0 {
                return Err(Error::Conflict(
                    "The legacy goal changed before continuation.".into(),
                ));
            }
        }
        tx.commit().await.map_err(dberr("commit goal admission"))?;
        Ok((wf, run, true))
    }

    async fn continued_goal(
        conn: &mut sqlx::SqliteConnection,
        workspace_id: &Id,
        origin_ref: Option<&str>,
    ) -> Result<Option<(Workflow, WorkflowRun)>> {
        let wf_sql = format!(
            "SELECT {WORKFLOW_W_COLS} FROM workflows w WHERE w.workspace_id=? AND w.origin='goal'
             AND w.origin_ref=? AND EXISTS(SELECT 1 FROM workflow_runs WHERE workflow_id=w.id)
             ORDER BY w.created_at DESC LIMIT 1"
        );
        let wf = sqlx::query(sqlx::AssertSqlSafe(wf_sql.as_str()))
            .bind(workspace_id)
            .bind(origin_ref)
            .fetch_optional(&mut *conn)
            .await
            .map_err(dberr("find continued goal"))?;
        let Some(wf) = wf else { return Ok(None) };
        let wf = row_to_workflow(&wf)?;
        let run_sql = format!(
            "SELECT {WORKFLOW_RUN_COLS} FROM workflow_runs WHERE workflow_id=? ORDER BY started_at DESC,id DESC LIMIT 1"
        );
        let run = sqlx::query(sqlx::AssertSqlSafe(run_sql.as_str()))
            .bind(&wf.id)
            .fetch_one(conn)
            .await
            .map_err(dberr("find continued run"))?;
        Ok(Some((wf, row_to_run(&run)?)))
    }

    pub async fn existing_continuation(
        &self,
        workspace_id: &Id,
        origin_ref: &str,
    ) -> Result<Option<(Workflow, WorkflowRun)>> {
        let mut conn = self
            .pool
            .acquire()
            .await
            .map_err(dberr("read continued goal"))?;
        Self::continued_goal(&mut conn, workspace_id, Some(origin_ref)).await
    }

    /// Pin the validated definition and execution scope in the admission write.
    pub async fn create_run_for_version(
        &self,
        workflow: &Workflow,
        input: &serde_json::Value,
        created_by: Option<&Id>,
        scope: &otto_core::workflows::RunScope,
    ) -> Result<WorkflowRun> {
        let scope = serde_json::to_string(scope).map_err(|e| Error::Internal(e.to_string()))?;
        let mut tx = self.pool.begin().await.map_err(dberr("begin scoped run"))?;
        let run = Self::insert_run_scoped(
            &mut tx,
            &workflow.id,
            &workflow.workspace_id,
            input,
            created_by,
            Some(workflow.version),
            Some(&scope),
        )
        .await?;
        tx.commit().await.map_err(dberr("commit scoped run"))?;
        Ok(run)
    }

    /// Admit a run only while the workflow has no live (`pending`/`running`)
    /// run — the check and the insert share one `BEGIN IMMEDIATE` write
    /// transaction, so two admitters (a workflow-kind scheduled task, an event
    /// trigger, the schedule-trigger claim) can never both pass the check and
    /// stack concurrent runs. `Ok(None)` = a run is already in flight.
    pub async fn admit_run_if_idle(
        &self,
        workflow_id: &Id,
        workspace_id: &Id,
        input: &serde_json::Value,
        created_by: Option<&Id>,
    ) -> Result<Option<WorkflowRun>> {
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(dberr("begin idle workflow admission"))?;
        let busy: Option<String> = sqlx::query_scalar(
            "SELECT id FROM workflow_runs
             WHERE workflow_id = ? AND status IN ('pending','running') LIMIT 1",
        )
        .bind(workflow_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(dberr("idle admission check"))?;
        if busy.is_some() {
            return Ok(None);
        }
        let run = Self::insert_run(&mut tx, workflow_id, workspace_id, input, created_by).await?;
        tx.commit()
            .await
            .map_err(dberr("commit idle workflow admission"))?;
        Ok(Some(run))
    }

    /// Shared transactional insertion for ordinary run admission and atomic
    /// trigger claims. The caller commits its own surrounding transaction.
    pub(crate) async fn insert_run(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        workflow_id: &Id,
        workspace_id: &Id,
        input: &serde_json::Value,
        created_by: Option<&Id>,
    ) -> Result<WorkflowRun> {
        Self::insert_run_scoped(tx, workflow_id, workspace_id, input, created_by, None, None).await
    }

    pub(crate) async fn insert_run_scoped(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        workflow_id: &Id,
        workspace_id: &Id,
        input: &serde_json::Value,
        created_by: Option<&Id>,
        version: Option<i64>,
        scope: Option<&str>,
    ) -> Result<WorkflowRun> {
        let id = new_id();
        let now = fmt(Utc::now());
        let created = sqlx::query(
            "INSERT INTO workflow_runs (id, workflow_id, workspace_id, status, input_json,
                                        nodes_json, started_at, created_by, workflow_version, resume_scope_json, lane)
             SELECT ?1, id, workspace_id, 'pending', ?2, '[]', ?3, ?4, version, ?5,
                    CASE WHEN EXISTS(SELECT 1 FROM json_each(graph_json,'$.nodes')
                           WHERE json_extract(value,'$.kind')='manual_trigger'
                             AND json_extract(value,'$.params.lane')='long') THEN 'long' END
             FROM workflows WHERE id = ?6 AND workspace_id = ?7 AND (?8 IS NULL OR version = ?8)",
        )
        .bind(&id)
        .bind(input.to_string())
        .bind(&now)
        .bind(created_by)
        .bind(scope)
        .bind(workflow_id)
        .bind(workspace_id)
        .bind(version)
        .execute(&mut **tx)
        .await
        .map_err(dberr("create run"))?;
        if created.rows_affected() == 0 {
            return Err(Error::Conflict(
                "The workflow changed. Reload and review it before running.".into(),
            ));
        }
        crate::workflow_progress::publish_nodes(tx, &id, "[]").await?;
        let run_sql = format!("SELECT {WORKFLOW_RUN_COLS} FROM workflow_runs WHERE id=?");
        let row = sqlx::query(sqlx::AssertSqlSafe(run_sql.as_str()))
            .bind(&id)
            .fetch_one(&mut **tx)
            .await
            .map_err(dberr("created workflow run"))?;
        row_to_run(&row)
    }

    pub async fn get_run(&self, id: &Id) -> Result<WorkflowRun> {
        let sql = format!("SELECT {WORKFLOW_RUN_COLS} FROM workflow_runs WHERE id = ?");
        let r = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .map_err(dberr("run"))?;
        row_to_run(&r)
    }

    /// Read the raw hold with the run it describes so Resume compares the
    /// exact hold while unrelated progress revisions can still advance.
    pub async fn run_with_hold_snapshot(&self, id: &Id) -> Result<(WorkflowRun, Option<String>)> {
        let sql = format!("SELECT {WORKFLOW_RUN_COLS} FROM workflow_runs WHERE id=?");
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .map_err(dberr("read held run"))?;
        Ok((row_to_run(&row)?, row.get("hold_json")))
    }

    /// Recent runs of `workflow_id`. Uses the lightweight `progress_json`
    /// projection in place of multi-MB `nodes_json` when published (full
    /// `nodes_json` is loaded by [`Self::get_run`]).
    pub async fn list_runs(&self, workflow_id: &Id) -> Result<Vec<WorkflowRun>> {
        let rows = sqlx::query(
            "SELECT id, workflow_id, workspace_id, status, input_json, \
                    COALESCE(progress_json, nodes_json) AS nodes_json, \
                    error, started_at, finished_at, rev, waiting_approval, \
                    approval_node_id, approved_by, created_by, approval_note, \
                    approved_at, workflow_version, resume_attempts, \
                    overview_json, hold_json, limits_json \
             FROM workflow_runs WHERE workflow_id = ? \
             ORDER BY started_at DESC, id DESC LIMIT 50",
        )
        .bind(workflow_id)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("runs"))?;
        rows.iter().map(row_to_run).collect()
    }

    /// The few fields the work-graph projector needs about a run, WITHOUT
    /// parsing its `nodes_json` / `input_json` in Rust (r3-07-02: a running
    /// node's progress write fired a full `get_run` + `get` of the graph up to
    /// ~4×/s, O(run JSON) each). `node_count` uses SQLite's `json_array_length`
    /// only when `with_node_count` is set — the live path already knows it
    /// from the event. `None` when the run is gone.
    pub async fn run_head(&self, run_id: &Id, with_node_count: bool) -> Result<Option<RunHead>> {
        let sql = if with_node_count {
            "SELECT r.id, r.workflow_id, r.workspace_id, r.status, r.error, \
                    json_array_length(r.nodes_json) AS node_count, w.name AS workflow_name \
             FROM workflow_runs r LEFT JOIN workflows w ON w.id = r.workflow_id WHERE r.id = ?"
        } else {
            "SELECT r.id, r.workflow_id, r.workspace_id, r.status, r.error, \
                    NULL AS node_count, w.name AS workflow_name \
             FROM workflow_runs r LEFT JOIN workflows w ON w.id = r.workflow_id WHERE r.id = ?"
        };
        let row = sqlx::query(sql)
            .bind(run_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(dberr("run head"))?;
        Ok(row.map(|r| RunHead {
            id: r.get("id"),
            workflow_id: r.get("workflow_id"),
            workspace_id: r.get("workspace_id"),
            status: r.get("status"),
            error: r.get("error"),
            node_count: r
                .get::<Option<i64>, _>("node_count")
                .map(|n| n.max(0) as u32),
            workflow_name: r.get("workflow_name"),
        }))
    }

    /// Ids of a workflow's newest `limit` runs (reconcile sweeps) — no row
    /// bodies, unlike [`Self::list_runs`].
    pub async fn recent_run_ids(&self, workflow_id: &Id, limit: i64) -> Result<Vec<Id>> {
        sqlx::query_scalar(
            "SELECT id FROM workflow_runs WHERE workflow_id = ? ORDER BY started_at DESC LIMIT ?",
        )
        .bind(workflow_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("recent run ids"))
    }

    /// True when the workflow already has a pending/running run. The trigger
    /// schedulers use this as an overlap guard: a schedule tick or event storm
    /// must not stack concurrent runs of the same workflow (each provisioning
    /// its own worktrees).
    pub async fn has_active_run(&self, workflow_id: &Id) -> Result<bool> {
        let row: Option<String> = sqlx::query_scalar(
            "SELECT id FROM workflow_runs
             WHERE workflow_id = ? AND status IN ('pending','running') LIMIT 1",
        )
        .bind(workflow_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(dberr("has active run"))?;
        Ok(row.is_some())
    }

    /// Startup reconciliation: fail every run a dead daemon left EXECUTING
    /// (`running`), plus any `pending` run that already carries node progress —
    /// a reopened retry-a-step (re-running it blind would replay finished
    /// steps' side effects). FRESH `pending` rows (nodes_json still `[]`) are
    /// left untouched: they are the persistent run QUEUE, re-enqueued by
    /// `workflow_engine::resume_queued_runs`. Since 0108 this bulk hard-fail
    /// is only the fallback — `workflow_engine::reconcile_interrupted_runs`
    /// resumes runs per-row where the workflow's `on_restart` policy allows —
    /// but it remains the semantics for `on_restart = 'fail'`. Returns the
    /// rows updated.
    pub async fn fail_interrupted_runs(&self, error: &str) -> Result<u64> {
        let res = sqlx::query(
            "UPDATE workflow_runs
             SET status = 'error', error = ?, finished_at = COALESCE(finished_at, ?),
                 resume_scope_json = NULL, attention = 0, overview_json = NULL,
                 hold_json = NULL, rev = rev + 1
             WHERE status IN ('pending', 'running') AND (status = 'running' OR nodes_json != '[]')",
        )
        .bind(error)
        .bind(fmt(Utc::now()))
        .execute(&self.pool)
        .await
        .map_err(dberr("fail interrupted runs"))?;
        Ok(res.rows_affected())
    }

    /// Interrupted run IDs and their exact scope in FIFO order. The daemon
    /// reads and releases each heavyweight body on its own recovery pass.
    pub async fn interrupted_run_headers(&self) -> Result<Vec<(Id, Option<String>)>> {
        sqlx::query_as(
            "SELECT id, resume_scope_json FROM workflow_runs
             WHERE status IN ('pending','running')
               AND (status = 'running' OR octet_length(nodes_json) != 2)
             ORDER BY started_at ASC, id ASC",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("interrupted runs"))
    }

    /// Read the references needed by worktree cleanup without decoding node output.
    pub async fn run_session_refs(
        &self,
        id: &str,
    ) -> Result<Option<(Option<chrono::DateTime<Utc>>, Vec<Id>)>> {
        let row: Option<(Option<String>, String)> = sqlx::query_as(
            "SELECT finished_at, (SELECT json_group_array(s.value)
                FROM json_each(nodes_json) n, json_each(n.value, '$.sessions') s)
             FROM workflow_runs WHERE id=?",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(dberr("run sessions"))?;
        row.map(|(finished, ids)| {
            let ids = serde_json::from_str(&ids)
                .map_err(|e| Error::Internal(format!("run sessions: {e}")))?;
            Ok((finished.as_deref().map(ts).transpose()?, ids))
        })
        .transpose()
    }

    /// Persist (or clear) the run's re-entry scope. Written by `spawn_run` the
    /// moment a scoped re-entry launches, so a daemon restart mid-retry can
    /// resume with the same scope instead of failing the run.
    pub async fn set_run_resume_scope(&self, id: &Id, scope_json: Option<&str>) -> Result<()> {
        sqlx::query("UPDATE workflow_runs SET resume_scope_json = ? WHERE id = ?")
            .bind(scope_json)
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("set run resume scope"))?;
        Ok(())
    }

    pub async fn run_scope(&self, id: &Id) -> Result<otto_core::workflows::RunScope> {
        let value: Option<String> =
            sqlx::query_scalar("SELECT resume_scope_json FROM workflow_runs WHERE id = ?")
                .bind(id)
                .fetch_one(&self.pool)
                .await
                .map_err(dberr("read run scope"))?;
        value
            .map(|json| {
                serde_json::from_str(&json)
                    .map_err(|e| Error::Internal(format!("invalid run scope: {e}")))
            })
            .unwrap_or_else(|| Ok(Default::default()))
    }

    /// Re-queue an interrupted run for a restart resume: back to `pending`
    /// with the reconciler's adjusted node states + re-entry scope, the
    /// resume counter bumped, and any stale approval pause cleared (the
    /// re-entered approval node re-parks itself). The engine's normal
    /// Pending→Running transition then owns the lifecycle. Bumps + returns
    /// `rev` for the announcing WS event.
    ///
    /// `count_attempt` is false for a run that was parked at a human approval:
    /// re-entering an approval has no side effects, so a run waiting a day for
    /// sign-off used to exhaust its resume budget on the third reboot/deploy.
    pub async fn prepare_resume(
        &self,
        id: &Id,
        nodes: &[NodeRunState],
        scope_json: &str,
        count_attempt: bool,
    ) -> Result<i64> {
        let nodes_json =
            serde_json::to_string(nodes).map_err(|e| Error::Internal(e.to_string()))?;
        let rev: i64 = sqlx::query_scalar(
            "UPDATE workflow_runs
             SET status = 'pending', nodes_json = ?, progress_json = NULL,
                 resume_scope_json = ?,
                 interrupted_at = ?, resume_attempts = resume_attempts + ?,
                 error = NULL, finished_at = NULL,
                 waiting_approval = 0, approval_node_id = NULL,
                 attention = 0, overview_json = NULL, hold_json = NULL,
                 rev = rev + 1
             WHERE id = ?
             RETURNING rev",
        )
        .bind(&nodes_json)
        .bind(scope_json)
        .bind(fmt(Utc::now()))
        .bind(count_attempt as i64)
        .bind(id)
        .fetch_one(&self.pool)
        .await
        .map_err(dberr("prepare resume"))?;
        Ok(rev)
    }

    /// Ids of QUEUED runs — fresh `pending`, no node progress — oldest first:
    /// the FIFO order `resume_queued_runs` re-enqueues them in after a restart.
    pub async fn queued_run_ids(&self) -> Result<Vec<Id>> {
        sqlx::query_scalar::<_, String>(
            "SELECT id FROM workflow_runs
             WHERE status IN ('pending','running') AND status = 'pending' AND octet_length(nodes_json) = 2
             ORDER BY started_at ASC, id ASC",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("queued run ids"))
    }

    /// In-flight runs (pending|running) across a workspace, newest first, joined
    /// with their workflow name and with per-run step progress pre-computed.
    /// Backs the "Running" sidebar list (`GET /workspaces/{wid}/workflow-runs/active`).
    pub async fn list_active_runs(&self, workspace_id: &Id) -> Result<Vec<ActiveWorkflowRun>> {
        // In-flight rows by the workspace/status index, plus effectively held
        // ones (settled — HOLD_SQL implies canceled/error — so the orphan
        // sweep never sees them) by the 0233 partial index, whose predicate
        // the second branch repeats.
        let sql = format!(
            "SELECT r.id AS run_id, r.workflow_id, r.workspace_id, r.status,
                    r.started_at, COALESCE(r.progress_json, r.nodes_json) AS nodes_json,
                    r.waiting_approval, r.overview_json, r.rev, r.input_json, r.created_by,
                    w.name AS workflow_name, w.graph_json
             FROM (SELECT {ACTIVE_RUN_SUB_COLS} FROM workflow_runs
                   WHERE workspace_id = ?1 AND status IN ('pending','running')
                   UNION ALL
                   SELECT {ACTIVE_RUN_SUB_COLS} FROM workflow_runs INDEXED BY idx_workflow_runs_ws_attention
                   WHERE workspace_id = ?1 AND (status = 'running' OR hold_json IS NOT NULL)
                     AND {HOLD_SQL}) r
             JOIN workflows w ON w.id = r.workflow_id
             ORDER BY r.started_at DESC"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(workspace_id)
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("active runs"))?;
        rows.iter().map(row_to_active_run).collect()
    }

    /// Run ids of ALL in-flight runs (pending|running) across every workspace,
    /// newest first — the orphan sweep's scan. Unbounded on purpose (ids
    /// only): with a cap of 200, an orphan older than the newest 200 live
    /// runs (a long queue behind the parallel-run gate) was never swept and
    /// blocked its workflow's triggers until a restart.
    pub async fn list_active_run_ids_global(&self) -> Result<Vec<Id>> {
        let rows = sqlx::query_scalar::<_, String>(
            "SELECT id FROM workflow_runs
             WHERE status IN ('pending','running')
             ORDER BY started_at DESC",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("active run ids"))?;
        Ok(rows)
    }

    /// The live (`pending`/`running`) run a chat message controls: its input
    /// carries this `channel`/`chat` (and the message's workspace as origin or
    /// owner). Threaded and unthreaded conversations match only their own runs.
    pub async fn find_active_run_for_chat(
        &self,
        workspace_id: &str,
        channel: &str,
        chat: &str,
        thread: Option<&str>,
    ) -> Result<Option<Id>> {
        sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(format!(
            "SELECT id FROM workflow_runs
             WHERE json_valid(input_json)
               AND (CASE WHEN json_valid(input_json) THEN json_extract(input_json, '$.channel') END) = ?
               AND (CASE WHEN json_valid(input_json) THEN json_extract(input_json, '$.chat') END) = ?
               AND (CASE WHEN json_valid(input_json) THEN json_extract(input_json, '$.thread') END) IS ?
               AND (json_extract(input_json, '$.origin_workspace_id') = ? OR workspace_id = ?)
               AND (status IN ('pending','running') OR {HOLD_SQL})
             ORDER BY started_at DESC, id DESC LIMIT 1"
        )))
        .bind(channel)
        .bind(chat)
        .bind(thread.filter(|s| !s.is_empty()))
        .bind(workspace_id)
        .bind(workspace_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(dberr("active run for chat"))
    }

    /// Re-review targets an exact thread only. Never fall back to another
    /// conversation in the same channel after a run has finished.
    pub async fn latest_run_for_chat_thread(
        &self,
        workspace_id: &str,
        channel: &str,
        chat: &str,
        thread: &str,
    ) -> Result<Option<Id>> {
        sqlx::query_scalar::<_, String>(
            "SELECT id FROM workflow_runs
             WHERE json_valid(input_json)
               AND json_extract(input_json, '$.thread') IS NOT NULL
               AND (CASE WHEN json_valid(input_json) THEN json_extract(input_json, '$.channel') END) = ?
               AND (CASE WHEN json_valid(input_json) THEN json_extract(input_json, '$.chat') END) = ?
               AND (CASE WHEN json_valid(input_json) THEN json_extract(input_json, '$.thread') END) = ?
               AND (json_extract(input_json, '$.origin_workspace_id') = ? OR workspace_id = ?)
             ORDER BY started_at DESC, id DESC LIMIT 1",
        )
        .bind(channel)
        .bind(chat)
        .bind(thread)
        .bind(workspace_id)
        .bind(workspace_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(dberr("latest run for chat thread"))
    }

    // --- versioning -------------------------------------------------------

    /// Import an explicit history row. Duplicate version keys fail rather than
    /// hiding conflicting definitions. Live edits must use `publish` instead.
    #[allow(clippy::too_many_arguments)]
    pub async fn snapshot_version(
        &self,
        workflow_id: &Id,
        version: i64,
        name: &str,
        description: &str,
        instructions: &str,
        graph: &WorkflowGraph,
        note: &str,
        on_restart: &str,
        created_by: &Id,
    ) -> Result<()> {
        let id = new_id();
        let now = fmt(Utc::now());
        let graph_json =
            serde_json::to_string(graph).map_err(|e| Error::Internal(e.to_string()))?;
        sqlx::query(
            "INSERT INTO workflow_versions
                 (id, workflow_id, version, name, description, instructions, graph_json, note,
                  on_restart, created_by, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(workflow_id)
        .bind(version)
        .bind(name)
        .bind(description)
        .bind(instructions)
        .bind(&graph_json)
        .bind(note)
        .bind(on_restart)
        .bind(created_by)
        .bind(&now)
        .execute(&self.pool)
        .await
        .map_err(dberr("snapshot version"))?;
        Ok(())
    }

    /// All versions of a workflow, newest first.
    pub async fn list_versions(&self, workflow_id: &Id) -> Result<Vec<WorkflowVersion>> {
        let sql = format!(
            "SELECT {WORKFLOW_VERSION_COLS} FROM workflow_versions WHERE workflow_id = ? ORDER BY version DESC"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(workflow_id)
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("list versions"))?;
        rows.iter().map(row_to_version).collect()
    }

    /// Bounded history pages. Summary queries never select/parse definition bodies.
    pub async fn version_summaries(
        &self,
        workflow_id: &Id,
        before: Option<i64>,
        limit: i64,
    ) -> Result<Vec<WorkflowVersionSummary>> {
        let rows = sqlx::query("SELECT id,workflow_id,version,note,created_by,created_at FROM workflow_versions WHERE workflow_id=? AND version<? ORDER BY version DESC LIMIT ?")
            .bind(workflow_id).bind(before.unwrap_or(i64::MAX)).bind(limit.clamp(1,100))
            .fetch_all(&self.pool).await.map_err(dberr("workflow version summaries"))?;
        rows.iter()
            .map(|r| {
                Ok(WorkflowVersionSummary {
                    id: r.get("id"),
                    workflow_id: r.get("workflow_id"),
                    version: r.get("version"),
                    note: r.get("note"),
                    created_by: r.get("created_by"),
                    created_at: ts(&r.get::<String, _>("created_at"))?,
                })
            })
            .collect()
    }

    pub async fn version_page(
        &self,
        workflow_id: &Id,
        before: Option<i64>,
        limit: i64,
    ) -> Result<Vec<WorkflowVersion>> {
        let sql = format!(
            "SELECT {WORKFLOW_VERSION_COLS} FROM workflow_versions WHERE workflow_id=? AND version<? ORDER BY version DESC LIMIT ?"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(workflow_id)
            .bind(before.unwrap_or(i64::MAX))
            .bind(limit.clamp(1, 100))
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("workflow version page"))?;
        rows.iter().map(row_to_version).collect()
    }

    /// A single version of a workflow, or `None` if it does not exist.
    pub async fn get_version(
        &self,
        workflow_id: &Id,
        version: i64,
    ) -> Result<Option<WorkflowVersion>> {
        let sql = format!(
            "SELECT {WORKFLOW_VERSION_COLS} FROM workflow_versions WHERE workflow_id = ? AND version = ?"
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(workflow_id)
            .bind(version)
            .fetch_optional(&self.pool)
            .await
            .map_err(dberr("get version"))?;
        row.map(|r| row_to_version(&r)).transpose()
    }

    /// The workflow's current version counter.
    pub async fn current_version(&self, workflow_id: &Id) -> Result<i64> {
        let row = sqlx::query("SELECT version FROM workflows WHERE id = ?")
            .bind(workflow_id)
            .fetch_one(&self.pool)
            .await
            .map_err(dberr("current version"))?;
        Ok(row.try_get("version").unwrap_or(1))
    }

    /// Load the immutable definition this run started with. Legacy rows without
    /// a version use the current definition; a missing recorded snapshot fails
    /// closed instead of silently running different instructions.
    pub async fn definition_for_run(&self, run: &WorkflowRun) -> Result<Workflow> {
        let mut wf = self.get(&run.workflow_id).await?;
        if let Some(version) = run.workflow_version {
            let snapshot = self
                .get_version(&run.workflow_id, version)
                .await?
                .ok_or_else(|| {
                    Error::NotFound(format!(
                        "workflow version {version} for run {} is missing",
                        run.id
                    ))
                })?;
            wf.name = snapshot.name;
            wf.description = snapshot.description;
            wf.instructions = snapshot.instructions;
            wf.graph = snapshot.graph;
            wf.on_restart = snapshot.on_restart;
            wf.version = snapshot.version;
        }
        Ok(wf)
    }

    /// Record which workflow version a run executed.
    pub async fn set_run_version(&self, run_id: &Id, version: i64) -> Result<()> {
        sqlx::query("UPDATE workflow_runs SET workflow_version = COALESCE(workflow_version, ?) WHERE id = ?")
            .bind(version)
            .bind(run_id)
            .execute(&self.pool)
            .await
            .map_err(dberr("set run version"))?;
        Ok(())
    }

    /// Persist run progress: status, the per-node states, optional error, and
    /// (when terminal) the finished timestamp. Bumps and returns the run's
    /// monotonic `rev` so callers can stamp the change's WS event with it.
    pub async fn update_run(
        &self,
        id: &Id,
        status: RunStatus,
        nodes: &[NodeRunState],
        error: Option<&str>,
        finished: bool,
    ) -> Result<i64> {
        self.write_run(id, None, status, nodes, error, finished)
            .await?
            .ok_or_else(|| Error::NotFound(format!("workflow run {id}")))
    }

    /// `update_run` as a compare-and-set on the lifecycle: writes only while
    /// the row's status is one of `expected`, returning `None` (nothing
    /// written) otherwise. Every engine lifecycle transition goes through
    /// this so a late writer can never undo a newer decision — e.g. the
    /// Pending→Running start must not resurrect a run the user canceled while
    /// it was provisioning worktrees, and a finishing run must not overwrite a
    /// cancel that landed after its last node.
    pub async fn update_run_if(
        &self,
        id: &Id,
        expected: &[RunStatus],
        status: RunStatus,
        nodes: &[NodeRunState],
        error: Option<&str>,
        finished: bool,
    ) -> Result<Option<i64>> {
        self.write_run(id, Some(expected), status, nodes, error, finished)
            .await
    }

    async fn write_run(
        &self,
        id: &Id,
        expected: Option<&[RunStatus]>,
        status: RunStatus,
        nodes: &[NodeRunState],
        error: Option<&str>,
        finished: bool,
    ) -> Result<Option<i64>> {
        // Serialize + project off the runtime through the SAME memoized path
        // as `update_run_progress` (perf W10): every node start/finish and
        // status transition lands here, and re-projecting a big run inline
        // was tens of ms on a tokio worker.
        let (run, owned) = (id.to_string(), nodes.to_vec());
        let (nodes_json, projection) = tokio::task::spawn_blocking(move || {
            crate::workflow_progress::progress_write(&run, &owned)
        })
        .await
        .map_err(|e| Error::Internal(format!("workflow run write: {e}")))??;
        let finished_at = if finished {
            Some(fmt(Utc::now()))
        } else {
            None
        };
        // The status guard is built from `RunStatus::as_str` — fixed internal
        // literals, never caller text.
        let guard = match expected {
            None => String::new(),
            Some(list) => format!(
                " AND status IN ({})",
                list.iter()
                    .map(|s| format!("'{}'", s.as_str()))
                    .collect::<Vec<_>>()
                    .join(",")
            ),
        };
        // A terminal write (finished) also clears the persisted re-entry scope
        // — it only ever describes an IN-FLIGHT (re-)entry — and any approval
        // pause: a canceled/failed run must not keep a live "waiting for
        // approval" banner whose Approve button "resumes" a dead run, nor a
        // stale `approval_node_id` that a later retry's restart-resume would
        // mistake for its re-entry point.
        // The body AND its read projection in ONE statement (r3-07-03): the
        // 0130 trigger used to NULL the projection right after, and the
        // republish rewrote the row a third time — 3 full-row rewrites (the
        // overflow chain included) per write. Migration 0145 limits that
        // trigger to raw writes that don't bump `rev`.
        // A status write never carries an overview: it is cleared here and
        // the engine stores the new one with `set_overview` (DR-014).
        let attention = if status == RunStatus::Running {
            attention_count(nodes)
        } else {
            0
        };
        let sql = format!(
            "UPDATE workflow_runs
             SET status = ?, nodes_json = ?, progress_json = ?, error = ?,
                 attention = ?, overview_json = NULL, hold_json = NULL,
                 finished_at = COALESCE(?, finished_at),
                 resume_scope_json = CASE WHEN ? IS NULL
                                          THEN resume_scope_json ELSE NULL END,
                 waiting_approval = CASE WHEN ? IS NULL
                                         THEN waiting_approval ELSE 0 END,
                 approval_node_id = CASE WHEN ? IS NULL
                                         THEN approval_node_id ELSE NULL END,
                 rev = rev + 1
             WHERE id = ?{guard}
             RETURNING rev"
        );
        let rev: Option<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(status.as_str())
            .bind(&nodes_json)
            .bind(&projection)
            .bind(error)
            .bind(attention)
            .bind(&finished_at)
            .bind(&finished_at)
            .bind(&finished_at)
            .bind(&finished_at)
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(dberr("update run"))?;
        // `None`: guard not met (or no such row) — nothing was written.
        Ok(rev)
    }

    /// Fail an admitted queue entry when its body cannot be read. Preserve
    /// the recovery JSON and progress projection so a later read can retry.
    pub async fn fail_pending_run(&self, id: &Id, error: &str) -> Result<Option<i64>> {
        sqlx::query_scalar(
            "UPDATE workflow_runs SET status='error', error=?, finished_at=?,
             attention=0, overview_json=NULL, hold_json=NULL, resume_scope_json=NULL,
             waiting_approval=0, approval_node_id=NULL, rev=rev+1
             WHERE id=? AND status='pending' RETURNING rev",
        )
        .bind(error)
        .bind(fmt(Utc::now()))
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(dberr("fail pending workflow run"))
    }

    /// Request a cancel: flip an in-flight (`pending`/`running`) run to
    /// `canceled` WITHOUT touching `nodes_json`. The API/chat cancel used to
    /// write back the node snapshot it had read, so a run the engine finished
    /// between that read and the write got its final node states replaced by
    /// the stale snapshot (a dead step "running" forever) and its success
    /// overwritten. The engine's cancel poll owns the node states: it stops
    /// the in-flight node, marks the rest skipped and re-writes the run.
    /// Returns the bumped `rev`, or `None` when the run had already settled.
    pub async fn request_cancel(&self, id: &Id) -> Result<Option<i64>> {
        let mut tx = self.pool.begin().await.map_err(dberr("begin cancel run"))?;
        let rev = Self::cancel_in_transaction(&mut tx, id).await?;
        tx.commit().await.map_err(dberr("commit cancel run"))?;
        if rev.is_some() {
            announce_cancel(id);
        }
        Ok(rev)
    }

    /// Shared cancellation used by parent/child transactions.
    pub(crate) async fn cancel_in_transaction(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        id: &Id,
    ) -> Result<Option<i64>> {
        sqlx::query_scalar(
            "UPDATE workflow_runs
             SET status = 'canceled', error = 'canceled',
                 finished_at = ?,
                 resume_scope_json = NULL,
                 waiting_approval = 0, approval_node_id = NULL,
                 attention = 0, overview_json = NULL, hold_json = NULL,
                 rev = rev + 1
             WHERE id = ? AND status IN ('pending','running')
             RETURNING rev",
        )
        .bind(fmt(Utc::now()))
        .bind(id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(dberr("cancel run"))
    }

    pub async fn pending_run_version(&self, id: &Id) -> Result<Option<Option<i64>>> {
        sqlx::query_scalar(
            "SELECT v.version FROM workflow_runs r LEFT JOIN workflow_versions v
             ON v.workflow_id=r.workflow_id AND v.version=r.workflow_version
             WHERE r.id=? AND r.status='pending'",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(dberr("pending run version"))
    }

    /// Lifecycle-only read of a run (perf W1): `(status, waiting_approval)`
    /// without loading or parsing `nodes_json` (live runs carry 50–200 KB).
    /// `None` when the run is gone.
    /// The run's original `input` alone (perf N5: the notify node read the
    /// whole run — `nodes_json` included — just for this). `Null` when the
    /// row is gone or the JSON is unreadable, like the old full read's
    /// fallback.
    pub async fn run_input(&self, id: &Id) -> Result<serde_json::Value> {
        let row: Option<(String,)> =
            sqlx::query_as("SELECT input_json FROM workflow_runs WHERE id = ?")
                .bind(id)
                .fetch_optional(&self.pool)
                .await
                .map_err(dberr("run input"))?;
        Ok(row
            .and_then(|(j,)| serde_json::from_str(&j).ok())
            .unwrap_or(serde_json::Value::Null))
    }

    /// The user who started the run (`None` for trigger/schedule runs or a
    /// missing row) — one column, for the run start (perf N5).
    pub async fn run_created_by(&self, id: &Id) -> Result<Option<Id>> {
        let row: Option<(Option<String>,)> =
            sqlx::query_as("SELECT created_by FROM workflow_runs WHERE id = ?")
                .bind(id)
                .fetch_optional(&self.pool)
                .await
                .map_err(dberr("run created_by"))?;
        Ok(row.and_then(|(c,)| c))
    }

    /// Whom a run with NO starter (trigger / schedule / webhook / chat) acts
    /// as — PC-3, access-control-3-02: the LATEST changer of what it runs,
    /// i.e. whichever is newer of the author of the run's pinned graph version
    /// (`workflow_versions.created_by`) and the last spec editor of any of the
    /// workflow's triggers (`workflow_triggers.updated_by`, 0189). A workspace
    /// Editor who rewrites someone else's graph or trigger is therefore who the
    /// run's agents and DB nodes act as — never the workflow's creator on their
    /// behalf. `None` when neither is recorded (the caller falls back to the
    /// creator, as before). The run's firing trigger isn't stored, so every
    /// trigger of the workflow counts — a superset that can only pick a more
    /// recent changer, never an older one.
    pub async fn run_acting_user(&self, run_id: &Id) -> Result<Option<Id>> {
        sqlx::query_scalar(
            "SELECT who FROM (
                 SELECT v.created_by AS who, v.created_at AS at
                   FROM workflow_runs r
                   JOIN workflow_versions v
                     ON v.workflow_id = r.workflow_id AND v.version = r.workflow_version
                  WHERE r.id = ?
                 UNION ALL
                 SELECT t.updated_by AS who, t.updated_by_at AS at
                   FROM workflow_runs r
                   JOIN workflow_triggers t ON t.workflow_id = r.workflow_id
                  WHERE r.id = ? AND t.updated_by_at IS NOT NULL
             )
             WHERE who IS NOT NULL AND TRIM(who) <> ''
             ORDER BY at DESC LIMIT 1",
        )
        .bind(run_id)
        .bind(run_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(dberr("run acting user"))
    }

    pub async fn run_status(&self, id: &Id) -> Result<Option<(RunStatus, bool)>> {
        let row: Option<(String, i64)> = sqlx::query_as(
            "SELECT status, COALESCE(waiting_approval, 0) FROM workflow_runs WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(dberr("run status"))?;
        Ok(row.and_then(|(s, w)| RunStatus::parse(&s).map(|st| (st, w != 0))))
    }

    /// True when the run's status is `canceled` — or the row is gone (its
    /// workflow was deleted): a driver whose run no longer exists must stop
    /// rather than keep spawning sessions nobody can see or cancel (S17-01).
    /// A transient DB error still reads as not canceled.
    pub async fn is_canceled(&self, id: &Id) -> bool {
        matches!(
            self.run_status(id).await,
            Ok(Some((RunStatus::Canceled, _)) | None)
        )
    }

    /// Re-open a FINISHED run for a retry-a-step re-entry: back to `pending`
    /// with `finished_at`/`error` cleared, so the engine's normal
    /// Pending→Running transition + finalize stamp a fresh lifecycle. Guarded
    /// against live runs — the engine loop owning a running run must never be
    /// raced by a second one.
    pub async fn reopen_run(&self, id: &Id) -> Result<()> {
        let n = sqlx::query(
            "UPDATE workflow_runs SET status = 'pending', finished_at = NULL, error = NULL,
             waiting_approval = 0, approval_node_id = NULL, resume_attempts = 0,
             attention = 0, overview_json = NULL, hold_json = NULL,
             rev = rev + 1, checkpoint_generation = checkpoint_generation + 1
             WHERE id = ? AND status IN ('success','error','canceled')",
        )
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("reopen run"))?
        .rows_affected();
        if n == 0 {
            return Err(Error::Conflict("run is still active".into()));
        }
        Ok(())
    }

    /// Mark a handoff complete only after the executor accepted the turn.
    pub async fn record_handoff(&self, run_id: &Id, node_id: &str, step_file: &str) -> Result<()> {
        sqlx::query(
            "INSERT INTO workflow_handoff_receipts(run_id,node_id,step_file,completed_at)
             VALUES(?,?,?,?) ON CONFLICT(run_id,node_id) DO UPDATE SET
             step_file=excluded.step_file, completed_at=excluded.completed_at",
        )
        .bind(run_id)
        .bind(node_id)
        .bind(step_file)
        .bind(fmt(Utc::now()))
        .execute(&self.pool)
        .await
        .map_err(dberr("record workflow handoff"))?;
        Ok(())
    }

    pub async fn handoff_completed_at(
        &self,
        run_id: &Id,
        node_id: &str,
        step_file: &str,
    ) -> Result<Option<chrono::DateTime<Utc>>> {
        let value: Option<String> = sqlx::query_scalar(
            "SELECT completed_at FROM workflow_handoff_receipts
             WHERE run_id=? AND node_id=? AND step_file=?",
        )
        .bind(run_id)
        .bind(node_id)
        .bind(step_file)
        .fetch_optional(&self.pool)
        .await
        .map_err(dberr("read workflow handoff receipt"))?;
        value.as_deref().map(ts).transpose()
    }

    /// Record the decision against the visible wait before waking its checker.
    pub async fn record_verification(
        &self,
        run_id: &Id,
        node_id: &str,
        wait_id: &str,
        entry: &otto_core::workflows::HumanEntry,
    ) -> Result<()> {
        let entry = serde_json::to_string(entry).map_err(|e| Error::Internal(e.to_string()))?;
        let result = sqlx::query(
            "INSERT INTO workflow_verification_receipts(run_id,node_id,wait_id,entry_json)
             SELECT id, ?2, ?3, ?4 FROM workflow_runs
             WHERE id=?1 AND status='running' AND EXISTS(
                SELECT 1 FROM json_each(progress_json)
                WHERE json_extract(value,'$.node_id')=?2
                  AND json_extract(value,'$.attention.kind')='verify'
                  AND json_extract(value,'$.attention.request_id')=?3
             )
             ON CONFLICT(run_id,node_id,wait_id) DO NOTHING",
        )
        .bind(run_id)
        .bind(node_id)
        .bind(wait_id)
        .bind(entry)
        .execute(&self.pool)
        .await
        .map_err(dberr("record verification"))?;
        if result.rows_affected() == 0 {
            return Err(Error::Conflict(
                "That verification wait changed or was already answered.".into(),
            ));
        }
        Ok(())
    }

    /// The check's records, including any decisions accepted just before restart.
    pub async fn verification_records(
        &self,
        run_id: &Id,
        node_id: &str,
    ) -> Result<Vec<otto_core::workflows::HumanEntry>> {
        let log: Option<String> = sqlx::query_scalar(
            "SELECT json_extract(value, '$.human_log')
             FROM workflow_runs r, json_each(r.nodes_json) WHERE r.id=? AND json_extract(value,'$.node_id')=?",
        )
        .bind(run_id).bind(node_id).fetch_optional(&self.pool)
        .await.map_err(dberr("read node human log"))?.flatten();
        let mut entries: Vec<_> = log
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(|e| Error::Internal(format!("node human log: {e}")))?
            .unwrap_or_default();
        let receipts = sqlx::query_scalar::<_, String>(
            "SELECT entry_json FROM workflow_verification_receipts WHERE run_id=? AND node_id=? ORDER BY wait_id",
        )
        .bind(run_id).bind(node_id).fetch_all(&self.pool)
        .await.map_err(dberr("read verification receipts"))?;
        for receipt in receipts {
            let entry = serde_json::from_str(&receipt)
                .map_err(|e| Error::Internal(format!("verification receipt: {e}")))?;
            if !entries.contains(&entry) {
                entries.push(entry);
            }
        }
        Ok(entries)
    }

    /// Persist per-node progress WITHOUT touching the run's lifecycle `status`
    /// or `finished_at`. The engine calls this for its routine in-loop progress
    /// writes so a concurrent Cancel (the API flips `status` to Canceled) is
    /// never silently resurrected back to Running by a progress save — the old
    /// `update_run(.., Running, ..)` did a bare `SET status = ?` and clobbered
    /// it, so a canceled run "came back" on the next node. Bumps + returns the
    /// monotonic `rev` like `update_run`, so callers can still stamp the WS
    /// event with it.
    pub async fn update_run_progress(&self, id: &Id, nodes: &[NodeRunState]) -> Result<i64> {
        self.update_run_progress_with(id, nodes, None).await
    }

    /// [`Self::update_run_progress`] that also stores `overview` (computed
    /// by the engine for these nodes) in the same statement, stamped with the
    /// new `rev`; `None` leaves the stored one stale. `attention` is
    /// recounted from `nodes` either way.
    pub async fn update_run_progress_with(
        &self,
        id: &Id,
        nodes: &[NodeRunState],
        overview: Option<&RunOverview>,
    ) -> Result<i64> {
        let attention = attention_count(nodes);
        let overview = overview
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| Error::Internal(format!("workflow overview: {e}")))?;
        // Serialize + project off the runtime: on a big run this is tens of ms
        // per write (the clone that moves it there is a fraction of that).
        let (run, nodes) = (id.to_string(), nodes.to_vec());
        let (nodes_json, projection) = tokio::task::spawn_blocking(move || {
            crate::workflow_progress::progress_write(&run, &nodes)
        })
        .await
        .map_err(|e| Error::Internal(format!("workflow progress write: {e}")))??;
        // One statement, one row rewrite: body + projection + rev together
        // (r3-07-03 — it was three rewrites; see `write_run`).
        let rev: i64 = sqlx::query_scalar(
            "UPDATE workflow_runs
             SET nodes_json = ?, progress_json = ?, attention = ?,
                 overview_json = json_set(?, '$.rev', rev + 1), rev = rev + 1
             WHERE id = ?
             RETURNING rev",
        )
        .bind(&nodes_json)
        .bind(&projection)
        .bind(attention)
        .bind(&overview)
        .bind(id)
        .fetch_one(&self.pool)
        .await
        .map_err(dberr("update run progress"))?;
        Ok(rev)
    }

    /// Store the overview computed after a status write (which clears it)
    /// for the row's `rev`. Not a progress write: `rev` is unchanged.
    /// `false` when the row moved past `rev` meanwhile (the newer writer's
    /// overview, or none, wins).
    pub async fn set_overview(&self, id: &Id, rev: i64, overview: &RunOverview) -> Result<bool> {
        let json = serde_json::to_string(overview)
            .map_err(|e| Error::Internal(format!("workflow overview: {e}")))?;
        let done = sqlx::query(
            "UPDATE workflow_runs SET overview_json = json_set(?, '$.rev', rev)
             WHERE id = ? AND rev = ?",
        )
        .bind(json)
        .bind(id)
        .bind(rev)
        .execute(&self.pool)
        .await
        .map_err(dberr("set run overview"))?;
        Ok(done.rows_affected() == 1)
    }

    /// Status and end time of each run in `ids` that still exists, without
    /// reading run bodies (thread retention: how long a run's threads live is
    /// counted from the run's end).
    pub async fn run_statuses(
        &self,
        ids: &[Id],
    ) -> Result<std::collections::HashMap<Id, (RunStatus, Option<chrono::DateTime<Utc>>)>> {
        let ids = serde_json::to_string(ids).map_err(|e| Error::Internal(e.to_string()))?;
        let rows: Vec<(String, String, Option<String>)> = sqlx::query_as(
            "SELECT id, status, finished_at FROM workflow_runs
             WHERE id IN (SELECT value FROM json_each(?))",
        )
        .bind(ids)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("run statuses"))?;
        rows.into_iter()
            .filter_map(|(id, status, finished)| {
                let status = RunStatus::parse(&status)?;
                Some(
                    finished
                        .as_deref()
                        .map(ts)
                        .transpose()
                        .map(|f| (id, (status, f))),
                )
            })
            .collect()
    }

    /// The run's live chat status message (`{channel, chat, thread, message_id}`).
    pub async fn chat_status(&self, id: &Id) -> Result<Option<serde_json::Value>> {
        let raw: Option<Option<String>> =
            sqlx::query_scalar("SELECT chat_status_json FROM workflow_runs WHERE id = ?")
                .bind(id)
                .fetch_optional(&self.pool)
                .await
                .map_err(dberr("run chat status"))?;
        Ok(raw.flatten().and_then(|j| serde_json::from_str(&j).ok()))
    }

    /// Pause: hold the run durably BEFORE anything unwinds (DR-106). One
    /// statement flips a `pending`/`running` run to `canceled` with `hold`
    /// (`node_ids` usually empty; the driver fills them via [`Self::write_hold`]),
    /// then the cancel is announced so running nodes wake. `None`: the run
    /// had already settled.
    pub async fn request_pause(
        &self,
        id: &Id,
        hold: &otto_core::workflows::RunHold,
    ) -> Result<Option<i64>> {
        self.pause_if_current(id, hold, None).await
    }

    /// Pause only if this exact gate still waits. A decision already written,
    /// a later gate or a cancellation always wins over the timeout.
    pub async fn expire_approval(
        &self,
        id: &Id,
        node_id: &str,
        deadline_ms: i64,
    ) -> Result<Option<i64>> {
        let hold = otto_core::workflows::RunHold {
            kind: otto_core::workflows::HoldKind::Paused,
            reason: "Approval expired. Resume to review the target and make a fresh decision."
                .into(),
            since: Utc::now(),
            by: None,
            iteration: None,
            node_ids: vec![node_id.to_owned()],
        };
        self.pause_if_current(id, &hold, Some((node_id, deadline_ms)))
            .await
    }

    async fn pause_if_current(
        &self,
        id: &Id,
        hold: &otto_core::workflows::RunHold,
        gate: Option<(&str, i64)>,
    ) -> Result<Option<i64>> {
        let json = serde_json::to_string(hold).map_err(|e| Error::Internal(e.to_string()))?;
        let rev: Option<i64> = sqlx::query_scalar(
            "UPDATE workflow_runs
             SET status = 'canceled', error = ?, hold_json = ?, finished_at = ?,
                 waiting_approval = 0, approval_node_id = NULL,
                 attention = 0, overview_json = NULL, rev = rev + 1
             WHERE id = ? AND status IN ('pending','running')
               AND (?5 IS NULL OR (status='running' AND waiting_approval=1
                    AND approval_node_id=?5 AND approval_deadline_ms=?6
                    AND approval_deadline_ms <= CAST(strftime('%s','now') || substr(strftime('%f','now'),4,3) AS INTEGER)))
             RETURNING rev",
        )
        .bind(&hold.reason)
        .bind(json)
        .bind(fmt(Utc::now()))
        .bind(id)
        .bind(gate.map(|(node, _)| node))
        .bind(gate.map(|(_, deadline)| deadline))
        .fetch_optional(&self.pool)
        .await
        .map_err(dberr("pause run"))?;
        if rev.is_some() {
            announce_cancel(id);
        }
        Ok(rev)
    }

    /// Settle a run as held: status from the kind (paused → `canceled`,
    /// blocked / exhausted → `error`), `error` = the reason, the hold and the
    /// node states, in one statement. A compare-and-set: it writes only while
    /// the run is in flight or still holds a hold, so a Cancel that cleared
    /// the hold (or canceled the run) first wins. `None`: nothing written.
    pub async fn write_hold(
        &self,
        id: &Id,
        hold: &otto_core::workflows::RunHold,
        nodes: &[NodeRunState],
    ) -> Result<Option<i64>> {
        let status = match hold.kind {
            otto_core::workflows::HoldKind::Paused => RunStatus::Canceled,
            _ => RunStatus::Error,
        };
        let json = serde_json::to_string(hold).map_err(|e| Error::Internal(e.to_string()))?;
        let (run, owned) = (id.to_string(), nodes.to_vec());
        let (nodes_json, projection) = tokio::task::spawn_blocking(move || {
            crate::workflow_progress::progress_write(&run, &owned)
        })
        .await
        .map_err(|e| Error::Internal(format!("workflow hold write: {e}")))??;
        sqlx::query_scalar(
            "UPDATE workflow_runs
             SET status = ?, error = ?, hold_json = ?, nodes_json = ?, progress_json = ?,
                 finished_at = COALESCE(finished_at, ?),
                 waiting_approval = 0, approval_node_id = NULL,
                 attention = 0, overview_json = NULL, rev = rev + 1
             WHERE id = ? AND (hold_json IS NOT NULL OR status IN ('pending','running'))
             RETURNING rev",
        )
        .bind(status.as_str())
        .bind(&hold.reason)
        .bind(json)
        .bind(&nodes_json)
        .bind(&projection)
        .bind(fmt(Utc::now()))
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(dberr("write run hold"))
    }

    /// Stop a held run (Cancel): drop the hold, keep the settled status.
    /// `false` when it held none.
    pub async fn clear_hold(&self, id: &Id) -> Result<bool> {
        let done = sqlx::query(
            "UPDATE workflow_runs SET hold_json = NULL, overview_json = NULL, rev = rev + 1
             WHERE id = ? AND hold_json IS NOT NULL",
        )
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("clear run hold"))?;
        Ok(done.rows_affected() == 1)
    }

    /// Run-level loop limits (Resume / Extend).
    pub async fn set_run_limits(
        &self,
        id: &Id,
        limits: &otto_core::workflows::RunLimits,
    ) -> Result<()> {
        let json = serde_json::to_string(limits).map_err(|e| Error::Internal(e.to_string()))?;
        sqlx::query("UPDATE workflow_runs SET limits_json = ? WHERE id = ?")
            .bind(json)
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("set run limits"))?;
        Ok(())
    }

    /// The run's queue lane: `None` = normal, `Some("long")`.
    pub async fn set_run_lane(&self, id: &Id, lane: Option<&str>) -> Result<()> {
        sqlx::query("UPDATE workflow_runs SET lane = ? WHERE id = ?")
            .bind(lane)
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("set run lane"))?;
        Ok(())
    }

    pub async fn run_lane(&self, id: &Id) -> Result<Option<String>> {
        let lane: Option<Option<String>> =
            sqlx::query_scalar("SELECT lane FROM workflow_runs WHERE id = ?")
                .bind(id)
                .fetch_optional(&self.pool)
                .await
                .map_err(dberr("run lane"))?;
        Ok(lane.flatten())
    }

    /// Single-query daemon-wide snapshot of in-flight runs for queue position
    /// and slot-outlook calculations, using `idx_workflow_runs_active`.
    pub async fn active_run_queue_snapshot(&self) -> Result<Vec<ActiveQueueRow>> {
        let rows: Vec<(String, String, Option<String>, i64, i64)> = sqlx::query_as(
            "SELECT id, workspace_id, lane, COALESCE(waiting_approval, 0), (status = 'pending' AND octet_length(nodes_json) = 2)
             FROM workflow_runs
             WHERE status IN ('pending','running')
             ORDER BY started_at ASC, id ASC",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("active run queue snapshot"))?;
        Ok(rows
            .into_iter()
            .map(
                |(id, workspace_id, lane, waiting_approval, is_queued)| ActiveQueueRow {
                    id,
                    workspace_id,
                    lane,
                    waiting_approval: waiting_approval != 0,
                    is_queued: is_queued != 0,
                },
            )
            .collect())
    }

    /// Subset of `ids` that are currently active or effectively held (so worktree
    /// sweeps check batches in one query rather than one query per directory).
    pub async fn active_or_held_run_ids_in(
        &self,
        ids: &[String],
    ) -> Result<std::collections::HashSet<String>> {
        let mut active = std::collections::HashSet::new();
        for chunk in ids.chunks(400) {
            if chunk.is_empty() {
                continue;
            }
            let marks = vec!["?"; chunk.len()].join(",");
            let sql = format!(
                "SELECT id FROM workflow_runs WHERE id IN ({marks}) AND (status IN ('pending','running') OR {HOLD_SQL})"
            );
            let mut q = sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(sql.as_str()));
            for id in chunk {
                q = q.bind(id);
            }
            let rows = q
                .fetch_all(&self.pool)
                .await
                .map_err(dberr("active or held run ids"))?;
            active.extend(rows);
        }
        Ok(active)
    }

    /// Where a workflow came from (server-set: `goal` + `review:<id>` …).
    pub async fn set_origin(
        &self,
        id: &Id,
        origin: Option<&str>,
        origin_ref: Option<&str>,
    ) -> Result<()> {
        sqlx::query("UPDATE workflows SET origin = ?, origin_ref = ? WHERE id = ?")
            .bind(origin)
            .bind(origin_ref)
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("set workflow origin"))?;
        Ok(())
    }

    /// The goal workflow a source already started (`origin_ref`, e.g.
    /// `review:<id>`) in this workspace, newest first.
    pub async fn find_goal_by_origin_ref(
        &self,
        workspace_id: &Id,
        origin_ref: &str,
    ) -> Result<Option<Workflow>> {
        let sql = format!(
            "SELECT {WORKFLOW_COLS} FROM workflows WHERE workspace_id = ? AND origin_ref = ? AND origin = 'goal'
             ORDER BY created_at DESC LIMIT 1"
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(workspace_id)
            .bind(origin_ref)
            .fetch_optional(&self.pool)
            .await
            .map_err(dberr("goal by origin"))?;
        row.as_ref().map(row_to_workflow).transpose()
    }

    /// The workflow's newest run.
    pub async fn latest_run_of(&self, workflow_id: &Id) -> Result<Option<WorkflowRun>> {
        let sql = format!(
            "SELECT {WORKFLOW_RUN_COLS} FROM workflow_runs WHERE workflow_id = ?
             ORDER BY started_at DESC, id DESC LIMIT 1"
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(workflow_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(dberr("latest run"))?;
        row.as_ref().map(row_to_run).transpose()
    }

    pub async fn set_chat_status(&self, id: &Id, status: Option<&serde_json::Value>) -> Result<()> {
        sqlx::query("UPDATE workflow_runs SET chat_status_json = ? WHERE id = ?")
            .bind(status.map(serde_json::Value::to_string))
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("set run chat status"))?;
        Ok(())
    }
}

/// Process-wide cancel announcements (perf W1): [`WorkflowsRepo::request_cancel`]
/// publishes the run id here when it flipped a run to `canceled`, so the
/// engine's running node wakes AT ONCE instead of re-reading the run row on a
/// timer. Every cancel path (API, chat, scheduled task) goes through
/// `request_cancel`, so none needs wiring. Receivers see every run's cancels
/// (they are rare) and filter by id; a lagged receiver must re-check status.
fn cancel_bus() -> &'static tokio::sync::broadcast::Sender<Id> {
    static BUS: std::sync::OnceLock<tokio::sync::broadcast::Sender<Id>> =
        std::sync::OnceLock::new();
    BUS.get_or_init(|| tokio::sync::broadcast::channel(64).0)
}

pub(crate) fn announce_cancel(id: &Id) {
    // No receiver (nothing running) is fine.
    let _ = cancel_bus().send(id.clone());
}

/// Subscribe to cancel announcements (see [`cancel_bus`]).
pub fn subscribe_cancels() -> tokio::sync::broadcast::Receiver<Id> {
    cancel_bus().subscribe()
}

/// Run-history retention defaults (08-workflows R1): per workflow, keep the
/// newest [`RUN_RETENTION_KEEP`] terminal runs AND every run younger than
/// [`RUN_RETENTION_DAYS`]; only a run outside both is pruned.
pub const RUN_RETENTION_KEEP: i64 = 200;
pub const RUN_RETENTION_DAYS: i64 = 30;
/// Rows deleted per write transaction by [`WorkflowsRepo::prune_runs`].
const RUN_PRUNE_BATCH: usize = 100;

/// What one retention pass removed.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct PrunedRuns {
    /// Deleted runs (the caller removes each `workflow-context/<id>` dir).
    pub run_ids: Vec<Id>,
    /// Runtime threads the deleted runs' steps and children still name, for
    /// the caller to delete (usually long gone by retention already).
    pub thread_ids: Vec<Id>,
}

impl WorkflowsRepo {
    /// Retention sweep for `workflow_runs` (+ their `workflow_checkpoints`).
    ///
    /// A run is deleted only when ALL hold: it is terminal (`success` /
    /// `error` / `canceled`), not parked on an approval and not held
    /// (`hold_json`: a paused or blocked goal waits however long it takes);
    /// it is outside its workflow's newest `keep` terminal runs (0 for goal
    /// workflows, each of which is one run); it started before
    /// `now - older_than_days`; and no scheduled-task run links to it
    /// (`scheduled_task_runs.workflow_run_id`).
    /// Candidates are found by one read, then deleted in
    /// [`RUN_PRUNE_BATCH`]-row transactions. Goal workflows left with no run
    /// (and created before the cutoff) are deleted in the same pass.
    pub async fn prune_runs(&self, keep: i64, older_than_days: i64) -> Result<PrunedRuns> {
        const MAX_PRUNE_DAYS: i64 = 36_500;
        let keep = keep.max(1);
        let days = older_than_days.clamp(1, MAX_PRUNE_DAYS);
        let cutoff = fmt(chrono::Duration::try_days(days)
            .and_then(|d| Utc::now().checked_sub_signed(d))
            .unwrap_or(chrono::DateTime::<Utc>::MIN_UTC));
        let scan = format!(
            "SELECT id FROM (
                 SELECT r.id, r.started_at,
                        ROW_NUMBER() OVER (PARTITION BY r.workflow_id
                                           ORDER BY r.started_at DESC, r.id DESC) AS rn,
                        CASE WHEN w.origin = 'goal' THEN 0 ELSE ?1 END AS keep
                 FROM workflow_runs r LEFT JOIN workflows w ON w.id = r.workflow_id
                 WHERE r.status IN ('success','error','canceled')
                   AND COALESCE(r.waiting_approval, 0) = 0
                   AND NOT {HOLD_SQL}
                   AND r.workflow_id IN (SELECT DISTINCT workflow_id FROM workflow_runs WHERE started_at < ?2)
             ) t
             WHERE t.rn > t.keep AND t.started_at < ?2
               AND NOT EXISTS (SELECT 1 FROM scheduled_task_runs s
                               WHERE s.workflow_run_id = t.id)"
        );
        let ids: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(scan))
            .bind(keep)
            .bind(&cutoff)
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("prune runs: scan"))?;
        let mut pruned = PrunedRuns::default();
        for chunk in ids.chunks(RUN_PRUNE_BATCH) {
            let marks = vec!["?"; chunk.len()].join(",");
            let chunk_json =
                serde_json::to_string(chunk).map_err(|e| Error::Internal(e.to_string()))?;
            // Extract thread references on a read snapshot BEFORE acquiring
            // the sole SQLite writer lock (`BEGIN IMMEDIATE`).
            let mut rtx = self
                .pool
                .begin_read()
                .await
                .map_err(dberr("prune runs: read snapshot"))?;
            let rev_sql = format!("SELECT id, rev FROM workflow_runs WHERE id IN ({marks})");
            let mut rev_q =
                sqlx::query_as::<_, (String, i64)>(sqlx::AssertSqlSafe(rev_sql.as_str()));
            for id in chunk {
                rev_q = rev_q.bind(id);
            }
            let snap_revs: std::collections::HashMap<String, i64> = rev_q
                .fetch_all(&mut *rtx)
                .await
                .map_err(dberr("prune runs: snap revs"))?
                .into_iter()
                .collect();
            let mut threads: Vec<(String, String)> = sqlx::query_as(
                "SELECT r.id, json_extract(n.value, '$.thread.thread_id')
                 FROM workflow_runs r, json_each(r.nodes_json) n
                 WHERE r.id IN (SELECT value FROM json_each(?))
                   AND json_extract(n.value, '$.thread.runner') = 'threads'
                 UNION
                 SELECT r.id, json_extract(c.value, '$.thread_id')
                 FROM workflow_runs r, json_each(r.nodes_json) n,
                      json_each(n.value, '$.children') c
                 WHERE r.id IN (SELECT value FROM json_each(?))
                   AND json_extract(c.value, '$.thread_id') IS NOT NULL",
            )
            .bind(&chunk_json)
            .bind(&chunk_json)
            .fetch_all(&mut *rtx)
            .await
            .map_err(dberr("prune runs: threads"))?;
            rtx.rollback()
                .await
                .map_err(dberr("prune runs: end snapshot"))?;

            let mut tx = self
                .pool
                .begin()
                .await
                .map_err(dberr("prune runs: begin"))?;
            // Verify revisions before deleting: only re-scan the rare row whose
            // rev changed between the reader snapshot and `BEGIN IMMEDIATE`.
            let mut live_q =
                sqlx::query_as::<_, (String, i64)>(sqlx::AssertSqlSafe(rev_sql.as_str()));
            for id in chunk {
                live_q = live_q.bind(id);
            }
            let changed_ids: Vec<String> = live_q
                .fetch_all(&mut *tx)
                .await
                .map_err(dberr("prune runs: live revs"))?
                .into_iter()
                .filter(|(id, rev)| snap_revs.get(id).copied() != Some(*rev))
                .map(|(id, _)| id)
                .collect();
            if !changed_ids.is_empty() {
                let changed_set: std::collections::HashSet<&str> =
                    changed_ids.iter().map(String::as_str).collect();
                threads.retain(|(id, _)| !changed_set.contains(id.as_str()));
                let changed_json = serde_json::to_string(&changed_ids)
                    .map_err(|e| Error::Internal(e.to_string()))?;
                let fresh: Vec<(String, String)> = sqlx::query_as(
                    "SELECT r.id, json_extract(n.value, '$.thread.thread_id')
                     FROM workflow_runs r, json_each(r.nodes_json) n
                     WHERE r.id IN (SELECT value FROM json_each(?))
                       AND json_extract(n.value, '$.thread.runner') = 'threads'
                     UNION
                     SELECT r.id, json_extract(c.value, '$.thread_id')
                     FROM workflow_runs r, json_each(r.nodes_json) n,
                          json_each(n.value, '$.children') c
                     WHERE r.id IN (SELECT value FROM json_each(?))
                       AND json_extract(c.value, '$.thread_id') IS NOT NULL",
                )
                .bind(&changed_json)
                .bind(&changed_json)
                .fetch_all(&mut *tx)
                .await
                .map_err(dberr("prune runs: changed threads"))?;
                threads.extend(fresh);
            }
            // Re-check terminal status under the write lock: a run retried
            // between the scan and here is live again and must survive.
            let q = format!(
                "DELETE FROM workflow_runs WHERE id IN ({marks}) \
                 AND status IN ('success','error','canceled') AND NOT {HOLD_SQL} RETURNING id"
            );
            let mut del = sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(q.as_str()));
            for id in chunk {
                del = del.bind(id);
            }
            let gone = del
                .fetch_all(&mut *tx)
                .await
                .map_err(dberr("prune runs: delete"))?;
            // Checkpoints go by FK cascade on a real DB; delete explicitly
            // too so a connection without `foreign_keys` leaves no orphans.
            if !gone.is_empty() {
                let marks = vec!["?"; gone.len()].join(",");
                let q = format!("DELETE FROM workflow_checkpoints WHERE run_id IN ({marks})");
                let mut del = sqlx::query(sqlx::AssertSqlSafe(q.as_str()));
                for id in &gone {
                    del = del.bind(id);
                }
                del.execute(&mut *tx)
                    .await
                    .map_err(dberr("prune runs: checkpoints"))?;
            }
            tx.commit().await.map_err(dberr("prune runs: commit"))?;
            pruned.thread_ids.extend(
                threads
                    .into_iter()
                    .filter(|(run, _)| gone.contains(run))
                    .map(|(_, thread)| thread),
            );
            pruned.run_ids.extend(gone);
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        sqlx::query(
            "DELETE FROM workflows WHERE origin = 'goal' AND created_at < ?
             AND NOT EXISTS (SELECT 1 FROM workflow_runs r WHERE r.workflow_id = workflows.id)",
        )
        .bind(&cutoff)
        .execute(&self.pool)
        .await
        .map_err(dberr("prune runs: goal workflows"))?;
        Ok(pruned)
    }
}

#[cfg(test)]
#[path = "workflows_overview_tests.rs"]
mod overview_tests;

#[cfg(test)]
mod tests {
    use super::*;

    async fn mem_pool() -> DbPool {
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

    /// The sidebar's running list names the step a run is on, not just "6/12".
    #[tokio::test]
    async fn active_runs_name_the_current_step() {
        let pool = mem_pool().await;
        let repo = WorkflowsRepo::new(pool);
        let graph: WorkflowGraph = serde_json::from_value(serde_json::json!({
            "nodes": [
                {"id": "a", "kind": "agent_prompt", "name": "Prepare"},
                {"id": "b", "kind": "review_run", "name": "Multi-Agent PR Review"},
                {"id": "c", "kind": "git_pr"}
            ],
            "edges": []
        }))
        .unwrap();
        let wf = repo
            .create(&"ws".into(), "PR Reviewer", "", "", &graph, &"u".into())
            .await
            .unwrap();
        let run = repo
            .create_run(&wf.id, &"ws".into(), &serde_json::json!({}), None)
            .await
            .unwrap();
        let node = |id: &str, status| NodeRunState {
            node_id: id.into(),
            status,
            ..serde_json::from_value(serde_json::json!({"node_id": id, "status": "pending"}))
                .unwrap()
        };
        let set = |nodes: Vec<NodeRunState>| {
            let repo = &repo;
            let id = run.id.clone();
            async move {
                repo.update_run(&id, RunStatus::Running, &nodes, None, false)
                    .await
                    .unwrap();
                repo.list_active_runs(&"ws".into()).await.unwrap().remove(0)
            }
        };
        let r = set(vec![
            node("a", NodeStatus::Success),
            node("b", NodeStatus::Running),
            node("c", NodeStatus::Pending),
        ])
        .await;
        assert_eq!((r.nodes_done, r.nodes_total), (1, 3));
        assert_eq!(r.current_node_id.as_deref(), Some("b"));
        assert_eq!(r.current_step.as_deref(), Some("Multi-Agent PR Review"));
        // Between steps: the next pending one; unnamed nodes show their kind.
        let r = set(vec![
            node("a", NodeStatus::Success),
            node("b", NodeStatus::Success),
            node("c", NodeStatus::Pending),
        ])
        .await;
        assert_eq!(r.current_step.as_deref(), Some("git_pr"));
        // Nothing started yet: no current step.
        let r = set(vec![node("a", NodeStatus::Pending)]).await;
        assert_eq!(r.current_step, None);
    }

    /// PC-3 (access-control-3-02): a run with no starter acts as the LATEST
    /// changer — the pinned version's author or a trigger's spec editor —
    /// and an owner-only workflow keeps acting as its owner.
    #[tokio::test]
    async fn unattended_run_acts_as_the_latest_changer() {
        let pool = mem_pool().await;
        let repo = WorkflowsRepo::new(pool.clone());
        let triggers = crate::TriggersRepo::new(pool);
        let owner: Id = "owner".into();
        let wf = repo
            .create(
                &"ws".into(),
                "WF",
                "",
                "",
                &WorkflowGraph::default(),
                &owner,
            )
            .await
            .unwrap();
        let new_run = || async {
            repo.create_run(&wf.id, &"ws".into(), &serde_json::json!({}), None)
                .await
                .unwrap()
                .id
        };
        // Owner-only: the owner's own trigger keeps the owner.
        let t = triggers
            .create_as(
                crate::NewWorkflowTrigger {
                    workflow_id: wf.id.clone(),
                    kind: "webhook".into(),
                    spec: serde_json::json!({"token": "t"}),
                    enabled: true,
                },
                Some(&owner),
            )
            .await
            .unwrap();
        let owner_run = new_run().await;
        assert_eq!(
            repo.run_acting_user(&owner_run).await.unwrap(),
            Some(owner.clone())
        );

        // An Editor rewrites the graph: the next unattended run acts as them.
        let editor: Id = "editor".into();
        repo.publish(
            &wf.id,
            None,
            None,
            Some("do X"),
            None,
            None,
            "edit",
            Some(&editor),
            None,
            None,
        )
        .await
        .unwrap();
        let editor_run = new_run().await;
        assert_eq!(
            repo.run_acting_user(&editor_run).await.unwrap(),
            Some(editor.clone())
        );
        // A run pinned to the owner's version keeps acting as the owner.
        assert_eq!(
            repo.run_acting_user(&owner_run).await.unwrap(),
            Some(owner.clone())
        );

        // An Admin then edits the trigger spec: later still, so they win; a
        // pause/resume alone by someone else changes nothing.
        let admin: Id = "admin".into();
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        triggers
            .update_as(
                &t.id,
                Some(serde_json::json!({"token": "t", "prompt": "p"})),
                None,
                Some(&admin),
            )
            .await
            .unwrap();
        triggers
            .update_as(&t.id, None, Some(false), Some(&"pauser".to_string()))
            .await
            .unwrap();
        assert_eq!(
            repo.run_acting_user(&editor_run).await.unwrap(),
            Some(admin)
        );
        assert_eq!(
            repo.run_acting_user(&"missing".to_string()).await.unwrap(),
            None
        );
    }

    /// The orphan sweep sees EVERY live run, not just the newest 200.
    #[tokio::test]
    async fn active_run_scan_is_not_capped() {
        let repo = WorkflowsRepo::new(mem_pool().await);
        let wf = repo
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
        for _ in 0..205 {
            repo.create_run(&wf.id, &"ws".into(), &serde_json::json!({}), None)
                .await
                .unwrap();
        }
        assert_eq!(repo.list_active_run_ids_global().await.unwrap().len(), 205);
    }

    /// Competing real publications and run admission share the SQLite boundary.
    #[tokio::test]
    async fn review4_interleaved_publication_matches_live_and_run_definition() {
        for second in ["saved Y", "initial restored"] {
            let repo = WorkflowsRepo::new(mem_pool().await);
            let wf = repo
                .create(
                    &"ws".into(),
                    "WF",
                    "description",
                    "initial restored",
                    &WorkflowGraph::default(),
                    &"u".into(),
                )
                .await
                .unwrap();
            let (a, b, run) = tokio::join!(
                repo.publish(
                    &wf.id,
                    None,
                    None,
                    Some("saved X"),
                    None,
                    Some("fail"),
                    "save",
                    None,
                    None,
                    None
                ),
                repo.publish(
                    &wf.id,
                    None,
                    None,
                    Some(second),
                    None,
                    Some("resume"),
                    "save or restore",
                    None,
                    None,
                    None
                ),
                repo.create_run(&wf.id, &wf.workspace_id, &serde_json::Value::Null, None),
            );
            let (a, b, run) = (a.unwrap(), b.unwrap(), run.unwrap());
            assert_ne!(a.version, b.version);
            for saved in [a, b, repo.get(&wf.id).await.unwrap()] {
                let snapshot = repo
                    .get_version(&wf.id, saved.version)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(saved.instructions, snapshot.instructions);
                assert_eq!(saved.on_restart, snapshot.on_restart);
                assert_eq!(
                    serde_json::to_value(saved.graph).unwrap(),
                    serde_json::to_value(snapshot.graph).unwrap()
                );
            }
            let pinned = repo.definition_for_run(&run).await.unwrap();
            assert_eq!(pinned.version, run.workflow_version.unwrap());
            assert_eq!(repo.list_versions(&wf.id).await.unwrap().len(), 3);
            let next = repo
                .create_run(&wf.id, &wf.workspace_id, &serde_json::Value::Null, None)
                .await
                .unwrap();
            assert_eq!(
                repo.definition_for_run(&next).await.unwrap().instructions,
                repo.get(&wf.id).await.unwrap().instructions
            );
        }
    }

    #[tokio::test]
    async fn review4_snapshot_conflict_rolls_back_the_complete_publication() {
        let repo = WorkflowsRepo::new(mem_pool().await);
        let wf = repo
            .create(
                &"ws".into(),
                "WF",
                "",
                "original",
                &WorkflowGraph::default(),
                &"u".into(),
            )
            .await
            .unwrap();
        repo.snapshot_version(
            &wf.id,
            2,
            "imported",
            "",
            "imported",
            &wf.graph,
            "import",
            "resume",
            &"u".into(),
        )
        .await
        .unwrap();
        assert!(repo
            .publish(
                &wf.id,
                Some("lost name"),
                None,
                Some("lost instructions"),
                None,
                None,
                "conflict",
                None,
                None,
                None
            )
            .await
            .is_err());
        let live = repo.get(&wf.id).await.unwrap();
        assert_eq!(live.version, 1);
        assert_eq!(live.name, "WF");
        assert_eq!(live.instructions, "original");
    }

    #[tokio::test]
    async fn corrected_transform_persists_only_with_the_expected_run_revision() {
        let pool = mem_pool().await;
        let repo = WorkflowsRepo::new(pool.clone());
        let wf = repo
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
        let run = repo
            .create_run(&wf.id, &wf.workspace_id, &serde_json::Value::Null, None)
            .await
            .unwrap();
        let rev = repo
            .update_run(&run.id, RunStatus::Error, &[], Some("failed"), true)
            .await
            .unwrap();
        let scope = otto_core::workflows::RunScope {
            start_node: Some("data".into()),
            ..Default::default()
        };
        let mut patch = otto_core::workflows::TransformCorrection {
            expected_rev: rev - 1,
            fields: serde_json::from_value(serde_json::json!({"count":2})).unwrap(),
        };
        assert!(repo
            .prepare_operator_retry(&run.id, &[], true, &scope, "u1", Some(&patch))
            .await
            .is_err());
        assert_eq!(
            repo.get_run(&run.id).await.unwrap().status,
            RunStatus::Error
        );
        patch.expected_rev = rev;
        repo.prepare_operator_retry(&run.id, &[], true, &scope, "u1", Some(&patch))
            .await
            .unwrap();
        let reopened = WorkflowsRepo::new(pool);
        let mut data = serde_json::Map::new();
        let logs = reopened
            .apply_transform_corrections(&run.id, "data", &mut data)
            .await
            .unwrap();
        assert_eq!(data["count"], 2);
        assert!(logs[0].contains("u1"));
        assert!(reopened
            .apply_transform_corrections(&run.id, "other", &mut data)
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn retry_scope_is_atomic_and_active_retry_cannot_reset_checkpoints() {
        let pool = mem_pool().await;
        let repo = WorkflowsRepo::new(pool.clone());
        let wf = repo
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
        let run = repo
            .create_run(&wf.id, &wf.workspace_id, &serde_json::Value::Null, None)
            .await
            .unwrap();
        repo.update_run(&run.id, RunStatus::Error, &[], Some("failed"), true)
            .await
            .unwrap();
        let cp = WorkflowCheckpoint {
            node_id: "loop#1.0".into(),
            loop_id: "loop".into(),
            iteration: 1,
            step_index: 0,
            kind: "http_request".into(),
            name: "write".into(),
            status: NodeStatus::Success,
            attempts: 1,
            input: serde_json::Value::Null,
            output: Some(serde_json::json!({"saved": true})),
            error: None,
            logs: vec![],
            updated_at: Utc::now(),
            ..Default::default()
        };
        repo.save_checkpoint(&run.id, &cp).await.unwrap();
        let scope = otto_core::workflows::RunScope {
            start_node: Some("loop".into()),
            only_node: true,
            ..Default::default()
        };
        repo.prepare_retry(&run.id, &["loop".into()], false, &scope)
            .await
            .unwrap();
        assert_eq!(
            repo.get_run(&run.id).await.unwrap().status,
            RunStatus::Pending
        );
        assert_eq!(
            repo.run_scope(&run.id).await.unwrap().start_node.as_deref(),
            Some("loop")
        );
        assert!(repo
            .prepare_retry(&run.id, &["loop".into()], true, &scope)
            .await
            .is_err());
        assert_eq!(
            repo.checkpoint(&run.id, &cp.node_id)
                .await
                .unwrap()
                .unwrap()
                .output,
            cp.output
        );
        repo.update_run(&run.id, RunStatus::Error, &[], None, true)
            .await
            .unwrap();
        sqlx::query("UPDATE workflow_checkpoints SET checkpoint_json = 'invalid'")
            .execute(&pool)
            .await
            .unwrap();
        assert!(repo
            .prepare_retry(&run.id, &["loop".into()], false, &scope)
            .await
            .is_err());
        assert_eq!(
            repo.get_run(&run.id).await.unwrap().status,
            RunStatus::Error,
            "failed checkpoint reset rolls back reopening"
        );
    }

    #[tokio::test]
    async fn queued_run_pins_the_definition_before_execution() {
        let repo = WorkflowsRepo::new(mem_pool().await);
        let wf = repo
            .create(
                &"ws1".into(),
                "Original",
                "",
                "original instruction",
                &WorkflowGraph::default(),
                &"u1".into(),
            )
            .await
            .unwrap();
        let scope = otto_core::workflows::RunScope {
            start_node: Some("partial".into()),
            only_node: true,
            ..Default::default()
        };
        let input = serde_json::json!({});
        let run = repo
            .create_run_for_version(&wf, &input, None, &scope)
            .await
            .unwrap();
        assert_eq!(repo.run_scope(&run.id).await.unwrap(), scope);
        let hold = otto_core::workflows::RunHold {
            kind: otto_core::workflows::HoldKind::Paused,
            reason: "paused while queued".into(),
            since: Utc::now(),
            by: None,
            node_ids: vec![],
            iteration: None,
        };
        repo.request_pause(&run.id, &hold).await.unwrap();
        assert_eq!(repo.run_scope(&run.id).await.unwrap(), scope);
        assert_eq!(run.workflow_version, Some(1));
        repo.update(
            &wf.id,
            Some("Edited"),
            None,
            Some("different instructions"),
            None,
            None,
        )
        .await
        .unwrap();
        assert!(matches!(
            repo.create_run_for_version(&wf, &input, None, &scope).await,
            Err(Error::Conflict(_))
        ));
        assert_eq!(repo.list_runs(&wf.id).await.unwrap().len(), 1);
        let pinned = repo.definition_for_run(&run).await.unwrap();
        assert_eq!(pinned.name, "Original");
        assert_eq!(pinned.instructions, "original instruction");
        assert_eq!(pinned.version, 1);
    }

    #[tokio::test]
    async fn versioning_snapshot_bump_restore_roundtrip() {
        let pool = mem_pool().await;
        let repo = WorkflowsRepo::new(pool);
        let g0 = WorkflowGraph::default();

        let wf = repo
            .create(&"ws1".into(), "WF", "desc", "", &g0, &"u1".into())
            .await
            .unwrap();
        assert_eq!(wf.version, 1, "new workflow starts at version 1");

        // create() snapshots v1.
        let versions = repo.list_versions(&wf.id).await.unwrap();
        assert_eq!(versions.len(), 1);
        assert_eq!(versions[0].version, 1);
        assert_eq!(versions[0].note, "initial");

        // A graph-changing update bumps to v2 + snapshots it.
        let g2 = serde_json::from_value::<WorkflowGraph>(serde_json::json!({
            "nodes": [{"id":"a","kind":"manual_trigger"}], "edges": []
        }))
        .unwrap();
        let edited = repo
            .publish(
                &wf.id,
                None,
                None,
                None,
                Some(&g2),
                None,
                "edited graph",
                Some(&"u1".into()),
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(edited.version, 2);
        assert_eq!(repo.current_version(&wf.id).await.unwrap(), 2);

        let versions = repo.list_versions(&wf.id).await.unwrap();
        assert_eq!(versions.len(), 2);
        assert_eq!(versions[0].version, 2, "newest first");

        let got = repo.get_version(&wf.id, 2).await.unwrap().unwrap();
        assert_eq!(got.graph.nodes.len(), 1);
        assert!(repo.get_version(&wf.id, 99).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn reopen_run_only_reopens_finished_runs() {
        let pool = mem_pool().await;
        let repo = WorkflowsRepo::new(pool);
        let g = WorkflowGraph::default();
        let wf = repo
            .create(&"ws1".into(), "WF", "", "", &g, &"u1".into())
            .await
            .unwrap();
        let run = repo
            .create_run(&wf.id, &wf.workspace_id, &serde_json::Value::Null, None)
            .await
            .unwrap();

        // Live run → Conflict (the engine loop owns it).
        repo.update_run(&run.id, RunStatus::Running, &[], None, false)
            .await
            .unwrap();
        assert!(repo.reopen_run(&run.id).await.is_err());

        // Finished (error) run → reopens to pending with error/finished_at cleared.
        repo.update_run(&run.id, RunStatus::Error, &[], Some("boom"), true)
            .await
            .unwrap();
        repo.reopen_run(&run.id).await.unwrap();
        let r = repo.get_run(&run.id).await.unwrap();
        assert_eq!(r.status, RunStatus::Pending);
        assert!(r.error.is_none());
        assert!(r.finished_at.is_none());
    }

    #[tokio::test]
    async fn resume_budget_skips_approval_reentry_and_resets_on_retry() {
        let pool = mem_pool().await;
        let repo = WorkflowsRepo::new(pool);
        let g = WorkflowGraph::default();
        let wf = repo
            .create(&"ws1".into(), "WF", "", "", &g, &"u1".into())
            .await
            .unwrap();
        let run = repo
            .create_run(&wf.id, &wf.workspace_id, &serde_json::Value::Null, None)
            .await
            .unwrap();
        // A restart while parked at an approval doesn't spend the budget…
        repo.prepare_resume(&run.id, &[], "{}", false)
            .await
            .unwrap();
        assert_eq!(repo.get_run(&run.id).await.unwrap().resume_attempts, 0);
        // …a restart mid-step does.
        repo.prepare_resume(&run.id, &[], "{}", true).await.unwrap();
        repo.prepare_resume(&run.id, &[], "{}", true).await.unwrap();
        assert_eq!(repo.get_run(&run.id).await.unwrap().resume_attempts, 2);
        // A user retry is a fresh lifecycle with a fresh budget.
        repo.update_run(&run.id, RunStatus::Error, &[], Some("boom"), true)
            .await
            .unwrap();
        repo.prepare_retry(&run.id, &[], false, &Default::default())
            .await
            .unwrap();
        assert_eq!(repo.get_run(&run.id).await.unwrap().resume_attempts, 0);
        repo.prepare_resume(&run.id, &[], "{}", true).await.unwrap();
        repo.update_run(&run.id, RunStatus::Error, &[], Some("boom"), true)
            .await
            .unwrap();
        repo.reopen_run(&run.id).await.unwrap();
        assert_eq!(repo.get_run(&run.id).await.unwrap().resume_attempts, 0);
    }

    #[tokio::test]
    async fn startup_reap_fails_started_runs_but_keeps_the_queue() {
        let pool = mem_pool().await;
        let repo = WorkflowsRepo::new(pool);
        let g = WorkflowGraph::default();
        let wf = repo
            .create(&"ws1".into(), "WF", "", "", &g, &"u1".into())
            .await
            .unwrap();
        let mk = || repo.create_run(&wf.id, &wf.workspace_id, &serde_json::Value::Null, None);

        // r1: EXECUTING when the daemon died → must fail.
        let r1 = mk().await.unwrap();
        repo.update_run(&r1.id, RunStatus::Running, &[], None, false)
            .await
            .unwrap();
        // r2: fresh pending (queued behind the run gate) → must SURVIVE.
        let r2 = mk().await.unwrap();
        // r3: a reopened retry-a-step (pending but carrying node progress) —
        // its retry scope lived only in the dead process's memory → must fail.
        let r3 = mk().await.unwrap();
        let node = NodeRunState {
            node_id: "a".into(),
            status: NodeStatus::Error,
            output: None,
            error: Some("boom".into()),
            logs: vec![],
            started_at: None,
            duration_ms: None,
            attempts: None,
            sessions: vec![],
            review_ids: Vec::new(),
            activity: None,
            ..Default::default()
        };
        repo.update_run(&r3.id, RunStatus::Error, &[node], Some("boom"), true)
            .await
            .unwrap();
        repo.reopen_run(&r3.id).await.unwrap();

        assert_eq!(repo.fail_interrupted_runs("interrupted").await.unwrap(), 2);
        assert_eq!(repo.get_run(&r1.id).await.unwrap().status, RunStatus::Error);
        assert_eq!(repo.get_run(&r3.id).await.unwrap().status, RunStatus::Error);
        // The queued run is untouched and is exactly what re-enqueues.
        assert_eq!(
            repo.get_run(&r2.id).await.unwrap().status,
            RunStatus::Pending
        );
        assert_eq!(repo.queued_run_ids().await.unwrap(), vec![r2.id.clone()]);
    }

    #[tokio::test]
    async fn create_run_records_the_starter() {
        let pool = mem_pool().await;
        let repo = WorkflowsRepo::new(pool);
        let g = WorkflowGraph::default();
        let wf = repo
            .create(&"ws1".into(), "WF", "", "", &g, &"u1".into())
            .await
            .unwrap();
        let by = "user-b".to_string();
        let r = repo
            .create_run(
                &wf.id,
                &wf.workspace_id,
                &serde_json::Value::Null,
                Some(&by),
            )
            .await
            .unwrap();
        assert_eq!(r.created_by.as_deref(), Some("user-b"));
        assert_eq!(
            repo.get_run(&r.id).await.unwrap().created_by.as_deref(),
            Some("user-b")
        );
        let t = repo
            .create_run(&wf.id, &wf.workspace_id, &serde_json::Value::Null, None)
            .await
            .unwrap();
        assert!(t.created_by.is_none(), "trigger runs carry no starter");
        // Perf N5: the single-column reads agree with the full row and read
        // neither nodes_json nor the whole row.
        let probe = repo.pool.statement_probe();
        probe.reset();
        assert_eq!(
            repo.run_created_by(&r.id).await.unwrap().as_deref(),
            Some("user-b")
        );
        assert!(repo.run_created_by(&t.id).await.unwrap().is_none());
        assert!(repo.run_created_by(&"gone".into()).await.unwrap().is_none());
        let with_input = repo
            .create_run(
                &wf.id,
                &wf.workspace_id,
                &serde_json::json!({"jira_ticket": "OT-1"}),
                None,
            )
            .await
            .unwrap();
        probe.reset();
        assert_eq!(
            repo.run_input(&with_input.id).await.unwrap(),
            serde_json::json!({"jira_ticket": "OT-1"})
        );
        assert_eq!(
            repo.run_input(&"gone".into()).await.unwrap(),
            serde_json::Value::Null
        );
        let stmts = probe.take();
        assert!(
            stmts
                .iter()
                .all(|q| !q.contains("SELECT *") && !q.contains("nodes_json")),
            "{stmts:?}"
        );
    }

    #[tokio::test]
    async fn queued_run_ids_are_fifo_by_creation() {
        let pool = mem_pool().await;
        let repo = WorkflowsRepo::new(pool);
        let g = WorkflowGraph::default();
        let wf = repo
            .create(&"ws1".into(), "WF", "", "", &g, &"u1".into())
            .await
            .unwrap();
        let a = repo
            .create_run(&wf.id, &wf.workspace_id, &serde_json::Value::Null, None)
            .await
            .unwrap();
        let b = repo
            .create_run(&wf.id, &wf.workspace_id, &serde_json::Value::Null, None)
            .await
            .unwrap();
        let c = repo
            .create_run(&wf.id, &wf.workspace_id, &serde_json::Value::Null, None)
            .await
            .unwrap();
        // A run that already started is not queued.
        repo.update_run(&b.id, RunStatus::Running, &[], None, false)
            .await
            .unwrap();
        // Same-timestamp rows tiebreak on id; ULIDs are creation-ordered, so
        // FIFO order holds either way.
        assert_eq!(
            repo.queued_run_ids().await.unwrap(),
            vec![a.id.clone(), c.id.clone()]
        );
    }

    #[tokio::test]
    async fn find_by_name_is_scoped_to_the_workspace() {
        let pool = mem_pool().await;
        let repo = WorkflowsRepo::new(pool);
        let g = WorkflowGraph::default();
        let a = repo
            .create(&"wsA".into(), "Write tests", "", "", &g, &"u".into())
            .await
            .unwrap();
        let b = repo
            .create(&"wsB".into(), "Write tests", "", "", &g, &"u".into())
            .await
            .unwrap();

        // S3-03: another workspace's workflow is never resolved.
        assert!(repo
            .find_by_name("write TESTS", &"wsC".into())
            .await
            .unwrap()
            .is_none());
        // Case-insensitive, and each workspace gets its own.
        for (ws, want) in [("wsA", &a.id), ("wsB", &b.id)] {
            let got = repo
                .find_by_name("write TESTS", &ws.into())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(&got.id, want);
        }
        assert!(repo
            .find_by_name("nope", &"wsA".into())
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn instructions_round_trip_and_version_snapshot() {
        let pool = mem_pool().await;
        let repo = WorkflowsRepo::new(pool);
        let ws: Id = "ws1".into();
        let wf = repo
            .create(
                &ws,
                "generic",
                "d",
                "FOLLOW THE RULES",
                &WorkflowGraph {
                    nodes: vec![],
                    edges: vec![],
                },
                &"u1".into(),
            )
            .await
            .unwrap();
        assert_eq!(wf.instructions, "FOLLOW THE RULES");
        let up = repo
            .update(&wf.id, None, None, Some("v2 rules"), None, None)
            .await
            .unwrap();
        assert_eq!(up.instructions, "v2 rules");
        let versions = repo.list_versions(&wf.id).await.unwrap();
        assert_eq!(versions.last().unwrap().instructions, "FOLLOW THE RULES"); // v1 snapshot
    }

    #[tokio::test]
    async fn run_records_version_and_proof_pack() {
        let pool = mem_pool().await;
        let repo = WorkflowsRepo::new(pool);
        let wf = repo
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

        let run = repo
            .create_run(&wf.id, &"ws1".into(), &serde_json::json!({}), None)
            .await
            .unwrap();
        assert_eq!(run.workflow_version, Some(1));

        repo.set_run_version(&run.id, 1).await.unwrap();

        let run = repo.get_run(&run.id).await.unwrap();
        assert_eq!(run.workflow_version, Some(1));
    }

    #[tokio::test]
    async fn update_run_bumps_a_monotonic_rev() {
        let pool = mem_pool().await;
        let repo = WorkflowsRepo::new(pool);
        let wf = repo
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
        let run = repo
            .create_run(&wf.id, &"ws1".into(), &serde_json::json!({}), None)
            .await
            .unwrap();
        assert_eq!(run.rev, 0, "fresh run starts at rev 0");

        // Every progress write returns the next rev, and get_run round-trips it.
        let r1 = repo
            .update_run(&run.id, RunStatus::Running, &[], None, false)
            .await
            .unwrap();
        let r2 = repo
            .update_run(&run.id, RunStatus::Running, &[], None, false)
            .await
            .unwrap();
        let r3 = repo
            .update_run(&run.id, RunStatus::Success, &[], None, true)
            .await
            .unwrap();
        assert_eq!((r1, r2, r3), (1, 2, 3), "rev increments per write");
        let got = repo.get_run(&run.id).await.unwrap();
        assert_eq!(got.rev, 3);
        assert_eq!(got.status, RunStatus::Success);
    }

    #[tokio::test]
    async fn update_run_progress_never_resurrects_a_canceled_run() {
        let pool = mem_pool().await;
        let repo = WorkflowsRepo::new(pool);
        let wf = repo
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
        let run = repo
            .create_run(&wf.id, &"ws1".into(), &serde_json::json!({}), None)
            .await
            .unwrap();

        // Engine marks the run Running, then the API cancels it (terminal write).
        repo.update_run(&run.id, RunStatus::Running, &[], None, false)
            .await
            .unwrap();
        repo.update_run(&run.id, RunStatus::Canceled, &[], Some("canceled"), true)
            .await
            .unwrap();

        // A routine progress save lands AFTER the cancel. It must bump rev but
        // leave the status Canceled — the old `update_run(.., Running, ..)`
        // would have clobbered it back to Running (the bug this fixes).
        let rev = repo.update_run_progress(&run.id, &[]).await.unwrap();
        let got = repo.get_run(&run.id).await.unwrap();
        assert_eq!(
            got.status,
            RunStatus::Canceled,
            "progress write must not resurrect a canceled run"
        );
        assert_eq!(
            (rev, got.rev),
            (3, 3),
            "progress write still bumps + round-trips the monotonic rev"
        );
    }

    fn node(id: &str, status: &str) -> NodeRunState {
        serde_json::from_value(serde_json::json!({ "node_id": id, "status": status })).unwrap()
    }

    /// Perf W1/W12: the engine's cancel checks read the lifecycle only — no
    /// `SELECT *` / `nodes_json` on `workflow_runs` — and a cancel is
    /// announced on the bus so a running node wakes without polling.
    #[tokio::test]
    async fn status_reads_never_load_the_run_body_and_cancel_is_announced() {
        let pool = mem_pool().await;
        let repo = WorkflowsRepo::new(pool.clone());
        let wf = repo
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
        let run = repo
            .create_run(&wf.id, &"ws1".into(), &serde_json::json!({}), None)
            .await
            .unwrap();
        let mut bus = subscribe_cancels();
        let probe = pool.statement_probe();
        probe.reset();
        // A simulated 10 s of a running node: 5 cancel-poll safety reads.
        for _ in 0..5 {
            assert_eq!(
                repo.run_status(&run.id).await.unwrap(),
                Some((RunStatus::Pending, false))
            );
            assert!(!repo.is_canceled(&run.id).await);
        }
        let stmts = probe.take();
        assert_eq!(stmts.len(), 10, "one statement per check: {stmts:?}");
        assert!(
            stmts
                .iter()
                .all(|q| !q.contains("SELECT *") && !q.contains("nodes_json")),
            "status checks must not read the run body: {stmts:?}"
        );
        // The bus is process-wide: other tests' cancels may be on it too.
        let ours = |bus: &mut tokio::sync::broadcast::Receiver<Id>| {
            std::iter::from_fn(|| bus.try_recv().ok()).any(|id| id == run.id)
        };
        assert!(repo.request_cancel(&run.id).await.unwrap().is_some());
        assert!(ours(&mut bus), "cancel announced");
        assert!(repo.is_canceled(&run.id).await);
        // A no-op cancel (already settled) announces nothing.
        assert!(repo.request_cancel(&run.id).await.unwrap().is_none());
        assert!(!ours(&mut bus));
        assert_eq!(repo.run_status(&"gone".into()).await.unwrap(), None);
    }

    /// Perf W12 budget: serializing + projecting a big run (500 nodes,
    /// ~200 KB) — what every `update_run` / `update_run_progress` does off the
    /// runtime. `progress_write` is memoized per node, so a steady-state write
    /// (one node changed) must stay well under the cold full projection.
    /// Timing-sensitive, so `#[ignore]`d in the per-PR run; the nightly bench
    /// runs it in release (`.github/workflows/nightly-bench.yml`):
    /// `cargo test --release -p otto-state --lib big_run_write_budget -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn big_run_write_budget() {
        let mut nodes: Vec<NodeRunState> = (0..500)
            .map(|i| {
                serde_json::from_value(serde_json::json!({
                    "node_id": format!("n{i}"),
                    "status": "success",
                    "logs": (0..4).map(|l| format!("{i}:{l} {}", "x".repeat(80))).collect::<Vec<_>>(),
                    "output": { "text": "y".repeat(40) },
                }))
                .unwrap()
            })
            .collect();
        let size = serde_json::to_string(&nodes).unwrap().len();
        assert!(size > 150_000, "fixture is a big run: {size} B");
        let run = "big-run-write-budget";
        let t = std::time::Instant::now();
        crate::workflow_progress::progress_write(run, &nodes).unwrap();
        let cold = t.elapsed();
        let mut warm = std::time::Duration::ZERO;
        for tick in 0..20 {
            nodes[tick].logs.push(format!("tick {tick}"));
            let t = std::time::Instant::now();
            crate::workflow_progress::progress_write(run, &nodes).unwrap();
            warm = warm.max(t.elapsed());
        }
        let t = std::time::Instant::now();
        crate::workflow_progress::nodes_projection(&nodes).unwrap();
        let full = t.elapsed();
        // Greppable for the nightly bench summary (.github/workflows/nightly-bench.yml).
        eprintln!(
            "WORKFLOW_BIG_RUN size={size}B cold={cold:?} warm_max={warm:?} unmemoized={full:?}"
        );
        // `OTTO_BENCH_WRITE_MS` overrides the ceiling (nightly runs release).
        let budget = std::env::var("OTTO_BENCH_WRITE_MS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(if cfg!(debug_assertions) { 150 } else { 15 });
        assert!(
            warm < std::time::Duration::from_millis(budget),
            "steady-state progress write {warm:?} over {budget} ms"
        );
    }

    #[tokio::test]
    async fn lifecycle_cas_never_undoes_a_cancel() {
        let pool = mem_pool().await;
        let repo = WorkflowsRepo::new(pool);
        let wf = repo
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
        let run = repo
            .create_run(&wf.id, &"ws1".into(), &serde_json::json!({}), None)
            .await
            .unwrap();

        // Cancel lands while the engine is still provisioning (run pending)…
        assert!(repo.request_cancel(&run.id).await.unwrap().is_some());
        // …so the engine's Pending→Running start must NOT apply.
        let started = repo
            .update_run_if(
                &run.id,
                &[RunStatus::Pending],
                RunStatus::Running,
                &[node("n1", "pending")],
                None,
                false,
            )
            .await
            .unwrap();
        assert!(started.is_none(), "start must not resurrect a canceled run");
        let got = repo.get_run(&run.id).await.unwrap();
        assert_eq!(got.status, RunStatus::Canceled);
        assert!(got.finished_at.is_some());
        // A late Success finalize is refused too.
        let fin = repo
            .update_run_if(
                &run.id,
                &[RunStatus::Running],
                RunStatus::Success,
                &[],
                None,
                true,
            )
            .await
            .unwrap();
        assert!(fin.is_none());
        assert_eq!(
            repo.get_run(&run.id).await.unwrap().status,
            RunStatus::Canceled
        );
        // A second cancel on a settled run is a no-op.
        assert!(repo.request_cancel(&run.id).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn request_cancel_keeps_the_engines_node_states() {
        let pool = mem_pool().await;
        let repo = WorkflowsRepo::new(pool.clone());
        let wf = repo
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
        let run = repo
            .create_run(&wf.id, &"ws1".into(), &serde_json::json!({}), None)
            .await
            .unwrap();
        repo.update_run(
            &run.id,
            RunStatus::Running,
            &[node("n1", "success"), node("n2", "running")],
            None,
            false,
        )
        .await
        .unwrap();
        // Parked at an approval when the cancel lands.
        sqlx::query(
            "UPDATE workflow_runs SET waiting_approval = 1, approval_node_id = 'n2' WHERE id = ?",
        )
        .bind(&run.id)
        .execute(&pool)
        .await
        .unwrap();
        repo.request_cancel(&run.id).await.unwrap().unwrap();
        let got = repo.get_run(&run.id).await.unwrap();
        assert_eq!(got.status, RunStatus::Canceled);
        assert_eq!(got.nodes.len(), 2, "cancel must not rewrite nodes_json");
        assert!(!got.waiting_approval, "no phantom approval banner");
        assert!(got.approval_node_id.is_none());
    }

    #[tokio::test]
    async fn workflow_approval_expiry_holds_and_requires_a_new_owner_decision() {
        let pool = mem_pool().await;
        let repo = WorkflowsRepo::new(pool.clone());
        let wf = repo
            .create(
                &"ws1".into(),
                "Gate",
                "",
                "",
                &WorkflowGraph::default(),
                &"u1".into(),
            )
            .await
            .unwrap();
        let run = repo
            .create_run(&wf.id, &"ws1".into(), &serde_json::json!({}), None)
            .await
            .unwrap();
        let owner = "u1".to_string();
        let other = "u2".to_string();
        let mut earlier = node("post", "success");
        earlier.output = Some(serde_json::json!({"receipt":"one"}));
        let open = |request: &'static str, deadline: i64| {
            let pool = pool.clone();
            let repo = repo.clone();
            let id = run.id.clone();
            let nodes = [earlier.clone(), node("gate", "running")];
            async move {
                repo.update_run(&id, RunStatus::Running, &nodes, None, false)
                    .await
                    .unwrap();
                let (generation, _) = repo.approval_generation(&id, "gate").await.unwrap();
                let output = serde_json::json!({"approval_request":{
                    "owner_id":"u1","deadline_ms":deadline,"id":request,"generation":generation}});
                repo.open_approval(&id, "gate", deadline, &output)
                    .await
                    .unwrap();
                assert_eq!(
                    repo.approval_generation(&id, "gate").await.unwrap().1,
                    Some(deadline)
                );
                assert_eq!(repo.approval_decision(&id, "gate").await.unwrap(), None);
                crate::workflow_progress::detail(&pool, &id, "gate", false)
                    .await
                    .unwrap()["detail_version"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            }
        };
        let stale = open("first", 1).await;
        assert!(repo
            .record_approval(&run.id, "gate", Some(&owner), "", Some(&stale))
            .await
            .is_err());
        assert!(repo
            .expire_approval(&run.id, "gate", 1)
            .await
            .unwrap()
            .is_some());
        let paused = repo.get_run(&run.id).await.unwrap();
        assert!(paused.hold.as_ref().unwrap().is_effective(paused.status));
        assert_eq!(paused.nodes[0].output, earlier.output);
        assert!(!paused.waiting_approval);
        let (_, snapshot) = repo.run_with_hold_snapshot(&run.id).await.unwrap();
        repo.prepare_held_resume(
            &run.id,
            &["gate".into()],
            &Default::default(),
            &snapshot.unwrap(),
            &Default::default(),
        )
        .await
        .unwrap();
        let future = Utc::now().timestamp_millis() + 60_000;
        let fresh = open("second", future).await;
        assert_ne!(stale, fresh);
        assert!(repo
            .expire_approval(&run.id, "gate", 1)
            .await
            .unwrap()
            .is_none());
        for old in [None, Some(stale.as_str())] {
            assert!(repo
                .record_approval(&run.id, "gate", Some(&owner), "", old)
                .await
                .is_err());
        }
        for approved in [false, true] {
            assert!(matches!(
                repo.record_approval_decision(
                    &run.id,
                    "gate",
                    Some(&other),
                    approved,
                    "",
                    Some(&fresh)
                )
                .await,
                Err(Error::Forbidden(_))
            ));
        }
        repo.record_approval_decision(
            &run.id,
            "gate",
            Some(&owner),
            false,
            "declined",
            Some(&fresh),
        )
        .await
        .unwrap();
        assert!(repo
            .record_approval(&run.id, "gate", Some(&owner), "", Some(&fresh))
            .await
            .is_err());
        let decided = repo.get_run(&run.id).await.unwrap();
        assert!(decided.approved_by.is_none());
        assert!(decided.approved_at.is_some());
        assert_eq!(decided.approval_note.as_deref(), Some("declined"));
        assert_eq!(
            repo.approval_decision(&run.id, "gate").await.unwrap(),
            Some((None, Some("declined".into())))
        );
    }

    #[tokio::test]
    async fn terminal_update_clears_a_stale_approval_pause() {
        let pool = mem_pool().await;
        let repo = WorkflowsRepo::new(pool.clone());
        let wf = repo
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
        let run = repo
            .create_run(&wf.id, &"ws1".into(), &serde_json::json!({}), None)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE workflow_runs SET status = 'running', waiting_approval = 1, approval_node_id = 'gate' WHERE id = ?",
        )
        .bind(&run.id)
        .execute(&pool)
        .await
        .unwrap();
        // A progress (non-terminal) write leaves the pause alone…
        repo.update_run(&run.id, RunStatus::Running, &[], None, false)
            .await
            .unwrap();
        assert!(repo.get_run(&run.id).await.unwrap().waiting_approval);
        // …a terminal one clears it.
        repo.update_run(&run.id, RunStatus::Error, &[], Some("boom"), true)
            .await
            .unwrap();
        let got = repo.get_run(&run.id).await.unwrap();
        assert!(!got.waiting_approval);
        assert!(got.approval_node_id.is_none());
    }

    #[tokio::test]
    async fn prune_runs_keeps_newest_young_active_and_referenced() {
        let pool = mem_pool().await;
        let repo = WorkflowsRepo::new(pool.clone());
        let wf = repo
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
        // 6 old terminal runs (started 40+ days ago, newest first by index).
        let mut ids = Vec::new();
        for i in 0..6 {
            let run = repo
                .create_run(&wf.id, &wf.workspace_id, &serde_json::Value::Null, None)
                .await
                .unwrap();
            repo.update_run(&run.id, RunStatus::Success, &[], None, true)
                .await
                .unwrap();
            sqlx::query("UPDATE workflow_runs SET started_at = ? WHERE id = ?")
                .bind(fmt(Utc::now() - chrono::Duration::days(40 + i)))
                .bind(&run.id)
                .execute(&pool)
                .await
                .unwrap();
            ids.push(run.id);
        }
        // A young terminal run, an old running run, and an old
        // scheduled-task-linked run: all must survive.
        let young = repo
            .create_run(&wf.id, &wf.workspace_id, &serde_json::Value::Null, None)
            .await
            .unwrap();
        repo.update_run(&young.id, RunStatus::Error, &[], Some("x"), true)
            .await
            .unwrap();
        let live = repo
            .create_run(&wf.id, &wf.workspace_id, &serde_json::Value::Null, None)
            .await
            .unwrap();
        sqlx::query("UPDATE workflow_runs SET status='running', started_at = ? WHERE id = ?")
            .bind(fmt(Utc::now() - chrono::Duration::days(90)))
            .bind(&live.id)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO scheduled_task_runs (id, task_id, workspace_id, status, started_at, \
             workflow_run_id, created_at) VALUES ('str1', 't1', 'ws1', 'ok', ?1, ?2, ?1)",
        )
        .bind(fmt(Utc::now()))
        .bind(&ids[5])
        .execute(&pool)
        .await
        .unwrap();
        // keep=3 → the 3 newest terminal runs (young + ids[0..2]) stay.
        let gone = repo.prune_runs(3, 30).await.unwrap();
        let mut gone_sorted = gone.run_ids.clone();
        gone_sorted.sort();
        let mut want = vec![ids[2].clone(), ids[3].clone(), ids[4].clone()];
        want.sort();
        assert_eq!(gone_sorted, want);
        for keep in [&young.id, &live.id, &ids[0], &ids[1], &ids[5]] {
            assert!(repo.get_run(keep).await.is_ok(), "{keep} must survive");
        }
        // Idempotent.
        assert!(repo.prune_runs(3, 30).await.unwrap().run_ids.is_empty());
    }

    /// Finding 6: concurrent admitters (a workflow-kind scheduled task racing
    /// an event trigger) get exactly ONE run; the check-then-insert is one
    /// write transaction. A finished run frees the slot again.
    #[tokio::test]
    async fn admit_run_if_idle_admits_exactly_one_concurrent_run() {
        let dir = tempfile::tempdir().unwrap();
        let opts = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(dir.path().join("wf.db"))
            .create_if_missing(true)
            .foreign_keys(false)
            .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
            .busy_timeout(std::time::Duration::from_secs(10));
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(4)
            .connect_with(opts)
            .await
            .unwrap();
        crate::migrator().run(&pool).await.unwrap();
        let repo = WorkflowsRepo::new(DbPool::from(pool));
        let wf = repo
            .create(
                &"ws".into(),
                "WF",
                "description",
                "",
                &WorkflowGraph::default(),
                &"u".into(),
            )
            .await
            .unwrap();
        let input = serde_json::json!({});
        let admits = futures_util::future::join_all(
            (0..6).map(|_| repo.admit_run_if_idle(&wf.id, &wf.workspace_id, &input, None)),
        )
        .await;
        let admitted: Vec<_> = admits.into_iter().filter_map(|r| r.unwrap()).collect();
        assert_eq!(admitted.len(), 1, "exactly one concurrent admission");
        assert!(repo.has_active_run(&wf.id).await.unwrap());
        assert!(repo
            .admit_run_if_idle(&wf.id, &wf.workspace_id, &input, None)
            .await
            .unwrap()
            .is_none());
        repo.update_run(&admitted[0].id, RunStatus::Success, &[], None, true)
            .await
            .unwrap();
        assert!(repo
            .admit_run_if_idle(&wf.id, &wf.workspace_id, &input, None)
            .await
            .unwrap()
            .is_some());
    }

    /// S17-01: deleting a workflow with a live run is refused (the cascade
    /// would orphan its driver); once the run settles the delete goes through,
    /// and a driver whose row is gone reads as canceled so it stops.
    #[tokio::test]
    async fn delete_refuses_live_runs_and_missing_run_reads_canceled() {
        let pool = mem_pool().await;
        let repo = WorkflowsRepo::new(pool.clone());
        let wf = repo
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
        let run = repo
            .create_run(&wf.id, &"ws1".into(), &serde_json::json!({}), None)
            .await
            .unwrap();
        let err = repo.delete(&wf.id).await.unwrap_err();
        assert!(matches!(err, Error::Conflict(_)), "got {err:?}");
        assert!(repo.get(&wf.id).await.is_ok(), "workflow must survive");
        sqlx::query("UPDATE workflow_runs SET status='success' WHERE id=?")
            .bind(&run.id)
            .execute(&pool)
            .await
            .unwrap();
        repo.delete(&wf.id).await.unwrap();
        assert!(repo.get(&wf.id).await.is_err());
        // The test pool runs without foreign keys; do the cascade by hand.
        sqlx::query("DELETE FROM workflow_runs WHERE id=?")
            .bind(&run.id)
            .execute(&pool)
            .await
            .unwrap();
        assert!(
            repo.is_canceled(&run.id).await,
            "a run whose row is gone must read as canceled"
        );
    }

    #[tokio::test]
    async fn rereview_thread_lookup_never_falls_back_or_crosses_workspace() {
        let pool = mem_pool().await;
        let repo = WorkflowsRepo::new(pool);
        let wf = repo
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
        let prior = repo
            .create_run(
                &wf.id,
                &"ws1".into(),
                &serde_json::json!({"channel":"slack","chat":"C1","thread":"t1"}),
                None,
            )
            .await
            .unwrap();
        repo.update_run(&prior.id, RunStatus::Success, &[], None, true)
            .await
            .unwrap();
        repo.create_run(
            &wf.id,
            &"ws1".into(),
            &serde_json::json!({"channel":"slack","chat":"C1","thread":"t2"}),
            None,
        )
        .await
        .unwrap();
        assert_eq!(
            repo.latest_run_for_chat_thread("ws1", "slack", "C1", "t1")
                .await
                .unwrap(),
            Some(prior.id)
        );
        for (ws, chat, thread) in [
            ("ws2", "C1", "t1"),
            ("ws1", "C2", "t1"),
            ("ws1", "C1", "absent"),
        ] {
            assert_eq!(
                repo.latest_run_for_chat_thread(ws, "slack", chat, thread)
                    .await
                    .unwrap(),
                None
            );
        }
    }

    /// Chat controls stay scoped to the conversation even after its run ends.
    #[tokio::test]
    async fn find_active_run_for_chat_requires_exact_thread() {
        let pool = mem_pool().await;
        let repo = WorkflowsRepo::new(pool.clone());
        let wf = repo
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
        let mk = |thread: Option<&str>, chat: &str| serde_json::json!({"channel":"slack","chat":chat,"thread":thread,"origin_workspace_id":"ws1"});
        let threaded = repo
            .create_run(&wf.id, &"ws1".into(), &mk(Some("t1"), "C1"), None)
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        let newer = repo
            .create_run(&wf.id, &"ws1".into(), &mk(None, "C1"), None)
            .await
            .unwrap();
        let _other = repo
            .create_run(&wf.id, &"ws1".into(), &mk(Some("t1"), "C2"), None)
            .await
            .unwrap();
        let find = |t: Option<&'static str>| {
            let repo = repo.clone();
            async move {
                repo.find_active_run_for_chat("ws1", "slack", "C1", t)
                    .await
                    .unwrap()
            }
        };
        assert_eq!(find(Some("t1")).await, Some(threaded.id.clone()));
        assert_eq!(find(None).await, Some(newer.id.clone()));
        assert_eq!(find(Some("t9")).await, None);
        repo.request_cancel(&threaded.id).await.unwrap();
        assert_eq!(
            find(Some("t1")).await,
            None,
            "another live run shares this chat"
        );
        assert_eq!(
            repo.find_active_run_for_chat("wsX", "slack", "C1", None)
                .await
                .unwrap(),
            None,
            "another workspace's message never controls the run"
        );
        sqlx::query("UPDATE workflow_runs SET status='success' WHERE workflow_id=?")
            .bind(&wf.id)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(find(Some("t1")).await, None, "settled runs never match");
    }

    /// data-integrity-5-03: deleting a workflow pauses the scheduled tasks
    /// that run it, in the same transaction, and records why; tasks aimed
    /// elsewhere are untouched, and a refused delete pauses nothing.
    #[tokio::test]
    async fn delete_pauses_the_scheduled_tasks_that_run_it() {
        let pool = mem_pool().await;
        let repo = WorkflowsRepo::new(pool.clone());
        let tasks = crate::ScheduledTasksRepo::new(pool.clone());
        let owner: Id = "owner".into();
        let wf = |name: &'static str| {
            let repo = repo.clone();
            let owner = owner.clone();
            async move {
                repo.create(
                    &"ws".into(),
                    name,
                    "",
                    "",
                    &WorkflowGraph::default(),
                    &owner,
                )
                .await
                .unwrap()
            }
        };
        let doomed = wf("Doomed").await;
        let kept = wf("Kept").await;
        let task_for = |wf_id: &Id| {
            let mut t = crate::NewScheduledTask::defaults("ws".into(), "T".into());
            t.kind = "workflow".into();
            t.workflow_id = Some(wf_id.to_string());
            t
        };
        let hit = tasks.create(task_for(&doomed.id)).await.unwrap();
        let other = tasks.create(task_for(&kept.id)).await.unwrap();

        // A live run refuses the delete — and pauses nothing.
        let run = repo
            .create_run(&doomed.id, &"ws".into(), &serde_json::json!({}), None)
            .await
            .unwrap();
        assert!(matches!(
            repo.delete(&doomed.id).await,
            Err(Error::Conflict(_))
        ));
        assert!(tasks.get(&hit.id).await.unwrap().enabled);
        sqlx::query("UPDATE workflow_runs SET status = 'success' WHERE id = ?")
            .bind(&run.id)
            .execute(&pool)
            .await
            .unwrap();

        repo.delete(&doomed.id).await.unwrap();
        let paused = tasks.get(&hit.id).await.unwrap();
        assert!(!paused.enabled, "the task that ran the workflow is paused");
        assert_eq!(paused.last_status.as_deref(), Some("error"));
        let runs = tasks.list_runs(&hit.id, 10).await.unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].status, "error");
        assert_eq!(runs[0].error.as_deref(), Some(WORKFLOW_DELETED_NOTE));
        assert!(
            tasks.get(&other.id).await.unwrap().enabled,
            "other tasks untouched"
        );
        assert!(tasks.list_runs(&other.id, 10).await.unwrap().is_empty());
        // Deleting again is a no-op, not a second note.
        repo.delete(&doomed.id).await.unwrap();
        assert_eq!(tasks.list_runs(&hit.id, 10).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn review_checkpoint_input_prefers_synthetic_launch_over_result_checkpoint() {
        let pool = mem_pool().await;
        let repo = WorkflowsRepo::new(pool.clone());
        let owner: Id = "owner".into();
        let wf = repo
            .create(
                &"ws".into(),
                "Review",
                "",
                "",
                &WorkflowGraph::default(),
                &owner,
            )
            .await
            .unwrap();
        let run = repo
            .create_run(&wf.id, &"ws".into(), &serde_json::json!({}), None)
            .await
            .unwrap();
        let rev_id = "rev-bug-12";
        // Ordinary result checkpoint inserted FIRST — carries review_id in output
        // but NO frozen `config` in input.
        let ordinary = WorkflowCheckpoint {
            node_id: "loop#1.0".into(),
            loop_id: "loop".into(),
            iteration: 1,
            step_index: 0,
            kind: "review_run".into(),
            name: "Review".into(),
            status: NodeStatus::Success,
            attempts: 1,
            input: serde_json::json!({"base": "main"}),
            output: Some(serde_json::json!({"review_id": rev_id, "score": 0})),
            error: None,
            logs: vec![],
            updated_at: Utc::now(),
            active_ms: 0,
            thread_id: None,
            start_ordinal: None,
        };
        repo.save_checkpoint(&run.id, &ordinary).await.unwrap();
        // Synthetic launch association inserted SECOND — carries frozen `config`.
        let launch = WorkflowCheckpoint {
            node_id: "loop#1.0#review.0".into(),
            input: serde_json::json!({"config": {"summarizer": {"provider": "agy"}}}),
            output: Some(serde_json::json!({"review_id": rev_id})),
            ..ordinary
        };
        repo.save_checkpoint(&run.id, &launch).await.unwrap();
        let (owner, resumed) = repo
            .review_checkpoint_launch(rev_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(owner, run.id);
        assert_eq!(resumed.node_id, launch.node_id);
        let got = repo
            .review_checkpoint_input(rev_id)
            .await
            .unwrap()
            .expect("synthetic launch checkpoint must be found");
        assert!(
            got.get("config").is_some(),
            "must select synthetic launch checkpoint with frozen config, not ordinary result checkpoint: {got}"
        );
    }

    #[tokio::test]
    async fn goal_checkpoints_keeps_check_outputs_and_active_ms_without_non_check_bodies() {
        let pool = mem_pool().await;
        let repo = WorkflowsRepo::new(pool.clone());
        let owner: Id = "owner".into();
        let wf = repo
            .create(
                &"ws".into(),
                "Goal",
                "",
                "",
                &WorkflowGraph::default(),
                &owner,
            )
            .await
            .unwrap();
        let run = repo
            .create_run(&wf.id, &"ws".into(), &serde_json::json!({}), None)
            .await
            .unwrap();
        let big = "x".repeat(64 * 1024);
        let agent_cp = WorkflowCheckpoint {
            node_id: "lp#1.0".into(),
            loop_id: "lp".into(),
            iteration: 1,
            step_index: 0,
            kind: "agent_prompt".into(),
            name: "Work".into(),
            status: NodeStatus::Success,
            attempts: 1,
            input: serde_json::json!({"prompt": big}),
            output: Some(serde_json::json!({"reply": big})),
            error: None,
            logs: vec![big],
            updated_at: Utc::now(),
            active_ms: 42_000,
            thread_id: Some("th-1".into()),
            start_ordinal: None,
        };
        let check_cp = WorkflowCheckpoint {
            node_id: "lp#1.1".into(),
            loop_id: "lp".into(),
            iteration: 1,
            step_index: 1,
            kind: "check".into(),
            name: "Check".into(),
            status: NodeStatus::Success,
            attempts: 1,
            input: serde_json::json!({"ignored": true}),
            output: Some(
                serde_json::json!({"verdict": "continue", "criteria": [{"id": "c1", "met": false}]}),
            ),
            error: None,
            logs: vec!["verbose log".into()],
            updated_at: Utc::now(),
            active_ms: 3_000,
            thread_id: None,
            start_ordinal: None,
        };
        repo.save_checkpoint(&run.id, &agent_cp).await.unwrap();
        repo.save_checkpoint(&run.id, &check_cp).await.unwrap();

        let compact = repo.goal_checkpoints(&run.id).await.unwrap();
        assert_eq!(compact.len(), 2);
        assert_eq!(compact[0].node_id, "lp#1.0");
        assert_eq!(compact[0].active_ms, 42_000);
        assert_eq!(compact[0].input, serde_json::Value::Null);
        assert!(compact[0].output.is_none());
        assert!(compact[0].logs.is_empty());

        assert_eq!(compact[1].node_id, "lp#1.1");
        assert_eq!(compact[1].active_ms, 3_000);
        assert_eq!(compact[1].input, serde_json::Value::Null);
        assert!(compact[1].logs.is_empty());
        assert_eq!(
            compact[1]
                .output
                .as_ref()
                .and_then(|o| o["verdict"].as_str()),
            Some("continue")
        );
        assert_eq!(repo.loop_active_ms(&run.id, "lp").await.unwrap(), 45_000);
    }

    #[tokio::test]
    async fn queue_snapshot_and_active_batch_and_chat_thread_index_work() {
        let pool = mem_pool().await;
        let repo = WorkflowsRepo::new(pool.clone());
        let ws: Id = "ws".into();
        let wf = repo
            .create(
                &ws,
                "wf",
                "",
                "",
                &WorkflowGraph::default(),
                &"owner".into(),
            )
            .await
            .unwrap();
        let r1 = repo
            .create_run(
                &wf.id,
                &ws,
                &serde_json::json!({"channel":"slack","chat":"C1","thread":"1700.1"}),
                None,
            )
            .await
            .unwrap();
        let r2 = repo
            .create_run(&wf.id, &ws, &serde_json::json!({}), None)
            .await
            .unwrap();
        repo.set_run_lane(&r2.id, Some("long")).await.unwrap();

        let snap = repo.active_run_queue_snapshot().await.unwrap();
        assert_eq!(snap.len(), 2);
        assert!(snap[0].is_queued && snap[0].lane.is_none());
        assert!(snap[1].is_queued && snap[1].lane.as_deref() == Some("long"));

        let active = repo
            .active_or_held_run_ids_in(&[r1.id.clone(), r2.id.clone(), "missing".into()])
            .await
            .unwrap();
        assert!(active.contains(&r1.id));
        assert!(active.contains(&r2.id));
        assert!(!active.contains("missing"));

        let found = repo
            .latest_run_for_chat_thread(&ws, "slack", "C1", "1700.1")
            .await
            .unwrap();
        assert_eq!(found.as_deref(), Some(r1.id.as_str()));
    }

    #[tokio::test]
    async fn prune_runs_clamps_extreme_older_than_days_without_panicking() {
        let pool = mem_pool().await;
        let repo = WorkflowsRepo::new(pool);
        let pruned = repo.prune_runs(1, i64::MAX).await.unwrap();
        assert!(pruned.run_ids.is_empty());
        let pruned_min = repo.prune_runs(1, i64::MIN).await.unwrap();
        assert!(pruned_min.run_ids.is_empty());
    }

    #[tokio::test]
    async fn perf_guard_delete_workflow_batches_paused_task_runs() {
        let pool = mem_pool().await;
        let repo = WorkflowsRepo::new(pool.clone());
        let ws: Id = "ws".into();
        let wf = repo
            .create(
                &ws,
                "wf-batch",
                "",
                "",
                &WorkflowGraph::default(),
                &"owner".into(),
            )
            .await
            .unwrap();
        let tasks = crate::ScheduledTasksRepo::new(pool.clone());
        for i in 0..10 {
            let mut t = crate::NewScheduledTask::defaults(ws.clone(), format!("Task {i}"));
            t.kind = "workflow".into();
            t.workflow_id = Some(wf.id.clone());
            tasks.create(t).await.unwrap();
        }
        repo.delete(&wf.id).await.unwrap();
        let run_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM scheduled_task_runs WHERE workspace_id = ? AND status = 'error'",
        )
        .bind(&ws)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(run_count, 10);
        let enabled: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM scheduled_tasks WHERE workflow_id = ? AND enabled = 1",
        )
        .bind(&wf.id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(enabled, 0);
    }
}
