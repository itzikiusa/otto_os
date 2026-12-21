use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use chrono::Utc;
use otto_core::{
    Error, Id, Result, cancel_signal::CancelSignal, event::Event, keyed_lock::KeyedLocks,
};
use otto_state::DbPool;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, SqliteConnection};
use tokio::sync::broadcast;

use crate::types::*;

const TASK_DEPS_CHECKPOINT: &str = "task-depends-on";
const CHECK_HELD_OUT_CHECKPOINT: &str = "check-held-out";

/// Point-in-time contention, SQL statement, and latency counters for [`Store`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StoreContentionMetrics {
    pub write_ops: u64,
    pub fast_path_ops: u64,
    pub contended_acquisitions: u64,
    pub lock_wait_ns: u64,
    pub max_lock_wait_ns: u64,
    pub update_duration_ns: u64,
    pub sql_statements: u64,
    pub p95_update_ns: u64,
    pub p95_lock_wait_ns: u64,
}

#[derive(Default)]
struct StoreMetrics {
    write_ops: AtomicU64,
    fast_path_ops: AtomicU64,
    contended_acquisitions: AtomicU64,
    lock_wait_ns: AtomicU64,
    max_lock_wait_ns: AtomicU64,
    update_duration_ns: AtomicU64,
    sql_statements: AtomicU64,
    update_samples_ns: std::sync::Mutex<Vec<u64>>,
    lock_wait_samples_ns: std::sync::Mutex<Vec<u64>>,
}

impl StoreMetrics {
    fn record_sql(&self, count: u64) {
        self.sql_statements.fetch_add(count, Ordering::Relaxed);
    }

    fn record_update_ns(&self, ns: u64) {
        self.update_duration_ns.fetch_add(ns, Ordering::Relaxed);
        let mut guard = self
            .update_samples_ns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.len() >= 4096 {
            let drain = guard.len() / 2;
            guard.drain(..drain);
        }
        guard.push(ns);
    }

    fn record_lock_wait_ns(&self, ns: u64) {
        self.lock_wait_ns.fetch_add(ns, Ordering::Relaxed);
        self.max_lock_wait_ns.fetch_max(ns, Ordering::Relaxed);
        let mut guard = self
            .lock_wait_samples_ns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.len() >= 4096 {
            let drain = guard.len() / 2;
            guard.drain(..drain);
        }
        guard.push(ns);
    }

    fn p95(samples: &std::sync::Mutex<Vec<u64>>) -> u64 {
        let mut v = samples
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if v.is_empty() {
            return 0;
        }
        v.sort_unstable();
        let idx = ((v.len() as f64) * 0.95).ceil() as usize;
        v[idx.saturating_sub(1).min(v.len() - 1)]
    }
}

pub(crate) struct AgentProgressUpdate<'a> {
    pub run_id: &'a str,
    pub step_id: &'a str,
    pub agent_id: &'a str,
    pub session: &'a Option<Id>,
    pub activity: Option<String>,
    pub status: AgentStatus,
    pub heartbeat: bool,
    pub elapsed: Duration,
}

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
    directions_json: Json => directions,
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
);

