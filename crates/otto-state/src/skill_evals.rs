//! Persistence for Skills Evaluator runs and their iterations.
//!
//! A run (`skill_evals`) owns one or more iterations (`skill_eval_iterations`).
//! Each iteration's per-validation live agent state lives in its `agents_json`
//! column and is updated one array index at a time via `set_iter_agent_at`
//! (mirrors [`crate::reviews::ReviewsRepo::set_agent_at`]) so concurrent
//! validators never clobber each other's rows.

use crate::DbPool;
use chrono::Utc;
use otto_core::domain::{
    EvalIteration, EvalScore, EvalValidationState, SkillEval, SkillEvalStatus,
};
use otto_core::{new_id, Error, Id, Result};
use sqlx::Row;

use crate::convert::{dberr, fmt, ts};

/// A run's list row (`GET …/skill-evaluations?summary=1`): the headline columns
/// of [`SkillEval`] (incl. its one-paragraph `summary`) without `iterations`
/// or `config`, plus the iteration count. Field names match `SkillEval` so the UI can treat a full
/// run as a summary.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SkillEvalSummary {
    pub id: Id,
    pub workspace_id: Id,
    pub source_skill: String,
    pub task: String,
    pub impl_cli: String,
    pub target_iterations: u32,
    pub status: SkillEvalStatus,
    pub error: Option<String>,
    pub summary: String,
    pub best_iteration: Option<u32>,
    pub best_score: Option<f64>,
    pub mode: String,
    pub golden_task_id: Option<String>,
    pub matrix_id: Option<String>,
    pub dim_provider: Option<String>,
    pub dim_skill: Option<String>,
    pub dim_prompt: Option<String>,
    pub composite_score: Option<f64>,
    pub promoted: bool,
    pub iteration_count: u32,
    pub created_at: chrono::DateTime<Utc>,
}

/// One keyset page of [`SkillEvalSummary`] rows, newest first.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SkillEvalSummaryPage {
    pub items: Vec<SkillEvalSummary>,
    /// Pass back as `cursor` for the next (older) page; `None` on the last one.
    pub next_cursor: Option<String>,
}

#[derive(Clone)]
pub struct SkillEvalsRepo {
    pool: DbPool,
}

// ---------------------------------------------------------------------------
// Row mappers
// ---------------------------------------------------------------------------

fn row_to_iteration(r: &sqlx::sqlite::SqliteRow) -> Result<EvalIteration> {
    let agents_raw: String = r.try_get("agents_json").unwrap_or_default();
    let agents: Vec<EvalValidationState> = serde_json::from_str(&agents_raw).unwrap_or_default();
    let base_iter: Option<i64> = r.get("base_iter");
    let scoring: Option<EvalScore> = r
        .try_get::<Option<String>, _>("scoring_json")
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str(&s).ok());
    let human_rating: Option<u8> = r
        .try_get::<Option<i64>, _>("human_rating")
        .ok()
        .flatten()
        .map(|v| v.clamp(0, 5) as u8);
    Ok(EvalIteration {
        id: r.get("id"),
        eval_id: r.get("eval_id"),
        iter: u32::try_from(r.get::<i64, _>("iter")).unwrap_or(0),
        base_iter: base_iter.and_then(|v| u32::try_from(v).ok()),
        skill_name: r.get("skill_name"),
        skill_before: r.get("skill_before"),
        skill_after: r.get("skill_after"),
        impl_provider: r.get("impl_provider"),
        impl_session_id: r.get("impl_session_id"),
        impl_summary: r.get("impl_summary"),
        worktree_path: r.get("worktree_path"),
        status: r.get("status"),
        note: r.get("note"),
        score: r.get("score"),
        agents,
        improvement_summary: r.get("improvement_summary"),
        skill_diff: r.get("skill_diff"),
        scoring,
        human_rating,
        human_note: r.try_get("human_note").unwrap_or_default(),
        human_rater: r.try_get("human_rater").unwrap_or_default(),
        created_at: ts(&r.get::<String, _>("created_at"))?,
    })
}

fn row_to_eval(r: &sqlx::sqlite::SqliteRow, iterations: Vec<EvalIteration>) -> Result<SkillEval> {
    let best_iter: Option<i64> = r.get("best_iteration");
    let config_raw: String = r.try_get("config_json").unwrap_or_default();
    let config: serde_json::Value =
        serde_json::from_str(&config_raw).unwrap_or(serde_json::Value::Null);
    Ok(SkillEval {
        id: r.get("id"),
        workspace_id: r.get("workspace_id"),
        source_skill: r.get("source_skill"),
        task: r.get("task"),
        impl_cli: r.get("impl_cli"),
        target_iterations: u32::try_from(r.get::<i64, _>("target_iterations")).unwrap_or(0),
        status: SkillEvalStatus::parse(&r.get::<String, _>("status"))
            .ok_or_else(|| Error::Internal("bad skill eval status".into()))?,
        error: r.get("error"),
        summary: r.get("summary"),
        best_iteration: best_iter.and_then(|v| u32::try_from(v).ok()),
        best_score: r.get("best_score"),
        iterations,
        config,
        mode: r.try_get("mode").unwrap_or_else(|_| "generate".into()),
        golden_task_id: r.try_get("golden_task_id").ok().flatten(),
        matrix_id: r.try_get("matrix_id").ok().flatten(),
        dim_provider: r.try_get("dim_provider").ok().flatten(),
        dim_skill: r.try_get("dim_skill").ok().flatten(),
        dim_prompt: r.try_get("dim_prompt").ok().flatten(),
        composite_score: r.try_get("composite_score").ok().flatten(),
        promoted: r
            .try_get::<i64, _>("promoted")
            .map(|v| v != 0)
            .unwrap_or(false),
        promoted_at: r.try_get("promoted_at").ok().flatten(),
        promoted_by: r.try_get("promoted_by").ok().flatten(),
        created_at: ts(&r.get::<String, _>("created_at"))?,
    })
}

// ---------------------------------------------------------------------------
// Repository
// ---------------------------------------------------------------------------

impl SkillEvalsRepo {
    pub fn new(pool: impl Into<DbPool>) -> Self {
        let pool: DbPool = pool.into();
        Self { pool }
    }

    /// Create a new generate-mode run in status "running".
    #[allow(clippy::too_many_arguments)]
    pub async fn create_eval(
        &self,
        workspace_id: &Id,
        source_skill: &str,
        task: &str,
        impl_cli: &str,
        target_iterations: u32,
        config: &serde_json::Value,
    ) -> Result<SkillEval> {
        self.create_eval_ex(
            workspace_id,
            source_skill,
            task,
            impl_cli,
            target_iterations,
            config,
            "generate",
            None,
            None,
            None,
        )
        .await
    }

