use std::collections::HashMap;

use chrono::Utc;
use otto_core::{Error, Id, Result, event::Event};
use otto_state::DbPool;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, SqliteConnection};
use tokio::sync::{Mutex, broadcast};

use crate::types::*;

pub(crate) fn db(err: sqlx::Error) -> Error {
    Error::Internal(format!("thread flows SQLite: {err}"))
}

#[derive(Clone, Copy)]
enum Encoding {
    Scalar,
    Json,
    Bool,
}

struct Column {
    name: &'static str,
    field: &'static str,
    encoding: Encoding,
}

trait Row: Serialize + DeserializeOwned {
    const TABLE: &'static str;
    const COLUMNS: &'static [Column];
    const ORDER: &'static str = "id";

    fn encode(&self) -> Result<Value> {
        Ok(serde_json::to_value(self)?)
    }
}

macro_rules! column {
    ($name:ident) => { Column {name: stringify!($name), field: stringify!($name), encoding: Encoding::Scalar} };
    ($name:ident : $kind:ident) => { Column {encoding: Encoding::$kind, ..column!($name)} };
    ($name:ident : $kind:ident => $field:ident) => {
        Column {field: stringify!($field), ..column!($name : $kind)}
    };
}

macro_rules! row {
    ($ty:ty, $table:literal, $order:literal; $($name:ident $(: $kind:ident $(=> $field:ident)?)?),+ $(,)?) => {
        impl Row for $ty {
            const TABLE: &'static str = $table;
            const COLUMNS: &'static [Column] = &[$(column!($name $(: $kind $(=> $field)?)?)),+];
            const ORDER: &'static str = $order;
        }
    };
}

impl Row for FlowPreset {
    const TABLE: &'static str = "thread_flow_presets";
    const COLUMNS: &'static [Column] = &[
        column!(id),
        column!(workspace_id),
        column!(name),
        column!(description),
        column!(category),
        column!(icon),
        column!(shortcut),
        column!(builtin: Bool),
        column!(config_json: Json => config),
        column!(created_by),
        column!(created_at),
        column!(updated_at),
    ];

    fn encode(&self) -> Result<Value> {
        let mut value = serde_json::to_value(self)?;
        value["created_by"] = json!(self.created_by);
        Ok(value)
    }
}

row!(ThreadFlowRun, "thread_flow_runs", "created_at DESC, id DESC";
    id, workspace_id, root_session_id, preset_id, preset_name, title, prompt, cwd, status,
    current_step_id, current_iteration, config_json: Json => config,
    external_links_json: Json => external_links, skills_json: Json => skills, instructions,
    context_digest_json: Json => context_digest, metrics_json: Json => metrics,
    summary_markdown, comparison_json: Json => comparison, error_message, created_by,
    created_at, updated_at, finished_at, goal, pull_requests_json: Json => pull_requests,
    review_scores_json: Json => review_scores, attachments_json: Json => attachments,
    directions_json: Json => directions, outcome_json: Json => outcome, branch, base_branch,
    base_sha, worktree_path, branches_json: Json => branches, branch_notice,
    plan_changes_json: Json => plan_changes, permissions_json: Json => permissions,
    waits_json: Json => waits,
);

row!(ThreadFlowStep, "thread_flow_steps", "step_order, id";
    id, run_id, step_key, title, step_order, status, delegated_to_ai: Bool, iteration,
    budget_secs, active_secs, lock_wait_secs, output_summary, started_at, finished_at,
);

row!(ThreadFlowTask, "thread_flow_tasks", "seq, id";
    id, run_id, seq, title, description, owned_files_json: Json => owned_files, status,
    assigned_provider, assigned_model, assigned_session_id, worktree_path,
    required_skills_json: Json => required_skills, skill_checks_json: Json => skill_checks,
    review_notes, fix_attempts, tokens_used, created_at, updated_at, context,
    bet_json: Json => bet, group_name: Scalar => group,
);

row!(ThreadFlowCheck, "thread_flow_checks", "seq, id";
    id, run_id, seq, title, detail, kind, priority, command, how, expect,
    metric_json: Json => metric, requests_json: Json => requests, method, source, task_ids_json: Json => task_ids, status, attempts,
    rounds_allowed, preexisting: Bool, evidence_json: Json => evidence,
    triage_json: Json => triage, decision_json: Json => decision, created_at, updated_at,
    expected_secs, expected_why,
);

