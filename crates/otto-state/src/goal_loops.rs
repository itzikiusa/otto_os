//! Persistence for Goal Loops — runs and their iterations.
//!
//! Mirrors the [`ReviewsRepo`](crate::reviews::ReviewsRepo) patterns: JSON-blob
//! columns for the structured config/state, `json_replace` for atomic per-agent
//! live-state updates, and a `fail_running` orphan sweep on boot (but ours
//! RETURNs the rows so the daemon can also remove the loops' worktrees/sessions).

use crate::DbPool;
use chrono::{DateTime, Utc};
use otto_core::domain::{
    GoalLoop, GoalLoopAgentCfg, GoalLoopConfig, GoalLoopDefinition, GoalLoopDetail,
    GoalLoopEvaluation, GoalLoopIteration, GoalLoopLedger, GoalLoopLimits, GoalLoopPhase,
    GoalLoopStatus, LoopAgentState,
};
use otto_core::{new_id, Error, Id, Result};
use sqlx::Row;

use crate::convert::{dberr, fmt, ts};

#[derive(Clone)]
pub struct GoalLoopsRepo {
    pool: DbPool,
}

/// Fields needed to create a new loop (status starts `draft`).
pub struct NewGoalLoop {
    pub workspace_id: Id,
    pub name: String,
    pub repo_path: String,
    pub definition: GoalLoopDefinition,
    pub limits: GoalLoopLimits,
    pub config: GoalLoopConfig,
    pub created_by: Id,
}

// ---------------------------------------------------------------------------
// Row mappers
// ---------------------------------------------------------------------------

fn opt_ts(s: Option<String>) -> Result<Option<DateTime<Utc>>> {
    match s {
        Some(v) if !v.is_empty() => ts(&v).map(Some),
        _ => Ok(None),
    }
}

macro_rules! goal_loop_cols {
    () => {
        "id, workspace_id, name, repo_path, definition_json, limits_json, \
         config_json, status, phase, iterations_started, current_iteration, progress_pct, \
         context_digest, ledger_json, branch, worktree_path, base_commit, summary, error, \
         run_started_at, elapsed_secs, cost_usd, created_by, created_at, updated_at, finished_at"
    };
}

macro_rules! goal_loop_iter_cols {
    () => {
        "id, loop_id, workspace_id, idx, status, plan, agents_json, \
         evaluation_json, context_in, context_out, tokens_input, tokens_output, cost_usd, \
         started_at, finished_at"
    };
}

fn row_to_loop(r: &sqlx::sqlite::SqliteRow) -> Result<GoalLoop> {
    let def: GoalLoopDefinition = serde_json::from_str(&r.get::<String, _>("definition_json"))
        .map_err(|e| Error::Internal(format!("bad definition_json: {e}")))?;
    let limits: GoalLoopLimits = serde_json::from_str(&r.get::<String, _>("limits_json"))
        .map_err(|e| Error::Internal(format!("bad limits_json: {e}")))?;
    let config: GoalLoopConfig = serde_json::from_str(&r.get::<String, _>("config_json"))
        .map_err(|e| Error::Internal(format!("bad config_json: {e}")))?;
    Ok(GoalLoop {
        id: r.get("id"),
        workspace_id: r.get("workspace_id"),
        name: r.get("name"),
        repo_path: r.get("repo_path"),
        definition: def,
        limits,
        config,
        status: GoalLoopStatus::parse(&r.get::<String, _>("status"))
            .ok_or_else(|| Error::Internal("bad goal-loop status".into()))?,
        phase: parse_phase(&r.get::<String, _>("phase")),
        iterations_started: u32::try_from(r.get::<i64, _>("iterations_started")).unwrap_or(0),
        current_iteration: u32::try_from(r.get::<i64, _>("current_iteration")).unwrap_or(0),
        progress_pct: u32::try_from(r.get::<i64, _>("progress_pct")).unwrap_or(0),
        context_digest: r.get("context_digest"),
        ledger: serde_json::from_str(&r.get::<String, _>("ledger_json"))
            .map_err(|e| Error::Internal(format!("bad ledger_json: {e}")))?,
        branch: r.get("branch"),
        worktree_path: r.get("worktree_path"),
        base_commit: r.get("base_commit"),
        summary: r.get("summary"),
        error: r.get("error"),
        run_started_at: opt_ts(r.get("run_started_at"))?,
        elapsed_secs: u64::try_from(r.get::<i64, _>("elapsed_secs")).unwrap_or(0),
        cost_usd: r.get("cost_usd"),
        created_by: r.get("created_by"),
        created_at: ts(&r.get::<String, _>("created_at"))?,
        updated_at: ts(&r.get::<String, _>("updated_at"))?,
        finished_at: opt_ts(r.get("finished_at"))?,
    })
}

fn parse_phase(s: &str) -> GoalLoopPhase {
    match s {
        "planning" => GoalLoopPhase::Planning,
        "executing" => GoalLoopPhase::Executing,
        "evaluating" => GoalLoopPhase::Evaluating,
        "digesting" => GoalLoopPhase::Digesting,
        "waiting" => GoalLoopPhase::Waiting,
        _ => GoalLoopPhase::Done,
    }
}

fn row_to_iter(r: &sqlx::sqlite::SqliteRow) -> Result<GoalLoopIteration> {
    let agents_raw: String = r.try_get("agents_json").unwrap_or_default();
    let agents: Vec<LoopAgentState> = serde_json::from_str(&agents_raw).unwrap_or_default();
    let eval_raw: Option<String> = r.get("evaluation_json");
    let evaluation: Option<GoalLoopEvaluation> = eval_raw
        .filter(|s| !s.is_empty())
        .and_then(|s| serde_json::from_str(&s).ok());
    Ok(GoalLoopIteration {
        id: r.get("id"),
        loop_id: r.get("loop_id"),
        workspace_id: r.get("workspace_id"),
        idx: u32::try_from(r.get::<i64, _>("idx")).unwrap_or(0),
        status: r.get("status"),
        plan: r.get("plan"),
        agents,
        evaluation,
        context_in: r.get("context_in"),
        context_out: r.get("context_out"),
        tokens_input: u64::try_from(r.get::<i64, _>("tokens_input")).unwrap_or(0),
        tokens_output: u64::try_from(r.get::<i64, _>("tokens_output")).unwrap_or(0),
        cost_usd: r.get("cost_usd"),
        started_at: ts(&r.get::<String, _>("started_at"))?,
        finished_at: opt_ts(r.get("finished_at"))?,
    })
}