    /// Create a run with full eval-lab metadata (mode, golden link, matrix cell
    /// dimensions). `dims` is `(provider, skill, prompt)` for a matrix cell.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_eval_ex(
        &self,
        workspace_id: &Id,
        source_skill: &str,
        task: &str,
        impl_cli: &str,
        target_iterations: u32,
        config: &serde_json::Value,
        mode: &str,
        golden_task_id: Option<&str>,
        matrix_id: Option<&str>,
        dims: Option<(&str, &str, &str)>,
    ) -> Result<SkillEval> {
        let id = new_id();
        let now = fmt(Utc::now());
        let config_json = serde_json::to_string(config).unwrap_or_else(|_| "{}".to_string());
        let (dp, ds, dpr) = match dims {
            Some((p, s, pr)) => (Some(p), Some(s), Some(pr)),
            None => (None, None, None),
        };
        sqlx::query(
            "INSERT INTO skill_evals
                (id, workspace_id, source_skill, task, impl_cli, target_iterations, status,
                 config_json, mode, golden_task_id, matrix_id, dim_provider, dim_skill, dim_prompt, created_at)
             VALUES (?, ?, ?, ?, ?, ?, 'running', ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(workspace_id)
        .bind(source_skill)
        .bind(task)
        .bind(impl_cli)
        .bind(target_iterations as i64)
        .bind(&config_json)
        .bind(mode)
        .bind(golden_task_id)
        .bind(matrix_id)
        .bind(dp)
        .bind(ds)
        .bind(dpr)
        .bind(&now)
        .execute(&self.pool)
        .await
        .map_err(dberr("create skill eval"))?;
        self.get_eval(&id).await
    }

    /// Delete a run and its iterations (used by the UI's "delete run").
    pub async fn delete(&self, id: &Id) -> Result<()> {
        // Explicit child delete first (independent of the foreign_keys pragma).
        sqlx::query("DELETE FROM skill_eval_iterations WHERE eval_id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("delete skill eval iterations"))?;
        sqlx::query("DELETE FROM skill_evals WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("delete skill eval"))?;
        Ok(())
    }

    /// Cancel a RUNNING eval; `false` when it had already settled. The
    /// unconditional status write it replaces turned an eval that finished
    /// while the user confirmed "Stop run…" from `done` into `cancelled` —
    /// unpromotable and unretryable for good.
    pub async fn cancel_running(&self, id: &Id, error: &str) -> Result<bool> {
        let changed = sqlx::query(
            "UPDATE skill_evals SET status = 'cancelled', error = ? WHERE id = ? AND status = 'running'",
        )
        .bind(error)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("cancel skill eval"))?
        .rows_affected();
        Ok(changed == 1)
    }

    /// Update the run's status (and optional error).
    pub async fn set_status(
        &self,
        id: &Id,
        status: SkillEvalStatus,
        error: Option<&str>,
    ) -> Result<()> {
        sqlx::query("UPDATE skill_evals SET status = ?, error = ? WHERE id = ?")
            .bind(status.as_str())
            .bind(error)
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("set skill eval status"))?;
        Ok(())
    }

    /// Worker completion must never resurrect a cancelled/deleted run.
    pub async fn finish_running(
        &self,
        id: &Id,
        status: SkillEvalStatus,
        error: Option<&str>,
    ) -> Result<bool> {
        let row = sqlx::query(
            "UPDATE skill_evals SET status = ?, error = ? WHERE id = ? AND status = 'running'",
        )
        .bind(status.as_str())
        .bind(error)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("finish skill eval"))?;
        Ok(row.rows_affected() == 1)
    }

    /// Atomically admit a validation retry and invalidate publication scores.
    /// Command/diff signals stay in a pending snapshot so retrying after daemon
    /// recovery does not forget them. The server owns a per-eval retry lease
    /// until completion; cancellation is persisted before it signals that lease.
    pub async fn begin_validation_retry(
        &self,
        eval_id: &Id,
        iter_id: &Id,
        index: usize,
        agent: &EvalValidationState,
    ) -> Result<bool> {
        let elem = serde_json::to_string(agent)
            .map_err(|e| Error::Internal(format!("serialize retry agent: {e}")))?;
        let path = format!("$[{index}]");
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(dberr("begin validation retry"))?;
        let row = sqlx::query("UPDATE skill_evals SET status = 'running', error = NULL, composite_score = NULL, best_score = NULL, best_iteration = NULL WHERE id = ? AND status IN ('done', 'error') AND EXISTS (SELECT 1 FROM skill_eval_iterations WHERE id = ? AND eval_id = ? AND json_type(agents_json, ?) = 'object')")
            .bind(eval_id).bind(iter_id).bind(eval_id).bind(&path).execute(&mut *tx).await.map_err(dberr("admit validation retry"))?;
        if row.rows_affected() == 0 {
            return Ok(false);
        }
        sqlx::query("UPDATE skill_eval_iterations SET agents_json = json_replace(agents_json, ?, json(?)), scoring_json = json_set(scoring_json, '$.proof_status', 'pending', '$.done_score', 0), score = 0, status = 'validating' WHERE id = ? AND eval_id = ?")
            .bind(path).bind(elem).bind(iter_id).bind(eval_id).execute(&mut *tx).await.map_err(dberr("invalidate retried score"))?;
        tx.commit()
            .await
            .map_err(dberr("commit validation retry"))?;
        Ok(true)
    }

    /// Record the final summary and the winning iteration.
    pub async fn set_summary(
        &self,
        id: &Id,
        summary: &str,
        best_iteration: Option<u32>,
        best_score: Option<f64>,
    ) -> Result<()> {
        sqlx::query(
            "UPDATE skill_evals SET summary = ?, best_iteration = ?, best_score = ? WHERE id = ?",
        )
        .bind(summary)
        .bind(best_iteration.map(|v| v as i64))
        .bind(best_score)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("set skill eval summary"))?;
        Ok(())
    }

    /// Keep all headline fields coherent when finalizing the run summary.
    pub async fn set_scored_summary(
        &self,
        id: &Id,
        summary: &str,
        best_iteration: u32,
        best_score: f64,
        composite: Option<f64>,
    ) -> Result<()> {
        sqlx::query("UPDATE skill_evals SET summary = ?, best_iteration = ?, best_score = ?, composite_score = ? WHERE id = ?")
            .bind(summary).bind(i64::from(best_iteration)).bind(best_score).bind(composite).bind(id)
            .execute(&self.pool).await.map_err(dberr("set scored summary"))?;
        Ok(())
    }

    /// Fail every run still marked `running` (daemon-startup recovery): the
    /// background task dies with the process, so an orphaned row would poll
    /// forever in the UI. Its in-flight CHILDREN are failed with it (LJ-06):
    /// an iteration still `pending|implementing|improving|validating` and any
    /// validation agent still `pending|running|waiting` become `error` with
    /// the same message, so nothing under an `error` eval stays "running" and
    /// finished iterations/agents keep their results for a targeted Retry.
    /// Returns the number of eval rows updated.
    pub async fn fail_running(&self, error: &str) -> Result<u64> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(dberr("begin fail running skill evals"))?;
        let children = sqlx::query(
            "SELECT i.id, i.status, i.agents_json FROM skill_eval_iterations i \
             JOIN skill_evals e ON e.id = i.eval_id WHERE e.status = 'running'",
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(dberr("load orphaned skill eval iterations"))?;
        for row in children {
            let id: String = row.get("id");
            let status: String = row.get("status");
            let agents_json: String = row.get("agents_json");
            let (status, agents) = fail_orphaned_iteration(&status, &agents_json, error);
            sqlx::query(
                "UPDATE skill_eval_iterations SET status = ?, agents_json = ?, \
                 note = CASE WHEN ? = 'error' AND status <> 'error' THEN ? ELSE note END \
                 WHERE id = ?",
            )
            .bind(&status)
            .bind(agents)
            .bind(&status)
            .bind(error)
            .bind(&id)
            .execute(&mut *tx)
            .await
            .map_err(dberr("fail orphaned skill eval iteration"))?;
        }
        let res = sqlx::query(
            "UPDATE skill_evals SET status = 'error', error = ? WHERE status = 'running'",
        )
        .bind(error)
        .execute(&mut *tx)
        .await
        .map_err(dberr("fail running skill evals"))?;
        tx.commit()
            .await
            .map_err(dberr("commit fail running skill evals"))?;
        Ok(res.rows_affected())
    }

    /// Insert a new pending iteration with the given seeded validation agents.
    #[allow(clippy::too_many_arguments)]
    pub async fn add_iteration(
        &self,
        eval_id: &Id,
        iter: u32,
        base_iter: Option<u32>,
        skill_name: &str,
        skill_before: &str,
        impl_provider: &str,
        agents: &[EvalValidationState],
    ) -> Result<EvalIteration> {
        let id = new_id();
        let now = fmt(Utc::now());
        let agents_json = serde_json::to_string(agents)
            .map_err(|e| Error::Internal(format!("serialize eval agents: {e}")))?;
        sqlx::query(
            "INSERT INTO skill_eval_iterations
                (id, eval_id, iter, base_iter, skill_name, skill_before, impl_provider,
                 status, agents_json, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, 'pending', ?, ?)",
        )
        .bind(&id)
        .bind(eval_id)
        .bind(iter as i64)
        .bind(base_iter.map(|v| v as i64))
        .bind(skill_name)
        .bind(skill_before)
        .bind(impl_provider)
        .bind(&agents_json)
        .bind(&now)
        .execute(&self.pool)
        .await
        .map_err(dberr("add skill eval iteration"))?;
        self.get_iteration(&id).await
    }

    /// Overwrite the whole validation-agents array for an iteration.
    pub async fn set_iter_agents(
        &self,
        iter_id: &Id,
        agents: &[EvalValidationState],
    ) -> Result<()> {
        let json = serde_json::to_string(agents)
            .map_err(|e| Error::Internal(format!("serialize eval agents: {e}")))?;
        sqlx::query("UPDATE skill_eval_iterations SET agents_json = ? WHERE id = ?")
            .bind(&json)
            .bind(iter_id)
            .execute(&self.pool)
            .await
            .map_err(dberr("set eval agents"))?;
        Ok(())
    }

    /// Atomically replace a single validation agent (element `index`) without
    /// touching the others (see [`crate::reviews::ReviewsRepo::set_agent_at`]).
    pub async fn set_iter_agent_at(
        &self,
        iter_id: &Id,
        index: usize,
        agent: &EvalValidationState,
    ) -> Result<()> {
        let elem = serde_json::to_string(agent)
            .map_err(|e| Error::Internal(format!("serialize eval agent: {e}")))?;
        let path = format!("$[{index}]");
        sqlx::query(
            "UPDATE skill_eval_iterations SET agents_json = json_replace(agents_json, ?, json(?)) WHERE id = ?",
        )
        .bind(&path)
        .bind(&elem)
        .bind(iter_id)
        .execute(&self.pool)
        .await
        .map_err(dberr("set eval agent"))?;
        Ok(())
    }

    /// Update an iteration's status + note.
    pub async fn set_iter_status(&self, iter_id: &Id, status: &str, note: &str) -> Result<()> {
        sqlx::query("UPDATE skill_eval_iterations SET status = ?, note = ? WHERE id = ?")
            .bind(status)
            .bind(note)
            .bind(iter_id)
            .execute(&self.pool)
            .await
            .map_err(dberr("set eval iteration status"))?;
        Ok(())
    }

    /// Record the implementation outcome for an iteration.
    pub async fn set_iter_impl(
        &self,
        iter_id: &Id,
        impl_session_id: Option<&str>,
        impl_summary: &str,
        worktree_path: Option<&str>,
    ) -> Result<()> {
        sqlx::query(
            "UPDATE skill_eval_iterations
                SET impl_session_id = ?, impl_summary = ?, worktree_path = ? WHERE id = ?",
        )
        .bind(impl_session_id)
        .bind(impl_summary)
        .bind(worktree_path)
        .bind(iter_id)
        .execute(&self.pool)
        .await
        .map_err(dberr("set eval iteration impl"))?;
        Ok(())
    }

    /// Record an iteration's aggregate score.
    pub async fn set_iter_score(&self, iter_id: &Id, score: f64) -> Result<()> {
        sqlx::query("UPDATE skill_eval_iterations SET score = ? WHERE id = ?")
            .bind(score)
            .bind(iter_id)
            .execute(&self.pool)
            .await
            .map_err(dberr("set eval iteration score"))?;
        Ok(())
    }

    /// Record the improvement the improver produced (seeds the next iteration).
    pub async fn set_iter_improvement(
        &self,
        iter_id: &Id,
        skill_after: Option<&str>,
        improvement_summary: &str,
        skill_diff: &str,
    ) -> Result<()> {
        sqlx::query(
            "UPDATE skill_eval_iterations
                SET skill_after = ?, improvement_summary = ?, skill_diff = ? WHERE id = ?",
        )
        .bind(skill_after)
        .bind(improvement_summary)
        .bind(skill_diff)
        .bind(iter_id)
        .execute(&self.pool)
        .await
        .map_err(dberr("set eval iteration improvement"))?;
        Ok(())
    }

    /// Persist an iteration's multi-signal score.
    pub async fn set_iter_scoring(&self, iter_id: &Id, scoring: &EvalScore) -> Result<()> {
        let json = serde_json::to_string(scoring)
            .map_err(|e| Error::Internal(format!("serialize eval scoring: {e}")))?;
        sqlx::query("UPDATE skill_eval_iterations SET scoring_json = ? WHERE id = ?")
            .bind(&json)
            .bind(iter_id)
            .execute(&self.pool)
            .await
            .map_err(dberr("set eval iteration scoring"))?;
        Ok(())
    }

    /// Accept a rating and invalidate derived publication in one transaction.
    /// Proof rebuilding may fail or the process may stop afterwards: a saved
    /// rating must never coexist with its previous publishable score.
    pub async fn begin_human_rating(
        &self,
        eval_id: &Id,
        iter_id: &Id,
        pending: &EvalScore,
    ) -> Result<()> {
        let json = serde_json::to_string(pending)
            .map_err(|e| Error::Internal(format!("serialize pending rating: {e}")))?;
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(dberr("begin human rating"))?;
        let row = sqlx::query("UPDATE skill_eval_iterations SET human_rating = ?, human_note = ?, human_rater = ?, scoring_json = ? WHERE id = ? AND eval_id = ?")
            .bind(pending.human.rating.map(i64::from)).bind(&pending.human.note).bind(&pending.human.rater).bind(json).bind(iter_id).bind(eval_id)
            .execute(&mut *tx).await.map_err(dberr("save human rating"))?;
        if row.rows_affected() != 1 {
            return Err(Error::NotFound("iteration".into()));
        }
        sqlx::query("UPDATE skill_evals SET composite_score = NULL, best_score = NULL, best_iteration = NULL WHERE id = ?")
            .bind(eval_id).execute(&mut *tx).await.map_err(dberr("invalidate rated score"))?;
        tx.commit().await.map_err(dberr("commit human rating"))
    }

    /// Publish an iteration and its reselected run headline atomically.
    pub async fn publish_iter_scoring(
        &self,
        eval_id: &Id,
        iter_id: &Id,
        scoring: &EvalScore,
        badge_score: Option<f64>,
        reason: &str,
    ) -> Result<()> {
        let json = serde_json::to_string(scoring)
            .map_err(|e| Error::Internal(format!("serialize eval scoring: {e}")))?;
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(dberr("begin score publication"))?;
        let row = sqlx::query("UPDATE skill_eval_iterations SET scoring_json = ?, score = COALESCE(?, score) WHERE id = ? AND eval_id = ?")
            .bind(json).bind(badge_score).bind(iter_id).bind(eval_id)
            .execute(&mut *tx).await.map_err(dberr("publish iteration score"))?;
        if row.rows_affected() != 1 {
            return Err(Error::NotFound("iteration".into()));
        }
        let rows = sqlx::query("SELECT iter, scoring_json FROM skill_eval_iterations WHERE eval_id = ? AND scoring_json IS NOT NULL")
            .bind(eval_id).fetch_all(&mut *tx).await.map_err(dberr("select published scores"))?;
        let best = best_published_score(rows.iter().filter_map(|row| {
            let score: EvalScore =
                serde_json::from_str(&row.get::<String, _>("scoring_json")).ok()?;
            (score.proof_status != "pending").then(|| (row.get::<i64, _>("iter"), score.composite))
        }));
        let (iter, score) =
            best.ok_or_else(|| Error::Internal("published score unavailable".into()))?;
        sqlx::query("UPDATE skill_evals SET summary = ?, best_iteration = ?, best_score = ?, composite_score = ? WHERE id = ?")
            .bind(format!("{reason} · best score {score:.0}")).bind(iter).bind(score).bind(score).bind(eval_id)
            .execute(&mut *tx).await.map_err(dberr("publish score headline"))?;
        tx.commit().await.map_err(dberr("commit score publication"))
    }

    /// Record a human rating (0–5) for an iteration.
    pub async fn set_iter_human(
        &self,
        iter_id: &Id,
        rating: u8,
        note: &str,
        rater: &str,
    ) -> Result<()> {
        sqlx::query(
            "UPDATE skill_eval_iterations SET human_rating = ?, human_note = ?, human_rater = ? WHERE id = ?",
        )
        .bind(rating.min(5) as i64)
        .bind(note)
        .bind(rater)
        .bind(iter_id)
        .execute(&self.pool)
        .await
        .map_err(dberr("set eval iteration human rating"))?;
        Ok(())
    }

    /// Record the run's headline composite score (best iteration).
    pub async fn set_eval_composite(&self, eval_id: &Id, composite: f64) -> Result<()> {
        sqlx::query("UPDATE skill_evals SET composite_score = ? WHERE id = ?")
            .bind(composite)
            .bind(eval_id)
            .execute(&self.pool)
            .await
            .map_err(dberr("set eval composite"))?;
        Ok(())
    }

    /// Mark a run as promoted to the library.
    pub async fn set_promoted(&self, eval_id: &Id, by: &str) -> Result<()> {
        let now = fmt(Utc::now());
        let updated = sqlx::query(
            "UPDATE skill_evals SET promoted = 1, promoted_at = ?, promoted_by = ? WHERE id = ?",
        )
        .bind(&now)
        .bind(by)
        .bind(eval_id)
        .execute(&self.pool)
        .await
        .map_err(dberr("set eval promoted"))?;
        if updated.rows_affected() == 0 {
            return Err(Error::NotFound(format!("skill evaluation {eval_id}")));
        }
        Ok(())
    }

    /// All cell runs of a matrix (by matrix_id), oldest first.
    /// Iterations come from ONE joined query for the whole matrix (matching
    /// [`Self::list_for_workspace`], `1+N -> 2` queries).
    pub async fn list_for_matrix(&self, matrix_id: &str) -> Result<Vec<SkillEval>> {
        let rows = sqlx::query(
            "SELECT id, workspace_id, source_skill, task, impl_cli, target_iterations, status, \
                    error, summary, best_iteration, best_score, config_json, mode, golden_task_id, \
                    matrix_id, dim_provider, dim_skill, dim_prompt, composite_score, promoted, \
                    promoted_at, promoted_by, created_at \
             FROM skill_evals WHERE matrix_id = ? ORDER BY created_at",
        )
        .bind(matrix_id)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("list matrix evals"))?;
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let iter_rows = sqlx::query(
            "SELECT i.id, i.eval_id, i.iter, i.base_iter, i.skill_name, i.skill_before, \
                    i.skill_after, i.impl_provider, i.impl_session_id, i.impl_summary, \
                    i.worktree_path, i.status, i.note, i.score, i.agents_json, \
                    i.improvement_summary, i.skill_diff, i.scoring_json, i.human_rating, \
                    i.human_note, i.human_rater, i.created_at \
             FROM skill_eval_iterations i JOIN skill_evals e ON e.id = i.eval_id \
             WHERE e.matrix_id = ? ORDER BY i.eval_id, i.iter",
        )
        .bind(matrix_id)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("matrix eval iterations"))?;
        let mut by_eval: std::collections::HashMap<String, Vec<EvalIteration>> =
            std::collections::HashMap::with_capacity(rows.len());
        for r in &iter_rows {
            let eval_id: String = r.get("eval_id");
            by_eval
                .entry(eval_id)
                .or_default()
                .push(row_to_iteration(r)?);
        }
        let mut evals = Vec::with_capacity(rows.len());
        for r in &rows {
            let id: String = r.get("id");
            let iterations = by_eval.remove(&id).unwrap_or_default();
            evals.push(row_to_eval(r, iterations)?);
        }
        Ok(evals)
    }

    /// Fetch a single iteration.
    pub async fn get_iteration(&self, iter_id: &Id) -> Result<EvalIteration> {
        let row = sqlx::query(
            "SELECT id, eval_id, iter, base_iter, skill_name, skill_before, skill_after, \
                    impl_provider, impl_session_id, impl_summary, worktree_path, status, note, \
                    score, agents_json, improvement_summary, skill_diff, scoring_json, \
                    human_rating, human_note, human_rater, created_at \
             FROM skill_eval_iterations WHERE id = ?",
        )
        .bind(iter_id)
        .fetch_one(&self.pool)
        .await
        .map_err(dberr("skill eval iteration"))?;
        row_to_iteration(&row)
    }

    /// Fetch a run by id with all its iterations (oldest first).
    pub async fn get_eval(&self, id: &Id) -> Result<SkillEval> {
        let row = sqlx::query(
            "SELECT id, workspace_id, source_skill, task, impl_cli, target_iterations, status, \
                    error, summary, best_iteration, best_score, config_json, mode, golden_task_id, \
                    matrix_id, dim_provider, dim_skill, dim_prompt, composite_score, promoted, \
                    promoted_at, promoted_by, created_at \
             FROM skill_evals WHERE id = ?",
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await
        .map_err(dberr("skill eval"))?;
        let iterations = self.iterations_for_eval(id).await?;
        row_to_eval(&row, iterations)
    }

    /// All runs for a workspace, newest first, each with its iterations.
    /// Iterations come from ONE query for the whole workspace (was one per run).
    pub async fn list_for_workspace(&self, workspace_id: &Id) -> Result<Vec<SkillEval>> {
        let rows = sqlx::query(
            "SELECT id, workspace_id, source_skill, task, impl_cli, target_iterations, status, \
                    error, summary, best_iteration, best_score, config_json, mode, golden_task_id, \
                    matrix_id, dim_provider, dim_skill, dim_prompt, composite_score, promoted, \
                    promoted_at, promoted_by, created_at \
             FROM skill_evals WHERE workspace_id = ? ORDER BY created_at DESC",
        )
        .bind(workspace_id)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("list skill evals"))?;
        let iter_rows = sqlx::query(
            "SELECT i.id, i.eval_id, i.iter, i.base_iter, i.skill_name, i.skill_before, \
                    i.skill_after, i.impl_provider, i.impl_session_id, i.impl_summary, \
                    i.worktree_path, i.status, i.note, i.score, i.agents_json, \
                    i.improvement_summary, i.skill_diff, i.scoring_json, i.human_rating, \
                    i.human_note, i.human_rater, i.created_at \
             FROM skill_eval_iterations i JOIN skill_evals e ON e.id = i.eval_id \
             WHERE e.workspace_id = ? ORDER BY i.eval_id, i.iter",
        )
        .bind(workspace_id)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("skill eval iterations"))?;
        let mut by_eval: std::collections::HashMap<String, Vec<EvalIteration>> =
            std::collections::HashMap::with_capacity(rows.len());
        for r in &iter_rows {
            let eval_id: String = r.get("eval_id");
            by_eval
                .entry(eval_id)
                .or_default()
                .push(row_to_iteration(r)?);
        }

        let mut evals = Vec::with_capacity(rows.len());
        for r in &rows {
            let id: String = r.get("id");
            let iterations = by_eval.remove(&id).unwrap_or_default();
            evals.push(row_to_eval(r, iterations)?);
        }
        Ok(evals)
    }

    /// One page of run SUMMARIES for a workspace, newest first: the list
    /// columns only (no iterations, config or skill bodies) in a single query,
    /// with the iteration count aggregated. `skill` keeps runs whose
    /// `source_skill` or matrix `dim_skill` equals it. `cursor` is the opaque
    /// `next_cursor` of the previous page (`created_at|id` keyset).
    pub async fn list_summaries(
        &self,
        workspace_id: &Id,
        skill: Option<&str>,
        limit: u32,
        cursor: Option<&str>,
    ) -> Result<SkillEvalSummaryPage> {
        let limit = limit.clamp(1, 1000);
        let (c_at, c_id) = match cursor.and_then(|c| c.split_once('|')) {
            Some((a, b)) => (Some(a.to_string()), Some(b.to_string())),
            None => (None, None),
        };
        let rows = sqlx::query(
            "SELECT e.id, e.workspace_id, e.source_skill, e.task, e.impl_cli, \
                    e.target_iterations, e.status, e.error, e.summary, e.best_iteration, \
                    e.best_score, \
                    e.mode, e.golden_task_id, e.matrix_id, e.dim_provider, e.dim_skill, \
                    e.dim_prompt, e.composite_score, e.promoted, e.created_at, \
                    (SELECT COUNT(*) FROM skill_eval_iterations i WHERE i.eval_id = e.id) \
                      AS iteration_count \
             FROM skill_evals e \
             WHERE e.workspace_id = ?1 \
               AND (?2 IS NULL OR e.source_skill = ?2 OR e.dim_skill = ?2) \
               AND (?3 IS NULL OR e.created_at < ?3 OR (e.created_at = ?3 AND e.id < ?4)) \
             ORDER BY e.created_at DESC, e.id DESC \
             LIMIT ?5",
        )
        .bind(workspace_id)
        .bind(skill)
        .bind(c_at)
        .bind(c_id)
        .bind(i64::from(limit) + 1)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("list skill eval summaries"))?;
        let has_more = rows.len() > limit as usize;
        let mut items = Vec::with_capacity(rows.len().min(limit as usize));
        let mut next_cursor = None;
        for r in rows.iter().take(limit as usize) {
            let created_raw: String = r.get("created_at");
            let id: String = r.get("id");
            if has_more {
                next_cursor = Some(format!("{created_raw}|{id}"));
            }
            let best_iter: Option<i64> = r.get("best_iteration");
            items.push(SkillEvalSummary {
                id,
                workspace_id: r.get("workspace_id"),
                source_skill: r.get("source_skill"),
                task: r.get("task"),
                impl_cli: r.get("impl_cli"),
                target_iterations: u32::try_from(r.get::<i64, _>("target_iterations")).unwrap_or(0),
                status: SkillEvalStatus::parse(&r.get::<String, _>("status"))
                    .ok_or_else(|| Error::Internal("bad skill eval status".into()))?,
                error: r.get("error"),
                summary: r.get("summary"),
                best_iteration: best_iter.and_then(|v| u32::try_from(v).ok()),
                best_score: r.get("best_score"),
                mode: r.try_get("mode").unwrap_or_else(|_| "generate".into()),
                golden_task_id: r.try_get("golden_task_id").ok().flatten(),
                matrix_id: r.try_get("matrix_id").ok().flatten(),
                dim_provider: r.try_get("dim_provider").ok().flatten(),
                dim_skill: r.try_get("dim_skill").ok().flatten(),
                dim_prompt: r.try_get("dim_prompt").ok().flatten(),
                composite_score: r.try_get("composite_score").ok().flatten(),
                promoted: r
                    .try_get::<i64, _>("promoted")
                    .map(|v| v != 0)
                    .unwrap_or(false),
                iteration_count: u32::try_from(r.get::<i64, _>("iteration_count")).unwrap_or(0),
                created_at: ts(&created_raw)?,
            });
        }
        Ok(SkillEvalSummaryPage { items, next_cursor })
    }

    // -- private helpers ----------------------------------------------------

    async fn iterations_for_eval(&self, eval_id: &Id) -> Result<Vec<EvalIteration>> {
        let rows = sqlx::query(
            "SELECT id, eval_id, iter, base_iter, skill_name, skill_before, skill_after, \
                    impl_provider, impl_session_id, impl_summary, worktree_path, status, note, \
                    score, agents_json, improvement_summary, skill_diff, scoring_json, \
                    human_rating, human_note, human_rater, created_at \
             FROM skill_eval_iterations WHERE eval_id = ? ORDER BY iter",
        )
        .bind(eval_id)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("skill eval iterations"))?;
        rows.iter().map(row_to_iteration).collect()
    }
}