row!(ThreadFlowQuestion, "thread_flow_questions", "created_at, id";
    id, run_id, task_id, step_key, question, context, options_json: Json => options,
    status, answer, answered_by, blocking: Bool, created_at, answered_at, recommended,
    auto_answer_at,
);

row!(ThreadFlowFinding, "thread_flow_findings", "round, created_at, id";
    id, run_id, round, lens, severity, title, file_path, line_start, symbol, claim, evidence,
    fingerprint, duplicate_of, status, verifier_note, assigned_task_id, reviewer_session_id,
    fixer_session_id, created_at, updated_at, verdict, meta_json: Json => meta,
);

row!(ThreadFlowAgent, "thread_flow_agents", "started_at, id";
    id, run_id, role, label, provider, model, session_id, task_id, lens, worktree_path,
    status, activity, budget_secs, active_secs, lock_wait_secs, tokens_in, tokens_out,
    tokens_cached, last_heartbeat_at, started_at, finished_at,
    last_message, last_activity_at, quiet_secs, usage_json: Json => usage, step_id, began,
);

// Both table names and projections come only from the static Row definitions.
fn select<T: Row>(filter: &str) -> AssertSqlSafe<String> {
    let pairs = T::COLUMNS
        .iter()
        .map(|col| {
            let expr = match col.encoding {
                Encoding::Scalar => col.name.to_string(),
                Encoding::Json => format!("json({})", col.name),
                Encoding::Bool => format!("json(iif({},'true','false'))", col.name),
            };
            format!("'{}', {expr}", col.field)
        })
        .collect::<Vec<_>>()
        .join(", ");
    AssertSqlSafe(format!(
        "SELECT json_object({pairs}) FROM {} {filter}",
        T::TABLE
    ))
}

fn decode<T: Row>(s: &str) -> Result<T> {
    serde_json::from_str(s).map_err(|e| Error::Internal(format!("invalid {} row: {e}", T::TABLE)))
}

async fn put<T: Row>(conn: &mut SqliteConnection, row: &T) -> Result<()> {
    put_rows(conn, &[row]).await
}