// ---------------------------------------------------------------------------
// Repository
// ---------------------------------------------------------------------------

/// Seconds of the active window a loop interrupted by a daemon death gets
/// charged: from `run_started_at` to the last time the controller was known
/// alive (every runtime write touches `updated_at`), never to "now". Charging
/// up to now billed the whole downtime / laptop sleep, so a loop resumed the
/// next morning hit its time cap ("Exhausted") without doing any work.
fn interrupted_window_secs(
    started: chrono::DateTime<Utc>,
    last_alive: chrono::DateTime<Utc>,
    now: chrono::DateTime<Utc>,
) -> u64 {
    let until = last_alive.min(now).max(started);
    (until - started).num_seconds().max(0) as u64
}

impl GoalLoopsRepo {
    pub fn new(pool: impl Into<DbPool>) -> Self {
        let pool: DbPool = pool.into();
        Self { pool }
    }

    pub async fn create(&self, n: NewGoalLoop) -> Result<GoalLoop> {
        let id = new_id();
        let now = fmt(Utc::now());
        let def = serde_json::to_string(&n.definition)
            .map_err(|e| Error::Internal(format!("serialize definition: {e}")))?;
        let limits = serde_json::to_string(&n.limits)
            .map_err(|e| Error::Internal(format!("serialize limits: {e}")))?;
        let config = serde_json::to_string(&n.config)
            .map_err(|e| Error::Internal(format!("serialize config: {e}")))?;
        sqlx::query(
            "INSERT INTO goal_loops
             (id, workspace_id, name, repo_path, definition_json, limits_json, config_json,
              status, phase, created_by, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, 'draft', 'done', ?, ?, ?)",
        )
        .bind(&id)
        .bind(&n.workspace_id)
        .bind(&n.name)
        .bind(&n.repo_path)
        .bind(&def)
        .bind(&limits)
        .bind(&config)
        .bind(&n.created_by)
        .bind(&now)
        .bind(&now)
        .execute(&self.pool)
        .await
        .map_err(dberr("create goal loop"))?;
        self.get(&id).await
    }

    pub async fn get(&self, id: &Id) -> Result<GoalLoop> {
        let row = sqlx::query(concat!(
            "SELECT ",
            goal_loop_cols!(),
            " FROM goal_loops WHERE id = ?"
        ))
        .bind(id)
        .fetch_one(&self.pool)
        .await
        .map_err(dberr("goal loop"))?;
        row_to_loop(&row)
    }

    pub async fn get_detail(&self, id: &Id) -> Result<GoalLoopDetail> {
        let loop_ = self.get(id).await?;
        let iterations = self.iterations_for(id).await?;
        Ok(GoalLoopDetail { loop_, iterations })
    }