fn best_published_score(candidates: impl IntoIterator<Item = (i64, f64)>) -> Option<(i64, f64)> {
    candidates
        .into_iter()
        .filter(|(_, score)| score.is_finite())
        .max_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)))
}

/// Restart semantics for one iteration of an orphaned eval: in-flight status
/// → `error`, in-flight agents → `error` with `error` as their note; finished
/// agents (and an unparseable agents payload) are left untouched.
fn fail_orphaned_iteration(status: &str, agents_json: &str, error: &str) -> (String, String) {
    let status = if matches!(
        status,
        "pending" | "implementing" | "improving" | "validating"
    ) {
        "error".to_string()
    } else {
        status.to_string()
    };
    let agents = match serde_json::from_str::<Vec<serde_json::Value>>(agents_json) {
        Ok(mut agents) => {
            for agent in &mut agents {
                let live = agent
                    .get("status")
                    .and_then(|s| s.as_str())
                    .is_some_and(|s| matches!(s, "pending" | "running" | "waiting"));
                if let (true, Some(obj)) = (live, agent.as_object_mut()) {
                    obj.insert("status".into(), "error".into());
                    obj.insert("note".into(), error.into());
                }
            }
            serde_json::to_string(&agents).unwrap_or_else(|_| agents_json.to_string())
        }
        Err(_) => agents_json.to_string(),
    };
    (status, agents)
}