async fn put_rows<T: Row>(conn: &mut SqliteConnection, rows: &[&T]) -> Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let cols = T::COLUMNS;
    let names = cols.iter().map(|c| c.name).collect::<Vec<_>>().join(", ");
    let values = cols
        .iter()
        .map(|c| {
            let path = format!("'$.{}'", c.field);
            match c.encoding {
                Encoding::Json => format!("NULLIF(value -> {path}, 'null')"),
                _ => format!("json_extract(value, {path})"),
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    let update = cols
        .iter()
        .skip(1)
        .map(|c| format!("{} = excluded.{}", c.name, c.name))
        .collect::<Vec<_>>()
        .join(", ");
    let table = T::TABLE;
    let data: Vec<_> = rows.iter().map(|row| row.encode()).collect::<Result<_>>()?;
    sqlx::query(AssertSqlSafe(format!(
        "INSERT INTO {table} ({names}) SELECT {values} FROM json_each(?) WHERE true
         ON CONFLICT(id) DO UPDATE SET {update}"
    )))
    .bind(serde_json::to_string(&data)?)
    .execute(conn)
    .await
    .map_err(db)?;
    Ok(())
}

async fn get<T: Row>(conn: &mut SqliteConnection, id: &str) -> Result<T> {
    let value: Option<String> = sqlx::query_scalar(select::<T>("WHERE id = ?"))
        .bind(id)
        .fetch_optional(conn)
        .await
        .map_err(db)?;
    decode(&value.ok_or_else(|| Error::NotFound(format!("Thread Flow {id}")))?)
}

async fn children<T: Row>(conn: &mut SqliteConnection, id: &str) -> Result<Vec<T>> {
    let sql = select::<T>(&format!("WHERE run_id = ? ORDER BY {}", T::ORDER));
    let rows: Vec<String> = sqlx::query_scalar(sql)
        .bind(id)
        .fetch_all(conn)
        .await
        .map_err(db)?;
    rows.iter().map(|row| decode(row)).collect()
}

async fn snapshot(conn: &mut SqliteConnection, id: &str) -> Result<FlowRunSnapshot> {
    Ok(FlowRunSnapshot {
        run: get(conn, id).await?,
        steps: children(conn, id).await?,
        tasks: children(conn, id).await?,
        questions: children(conn, id).await?,
        findings: children(conn, id).await?,
        agents: children(conn, id).await?,
        checks: children(conn, id).await?,
    })
}

pub(crate) struct Store {
    pub(crate) pool: DbPool,
    events: broadcast::Sender<Event>,
    // Serialize commits and their live broadcasts so two writers cannot deliver
    // a newer snapshot followed by an older one.
    writes: Mutex<()>,
}

type Payloads = Vec<(&'static str, Value)>;

impl Store {
    pub fn new(pool: DbPool, events: broadcast::Sender<Event>) -> Self {
        Self {
            pool,
            events,
            writes: Mutex::new(()),
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }

    pub async fn snapshot(&self, id: &str) -> Result<FlowRunSnapshot> {
        let mut tx = self.pool.begin_read().await.map_err(db)?;
        let snap = snapshot(&mut tx, id).await?;
        tx.commit().await.map_err(db)?;
        Ok(snap)
    }

    pub async fn run_for_check(&self, id: &str) -> Result<Id> {
        sqlx::query_scalar("SELECT run_id FROM thread_flow_checks WHERE id = ?")
            .bind(id)
            .fetch_optional(self.pool.reader())
            .await
            .map_err(db)?
            .ok_or_else(|| Error::NotFound("flow check".into()))
    }

    pub async fn workspace_for_run(&self, id: &str) -> Result<Id> {
        sqlx::query_scalar("SELECT workspace_id FROM thread_flow_runs WHERE id = ?")
            .bind(id)
            .fetch_optional(self.pool.reader())
            .await
            .map_err(db)?
            .ok_or_else(|| Error::NotFound("Thread Flow".into()))
    }

    pub async fn run(&self, id: &str) -> Result<ThreadFlowRun> {
        let mut conn = self.pool.reader().acquire().await.map_err(db)?;
        get(&mut conn, id).await
    }

    pub async fn workspaces_for_runs(
        &self,
        ids: std::collections::HashSet<&Id>,
    ) -> Result<HashMap<Id, Id>> {
        let pairs: Vec<_> = sqlx::query_as(
            "SELECT id, workspace_id FROM thread_flow_runs WHERE id IN (SELECT value FROM json_each(?))",
        ).bind(serde_json::to_string(&ids)?).fetch_all(self.pool.reader()).await.map_err(db)?;
        Ok(pairs.into_iter().collect())
    }

    pub async fn runs(&self, ws: &str, filters: ListRuns) -> Result<Vec<ThreadFlowRun>> {
        let status = filters
            .status
            .map(|s| json!(s).as_str().unwrap_or_default().to_string());
        let rows: Vec<String> = sqlx::query_scalar(select::<ThreadFlowRun>(
            "WHERE workspace_id = ?1 AND (?2 IS NULL OR root_session_id = ?2)
             AND (?3 IS NULL OR status = ?3) ORDER BY created_at DESC, id DESC LIMIT ?4",
        ))
        .bind(ws)
        .bind(filters.session_id)
        .bind(status)
        .bind(filters.limit.unwrap_or(50).min(500))
        .fetch_all(self.pool.reader())
        .await
        .map_err(db)?;
        rows.iter().map(|row| decode(row)).collect()
    }

    /// The workspace's runs no Factory item points at (an archived item still
    /// counts), newest first.
    pub async fn runs_without_item(&self, ws: &str, limit: u32) -> Result<Vec<ThreadFlowRun>> {
        let rows: Vec<String> = sqlx::query_scalar(select::<ThreadFlowRun>(
            "WHERE workspace_id = ?1 AND NOT EXISTS (SELECT 1 FROM factory_items i
               WHERE i.flow_run_id = thread_flow_runs.id OR i.starting_run_id = thread_flow_runs.id)
             ORDER BY created_at DESC, id DESC LIMIT ?2",
        ))
        .bind(ws)
        .bind(limit)
        .fetch_all(self.pool.reader())
        .await
        .map_err(db)?;
        rows.iter().map(|row| decode(row)).collect()
    }

    /// Agents of the workspace's runs that have not finished.
    pub async fn open_agents(&self, ws: &str) -> Result<i64> {
        sqlx::query_scalar(
            "SELECT COUNT(*) FROM thread_flow_agents a JOIN thread_flow_runs r ON r.id = a.run_id
             WHERE r.workspace_id = ? AND a.finished_at IS NULL
               AND r.status IN ('queued','running','waiting_input')",
        )
        .bind(ws)
        .fetch_one(self.pool.reader())
        .await
        .map_err(db)
    }

    /// A run other than `except` still active (or resumable from a pause) in
    /// this root thread.
    pub async fn live_run_on_root(&self, root: &str, except: Option<&str>) -> Result<Option<Id>> {
        sqlx::query_scalar(
            "SELECT id FROM thread_flow_runs WHERE root_session_id = ?1 AND (?2 IS NULL OR id <> ?2)
             AND status IN ('queued','running','waiting_input','paused') LIMIT 1",
        )
        .bind(root)
        .bind(except)
        .fetch_optional(self.pool.reader())
        .await
        .map_err(db)
    }

    pub async fn stale_runs(&self) -> Result<Vec<Id>> {
        sqlx::query_scalar(
            "SELECT id FROM thread_flow_runs WHERE status IN ('running','queued','waiting_input')",
        )
        .fetch_all(self.pool.reader())
        .await
        .map_err(db)
    }

    pub async fn preset(&self, id: &str) -> Result<FlowPreset> {
        let mut conn = self.pool.reader().acquire().await.map_err(db)?;
        get(&mut conn, id).await
    }

    pub async fn presets(&self, ws: Option<&str>) -> Result<Vec<FlowPreset>> {
        let rows: Vec<String> = sqlx::query_scalar(select::<FlowPreset>(
            "WHERE workspace_id IS NULL OR workspace_id = ? ORDER BY workspace_id IS NOT NULL, id",
        ))
        .bind(ws)
        .fetch_all(self.pool.reader())
        .await
        .map_err(db)?;
        rows.iter().map(|row| decode(row)).collect()
    }

    pub async fn save_preset(&self, row: &FlowPreset) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        put(&mut tx, row).await?;
        tx.commit().await.map_err(db)
    }

    pub async fn seed_presets(&self, rows: &[FlowPreset]) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let mut existing_map: std::collections::HashMap<String, (Option<String>, String)> =
            std::collections::HashMap::with_capacity(rows.len());
        for chunk in rows.chunks(500) {
            let mut qb: sqlx::QueryBuilder<sqlx::Sqlite> = sqlx::QueryBuilder::new(
                "SELECT id, created_by, updated_at FROM thread_flow_presets WHERE id IN (",
            );
            let mut sep = qb.separated(", ");
            for row in chunk {
                sep.push_bind(&row.id);
            }
            qb.push(")");
            let fetched: Vec<(String, Option<String>, String)> =
                qb.build_query_as().fetch_all(&mut *tx).await.map_err(db)?;
            for (id, created_by, updated_at) in fetched {
                existing_map.insert(id, (created_by, updated_at));
            }
        }
        // Compare instants, not text: stored rows say `Z`, chrono writes `+00:00`.
        let factory =
            |at: &str| chrono::DateTime::parse_from_rfc3339(at).is_ok_and(|t| t.timestamp() == 0);
        for row in rows {
            match existing_map.get(&row.id) {
                None => put(&mut tx, row).await?,
                // Refresh untouched factory built-ins so new defaults (e.g. unlimited step time)
                // reach existing databases without clobbering user edits or workspace overrides.
                Some((None, updated_at)) if factory(updated_at) => put(&mut tx, row).await?,
                Some(_) => {}
            }
        }
        normalize_legacy_budgets(&mut tx).await?;
        tx.commit().await.map_err(db)
    }

    /// Lift the retired 600 s factory step cap from every built-in row,
    /// including edited copies and `@workspace` overrides. Safe to repeat,
    /// e.g. after a state archive restores rows written by an older build.
    pub async fn normalize_preset_budgets(&self) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        normalize_legacy_budgets(&mut tx).await?;
        tx.commit().await.map_err(db)
    }

    pub async fn remove_preset(&self, key: &str) -> Result<bool> {
        let r = sqlx::query("DELETE FROM thread_flow_presets WHERE id = ?")
            .bind(key)
            .execute(&self.pool)
            .await
            .map_err(db)?;
        Ok(r.rows_affected() != 0)
    }

    /// A new run with its first checkpoints.
    pub async fn insert(&self, snap: &FlowRunSnapshot, notes: Payloads) -> Result<()> {
        let _write = self.writes.lock().await;
        let mut tx = self.pool.begin().await.map_err(db)?;
        put(&mut tx, &snap.run).await?;
        let mut payloads = vec![("run", run_header(&snap.run))];
        put_rows(&mut tx, &snap.steps.iter().collect::<Vec<_>>()).await?;
        payloads.extend(snap.steps.iter().map(|step| ("step", json!(step))));
        put_rows(&mut tx, &snap.checks.iter().collect::<Vec<_>>()).await?;
        payloads.extend(snap.checks.iter().map(|check| ("check", json!(check))));
        payloads.extend(notes);
        record(&mut tx, &snap.run.id, &mut payloads).await?;
        tx.commit().await.map_err(db)?;
        self.publish(&snap.run, payloads);
        Ok(())
    }

    /// Boxed: awaited at dozens of engine sites, each of which would
    /// otherwise copy this state machine (two snapshots) onto its poll frame.
    pub fn change<'a, T: Send + 'a>(
        &'a self,
        id: &'a str,
        f: impl FnOnce(&mut FlowRunSnapshot, &mut Payloads) -> Result<T> + Send + 'a,
    ) -> futures_util::future::BoxFuture<'a, Result<T>> {
        Box::pin(self.apply_change(id, f))
    }

    async fn apply_change<'a, T: Send + 'a>(
        &'a self,
        id: &'a str,
        f: impl FnOnce(&mut FlowRunSnapshot, &mut Payloads) -> Result<T> + Send + 'a,
    ) -> Result<T> {
        let _write = self.writes.lock().await;
        let mut tx = self.pool.begin().await.map_err(db)?;
        let before = snapshot(&mut tx, id).await?;
        let mut after = before.clone();
        let mut payloads = Vec::new();
        let result = f(&mut after, &mut payloads)?;
        if after.checks != before.checks {
            crate::engine::recount(&mut after);
        }
        // Settled history never counts against the live caps, so a flow
        // running for days cannot brick itself: only unfinished agents and
        // findings still in play do.
        let unfinished = after.agents.iter().filter(|a| a.finished_at.is_none());
        let in_play = after
            .findings
            .iter()
            .filter(|f| !matches!(f.status, FindingStatus::Refuted | FindingStatus::Deduped));
        if unfinished.count() > 1200
            || after.agents.len() > 10_000
            || after.tasks.len() > 400
            || after.questions.len() > 200
            || after.checks.len() > 200
            || in_play.count() > 800
        {
            return Err(Error::Conflict(
                "Thread Flow exceeded its snapshot row limits".into(),
            ));
        }
        if after != before {
            after.run.updated_at = Utc::now();
            if after.run != before.run {
                put(&mut tx, &after.run).await?;
                // Record metrics/summary separately from the run header.
                let mut header = after.run.clone();
                header.updated_at = before.run.updated_at;
                header.metrics = before.run.metrics.clone();
                header.summary_markdown = before.run.summary_markdown.clone();
                header.comparison = before.run.comparison.clone();
                if header != before.run {
                    let mut event = run_header(&after.run);
                    // The header leaves out the request, permission requests,
                    // configuration and digest (a run's repositories): a
                    // change to one of them reaches clients as a snapshot
                    // refetch.
                    if (
                        &after.run.prompt,
                        &after.run.permissions,
                        &after.run.waits,
                        &after.run.config,
                        &after.run.context_digest,
                    ) != (
                        &before.run.prompt,
                        &before.run.permissions,
                        &before.run.waits,
                        &before.run.config,
                        &before.run.context_digest,
                    ) {
                        event["_clipped"] = json!(true);
                    }
                    payloads.push(("run", event));
                }
                if after.run.metrics != before.run.metrics {
                    payloads.push(("metrics", json!(after.run.metrics)));
                }
                if after.run.summary_markdown != before.run.summary_markdown
                    || after.run.comparison != before.run.comparison
                {
                    payloads.push(("summary", json!({
                        "summary_markdown": after.run.summary_markdown, "comparison": after.run.comparison,
                    })));
                }
            }
            macro_rules! save {
                ($field:ident, $kind:literal) => {
                    changed(
                        &mut tx,
                        &mut payloads,
                        $kind,
                        &before.$field,
                        &after.$field,
                        |v| &v.id,
                    )
                    .await?;
                };
            }
            save!(steps, "step");
            save!(tasks, "task");
            save!(questions, "question");
            save!(findings, "finding");
            save!(agents, "agent");
            save!(checks, "check");
        }
        record(&mut tx, id, &mut payloads).await?;
        tx.commit().await.map_err(db)?;
        self.publish(&after.run, payloads);
        Ok(result)
    }

    pub async fn checkpoint(&self, run: &str, key: &str) -> Result<Option<Value>> {
        let value: Option<String> = sqlx::query_scalar(
            "SELECT payload_json -> '$.value' FROM thread_flow_events WHERE run_id = ? AND kind = 'checkpoint'
             AND json_extract(payload_json, '$.key') = ? ORDER BY seq DESC LIMIT 1",
        ).bind(run).bind(key).fetch_optional(self.pool.reader()).await.map_err(db)?;
        value
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(Error::from)
    }

    /// The longest `command` took to end when Otto ran it for a check of an
    /// earlier run in the same folder, in seconds.
    pub async fn took(&self, run: &ThreadFlowRun, command: &str) -> Result<Option<f64>> {
        sqlx::query_scalar(
            "SELECT max(json_extract(e.value, '$.duration_secs'))
             FROM thread_flow_runs r JOIN thread_flow_checks c ON c.run_id = r.id, json_each(c.evidence_json) e
             WHERE r.workspace_id = ? AND r.cwd = ? AND r.id <> ? AND trim(c.command) = ?
             AND json_extract(e.value, '$.run_by') = 'otto' AND json_extract(e.value, '$.exit_code') IS NOT NULL",
        )
        .bind(&run.workspace_id)
        .bind(&run.cwd)
        .bind(&run.id)
        .bind(command)
        .fetch_one(self.pool.reader())
        .await
        .map_err(db)
    }

    /// The latest value of every checkpoint of `run` whose key starts with
    /// `prefix`, by key.
    pub async fn checkpoints(&self, run: &str, prefix: &str) -> Result<Vec<Value>> {
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT json_extract(payload_json, '$.key'), payload_json -> '$.value' FROM thread_flow_events
             WHERE run_id = ? AND kind = 'checkpoint'
             AND substr(json_extract(payload_json, '$.key'), 1, length(?)) = ? ORDER BY seq",
        )
        .bind(run)
        .bind(prefix)
        .bind(prefix)
        .fetch_all(self.pool.reader())
        .await
        .map_err(db)?;
        let latest: std::collections::BTreeMap<String, String> = rows.into_iter().collect();
        (latest.values())
            .map(|value| serde_json::from_str(value).map_err(Error::from))
            .collect()
    }

    fn publish(&self, run: &ThreadFlowRun, payloads: Payloads) {
        for (kind, payload) in payloads {
            if kind != "checkpoint" {
                let _ = self.events.send(Event::ThreadFlowUpdated {
                    workspace_id: run.workspace_id.clone(),
                    run_id: run.id.clone(),
                    root_session_id: run.root_session_id.clone(),
                    kind: kind.into(),
                    payload,
                });
            }
        }
    }
}