    pub async fn list_by_workspace(&self, ws: &Id) -> Result<Vec<GoalLoop>> {
        let rows = sqlx::query(concat!(
            "SELECT ",
            goal_loop_cols!(),
            " FROM goal_loops WHERE workspace_id = ? ORDER BY created_at DESC"
        ))
        .bind(ws)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("list goal loops"))?;
        rows.iter().map(row_to_loop).collect()
    }

    /// Fields displayed by the historical list, without config prompts or ledger.
    pub async fn list_summaries(&self, ws: &Id) -> Result<Vec<serde_json::Value>> {
        let rows = sqlx::query_scalar::<_, String>(
            r#"SELECT json_object(
                'id', id, 'workspace_id', workspace_id, 'name', name, 'status', status,
                'error', error, 'current_iteration', current_iteration, 'progress_pct', progress_pct,
                'updated_at', updated_at, 'limits', json(limits_json),
                'definition', json_object('title', json_extract(definition_json,'$.title'),
                    'summary', json_extract(definition_json,'$.summary')),
                'config', json_object('graph', json(CASE WHEN json_type(config_json,'$.graph')='object'
                    THEN '{"nodes":[]}' ELSE 'null' END))
             ) FROM goal_loops WHERE workspace_id=? ORDER BY created_at DESC"#,
        )
        .bind(ws).fetch_all(&self.pool).await.map_err(dberr("list goal loop summaries"))?;
        rows.into_iter()
            .map(|raw| serde_json::from_str(&raw).map_err(Error::from))
            .collect()
    }

    /// Loops the controller may currently own (running/paused/blocked) — used by
    /// the boot sweep.
    pub async fn list_running(&self) -> Result<Vec<GoalLoop>> {
        let rows = sqlx::query(concat!(
            "SELECT ",
            goal_loop_cols!(),
            " FROM goal_loops WHERE status IN ('running','paused','blocked')"
        ))
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("list running goal loops"))?;
        rows.iter().map(row_to_loop).collect()
    }

    /// The detail with every iteration's heavy text bodies (`plan`,
    /// `context_in`, `context_out`) blanked EXCEPT the newest iteration's —
    /// the Loop page polls/refetches this per event, and 200 iterations of
    /// plans + digests were 2–4 MB per fetch (backlog B6 / SE-08). Older
    /// bodies are read one at a time via [`Self::get_iteration`].
    pub async fn get_detail_summary(&self, id: &Id) -> Result<GoalLoopDetail> {
        let loop_ = self.get(id).await?;
        let rows = sqlx::query(
            "SELECT id, loop_id, workspace_id, idx, status, agents_json, evaluation_json, \
                    tokens_input, tokens_output, cost_usd, started_at, finished_at, \
                    CASE WHEN idx = m.max_idx THEN plan ELSE '' END AS plan, \
                    CASE WHEN idx = m.max_idx THEN context_in ELSE '' END AS context_in, \
                    CASE WHEN idx = m.max_idx THEN context_out ELSE '' END AS context_out \
             FROM goal_loop_iterations, \
                  (SELECT MAX(idx) AS max_idx FROM goal_loop_iterations WHERE loop_id = ?) AS m \
             WHERE loop_id = ? ORDER BY idx",
        )
        .bind(id)
        .bind(id)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("goal loop iteration summaries"))?;
        let iterations = rows.iter().map(row_to_iter).collect::<Result<Vec<_>>>()?;
        Ok(GoalLoopDetail { loop_, iterations })
    }

    async fn iterations_for(&self, loop_id: &Id) -> Result<Vec<GoalLoopIteration>> {
        let rows = sqlx::query(concat!(
            "SELECT ",
            goal_loop_iter_cols!(),
            " FROM goal_loop_iterations WHERE loop_id = ? ORDER BY idx"
        ))
        .bind(loop_id)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("goal loop iterations"))?;
        rows.iter().map(row_to_iter).collect()
    }

    pub async fn get_iteration(&self, loop_id: &Id, idx: u32) -> Result<GoalLoopIteration> {
        let row = sqlx::query(concat!(
            "SELECT ",
            goal_loop_iter_cols!(),
            " FROM goal_loop_iterations WHERE loop_id = ? AND idx = ?"
        ))
        .bind(loop_id)
        .bind(idx as i64)
        .fetch_one(&self.pool)
        .await
        .map_err(dberr("goal loop iteration"))?;
        row_to_iter(&row)
    }

    // -- runtime writers (controller-only) --------------------------------

    fn touch(&self) -> String {
        fmt(Utc::now())
    }

    /// Set status + phase + the display pointers in one statement (the common
    /// per-transition write that precedes an emit).
    pub async fn update_runtime(
        &self,
        id: &Id,
        status: GoalLoopStatus,
        phase: GoalLoopPhase,
        current_iteration: u32,
        progress_pct: u32,
    ) -> Result<()> {
        sqlx::query(
            "UPDATE goal_loops SET status = ?, phase = ?, current_iteration = ?,
             progress_pct = ?, updated_at = ? WHERE id = ?",
        )
        .bind(status.as_str())
        .bind(phase.as_str())
        .bind(current_iteration as i64)
        .bind(progress_pct as i64)
        .bind(self.touch())
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("update goal-loop runtime"))?;
        Ok(())
    }

    /// `update_runtime` for the CONTROLLER's own progress writes: it applies
    /// only while the loop is still `running`. A pause/stop that lands after
    /// the controller's last stop check wrote `paused`; the controller's
    /// unconditional `running` write then flipped it back, leaving a loop that
    /// shows as running with no controller. Returns whether it applied.
    pub async fn update_running_runtime(
        &self,
        id: &Id,
        phase: GoalLoopPhase,
        current_iteration: u32,
        progress_pct: u32,
    ) -> Result<bool> {
        let res = sqlx::query(
            "UPDATE goal_loops SET phase = ?, current_iteration = ?, progress_pct = ?,
             updated_at = ? WHERE id = ? AND status = 'running'",
        )
        .bind(phase.as_str())
        .bind(current_iteration as i64)
        .bind(progress_pct as i64)
        .bind(self.touch())
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("update goal-loop runtime (running)"))?;
        Ok(res.rows_affected() == 1)
    }

    /// Just the phase (cheap, for phase-only transitions within an iteration).
    pub async fn set_phase(&self, id: &Id, phase: GoalLoopPhase) -> Result<()> {
        sqlx::query("UPDATE goal_loops SET phase = ?, updated_at = ? WHERE id = ?")
            .bind(phase.as_str())
            .bind(self.touch())
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("set goal-loop phase"))?;
        Ok(())
    }

    /// Atomically increment and return the immutable iteration counter.
    pub async fn bump_iterations_started(&self, id: &Id) -> Result<u32> {
        sqlx::query(
            "UPDATE goal_loops SET iterations_started = iterations_started + 1,
             updated_at = ? WHERE id = ?",
        )
        .bind(self.touch())
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("bump iterations_started"))?;
        let row = sqlx::query("SELECT iterations_started FROM goal_loops WHERE id = ?")
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .map_err(dberr("read iterations_started"))?;
        Ok(u32::try_from(row.get::<i64, _>("iterations_started")).unwrap_or(0))
    }

    pub async fn set_context_digest(&self, id: &Id, digest: &str) -> Result<()> {
        sqlx::query("UPDATE goal_loops SET context_digest = ?, updated_at = ? WHERE id = ?")
            .bind(digest)
            .bind(self.touch())
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("set context digest"))?;
        Ok(())
    }

    pub async fn set_branch(
        &self,
        id: &Id,
        branch: &str,
        worktree_path: &str,
        base_commit: &str,
    ) -> Result<()> {
        sqlx::query(
            "UPDATE goal_loops SET branch = ?, worktree_path = ?, base_commit = ?,
             updated_at = ? WHERE id = ?",
        )
        .bind(branch)
        .bind(worktree_path)
        .bind(base_commit)
        .bind(self.touch())
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("set goal-loop branch"))?;
        Ok(())
    }

    /// Pin a review-created draft to the exact commit that was reviewed.
    pub async fn set_review_base(&self, id: &Id, head: &str) -> Result<()> {
        sqlx::query("UPDATE goal_loops SET base_commit = ? WHERE id = ? AND status = 'draft'")
            .bind(head)
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("pin review goal base"))?;
        Ok(())
    }

    /// Persist one validated settings patch atomically, including on a storage
    /// error. Missing fields retain their current values.
    pub async fn update_settings(
        &self,
        id: &Id,
        name: Option<&str>,
        limits: Option<&GoalLoopLimits>,
        config: Option<&GoalLoopConfig>,
    ) -> Result<()> {
        let limits = limits
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| Error::Internal(format!("serialize limits: {e}")))?;
        let config = config
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| Error::Internal(format!("serialize config: {e}")))?;
        sqlx::query("UPDATE goal_loops SET name = COALESCE(?, name), limits_json = COALESCE(?, limits_json), config_json = COALESCE(?, config_json), updated_at = ? WHERE id = ?")
            .bind(name).bind(limits).bind(config).bind(self.touch()).bind(id)
            .execute(&self.pool).await.map_err(dberr("update goal-loop settings"))?;
        Ok(())
    }

    pub async fn set_limits(&self, id: &Id, limits: &GoalLoopLimits) -> Result<()> {
        let json = serde_json::to_string(limits)
            .map_err(|e| Error::Internal(format!("serialize limits: {e}")))?;
        sqlx::query("UPDATE goal_loops SET limits_json = ?, updated_at = ? WHERE id = ?")
            .bind(&json)
            .bind(self.touch())
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("set goal-loop limits"))?;
        Ok(())
    }

    /// Move a loop to a terminal/blocked state with a final summary/error,
    /// clearing the wall-clock anchor and setting `finished_at`. The open
    /// active window is banked in
    /// the same statement: `elapsed_secs += now - run_started_at` only while an
    /// anchor is still set. A Pause that landed first already banked the window
    /// and cleared the anchor, so the time is never counted twice.
    pub async fn finalize(
        &self,
        id: &Id,
        status: GoalLoopStatus,
        summary: Option<&str>,
        error: Option<&str>,
    ) -> Result<()> {
        let now = self.touch();
        sqlx::query(
            "UPDATE goal_loops SET status = ?, phase = 'done', summary = ?, error = ?,
             elapsed_secs = elapsed_secs + COALESCE(MAX(0, CAST(ROUND(
                 (julianday(?) - julianday(run_started_at)) * 86400) AS INTEGER)), 0),
             run_started_at = NULL, finished_at = ?, updated_at = ? WHERE id = ?",
        )
        .bind(status.as_str())
        .bind(summary)
        .bind(error)
        .bind(&now)
        .bind(&now)
        .bind(&now)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("finalize goal loop"))?;
        Ok(())
    }

    /// Pause a RUNNING loop in one conditional statement: flip the status, bank
    /// the open window, clear the anchor. A controller that finalized (or
    /// blocked) the loop first wins — the old read-then-write pause overwrote
    /// `succeeded`/`blocked` with `paused` and banked the window a second time
    /// on top of finalize's. Returns whether the pause applied.
    pub async fn pause_running(&self, id: &Id) -> Result<bool> {
        let now = self.touch();
        let res = sqlx::query(
            "UPDATE goal_loops SET status = 'paused',
             elapsed_secs = elapsed_secs + COALESCE(MAX(0, CAST(ROUND(
                 (julianday(?) - julianday(run_started_at)) * 86400) AS INTEGER)), 0),
             run_started_at = NULL, updated_at = ? WHERE id = ? AND status = 'running'",
        )
        .bind(&now)
        .bind(&now)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("pause goal loop"))?;
        Ok(res.rows_affected() > 0)
    }

    /// Move a loop into the Running state (start/resume): re-anchor the
    /// wall-clock window and clear any prior finish/error so a resumed loop
    /// isn't shown as finished. The controller takes over from here.
    ///
    /// A terminal row is left alone. `false` means a stop or a finish landed
    /// first, and the caller must not spawn a controller over it. Exhausted
    /// is the one resumable "finished" state: `goal_loop::start_loop` admits
    /// it only after a raised limit (or a fresh run window) leaves room, and
    /// refuses it with the limit to raise otherwise.
    pub async fn mark_running(&self, id: &Id, run_started_at: DateTime<Utc>) -> Result<bool> {
        let now = self.touch();
        let res = sqlx::query(
            "UPDATE goal_loops SET status = 'running', run_started_at = ?, finished_at = NULL,
             error = NULL, updated_at = ? WHERE id = ?
             AND status IN ('draft', 'running', 'paused', 'blocked', 'exhausted')",
        )
        .bind(fmt(run_started_at))
        .bind(&now)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("mark goal loop running"))?;
        Ok(res.rows_affected() > 0)
    }

    // -- iterations -------------------------------------------------------

    /// Create the iteration row, seeding `agents_json` with one `pending`
    /// placeholder per executor so later `set_iter_agent_at` calls (which use
    /// `json_replace`) have an existing index to target.
    pub async fn add_iteration(
        &self,
        loop_id: &Id,
        workspace_id: &Id,
        idx: u32,
        context_in: &str,
        executors: &[GoalLoopAgentCfg],
    ) -> Result<GoalLoopIteration> {
        let id = new_id();
        let now = fmt(Utc::now());
        let placeholders: Vec<LoopAgentState> = executors
            .iter()
            .map(|e| LoopAgentState {
                name: e.name.clone(),
                provider: e.provider.clone(),
                model: e.model.clone(),
                status: "pending".to_string(),
                note: String::new(),
                session_id: None,
                output_summary: None,
            })
            .collect();
        let agents_json = serde_json::to_string(&placeholders)
            .map_err(|e| Error::Internal(format!("serialize agents: {e}")))?;
        sqlx::query(
            "INSERT INTO goal_loop_iterations
             (id, loop_id, workspace_id, idx, status, agents_json, context_in, started_at)
             VALUES (?, ?, ?, ?, 'planning', ?, ?, ?)",
        )
        .bind(&id)
        .bind(loop_id)
        .bind(workspace_id)
        .bind(idx as i64)
        .bind(&agents_json)
        .bind(context_in)
        .bind(&now)
        .execute(&self.pool)
        .await
        .map_err(dberr("add goal-loop iteration"))?;
        self.get_iteration_by_id(&id).await
    }

    async fn get_iteration_by_id(&self, id: &Id) -> Result<GoalLoopIteration> {
        let row = sqlx::query(concat!(
            "SELECT ",
            goal_loop_iter_cols!(),
            " FROM goal_loop_iterations WHERE id = ?"
        ))
        .bind(id)
        .fetch_one(&self.pool)
        .await
        .map_err(dberr("goal loop iteration"))?;
        row_to_iter(&row)
    }

    pub async fn update_iteration_status(
        &self,
        iter_id: &Id,
        status: &str,
        finished: bool,
    ) -> Result<()> {
        let fin = if finished {
            Some(fmt(Utc::now()))
        } else {
            None
        };
        sqlx::query(
            "UPDATE goal_loop_iterations SET status = ?, finished_at = COALESCE(?, finished_at)
             WHERE id = ?",
        )
        .bind(status)
        .bind(fin)
        .bind(iter_id)
        .execute(&self.pool)
        .await
        .map_err(dberr("update iteration status"))?;
        Ok(())
    }

    /// Close every unfinished iteration of a paused or stopped loop as `stopped`.
    pub async fn stop_open_iterations(&self, loop_id: &Id) -> Result<()> {
        sqlx::query(
            "UPDATE goal_loop_iterations SET status = 'stopped', finished_at = COALESCE(finished_at, ?)
             WHERE loop_id = ? AND status NOT IN ('done','error','stopped')",
        )
        .bind(fmt(Utc::now()))
        .bind(loop_id)
        .execute(&self.pool)
        .await
        .map_err(dberr("stop open goal-loop iterations"))?;
        Ok(())
    }

    pub async fn set_iter_plan(&self, iter_id: &Id, plan: &str) -> Result<()> {
        sqlx::query("UPDATE goal_loop_iterations SET plan = ? WHERE id = ?")
            .bind(plan)
            .bind(iter_id)
            .execute(&self.pool)
            .await
            .map_err(dberr("set iteration plan"))?;
        Ok(())
    }

    /// Atomically replace one executor's live state (element `index` of
    /// `agents_json`) without clobbering siblings — see `ReviewsRepo::set_agent_at`.
    /// Requires the index to already exist (seeded by `add_iteration`).
    pub async fn set_iter_agent_at(
        &self,
        iter_id: &Id,
        index: usize,
        agent: &LoopAgentState,
    ) -> Result<()> {
        let elem = serde_json::to_string(agent)
            .map_err(|e| Error::Internal(format!("serialize agent: {e}")))?;
        let path = format!("$[{index}]");
        sqlx::query(
            "UPDATE goal_loop_iterations SET agents_json = json_replace(agents_json, ?, json(?))
             WHERE id = ?",
        )
        .bind(&path)
        .bind(&elem)
        .bind(iter_id)
        .execute(&self.pool)
        .await
        .map_err(dberr("set iteration agent"))?;
        Ok(())
    }

    pub async fn set_iter_evaluation(&self, iter_id: &Id, eval: &GoalLoopEvaluation) -> Result<()> {
        let json = serde_json::to_string(eval)
            .map_err(|e| Error::Internal(format!("serialize evaluation: {e}")))?;
        sqlx::query("UPDATE goal_loop_iterations SET evaluation_json = ? WHERE id = ?")
            .bind(&json)
            .bind(iter_id)
            .execute(&self.pool)
            .await
            .map_err(dberr("set iteration evaluation"))?;
        Ok(())
    }

    pub async fn set_iter_context_out(&self, iter_id: &Id, ctx: &str) -> Result<()> {
        sqlx::query("UPDATE goal_loop_iterations SET context_out = ? WHERE id = ?")
            .bind(ctx)
            .bind(iter_id)
            .execute(&self.pool)
            .await
            .map_err(dberr("set iteration context_out"))?;
        Ok(())
    }

    pub async fn set_ledger(&self, id: &Id, ledger: &GoalLoopLedger) -> Result<()> {
        let json = serde_json::to_string(ledger).map_err(|e| Error::Internal(e.to_string()))?;
        sqlx::query("UPDATE goal_loops SET ledger_json = ?, updated_at = ? WHERE id = ?")
            .bind(json)
            .bind(fmt(Utc::now()))
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("set goal ledger"))?;
        Ok(())
    }

    /// Serialize explicit human updates so two browser actions cannot overwrite
    /// each other's answers or evidence after both read the same detail payload.
    pub async fn edit_ledger<F>(&self, id: &Id, edit: F) -> Result<()>
    where
        F: FnOnce(&mut GoalLoopLedger) -> Result<()>,
    {
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(dberr("lock goal ledger"))?;
        let raw: String = sqlx::query_scalar("SELECT ledger_json FROM goal_loops WHERE id = ?")
            .bind(id)
            .fetch_one(&mut *tx)
            .await
            .map_err(dberr("read goal ledger"))?;
        let mut ledger: GoalLoopLedger =
            serde_json::from_str(&raw).map_err(|e| Error::Internal(e.to_string()))?;
        edit(&mut ledger)?;
        let json = serde_json::to_string(&ledger).map_err(|e| Error::Internal(e.to_string()))?;
        sqlx::query("UPDATE goal_loops SET ledger_json = ?, updated_at = ? WHERE id = ?")
            .bind(json)
            .bind(fmt(Utc::now()))
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(dberr("edit goal ledger"))?;
        tx.commit().await.map_err(dberr("commit goal ledger"))?;
        Ok(())
    }

    /// Append a role after the executor slots without moving their stable indices.
    pub async fn append_iter_agent(&self, iter_id: &Id, agent: &LoopAgentState) -> Result<usize> {
        let json = serde_json::to_string(agent).map_err(|e| Error::Internal(e.to_string()))?;
        let row = sqlx::query("UPDATE goal_loop_iterations SET agents_json = json_insert(agents_json, '$[#]', json(?)) WHERE id = ? RETURNING json_array_length(agents_json) AS n")
            .bind(json).bind(iter_id).fetch_one(&self.pool).await.map_err(dberr("append goal role"))?;
        Ok(usize::try_from(row.get::<i64, _>("n"))
            .unwrap_or(0)
            .saturating_sub(1))
    }

    pub async fn delete(&self, id: &Id) -> Result<()> {
        sqlx::query("DELETE FROM goal_loop_iterations WHERE loop_id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("delete goal-loop iterations"))?;
        sqlx::query("DELETE FROM goal_loops WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("delete goal loop"))?;
        Ok(())
    }

    /// Boot sweep: a loop's controller dies with the daemon, so any row left in
    /// `running`/`paused`/`blocked` is orphaned. Pause active work, retain blocked
    /// questions, mark incomplete iterations interrupted, and return the rows
    /// so the caller can release sessions without removing working files.
    ///
    /// A loop the USER paused (`paused` with no open run window) had no live
    /// controller to lose: it is left untouched, so a restart never re-stamps
    /// it "interrupted"/finished (S3-13). Each loop's elapsed banking, row
    /// flip and iteration sweep commit together in one transaction.
    pub async fn fail_running(&self, error: &str) -> Result<Vec<GoalLoop>> {
        let rows = sqlx::query(concat!(
            "SELECT ",
            goal_loop_cols!(),
            " FROM goal_loops \
             WHERE status = 'running' OR (status = 'paused' AND run_started_at IS NOT NULL)"
        ))
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("list interrupted goal loops"))?;
        let loops: Vec<GoalLoop> = rows.iter().map(row_to_loop).collect::<Result<_>>()?;
        if loops.is_empty() {
            return Ok(loops);
        }
        let now_dt = Utc::now();
        let now = fmt(now_dt);
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(dberr("begin goal-loop boot sweep"))?;
        for l in &loops {
            let elapsed = l
                .run_started_at
                .map(|started| interrupted_window_secs(started, l.updated_at, now_dt))
                .unwrap_or(0);
            sqlx::query(
                "UPDATE goal_loops SET status = 'paused', error = ?,
                 elapsed_secs = elapsed_secs + ?, run_started_at = NULL,
                 finished_at = ?, updated_at = ? WHERE id = ?",
            )
            .bind(error)
            .bind(elapsed as i64)
            .bind(&now)
            .bind(&now)
            .bind(&l.id)
            .execute(&mut *tx)
            .await
            .map_err(dberr("fail running goal loop"))?;
        }
        // Batch iteration status updates across all interrupted loops (chunks of 400).
        for chunk in loops.chunks(400) {
            let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                "UPDATE goal_loop_iterations SET status = 'error', finished_at = COALESCE(finished_at, ",
            );
            qb.push_bind(&now);
            qb.push(") WHERE status NOT IN ('done','error','stopped') AND loop_id IN (");
            let mut sep = qb.separated(", ");
            for l in chunk {
                sep.push_bind(&l.id);
            }
            qb.push(")");
            qb.build()
                .execute(&mut *tx)
                .await
                .map_err(dberr("fail running goal-loop iterations"))?;
        }
        tx.commit()
            .await
            .map_err(dberr("commit goal-loop boot sweep"))?;
        Ok(loops)
    }
}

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

    fn new_loop() -> NewGoalLoop {
        NewGoalLoop {
            workspace_id: "ws1".into(),
            name: "Test goal".into(),
            repo_path: "/tmp/repo".into(),
            definition: GoalLoopDefinition {
                title: "Make it stream".into(),
                summary: String::new(),
                objectives: vec![],
                acceptance_criteria: vec![],
                constraints: vec![],
                out_of_scope: vec![],
                success_signal: String::new(),
            },
            limits: GoalLoopLimits::default(),
            config: GoalLoopConfig::default(),
            created_by: "u1".into(),
        }
    }

    #[tokio::test]
    async fn mark_running_does_not_revive_a_stopped_loop() {
        let repo = GoalLoopsRepo::new(mem_pool().await);
        let goal = repo.create(new_loop()).await.unwrap();
        repo.finalize(
            &goal.id,
            GoalLoopStatus::Stopped,
            Some("stopped by user"),
            None,
        )
        .await
        .unwrap();
        assert!(!repo.mark_running(&goal.id, Utc::now()).await.unwrap());
        let after = repo.get(&goal.id).await.unwrap();
        assert_eq!(after.status, GoalLoopStatus::Stopped);
        assert_eq!(after.summary.as_deref(), Some("stopped by user"));
    }

    #[tokio::test]
    async fn recovery_retry_continuation_survives_ledger_edits_and_restart() {
        let repo = GoalLoopsRepo::new(mem_pool().await);
        let goal = repo.create(new_loop()).await.unwrap();
        let ledger: GoalLoopLedger = serde_json::from_value(serde_json::json!({
            "resume_evaluation_iteration": 1
        }))
        .unwrap();
        repo.set_ledger(&goal.id, &ledger).await.unwrap();
        repo.edit_ledger(&goal.id, |ledger| {
            ledger.next_action = "Evaluate retried work".into();
            Ok(())
        })
        .await
        .unwrap();
        assert!(repo.mark_running(&goal.id, Utc::now()).await.unwrap());
        repo.fail_running("restart").await.unwrap();
        let recovered = repo.get(&goal.id).await.unwrap();
        assert_eq!(recovered.status, GoalLoopStatus::Paused);
        assert_eq!(
            serde_json::to_value(recovered.ledger).unwrap()["resume_evaluation_iteration"],
            1
        );
    }

    /// B6: the summary detail blanks older iterations' bodies (the newest
    /// keeps them), and one iteration reads back in full.
    #[tokio::test]
    async fn summary_detail_keeps_only_the_newest_bodies() {
        let repo = GoalLoopsRepo::new(mem_pool().await);
        let l = repo.create(new_loop()).await.unwrap();
        let execs = l.config.executors.clone();
        for idx in 1..=3u32 {
            let it = repo
                .add_iteration(&l.id, &l.workspace_id, idx, &format!("in{idx}"), &execs)
                .await
                .unwrap();
            repo.set_iter_plan(&it.id, &format!("plan{idx}"))
                .await
                .unwrap();
            repo.set_iter_context_out(&it.id, &format!("out{idx}"))
                .await
                .unwrap();
        }
        let sum = repo.get_detail_summary(&l.id).await.unwrap();
        assert_eq!(
            sum.iterations.iter().map(|i| i.idx).collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
        for it in &sum.iterations[..2] {
            assert!(it.plan.is_empty() && it.context_in.is_empty() && it.context_out.is_empty());
            assert_eq!(it.agents.len(), execs.len(), "summaries keep agents");
        }
        let newest = &sum.iterations[2];
        assert_eq!(
            (newest.plan.as_str(), newest.context_out.as_str()),
            ("plan3", "out3")
        );
        let one = repo.get_iteration(&l.id, 1).await.unwrap();
        assert_eq!(
            (one.plan.as_str(), one.context_in.as_str()),
            ("plan1", "in1")
        );
        // An empty loop summarises to no iterations.
        let empty = repo.create(new_loop()).await.unwrap();
        assert!(repo
            .get_detail_summary(&empty.id)
            .await
            .unwrap()
            .iterations
            .is_empty());
    }

    #[tokio::test]
    async fn create_get_and_iterations_roundtrip() {
        let pool = mem_pool().await;
        let repo = GoalLoopsRepo::new(pool.clone());

        let l = repo.create(new_loop()).await.unwrap();
        assert_eq!(l.status, GoalLoopStatus::Draft);
        assert_eq!(l.iterations_started, 0);

        // Gate counter increments immutably.
        let n = repo.bump_iterations_started(&l.id).await.unwrap();
        assert_eq!(n, 1);

        // Seed an iteration with one executor placeholder, then flip it live.
        let execs = l.config.executors.clone();
        let it = repo
            .add_iteration(&l.id, &l.workspace_id, 1, "", &execs)
            .await
            .unwrap();
        assert_eq!(it.agents.len(), 1);
        assert_eq!(it.agents[0].status, "pending");

        let mut a0 = it.agents[0].clone();
        a0.status = "running".into();
        a0.session_id = Some("s0".into());
        repo.set_iter_agent_at(&it.id, 0, &a0).await.unwrap();

        let detail = repo.get_detail(&l.id).await.unwrap();
        assert_eq!(detail.iterations.len(), 1);
        assert_eq!(detail.iterations[0].agents[0].status, "running");
        assert_eq!(
            detail.iterations[0].agents[0].session_id.as_deref(),
            Some("s0")
        );
    }

    #[tokio::test]
    async fn ledger_and_role_slots_survive_reload_without_moving_executors() {
        let repo = GoalLoopsRepo::new(mem_pool().await);
        let l = repo.create(new_loop()).await.unwrap();
        let mut ledger = l.ledger.clone();
        ledger.questions.push(otto_core::domain::GoalQuestion {
            id: "q".into(),
            question: "Which option?".into(),
            answer: Some("existing one".into()),
            answered_by: Some("user".into()),
            answered_at: Some(Utc::now()),
        });
        repo.set_ledger(&l.id, &ledger).await.unwrap();
        let it = repo
            .add_iteration(&l.id, &l.workspace_id, 1, "", &l.config.executors)
            .await
            .unwrap();
        let mut role = it.agents[0].clone();
        role.name = "Planner".into();
        role.session_id = Some("role-sid".into());
        let index = repo.append_iter_agent(&it.id, &role).await.unwrap();
        assert_eq!(index, 1);
        let detail = repo.get_detail(&l.id).await.unwrap();
        assert_eq!(
            detail.loop_.ledger.questions[0].answered_by.as_deref(),
            Some("user")
        );
        assert_eq!(detail.iterations[0].agents[0].name, "Executor");
        assert_eq!(
            detail.iterations[0].agents[1].session_id.as_deref(),
            Some("role-sid")
        );
        repo.update_runtime(&l.id, GoalLoopStatus::Blocked, GoalLoopPhase::Done, 1, 50)
            .await
            .unwrap();
        repo.fail_running("restart").await.unwrap();
        assert_eq!(
            repo.get(&l.id).await.unwrap().status,
            GoalLoopStatus::Blocked
        );
        assert_eq!(repo.get(&l.id).await.unwrap().ledger.questions.len(), 1);
    }

    #[tokio::test]
    async fn stop_open_iterations_closes_only_unfinished_ones() {
        let pool = mem_pool().await;
        let repo = GoalLoopsRepo::new(pool.clone());
        let l = repo.create(new_loop()).await.unwrap();
        let execs = l.config.executors.clone();
        let done = repo
            .add_iteration(&l.id, &l.workspace_id, 1, "", &execs)
            .await
            .unwrap();
        repo.update_iteration_status(&done.id, "done", true)
            .await
            .unwrap();
        let live = repo
            .add_iteration(&l.id, &l.workspace_id, 2, "", &execs)
            .await
            .unwrap();
        repo.update_iteration_status(&live.id, "executing", false)
            .await
            .unwrap();
        repo.stop_open_iterations(&l.id).await.unwrap();
        let its = repo.get_detail(&l.id).await.unwrap().iterations;
        let status = |id: &Id| its.iter().find(|i| &i.id == id).unwrap().status.clone();
        assert_eq!(status(&done.id), "done");
        assert_eq!(status(&live.id), "stopped");
    }

    #[tokio::test]
    async fn fail_running_returns_and_flips_rows() {
        let pool = mem_pool().await;
        let repo = GoalLoopsRepo::new(pool.clone());
        let l = repo.create(new_loop()).await.unwrap();
        repo.update_runtime(
            &l.id,
            GoalLoopStatus::Running,
            GoalLoopPhase::Planning,
            1,
            0,
        )
        .await
        .unwrap();

        let failed = repo.fail_running("interrupted").await.unwrap();
        assert_eq!(failed.len(), 1);
        let after = repo.get(&l.id).await.unwrap();
        assert_eq!(after.status, GoalLoopStatus::Paused);
        assert_eq!(after.error.as_deref(), Some("interrupted"));
    }

    /// S3-13: a loop the user paused deliberately survives a restart as-is —
    /// no "interrupted" error, no finish stamp — and a second restart doesn't
    /// re-stamp a loop the first sweep already paused.
    #[tokio::test]
    async fn fail_running_leaves_user_paused_loops_alone() {
        let pool = mem_pool().await;
        let repo = GoalLoopsRepo::new(pool.clone());
        let l = repo.create(new_loop()).await.unwrap();
        repo.mark_running(&l.id, Utc::now()).await.unwrap();
        assert!(repo.pause_running(&l.id).await.unwrap());
        let before = repo.get(&l.id).await.unwrap();
        assert!(repo.fail_running("interrupted").await.unwrap().is_empty());
        let after = repo.get(&l.id).await.unwrap();
        assert_eq!(after.status, GoalLoopStatus::Paused);
        assert_eq!(after.error, None);
        assert_eq!(after.finished_at, None);
        assert_eq!(after.elapsed_secs, before.elapsed_secs);

        // A running loop is swept once; the next boot leaves it alone.
        let r = repo.create(new_loop()).await.unwrap();
        repo.mark_running(&r.id, Utc::now()).await.unwrap();
        assert_eq!(repo.fail_running("interrupted").await.unwrap().len(), 1);
        let first = repo.get(&r.id).await.unwrap();
        assert!(repo
            .fail_running("interrupted again")
            .await
            .unwrap()
            .is_empty());
        let second = repo.get(&r.id).await.unwrap();
        assert_eq!(second.error.as_deref(), Some("interrupted"));
        assert_eq!(second.finished_at, first.finished_at);
    }

    /// F4: a daemon death charges the active window only up to the controller's
    /// last sign of life, never the downtime that followed.
    #[test]
    fn interrupted_window_stops_at_the_last_sign_of_life() {
        let t = |h: i64| Utc::now() - chrono::Duration::hours(h);
        // Started 12h ago, last write 10h ago, daemon back now → 2h, not 12h.
        let secs = interrupted_window_secs(t(12), t(10), Utc::now());
        assert!((7190..=7210).contains(&secs), "{secs}");
        // A touch older than the start (clock skew) never goes negative.
        assert_eq!(interrupted_window_secs(t(1), t(2), Utc::now()), 0);
    }

    /// F10: the controller's progress write never flips a paused loop back to
    /// running.
    #[tokio::test]
    async fn controller_runtime_write_needs_a_running_loop() {
        let pool = mem_pool().await;
        let repo = GoalLoopsRepo::new(pool.clone());
        let l = repo.create(new_loop()).await.unwrap();
        repo.update_runtime(
            &l.id,
            GoalLoopStatus::Running,
            GoalLoopPhase::Planning,
            1,
            0,
        )
        .await
        .unwrap();
        assert!(repo
            .update_running_runtime(&l.id, GoalLoopPhase::Evaluating, 1, 40)
            .await
            .unwrap());
        assert_eq!(repo.get(&l.id).await.unwrap().progress_pct, 40);
        repo.update_runtime(
            &l.id,
            GoalLoopStatus::Paused,
            GoalLoopPhase::Evaluating,
            1,
            40,
        )
        .await
        .unwrap();
        assert!(!repo
            .update_running_runtime(&l.id, GoalLoopPhase::Digesting, 1, 40)
            .await
            .unwrap());
        let after = repo.get(&l.id).await.unwrap();
        assert_eq!(after.status, GoalLoopStatus::Paused);
        assert_eq!(after.phase, GoalLoopPhase::Evaluating);
    }

    /// Finding 5: Pause after the controller finalized must not overwrite the
    /// terminal status nor bank the window a second time; Pause then finalize
    /// banks it exactly once.
    #[tokio::test]
    async fn pause_never_overwrites_finalize_or_double_banks() {
        let repo = GoalLoopsRepo::new(mem_pool().await);
        let started = Utc::now() - chrono::Duration::seconds(100);

        let a = repo.create(new_loop()).await.unwrap();
        repo.mark_running(&a.id, started).await.unwrap();
        repo.finalize(&a.id, GoalLoopStatus::Succeeded, Some("ok"), None)
            .await
            .unwrap();
        assert!(
            !repo.pause_running(&a.id).await.unwrap(),
            "late pause is a no-op"
        );
        let a = repo.get(&a.id).await.unwrap();
        assert_eq!(a.status, GoalLoopStatus::Succeeded);
        assert!(
            (99..=102).contains(&a.elapsed_secs),
            "banked once: {}",
            a.elapsed_secs
        );
        assert!(a.run_started_at.is_none());

        let b = repo.create(new_loop()).await.unwrap();
        repo.mark_running(&b.id, started).await.unwrap();
        assert!(repo.pause_running(&b.id).await.unwrap());
        repo.finalize(&b.id, GoalLoopStatus::Blocked, Some("q"), None)
            .await
            .unwrap();
        let b = repo.get(&b.id).await.unwrap();
        assert_eq!(b.status, GoalLoopStatus::Blocked);
        assert!(
            (99..=102).contains(&b.elapsed_secs),
            "banked once: {}",
            b.elapsed_secs
        );
    }

    /// Extend & resume: an Exhausted row can be marked Running again (the
    /// engine admits it only after its limits leave room); a stopped or
    /// succeeded one still cannot.
    #[tokio::test]
    async fn mark_running_resumes_exhausted_but_not_finished_loops() {
        let pool = mem_pool().await;
        let repo = GoalLoopsRepo::new(pool.clone());
        let l = repo.create(new_loop()).await.unwrap();
        repo.mark_running(&l.id, Utc::now()).await.unwrap();
        repo.finalize(
            &l.id,
            GoalLoopStatus::Exhausted,
            Some("time cap reached"),
            None,
        )
        .await
        .unwrap();
        assert!(repo.mark_running(&l.id, Utc::now()).await.unwrap());
        let after = repo.get(&l.id).await.unwrap();
        assert_eq!(after.status, GoalLoopStatus::Running);
        assert_eq!(after.finished_at, None);
        assert!(after.run_started_at.is_some());
        for terminal in [GoalLoopStatus::Stopped, GoalLoopStatus::Succeeded] {
            repo.finalize(&l.id, terminal, None, None).await.unwrap();
            assert!(!repo.mark_running(&l.id, Utc::now()).await.unwrap());
            assert_eq!(repo.get(&l.id).await.unwrap().status, terminal);
        }
    }

    /// A Blocked loop had no controller to lose: a restart keeps its own
    /// error and block time instead of re-stamping them every boot.
    #[tokio::test]
    async fn restart_sweep_keeps_a_blocked_loops_error_and_finish_time() {
        let pool = mem_pool().await;
        let repo = GoalLoopsRepo::new(pool.clone());
        let l = repo.create(new_loop()).await.unwrap();
        repo.mark_running(&l.id, Utc::now()).await.unwrap();
        repo.finalize(&l.id, GoalLoopStatus::Blocked, Some("q"), Some("own error"))
            .await
            .unwrap();
        let before = repo.get(&l.id).await.unwrap();
        assert!(repo.fail_running("restart").await.unwrap().is_empty());
        let after = repo.get(&l.id).await.unwrap();
        assert_eq!(after.updated_at, before.updated_at);
        assert_eq!(after.status, GoalLoopStatus::Blocked);
        assert_eq!(after.error.as_deref(), Some("own error"));
        assert_eq!(after.finished_at, before.finished_at);
    }
}