#[cfg(test)]
mod tests {
    use super::*;
    use otto_core::domain::EvalFinding;

    /// A cancel that loses the race to completion leaves the outcome alone.
    #[tokio::test]
    async fn cancel_never_overwrites_a_settled_eval() {
        let repo = SkillEvalsRepo::new(mem_pool().await);
        let eval = repo
            .create_eval(
                &"ws".into(),
                "skill",
                "task",
                "fixture",
                1,
                &serde_json::json!({}),
            )
            .await
            .unwrap();
        repo.set_status(&eval.id, SkillEvalStatus::Done, None)
            .await
            .unwrap();
        assert!(!repo.cancel_running(&eval.id, "stop").await.unwrap());
        assert_eq!(
            repo.get_eval(&eval.id).await.unwrap().status,
            SkillEvalStatus::Done
        );
        repo.set_status(&eval.id, SkillEvalStatus::Running, None)
            .await
            .unwrap();
        assert!(repo.cancel_running(&eval.id, "stop").await.unwrap());
        assert_eq!(
            repo.get_eval(&eval.id).await.unwrap().status,
            SkillEvalStatus::Cancelled
        );
    }

    #[tokio::test]
    async fn score_publication_and_rating_admission_roll_back_on_headline_failure() {
        let pool = mem_pool().await;
        let repo = SkillEvalsRepo::new(pool.clone());
        let eval = repo
            .create_eval(
                &"ws".into(),
                "skill",
                "task",
                "fixture",
                1,
                &serde_json::json!({}),
            )
            .await
            .unwrap();
        let iter = repo
            .add_iteration(&eval.id, 1, None, "skill", "body", "fixture", &[])
            .await
            .unwrap();
        let old = EvalScore {
            composite: 100.0,
            proof_status: "passed".into(),
            human: otto_core::eval_score::human_score(Some(5), "old", "editor"),
            ..Default::default()
        };
        repo.publish_iter_scoring(&eval.id, &iter.id, &old, Some(100.0), "original")
            .await
            .unwrap();
        repo.set_iter_human(&iter.id, 5, "old", "editor")
            .await
            .unwrap();
        sqlx::query("CREATE TRIGGER reject_headline BEFORE UPDATE ON skill_evals BEGIN SELECT RAISE(ABORT, 'headline unavailable'); END").execute(&pool).await.unwrap();
        let mut new = old.clone();
        new.composite = 20.0;
        new.human = otto_core::eval_score::human_score(Some(1), "new", "editor");
        assert!(repo
            .publish_iter_scoring(&eval.id, &iter.id, &new, Some(20.0), "replacement")
            .await
            .is_err());
        let stored = repo.get_eval(&eval.id).await.unwrap();
        assert_eq!(stored.composite_score, Some(100.0));
        assert_eq!(stored.best_score, Some(100.0));
        assert_eq!(stored.iterations[0].score, 100.0);
        assert_eq!(
            stored.iterations[0].scoring.as_ref().unwrap().composite,
            100.0
        );
        new.proof_status = "pending".into();
        assert!(repo
            .begin_human_rating(&eval.id, &iter.id, &new)
            .await
            .is_err());
        let stored = repo.get_eval(&eval.id).await.unwrap();
        assert_eq!(stored.iterations[0].human_rating, Some(5));
        assert_eq!(stored.iterations[0].human_note, "old");
        assert_eq!(
            stored.iterations[0].scoring.as_ref().unwrap().proof_status,
            "passed"
        );
        assert_eq!(stored.best_score, Some(100.0));
    }