async fn changed<T: Row + PartialEq>(
    conn: &mut SqliteConnection,
    out: &mut Payloads,
    kind: &'static str,
    before: &[T],
    after: &[T],
    id: impl Fn(&T) -> &Id,
) -> Result<()> {
    let old: HashMap<_, _> = before.iter().map(|row| (id(row), row)).collect();
    let changed: Vec<_> = after
        .iter()
        .filter(|row| old.get(id(row)).copied() != Some(*row))
        .collect();
    put_rows(conn, &changed).await?;
    for row in changed {
        out.push((kind, serde_json::to_value(row)?));
    }
    Ok(())
}

/// The live `run` event: status and progress, without the request text,
/// configuration, digest or summary (`metrics`/`summary` have their own events
/// and the snapshot carries everything).
fn run_header(run: &ThreadFlowRun) -> Value {
    let mut value = json!(run);
    if let Value::Object(map) = &mut value {
        for key in [
            "prompt",
            // Not every receiver may read the commands.
            "permissions",
            "waits",
            "config",
            "context_digest",
            "summary_markdown",
            "comparison",
            "metrics",
        ] {
            map.remove(key);
        }
    }
    value
}

/// Clip the longest strings until `value` serializes within `limit` bytes.
fn fit(value: &mut Value, limit: usize) -> bool {
    let mut cap = limit / 2;
    while value.to_string().len() > limit {
        if cap < 64 {
            return false;
        }
        clip_strings(value, cap);
        cap /= 2;
    }
    true
}