row!(ThreadFlowQuestion, "thread_flow_questions", "created_at, id";
    id, run_id, task_id, step_key, question, context, options_json: Json => options,
    status, answer, answered_by, blocking: Bool, created_at, answered_at,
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

async fn put<T: Row>(conn: &mut SqliteConnection, row: &T) -> Result<u64> {
    put_rows(conn, &[row]).await
}

async fn put_rows<T: Row>(conn: &mut SqliteConnection, rows: &[&T]) -> Result<u64> {
    if rows.is_empty() {
        return Ok(0);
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
    Ok(1)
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

async fn snapshot_counted(conn: &mut SqliteConnection, id: &str) -> Result<(FlowRunSnapshot, u64)> {
    let mut sql_count = 0u64;
    let run = get(conn, id).await?;
    sql_count += 1;
    let steps = children(conn, id).await?;
    sql_count += 1;
    let mut tasks: Vec<ThreadFlowTask> = children(conn, id).await?;
    sql_count += 1;
    sql_count += hydrate_task_deps(conn, id, &mut tasks).await?;
    let mut checks: Vec<ThreadFlowCheck> = children(conn, id).await?;
    sql_count += 1;
    sql_count += hydrate_check_held_out(conn, id, &mut checks).await?;
    let questions = children(conn, id).await?;
    sql_count += 1;
    let findings = children(conn, id).await?;
    sql_count += 1;
    let agents = children(conn, id).await?;
    sql_count += 1;
    Ok((
        FlowRunSnapshot {
            run,
            steps,
            tasks,
            questions,
            findings,
            agents,
            checks,
        },
        sql_count,
    ))
}

async fn snapshot(conn: &mut SqliteConnection, id: &str) -> Result<FlowRunSnapshot> {
    Ok(snapshot_counted(conn, id).await?.0)
}

fn check_held_out_ids(checks: &[ThreadFlowCheck]) -> Vec<Id> {
    let mut ids: Vec<Id> = checks
        .iter()
        .filter(|c| c.held_out)
        .map(|c| c.id.clone())
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

async fn hydrate_check_held_out(
    conn: &mut SqliteConnection,
    run_id: &str,
    checks: &mut [ThreadFlowCheck],
) -> Result<u64> {
    if checks.is_empty() {
        return Ok(0);
    }
    let value: Option<String> = sqlx::query_scalar(
        "SELECT payload_json -> '$.value' FROM thread_flow_events WHERE run_id = ?1 AND kind = 'checkpoint'
         AND json_extract(payload_json, '$.key') = ?2 ORDER BY seq DESC LIMIT 1",
    )
    .bind(run_id)
    .bind(CHECK_HELD_OUT_CHECKPOINT)
    .fetch_optional(&mut *conn)
    .await
    .map_err(db)?;
    let Some(raw) = value else {
        return Ok(1);
    };
    let held_out_ids: std::collections::HashSet<Id> = serde_json::from_str(&raw)?;
    for check in checks {
        check.held_out = held_out_ids.contains(&check.id);
    }
    Ok(1)
}

fn task_deps_map(tasks: &[ThreadFlowTask]) -> BTreeMap<Id, Vec<Id>> {
    tasks
        .iter()
        .filter(|t| !t.depends_on.is_empty())
        .map(|t| (t.id.clone(), t.depends_on.clone()))
        .collect()
}

async fn hydrate_task_deps(
    conn: &mut SqliteConnection,
    run_id: &str,
    tasks: &mut [ThreadFlowTask],
) -> Result<u64> {
    if tasks.is_empty() {
        return Ok(0);
    }
    let value: Option<String> = sqlx::query_scalar(
        "SELECT payload_json -> '$.value' FROM thread_flow_events WHERE run_id = ?1 AND kind = 'checkpoint'
         AND json_extract(payload_json, '$.key') = ?2 ORDER BY seq DESC LIMIT 1",
    )
    .bind(run_id)
    .bind(TASK_DEPS_CHECKPOINT)
    .fetch_optional(&mut *conn)
    .await
    .map_err(db)?;
    let Some(raw) = value else {
        return Ok(1);
    };
    let deps: BTreeMap<Id, Vec<Id>> = serde_json::from_str(&raw)?;
    for task in tasks {
        if let Some(prereqs) = deps.get(&task.id) {
            task.depends_on.clone_from(prereqs);
        }
    }
    Ok(1)
}

pub(crate) struct Store {
    pub(crate) pool: DbPool,
    events: broadcast::Sender<Event>,
    // Serialize commits and their live broadcasts per run so two writers on
    // the same run cannot deliver a newer snapshot followed by an older one,
    // while unrelated runs never block each other.
    writes: KeyedLocks<String>,
    metrics: StoreMetrics,
}

type Payloads = Vec<(&'static str, Value)>;

impl Store {
    pub fn new(pool: DbPool, events: broadcast::Sender<Event>) -> Self {
        Self {
            pool,
            events,
            writes: KeyedLocks::new(),
            metrics: StoreMetrics::default(),
        }
    }

    pub(crate) fn contention_metrics(&self) -> StoreContentionMetrics {
        StoreContentionMetrics {
            write_ops: self.metrics.write_ops.load(Ordering::Relaxed),
            fast_path_ops: self.metrics.fast_path_ops.load(Ordering::Relaxed),
            contended_acquisitions: self.metrics.contended_acquisitions.load(Ordering::Relaxed),
            lock_wait_ns: self.metrics.lock_wait_ns.load(Ordering::Relaxed),
            max_lock_wait_ns: self.metrics.max_lock_wait_ns.load(Ordering::Relaxed),
            update_duration_ns: self.metrics.update_duration_ns.load(Ordering::Relaxed),
            sql_statements: self.metrics.sql_statements.load(Ordering::Relaxed),
            p95_update_ns: StoreMetrics::p95(&self.metrics.update_samples_ns),
            p95_lock_wait_ns: StoreMetrics::p95(&self.metrics.lock_wait_samples_ns),
        }
    }

    #[cfg(test)]
    pub(crate) fn reset_contention_metrics(&self) {
        self.metrics.write_ops.store(0, Ordering::Relaxed);
        self.metrics.fast_path_ops.store(0, Ordering::Relaxed);
        self.metrics
            .contended_acquisitions
            .store(0, Ordering::Relaxed);
        self.metrics.lock_wait_ns.store(0, Ordering::Relaxed);
        self.metrics.max_lock_wait_ns.store(0, Ordering::Relaxed);
        self.metrics.update_duration_ns.store(0, Ordering::Relaxed);
        self.metrics.sql_statements.store(0, Ordering::Relaxed);
        self.metrics
            .update_samples_ns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        self.metrics
            .lock_wait_samples_ns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    async fn lock_run(&self, id: &str) -> tokio::sync::OwnedMutexGuard<()> {
        if let Some(guard) = self.writes.try_lock(id) {
            return guard;
        }
        self.metrics
            .contended_acquisitions
            .fetch_add(1, Ordering::Relaxed);
        let started = Instant::now();
        let guard = self.writes.lock(id).await;
        let waited_ns = started.elapsed().as_nanos().min(u64::MAX as u128) as u64;
        self.metrics.record_lock_wait_ns(waited_ns);
        guard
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
                None => {
                    put(&mut tx, row).await?;
                }
                // Refresh untouched factory built-ins so new defaults (e.g. unlimited step time)
                // reach existing databases without clobbering user edits or workspace overrides.
                Some((None, updated_at)) if factory(updated_at) => {
                    put(&mut tx, row).await?;
                }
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

    pub async fn insert(&self, snap: &FlowRunSnapshot) -> Result<()> {
        let _write = self.lock_run(&snap.run.id).await;
        let op_start = Instant::now();
        let mut tx = self.pool.begin().await.map_err(db)?;
        put(&mut tx, &snap.run).await?;
        let mut payloads = vec![("run", run_header(&snap.run))];
        put_rows(&mut tx, &snap.steps.iter().collect::<Vec<_>>()).await?;
        payloads.extend(snap.steps.iter().map(|step| ("step", json!(step))));
        if !snap.tasks.is_empty() {
            put_rows(&mut tx, &snap.tasks.iter().collect::<Vec<_>>()).await?;
            payloads.extend(snap.tasks.iter().map(|task| ("task", json!(task))));
            let deps = task_deps_map(&snap.tasks);
            if !deps.is_empty() {
                payloads.push((
                    "checkpoint",
                    json!({"key": TASK_DEPS_CHECKPOINT, "value": deps}),
                ));
            }
        }
        put_rows(&mut tx, &snap.checks.iter().collect::<Vec<_>>()).await?;
        payloads.extend(snap.checks.iter().map(|check| ("check", json!(check))));
        let held_out = check_held_out_ids(&snap.checks);
        if !held_out.is_empty() {
            payloads.push((
                "checkpoint",
                json!({"key": CHECK_HELD_OUT_CHECKPOINT, "value": held_out}),
            ));
        }
        record(&mut tx, &snap.run.id, &mut payloads).await?;
        tx.commit().await.map_err(db)?;
        self.publish(&snap.run, payloads);
        self.metrics.record_sql(
            2 + u64::from(!snap.steps.is_empty())
                + u64::from(!snap.tasks.is_empty())
                + u64::from(!snap.checks.is_empty())
                + 2,
        );
        self.metrics.write_ops.fetch_add(1, Ordering::Relaxed);
        self.metrics
            .record_update_ns(op_start.elapsed().as_nanos().min(u64::MAX as u128) as u64);
        Ok(())
    }

    /// Targeted single-row fast-path for frequent agent heartbeats and activity
    /// updates. Reads only the touched rows on the reader pool and acquires the
    /// SQLite writer lock only for the brief single-row commit when state changed.
    pub(crate) async fn update_agent_progress(
        &self,
        update: AgentProgressUpdate<'_>,
        cancel: &CancelSignal,
    ) -> Result<()> {
        let _write = self.lock_run(update.run_id).await;
        if cancel.is_cancelled() {
            return Ok(());
        }
        let op_start = Instant::now();
        let mut sql_count = 0u64;
        let (run, step, agent, updated_task, step_changed, metrics_changed, agent_changed) = {
            let mut rtx = self.pool.begin_read().await.map_err(db)?;
            let mut run: ThreadFlowRun = get(&mut rtx, update.run_id).await?;
            sql_count += 1;
            if !matches!(run.status, RunStatus::Running | RunStatus::WaitingInput)
                || run.current_step_id.as_deref() != Some(update.step_id)
            {
                self.metrics.record_sql(sql_count);
                return Ok(());
            }
            let step_row: Option<String> =
                sqlx::query_scalar(select::<ThreadFlowStep>("WHERE id = ?1 AND run_id = ?2"))
                    .bind(update.step_id)
                    .bind(update.run_id)
                    .fetch_optional(&mut *rtx)
                    .await
                    .map_err(db)?;
            sql_count += 1;
            let Some(step_row) = step_row else {
                self.metrics.record_sql(sql_count);
                return Ok(());
            };
            let mut step: ThreadFlowStep = decode(&step_row)?;
            if !matches!(step.status, StepStatus::Running | StepStatus::WaitingInput) {
                self.metrics.record_sql(sql_count);
                return Ok(());
            }
            let agent_row: Option<String> =
                sqlx::query_scalar(select::<ThreadFlowAgent>("WHERE id = ?1 AND run_id = ?2"))
                    .bind(update.agent_id)
                    .bind(update.run_id)
                    .fetch_optional(&mut *rtx)
                    .await
                    .map_err(db)?;
            sql_count += 1;
            let Some(agent_row) = agent_row else {
                self.metrics.record_sql(sql_count);
                return Ok(());
            };
            let before_agent: ThreadFlowAgent = decode(&agent_row)?;
            let mut agent = before_agent.clone();
            let now = Utc::now();
            agent.session_id.clone_from(update.session);
            if agent.status != AgentStatus::WaitingLock || update.status == AgentStatus::Stalled {
                agent.status = update.status;
                if let Some(activity) = update.activity {
                    agent.activity = crate::token_opt::clip(&activity, 300).into();
                }
            }
            if update.heartbeat {
                agent.last_heartbeat_at = now;
            }
            let active = crate::watchdog::active_secs(update.elapsed, agent.lock_wait_secs);
            let delta = active.saturating_sub(agent.active_secs);
            agent.active_secs += delta;

            let mut updated_task: Option<ThreadFlowTask> = None;
            if let Some(task_id) = agent.task_id.as_deref()
                && matches!(agent.role, AgentRole::Implementer | AgentRole::Fixer)
                && update.session.is_some()
            {
                let task_row: Option<String> =
                    sqlx::query_scalar(select::<ThreadFlowTask>("WHERE id = ?1 AND run_id = ?2"))
                        .bind(task_id)
                        .bind(update.run_id)
                        .fetch_optional(&mut *rtx)
                        .await
                        .map_err(db)?;
                sql_count += 1;
                if let Some(task_row) = task_row {
                    let mut task: ThreadFlowTask = decode(&task_row)?;
                    if &task.assigned_session_id != update.session {
                        sql_count += hydrate_task_deps(
                            &mut rtx,
                            update.run_id,
                            std::slice::from_mut(&mut task),
                        )
                        .await?;
                        task.assigned_session_id.clone_from(update.session);
                        task.updated_at = now;
                        updated_task = Some(task);
                    }
                }
            }

            let mut step_changed = false;
            let mut metrics_changed = false;
            if delta > 0 {
                let before_step = step.clone();
                step.active_secs = step.active_secs.saturating_add(delta);
                step_changed = step != before_step;

                let budget_sum: i64 = sqlx::query_scalar(
                    "SELECT COALESCE(SUM(budget_secs), 0) FROM thread_flow_steps WHERE run_id = ?1 AND status <> 'skipped'",
                )
                .bind(update.run_id)
                .fetch_one(&mut *rtx)
                .await
                .map_err(db)?;
                sql_count += 1;
                let budget = u64::try_from(budget_sum).unwrap_or(0);
                let before_metrics = run.metrics.clone();
                run.metrics.active_secs = run.metrics.active_secs.saturating_add(delta);
                run.metrics.budget_utilization_pct = if let Some(cap) = run.config.max_total_tokens
                {
                    100.0 * run.metrics.tokens_in.saturating_add(run.metrics.tokens_out) as f64
                        / cap.max(1) as f64
                } else if budget > 0 {
                    100.0 * run.metrics.active_secs as f64 / budget as f64
                } else {
                    0.0
                };
                metrics_changed = run.metrics != before_metrics;
            }
            let agent_changed = agent != before_agent;
            run.updated_at = now;
            rtx.commit().await.map_err(db)?;
            (
                run,
                step,
                agent,
                updated_task,
                step_changed,
                metrics_changed,
                agent_changed,
            )
        };

        if agent_changed || step_changed || metrics_changed || updated_task.is_some() {
            let mut payloads = Vec::new();
            let ts = run
                .updated_at
                .to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true);
            let mut tx = self.pool.begin().await.map_err(db)?;
            if metrics_changed {
                sqlx::query(
                    "UPDATE thread_flow_runs SET metrics_json = ?1, updated_at = ?2 WHERE id = ?3",
                )
                .bind(serde_json::to_string(&run.metrics)?)
                .bind(&ts)
                .bind(&run.id)
                .execute(&mut *tx)
                .await
                .map_err(db)?;
                sql_count += 1;
                payloads.push(("metrics", json!(run.metrics)));
            } else {
                sqlx::query("UPDATE thread_flow_runs SET updated_at = ?1 WHERE id = ?2")
                    .bind(&ts)
                    .bind(&run.id)
                    .execute(&mut *tx)
                    .await
                    .map_err(db)?;
                sql_count += 1;
            }
            if step_changed {
                sql_count += put(&mut tx, &step).await?;
                payloads.push(("step", serde_json::to_value(&step)?));
            }
            if let Some(ref task) = updated_task {
                sql_count += put(&mut tx, task).await?;
                payloads.push(("task", serde_json::to_value(task)?));
            }
            if agent_changed {
                sql_count += put(&mut tx, &agent).await?;
                payloads.push(("agent", serde_json::to_value(&agent)?));
            }
            sql_count += record(&mut tx, update.run_id, &mut payloads).await?;
            tx.commit().await.map_err(db)?;
            self.publish(&run, payloads);
        }
        self.metrics.record_sql(sql_count);
        self.metrics.fast_path_ops.fetch_add(1, Ordering::Relaxed);
        self.metrics
            .record_update_ns(op_start.elapsed().as_nanos().min(u64::MAX as u128) as u64);
        Ok(())
    }

    /// Targeted single-row fast-path for host resource snapshots on a run.
    pub(crate) async fn update_run_resources(
        &self,
        id: &str,
        sample: &ResourceSnapshot,
    ) -> Result<bool> {
        let _write = self.lock_run(id).await;
        let op_start = Instant::now();
        let mut sql_count = 0u64;
        let mut run: ThreadFlowRun = {
            let mut rtx = self.pool.begin_read().await.map_err(db)?;
            let run = get(&mut rtx, id).await?;
            sql_count += 1;
            rtx.commit().await.map_err(db)?;
            run
        };
        let mut updated = false;
        if !run.status.terminal() && run.metrics.resources.as_ref() != Some(sample) {
            run.metrics.resources = Some(sample.clone());
            run.updated_at = Utc::now();
            let ts = run
                .updated_at
                .to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true);
            let mut tx = self.pool.begin().await.map_err(db)?;
            sqlx::query(
                "UPDATE thread_flow_runs SET metrics_json = ?1, updated_at = ?2 WHERE id = ?3",
            )
            .bind(serde_json::to_string(&run.metrics)?)
            .bind(&ts)
            .bind(&run.id)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
            sql_count += 1;
            let mut payloads = vec![("metrics", json!(run.metrics))];
            sql_count += record(&mut tx, id, &mut payloads).await?;
            tx.commit().await.map_err(db)?;
            self.publish(&run, payloads);
            updated = true;
        }
        self.metrics.record_sql(sql_count);
        self.metrics.fast_path_ops.fetch_add(1, Ordering::Relaxed);
        self.metrics
            .record_update_ns(op_start.elapsed().as_nanos().min(u64::MAX as u128) as u64);
        Ok(updated)
    }

    /// Targeted fast-path for heavy-lock holder/queue metrics and releasing
    /// agents that are no longer waiting on the heavy lock.
    pub(crate) async fn update_lock_metrics(
        &self,
        id: &str,
        state: &crate::heavy_lock::HeavyLockStatus,
    ) -> Result<()> {
        let _write = self.lock_run(id).await;
        let op_start = Instant::now();
        let mut sql_count = 0u64;
        let (mut run, released_agents, next_holder, next_depth, metrics_changed) = {
            let mut rtx = self.pool.begin_read().await.map_err(db)?;
            let run: ThreadFlowRun = get(&mut rtx, id).await?;
            sql_count += 1;
            let waiting_rows: Vec<String> = sqlx::query_scalar(select::<ThreadFlowAgent>(
                "WHERE run_id = ?1 AND status = 'waiting_lock' AND finished_at IS NULL",
            ))
            .bind(id)
            .fetch_all(&mut *rtx)
            .await
            .map_err(db)?;
            sql_count += 1;
            rtx.commit().await.map_err(db)?;
            let mut released_agents = Vec::new();
            for raw in &waiting_rows {
                let mut agent: ThreadFlowAgent = decode(raw)?;
                if !state
                    .waiting
                    .iter()
                    .any(|waiter| waiter.agent_id == agent.id)
                    && !state
                        .holders
                        .iter()
                        .any(|holder| holder.agent_id == agent.id)
                {
                    agent.status = AgentStatus::Running;
                    agent.activity = "Running".into();
                    agent.last_heartbeat_at = Utc::now();
                    released_agents.push(agent);
                }
            }
            let next_holder = state
                .holders
                .iter()
                .find(|h| h.run_id == run.id)
                .map(|h| h.agent_id.clone());
            let next_depth = state
                .waiting
                .iter()
                .filter(|waiter| waiter.run_id == run.id)
                .count();
            let metrics_changed = run.metrics.heavy_lock_holder != next_holder
                || run.metrics.heavy_lock_queue_depth != next_depth;
            (
                run,
                released_agents,
                next_holder,
                next_depth,
                metrics_changed,
            )
        };
        if metrics_changed || !released_agents.is_empty() {
            let mut payloads = Vec::new();
            run.metrics.heavy_lock_holder = next_holder;
            run.metrics.heavy_lock_queue_depth = next_depth;
            run.updated_at = Utc::now();
            let ts = run
                .updated_at
                .to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true);
            let mut tx = self.pool.begin().await.map_err(db)?;
            if metrics_changed {
                sqlx::query(
                    "UPDATE thread_flow_runs SET metrics_json = ?1, updated_at = ?2 WHERE id = ?3",
                )
                .bind(serde_json::to_string(&run.metrics)?)
                .bind(&ts)
                .bind(&run.id)
                .execute(&mut *tx)
                .await
                .map_err(db)?;
                sql_count += 1;
                payloads.push(("metrics", json!(run.metrics)));
            } else {
                sqlx::query("UPDATE thread_flow_runs SET updated_at = ?1 WHERE id = ?2")
                    .bind(&ts)
                    .bind(&run.id)
                    .execute(&mut *tx)
                    .await
                    .map_err(db)?;
                sql_count += 1;
            }
            if !released_agents.is_empty() {
                let refs: Vec<&ThreadFlowAgent> = released_agents.iter().collect();
                sql_count += put_rows(&mut tx, &refs).await?;
                for agent in released_agents {
                    payloads.push(("agent", serde_json::to_value(&agent)?));
                }
            }
            sql_count += record(&mut tx, id, &mut payloads).await?;
            tx.commit().await.map_err(db)?;
            self.publish(&run, payloads);
        }
        self.metrics.record_sql(sql_count);
        self.metrics.fast_path_ops.fetch_add(1, Ordering::Relaxed);
        self.metrics
            .record_update_ns(op_start.elapsed().as_nanos().min(u64::MAX as u128) as u64);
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
        let _write = self.lock_run(id).await;
        let op_start = Instant::now();
        // Read the consistent snapshot on the reader pool while holding only
        // this run's lock, so unrelated runs never contend on the SQLite writer
        // lock during snapshot decode, clone, or closure execution.
        let (before, mut sql_count) = {
            let mut rtx = self.pool.begin_read().await.map_err(db)?;
            let (snap, reads) = snapshot_counted(&mut rtx, id).await?;
            rtx.commit().await.map_err(db)?;
            (snap, reads)
        };
        let mut after = before.clone();
        let mut payloads = Vec::new();
        let result = f(&mut after, &mut payloads)?;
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
            self.metrics.record_sql(sql_count);
            return Err(Error::Conflict(
                "Thread Flow exceeded its snapshot row limits".into(),
            ));
        }
        let mutated = after != before;
        if mutated || !payloads.is_empty() {
            let mut tx = self.pool.begin().await.map_err(db)?;
            if mutated {
                after.run.updated_at = Utc::now();
                if after.run != before.run {
                    sql_count += put(&mut tx, &after.run).await?;
                    // Record metrics/summary separately from the run header.
                    let mut header = after.run.clone();
                    header.updated_at = before.run.updated_at;
                    header.metrics = before.run.metrics.clone();
                    header.summary_markdown = before.run.summary_markdown.clone();
                    header.comparison = before.run.comparison.clone();
                    if header != before.run {
                        let mut event = run_header(&after.run);
                        // The header leaves out the request, configuration and
                        // digest (a run's repositories): a change to one of them
                        // reaches clients as a snapshot refetch.
                        if (
                            &after.run.prompt,
                            &after.run.config,
                            &after.run.context_digest,
                        ) != (
                            &before.run.prompt,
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
                        payloads.push((
                            "summary",
                            json!({
                                "summary_markdown": after.run.summary_markdown,
                                "comparison": after.run.comparison,
                            }),
                        ));
                    }
                }
                macro_rules! save {
                    ($field:ident, $kind:literal) => {
                        sql_count += changed(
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
                let before_deps = task_deps_map(&before.tasks);
                let after_deps = task_deps_map(&after.tasks);
                if after_deps != before_deps {
                    payloads.push((
                        "checkpoint",
                        json!({"key": TASK_DEPS_CHECKPOINT, "value": after_deps}),
                    ));
                }
                let before_held = check_held_out_ids(&before.checks);
                let after_held = check_held_out_ids(&after.checks);
                if after_held != before_held {
                    payloads.push((
                        "checkpoint",
                        json!({"key": CHECK_HELD_OUT_CHECKPOINT, "value": after_held}),
                    ));
                }
            }
            sql_count += record(&mut tx, id, &mut payloads).await?;
            tx.commit().await.map_err(db)?;
            self.publish(&after.run, payloads);
        }
        self.metrics.record_sql(sql_count);
        self.metrics.write_ops.fetch_add(1, Ordering::Relaxed);
        self.metrics
            .record_update_ns(op_start.elapsed().as_nanos().min(u64::MAX as u128) as u64);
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
) -> Result<u64> {
    let old: HashMap<_, _> = before.iter().map(|row| (id(row), row)).collect();
    let changed: Vec<_> = after
        .iter()
        .filter(|row| old.get(id(row)).copied() != Some(*row))
        .collect();
    let sql_count = put_rows(conn, &changed).await?;
    for row in changed {
        out.push((kind, serde_json::to_value(row)?));
    }
    Ok(sql_count)
}

/// The live `run` event: status and progress, without the request text,
/// configuration, digest or summary (`metrics`/`summary` have their own events
/// and the snapshot carries everything).
fn run_header(run: &ThreadFlowRun) -> Value {
    let mut value = json!(run);
    if let Value::Object(map) = &mut value {
        for key in [
            "prompt",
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

async fn record(conn: &mut SqliteConnection, run: &str, payloads: &mut Payloads) -> Result<u64> {
    if payloads.is_empty() {
        return Ok(0);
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
    let mut sql_count = 0u64;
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
    sql_count += 1;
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
    sql_count += 1;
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
        sql_count += 1;
    }
    Ok(sql_count)
}