    #[tokio::test]
    async fn interrupted_validation_retry_preserves_original_command_signals() {
        let pool = mem_pool().await;
        let repo = SkillEvalsRepo::new(pool.clone());
        let eval = repo
            .create_eval(
                &"ws".into(),
                "skill",
                "task",
                "fixture",
                1,
                &serde_json::json!({}),
            )
            .await
            .unwrap();
        let iter = repo
            .add_iteration(
                &eval.id,
                1,
                None,
                "skill",
                "body",
                "fixture",
                &[agent("validation", "done")],
            )
            .await
            .unwrap();
        let mut previous = EvalScore {
            proof_status: "failed".into(),
            ..Default::default()
        };
        previous.tests =
            otto_core::eval_score::signal_from_cmd(true, false, "original failed test command");
        repo.set_iter_scoring(&iter.id, &previous).await.unwrap();
        repo.set_status(&eval.id, SkillEvalStatus::Done, None)
            .await
            .unwrap();
        let pending = agent("validation", "pending");
        assert!(repo
            .begin_validation_retry(&eval.id, &iter.id, 0, &pending)
            .await
            .unwrap());
        // Reconstruct the repository and apply the real startup recovery. No
        // in-memory previous_scoring value survives this boundary.
        let restarted = SkillEvalsRepo::new(pool);
        restarted.fail_running("daemon restarted").await.unwrap();
        assert!(restarted
            .begin_validation_retry(&eval.id, &iter.id, 0, &pending)
            .await
            .unwrap());
        let stored = restarted.get_iteration(&iter.id).await.unwrap();
        let preserved = stored
            .scoring
            .expect("retry admission lost persisted command evidence");
        assert!(preserved.tests.ran);
        assert_eq!(preserved.tests.score, 0.0);
        assert_eq!(preserved.tests.detail, "original failed test command");
        assert_eq!(preserved.proof_status, "pending");
    }