fn clip_strings(value: &mut Value, cap: usize) {
    match value {
        Value::String(s) if s.len() > cap => {
            s.truncate(s.floor_char_boundary(cap));
            s.push('…');
        }
        Value::Array(items) => items.iter_mut().for_each(|v| clip_strings(v, cap)),
        Value::Object(map) => map.values_mut().for_each(|v| clip_strings(v, cap)),
        _ => {}
    }
}

async fn normalize_legacy_budgets(conn: &mut SqliteConnection) -> Result<()> {
    // 600 s was the factory budget (default and every step) before unlimited
    // (0). Only a built-in row still exactly at those factory values is
    // lifted; a row with any other budget carries a person's deliberate caps.
    sqlx::query(
        "UPDATE thread_flow_presets SET config_json = json_set(config_json,
             '$.default_step_budget_secs', 0,
             '$.steps', json((SELECT json_group_array(json(json_set(step.value, '$.budget_secs', 0))
                 ORDER BY step.key) FROM json_each(config_json, '$.steps') AS step)))
         WHERE builtin = 1 AND json_extract(config_json, '$.default_step_budget_secs') = 600
         AND NOT EXISTS (SELECT 1 FROM json_each(config_json, '$.steps') AS step
             WHERE json_extract(step.value, '$.budget_secs') IS NOT 600)",
    )
    .execute(&mut *conn)
    .await
    .map_err(db)?;
    Ok(())
}

async fn record(conn: &mut SqliteConnection, run: &str, payloads: &mut Payloads) -> Result<()> {
    if payloads.is_empty() {
        return Ok(());
    }
    let now = Utc::now().to_rfc3339();
    let mut events = Vec::with_capacity(payloads.len());
    let mut keys = Vec::new();
    for (kind, value) in payloads.iter_mut() {
        let checkpoint = *kind == "checkpoint";
        let limit = if checkpoint { 128 * 1024 } else { 64 * 1024 };
        let mut serialized = value.to_string();
        if serialized.len() > limit {
            // Never fail a commit on one oversized text: clip it, keeping
            // a checkpoint's key intact (the envelope is well under 1 KiB).
            tracing::warn!(%run, %kind, "clipping an oversized Thread Flow audit payload");
            let target = if checkpoint {
                &mut value["value"]
            } else {
                &mut *value
            };
            if !fit(target, limit - 1024) {
                if checkpoint {
                    tracing::warn!(%run, "keeping an oversized Thread Flow checkpoint");
                } else if let Value::Object(map) = value {
                    map.retain(|_, v| !v.is_array() && !v.is_object());
                }
            }
            // The live event is incomplete: clients refetch the snapshot.
            if !checkpoint && let Value::Object(map) = value {
                map.insert("_clipped".into(), Value::Bool(true));
            }
            serialized = value.to_string();
        }
        if checkpoint && let Some(key) = value["key"].as_str() {
            keys.push(key.to_string());
        }
        events.push((*kind, serialized));
    }
    sqlx::query(
        "INSERT INTO thread_flow_events (run_id, kind, payload_json, created_at)
         SELECT ?1, value ->> 0, value ->> 1, ?2 FROM json_each(?3)",
    )
    .bind(run)
    .bind(&now)
    .bind(serde_json::to_string(&events)?)
    .execute(&mut *conn)
    .await
    .map_err(db)?;
    sqlx::query(
        "DELETE FROM thread_flow_events WHERE run_id = ?1 AND kind <> 'checkpoint' AND seq <= (
            SELECT seq FROM thread_flow_events WHERE run_id = ?1 AND kind <> 'checkpoint'
            ORDER BY seq DESC LIMIT 1 OFFSET 256
        )",
    )
    .bind(run)
    .execute(&mut *conn)
    .await
    .map_err(db)?;
    if !keys.is_empty() {
        // Only the newest checkpoint per key is ever read; drop superseded rows.
        sqlx::query(
            "DELETE FROM thread_flow_events WHERE run_id = ?1 AND kind = 'checkpoint'
             AND json_extract(payload_json, '$.key') IN (SELECT value FROM json_each(?2))
             AND seq < (SELECT max(newer.seq) FROM thread_flow_events AS newer
                 WHERE newer.run_id = ?1 AND newer.kind = 'checkpoint'
                 AND json_extract(newer.payload_json, '$.key')
                     = json_extract(thread_flow_events.payload_json, '$.key'))",
        )
        .bind(run)
        .bind(serde_json::to_string(&keys)?)
        .execute(&mut *conn)
        .await
        .map_err(db)?;
    }
    Ok(())
}