    #[tokio::test]
    async fn retry_invalidates_scores_and_completion_cannot_overwrite_cancellation() {
        let pool = mem_pool().await;
        let repo = SkillEvalsRepo::new(pool);
        let eval = repo
            .create_eval(
                &"ws".into(),
                "skill",
                "task",
                "fixture",
                1,
                &serde_json::json!({}),
            )
            .await
            .unwrap();
        let it = repo
            .add_iteration(
                &eval.id,
                1,
                None,
                "skill",
                "body",
                "fixture",
                &[agent("validation", "done")],
            )
            .await
            .unwrap();
        let score = EvalScore {
            composite: 99.0,
            proof_status: "passed".into(),
            ..Default::default()
        };
        repo.set_iter_scoring(&it.id, &score).await.unwrap();
        repo.set_eval_composite(&eval.id, 99.0).await.unwrap();
        repo.set_summary(&eval.id, "passed", Some(1), Some(99.0))
            .await
            .unwrap();
        repo.set_status(&eval.id, SkillEvalStatus::Done, None)
            .await
            .unwrap();
        let pending = agent("validation", "pending");
        let (a, b) = tokio::join!(
            repo.begin_validation_retry(&eval.id, &it.id, 0, &pending),
            repo.begin_validation_retry(&eval.id, &it.id, 0, &pending)
        );
        assert_eq!(usize::from(a.unwrap()) + usize::from(b.unwrap()), 1);
        let current = repo.get_eval(&eval.id).await.unwrap();
        assert!(current.composite_score.is_none());
        assert!(current.best_score.is_none());
        assert_eq!(
            current.iterations[0].scoring.as_ref().unwrap().proof_status,
            "pending"
        );
        assert_eq!(current.status, SkillEvalStatus::Running);
        repo.set_status(&eval.id, SkillEvalStatus::Cancelled, None)
            .await
            .unwrap();
        assert!(!repo
            .finish_running(&eval.id, SkillEvalStatus::Done, None)
            .await
            .unwrap());
        assert!(!repo
            .begin_validation_retry(&eval.id, &it.id, 0, &pending)
            .await
            .unwrap());
        assert_eq!(
            repo.get_eval(&eval.id).await.unwrap().status,
            SkillEvalStatus::Cancelled
        );
    }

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

    fn agent(validation: &str, status: &str) -> EvalValidationState {
        EvalValidationState {
            validation: validation.into(),
            name: validation.into(),
            provider: "claude".into(),
            model: String::new(),
            status: status.into(),
            note: String::new(),
            passed: false,
            score: 0.0,
            session_id: None,
            findings: Vec::new(),
        }
    }

    #[tokio::test]
    async fn run_iteration_round_trip_and_atomic_agent_update() {
        let pool = mem_pool().await;
        let repo = SkillEvalsRepo::new(pool.clone());

        let eval = repo
            .create_eval(
                &"ws1".into(),
                "golang-feature",
                "add X",
                "claude",
                2,
                &serde_json::json!({}),
            )
            .await
            .unwrap();
        assert_eq!(eval.status, SkillEvalStatus::Running);
        assert!(eval.iterations.is_empty());

        let it = repo
            .add_iteration(
                &eval.id,
                1,
                None,
                "golang-feature-run-ab-iter1",
                "---\nname: x\n---\nbody",
                "claude",
                &[agent("logs", "pending"), agent("docs", "pending")],
            )
            .await
            .unwrap();
        assert_eq!(it.iter, 1);
        assert_eq!(it.agents.len(), 2);

        // Each validation flips independently; one update must not clobber the other.
        let mut a0 = agent("logs", "done");
        a0.session_id = Some("s0".into());
        a0.passed = true;
        a0.score = 90.0;
        a0.findings = vec![EvalFinding {
            severity: "warn".into(),
            issue: "missing context in log".into(),
            suggestion: "use logger.InfoF(ctx, ...)".into(),
            location: Some("main.go:10".into()),
        }];
        repo.set_iter_agent_at(&it.id, 0, &a0).await.unwrap();

        let mut a1 = agent("docs", "running");
        a1.session_id = Some("s1".into());
        repo.set_iter_agent_at(&it.id, 1, &a1).await.unwrap();
        // Re-write index 0; index 1 must survive.
        repo.set_iter_agent_at(&it.id, 0, &a0).await.unwrap();

        repo.set_iter_score(&it.id, 85.5).await.unwrap();
        repo.set_iter_status(&it.id, "done", "scored 85.5")
            .await
            .unwrap();
        repo.set_summary(&eval.id, "best is iter 1", Some(1), Some(85.5))
            .await
            .unwrap();

        let loaded = repo.get_eval(&eval.id).await.unwrap();
        assert_eq!(loaded.iterations.len(), 1);
        let it = &loaded.iterations[0];
        assert_eq!(it.agents.len(), 2);
        assert_eq!(it.agents[0].status, "done");
        assert_eq!(it.agents[0].session_id.as_deref(), Some("s0"));
        assert_eq!(it.agents[0].findings.len(), 1);
        assert_eq!(
            it.agents[0].findings[0].suggestion,
            "use logger.InfoF(ctx, ...)"
        );
        assert_eq!(it.agents[1].status, "running");
        assert_eq!(it.score, 85.5);
        assert_eq!(loaded.best_iteration, Some(1));

        let list = repo.list_for_workspace(&"ws1".into()).await.unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].iterations.len(), 1, "batched iterations attach");
    }

    #[tokio::test]
    async fn summaries_page_by_keyset_and_filter_by_skill() {
        let pool = mem_pool().await;
        let repo = SkillEvalsRepo::new(pool.clone());
        let ws: Id = "ws1".into();
        let mut ids = Vec::new();
        for i in 0..5 {
            let skill = if i % 2 == 0 { "even" } else { "odd" };
            let e = repo
                .create_eval(&ws, skill, "t", "claude", 1, &serde_json::json!({}))
                .await
                .unwrap();
            repo.add_iteration(&e.id, 1, None, "b", "s", "claude", &[])
                .await
                .unwrap();
            ids.push(e.id);
        }
        // Other workspace never leaks in.
        repo.create_eval(
            &"ws2".into(),
            "even",
            "t",
            "claude",
            1,
            &serde_json::json!({}),
        )
        .await
        .unwrap();

        let p1 = repo.list_summaries(&ws, None, 2, None).await.unwrap();
        assert_eq!(p1.items.len(), 2);
        assert_eq!(p1.items[0].iteration_count, 1);
        let p2 = repo
            .list_summaries(&ws, None, 2, p1.next_cursor.as_deref())
            .await
            .unwrap();
        let p3 = repo
            .list_summaries(&ws, None, 2, p2.next_cursor.as_deref())
            .await
            .unwrap();
        assert_eq!(p3.items.len(), 1);
        assert!(p3.next_cursor.is_none());
        let mut seen: Vec<String> = [p1.items, p2.items, p3.items]
            .concat()
            .into_iter()
            .map(|s| s.id)
            .collect();
        seen.sort();
        let mut want = ids.clone();
        want.sort();
        assert_eq!(seen, want, "every run exactly once across pages");

        let even = repo
            .list_summaries(&ws, Some("even"), 50, None)
            .await
            .unwrap();
        assert_eq!(even.items.len(), 3);
        assert!(even.items.iter().all(|s| s.source_skill == "even"));
    }

    #[tokio::test]
    async fn scoring_human_and_matrix_dims_round_trip() {
        let pool = mem_pool().await;
        let repo = SkillEvalsRepo::new(pool.clone());

        let eval = repo
            .create_eval_ex(
                &"ws1".into(),
                "golang-feature",
                "add X",
                "claude",
                1,
                &serde_json::json!({}),
                "score_only",
                Some("gt1"),
                Some("mx1"),
                Some(("claude", "golang-feature", "task-A")),
            )
            .await
            .unwrap();
        assert_eq!(eval.mode, "score_only");
        assert_eq!(eval.golden_task_id.as_deref(), Some("gt1"));
        assert_eq!(eval.matrix_id.as_deref(), Some("mx1"));
        assert_eq!(eval.dim_provider.as_deref(), Some("claude"));

        let it = repo
            .add_iteration(&eval.id, 1, None, "x", "body", "claude", &[])
            .await
            .unwrap();

        let mut sc = EvalScore::default();
        sc.tests.ran = true;
        sc.tests.score = 100.0;
        sc.composite = 92.5;
        sc.proof_status = "passed".into();
        sc.done_score = 88;
        repo.set_iter_scoring(&it.id, &sc).await.unwrap();
        repo.set_iter_human(&it.id, 4, "looks good", "root")
            .await
            .unwrap();
        repo.set_eval_composite(&eval.id, 92.5).await.unwrap();
        repo.set_promoted(&eval.id, "root").await.unwrap();

        let loaded = repo.get_eval(&eval.id).await.unwrap();
        assert_eq!(loaded.composite_score, Some(92.5));
        assert!(loaded.promoted);
        assert_eq!(loaded.promoted_by.as_deref(), Some("root"));
        let it = &loaded.iterations[0];
        let scoring = it.scoring.as_ref().expect("scoring persisted");
        assert_eq!(scoring.proof_status, "passed");
        assert_eq!(scoring.done_score, 88);
        assert!((scoring.composite - 92.5).abs() < 1e-9);
        assert_eq!(it.human_rating, Some(4));
        assert_eq!(it.human_note, "looks good");

        // Matrix listing finds the cell.
        let cells = repo.list_for_matrix("mx1").await.unwrap();
        assert_eq!(cells.len(), 1);
        assert_eq!(cells[0].id, eval.id);
    }

    #[tokio::test]
    async fn perf_guard_skill_eval_matrix_and_mcp_scope_batched() {
        let dir = tempfile::tempdir().unwrap();
        let pool = crate::open(&dir.path().join("otto.db")).await.unwrap();
        let users = crate::UsersRepo::new(pool.clone());
        let root = users.create("root", "hash", "Root", true).await.unwrap();
        let ws_repo = crate::WorkspacesRepo::new(pool.clone());

        let mut ws_ids = Vec::with_capacity(15);
        for i in 0..15 {
            let ws = ws_repo
                .create(&format!("ws-{i}"), "/tmp", &root.id)
                .await
                .unwrap();
            ws_ids.push(ws.id);
        }

        // 1. W5D-1: 20-cell matrix with 2 iterations each -> list_for_matrix executes <= 2 SQLite ops.
        let evals = SkillEvalsRepo::new(pool.clone());
        for i in 0..20 {
            let cell = evals
                .create_eval_ex(
                    &ws_ids[0],
                    &format!("skill-{i}"),
                    "prompt",
                    "claude",
                    2,
                    &serde_json::json!({}),
                    "score_only",
                    None,
                    Some("mx-batch"),
                    None,
                )
                .await
                .unwrap();
            for iter_no in 1..=2 {
                evals
                    .add_iteration(&cell.id, iter_no, None, "p", "body", "claude", &[])
                    .await
                    .unwrap();
            }
        }
        let m_start = pool.op_count();
        let loaded = evals.list_for_matrix("mx-batch").await.unwrap();
        let m_ops = pool.op_count() - m_start;
        assert_eq!(loaded.len(), 20);
        assert!(loaded.iter().all(|e| e.iterations.len() == 2));
        assert!(
            m_ops <= 2,
            "list_for_matrix(20 cells) must run in <= 2 SQLite ops (was 21), got {m_ops}"
        );

        // 2. W5D-2: check_scope(15 workspaces) executes 1 SQLite op; scratch rejects in 0 ops.
        let mcp = crate::McpRegistryRepo::new(pool.clone());
        let s_start = pool.op_count();
        mcp.check_scope(&ws_ids).await.unwrap();
        let s_ops = pool.op_count() - s_start;
        assert!(
            s_ops <= 1,
            "check_scope(15 workspaces) must run in 1 SQLite op (was 15), got {s_ops}"
        );

        let scratch_start = pool.op_count();
        let scratch_err = mcp
            .check_scope(&[otto_core::domain::SCRATCH_WORKSPACE_ID.to_string()])
            .await
            .unwrap_err();
        assert_eq!(
            pool.op_count() - scratch_start,
            0,
            "scratch check_scope must reject in memory with 0 SQLite ops"
        );
        assert!(
            matches!(scratch_err, Error::Invalid(ref msg) if msg.contains("unknown workspace")),
            "unexpected error: {scratch_err:?}"
        );

        let mut with_missing = ws_ids.clone();
        with_missing.push("does-not-exist".into());
        let miss_err = mcp.check_scope(&with_missing).await.unwrap_err();
        assert!(
            matches!(miss_err, Error::Invalid(ref msg) if msg == "unknown workspace does-not-exist"),
            "unexpected error: {miss_err:?}"
        );
    }

    #[test]
    fn best_published_score_ignores_non_finite_scores() {
        let best = best_published_score([
            (1, 72.5),
            (2, f64::NAN),
            (3, f64::INFINITY),
            (4, 88.0),
            (5, 88.0),
        ]);
        assert_eq!(best, Some((5, 88.0)));
        assert_eq!(best_published_score([(1, f64::NAN)]), None);
    }

    /// LJ-06: a restart fails the orphaned eval AND its in-flight children —
    /// no iteration or validation agent stays "running" under an `error`
    /// eval (which would block a targeted Retry), while finished agents keep
    /// their results. A settled eval's children are untouched.
    #[tokio::test]
    async fn restart_fails_orphaned_iterations_and_agents_but_keeps_finished_ones() {
        let repo = SkillEvalsRepo::new(mem_pool().await);
        let eval = repo
            .create_eval(
                &"ws".into(),
                "skill",
                "task",
                "fixture",
                2,
                &serde_json::json!({}),
            )
            .await
            .unwrap();
        repo.set_status(&eval.id, SkillEvalStatus::Running, None)
            .await
            .unwrap();
        let done_iter = repo
            .add_iteration(
                &eval.id,
                1,
                None,
                "s",
                "",
                "claude",
                &[agent("logs", "done")],
            )
            .await
            .unwrap();
        repo.set_iter_status(&done_iter.id, "done", "scored")
            .await
            .unwrap();
        let live_iter = repo
            .add_iteration(
                &eval.id,
                2,
                Some(1),
                "s",
                "",
                "claude",
                &[
                    agent("logs", "done"),
                    agent("docs", "running"),
                    agent("naming", "pending"),
                ],
            )
            .await
            .unwrap();
        repo.set_iter_status(&live_iter.id, "validating", "running validation agents")
            .await
            .unwrap();
        // A settled eval with a stale child must not be touched.
        let settled = repo
            .create_eval(
                &"ws".into(),
                "skill",
                "task",
                "fixture",
                1,
                &serde_json::json!({}),
            )
            .await
            .unwrap();
        let settled_iter = repo
            .add_iteration(
                &settled.id,
                1,
                None,
                "s",
                "",
                "claude",
                &[agent("logs", "running")],
            )
            .await
            .unwrap();
        repo.set_status(&settled.id, SkillEvalStatus::Done, None)
            .await
            .unwrap();

        assert_eq!(repo.fail_running("daemon restarted").await.unwrap(), 1);

        let saved = repo.get_eval(&eval.id).await.unwrap();
        assert_eq!(saved.status, SkillEvalStatus::Error);
        let first = saved
            .iterations
            .iter()
            .find(|i| i.id == done_iter.id)
            .unwrap();
        assert_eq!(first.status, "done");
        assert_eq!(first.agents[0].status, "done");
        let second = saved
            .iterations
            .iter()
            .find(|i| i.id == live_iter.id)
            .unwrap();
        assert_eq!(second.status, "error");
        assert_eq!(second.note, "daemon restarted");
        let states: Vec<&str> = second.agents.iter().map(|a| a.status.as_str()).collect();
        assert_eq!(states, vec!["done", "error", "error"]);
        assert_eq!(second.agents[1].note, "daemon restarted");
        // The failed agent is retryable: the admission path accepts it.
        let mut pending = second.agents[1].clone();
        pending.status = "pending".into();
        assert!(repo
            .begin_validation_retry(&eval.id, &live_iter.id, 1, &pending)
            .await
            .unwrap());

        let untouched = repo.get_eval(&settled.id).await.unwrap();
        let child = untouched
            .iterations
            .iter()
            .find(|i| i.id == settled_iter.id)
            .unwrap();
        assert_eq!(child.agents[0].status, "running");
    }
}
