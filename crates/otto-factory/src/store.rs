//! SQLite persistence (migrations 0313 and 0318): items, their start queue,
//! gates, log, finding marks and the workspace settings.

use std::collections::HashMap;

use chrono::{DateTime, Duration, Utc};
use otto_core::{Error, Id, Result, new_id};
use otto_state::DbPool;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{Row, sqlite::SqliteRow};

use crate::machine::{Derived, Mark, StoredGate, WantedGate};
use crate::types::*;

fn db(err: sqlx::Error) -> Error {
    Error::Internal(format!("factory SQLite: {err}"))
}

fn ts(t: DateTime<Utc>) -> String {
    t.to_rfc3339()
}

fn parse_ts(s: Option<String>) -> Option<DateTime<Utc>> {
    s.and_then(|s| DateTime::parse_from_rfc3339(&s).ok())
        .map(|t| t.with_timezone(&Utc))
}

/// The derived summary cached on the item row.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Cached {
    pub derived: Derived,
    pub open_gates: u32,
    pub cost: FactoryCost,
    pub pr: Option<FactoryPrRef>,
    pub result: Option<FactoryResult>,
}

/// Who a run starts for: the item's creator, or the person who later queued
/// or started it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StartAs {
    pub user: Id,
    /// At this Mac ([`AuthContext::is_person`](otto_core::auth::AuthContext)).
    pub person: bool,
    /// A signed-in person's own credential, not an agent's.
    pub human: bool,
}

/// Who named an item's base branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BaseFrom {
    Item,
    Workspace,
}

/// A flow run no item stands for.
#[derive(Debug, Clone)]
pub struct LooseRun {
    pub workspace_id: Id,
    pub created_by: Id,
    pub title: String,
    pub status: otto_flows::types::RunStatus,
}

/// An attachment kept for a waiting item (`<dir>/<item>/<file>`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct KeptFile {
    pub name: Option<String>,
    pub mime: String,
    pub bytes: u64,
    pub file: String,
}

/// `extras_json`: what the run is handed besides the request, and what only
/// the daemon needs.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Extras {
    pub skills: Vec<String>,
    pub links: Vec<String>,
    pub instructions: String,
    pub attachments: Vec<KeptFile>,
    /// Who created the item (`None` on items from before 0318).
    pub created_as: Option<StartAs>,
    /// Who last changed what will run, or asked for its start since.
    pub start_as: Option<StartAs>,
    /// A picked repository that is registered in another workspace (a
    /// checkout has one home), so only this item may work in it from here.
    pub picked: Option<String>,
    /// An agent wrote the item's own settings.
    pub agent_config: bool,
    /// The canonical folder the item was created for; its run works there or
    /// not at all (`None` on items from before it was kept).
    pub cwd: Option<String>,
    /// Who named the base branch the run is built from (`None` = the one that
    /// was checked out).
    pub base: Option<BaseFrom>,
    /// The flow the run was started with.
    pub ran: Option<FlowRef>,
    /// When Otto last carried the run on after a restart.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub carried_on_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
pub struct ItemRow {
    pub id: Id,
    pub workspace_id: Id,
    pub seq: i64,
    pub title: String,
    pub kind: FactoryKind,
    pub request: String,
    pub repo_id: Option<Id>,
    pub repo_name: Option<String>,
    pub base_branch: Option<String>,
    pub depth: FactoryDepth,
    pub autonomy: FactoryAutonomy,
    pub source: FactorySource,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub flow_run_id: Option<Id>,
    pub state: FactoryState,
    pub cached: Cached,
    pub error: Option<String>,
    pub done_without_pr: bool,
    pub pr_draft: bool,
    pub rev: u64,
    pub created_by: Id,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub flow_id: Option<Id>,
    pub config: Option<Value>,
    pub extras: Extras,
    pub folder: Option<String>,
    /// Waits in the start queue.
    pub auto_start: bool,
    /// The run being started right now.
    pub starting_run_id: Option<Id>,
}

impl ItemRow {
    /// The folder a person picked for this item, if it needs that pick.
    pub fn picked(&self) -> Option<&str> {
        self.folder.as_deref().or(self.extras.picked.as_deref())
    }

    /// Has no run and none is being started: it waits, or its start failed.
    /// Its set-up may change and it can (again) start.
    pub fn startable(&self) -> bool {
        matches!(self.state, FactoryState::Queued | FactoryState::Failed)
            && self.flow_run_id.is_none()
            && self.starting_run_id.is_none()
    }

    /// Queued, but not in the start queue: it starts only when a person says so.
    pub fn held(&self) -> bool {
        self.state == FactoryState::Queued && self.startable() && !self.auto_start
    }

    /// Who its run starts for: who last changed what runs or asked for the
    /// start, else who created it.
    pub fn starts_for(&self) -> StartAs {
        (self.extras.start_as.clone())
            .or_else(|| self.extras.created_as.clone())
            .unwrap_or_else(|| StartAs {
                user: self.created_by.clone(),
                ..StartAs::default()
            })
    }

    pub fn key(&self) -> String {
        format!("F-{}", self.seq)
    }

    fn from_row(r: &SqliteRow) -> Result<Self> {
        let get = |c: &str| -> Result<String> { r.try_get(c).map_err(db) };
        let opt = |c: &str| -> Result<Option<String>> { r.try_get(c).map_err(db) };
        let word = |c: &str| -> Result<String> { get(c) };
        Ok(Self {
            id: get("id")?,
            workspace_id: get("workspace_id")?,
            seq: r.try_get("seq").map_err(db)?,
            title: get("title")?,
            kind: FactoryKind::parse(&word("kind")?).unwrap_or(FactoryKind::Feature),
            request: get("request")?,
            repo_id: opt("repo_id")?,
            repo_name: opt("repo_name")?,
            base_branch: opt("base_branch")?,
            depth: FactoryDepth::parse(&word("depth")?).unwrap_or(FactoryDepth::Standard),
            autonomy: FactoryAutonomy::parse(&word("autonomy")?)
                .unwrap_or(FactoryAutonomy::AskBeforeShip),
            source: serde_json::from_str(&get("source_json")?).unwrap_or_default(),
            provider: opt("provider")?,
            model: opt("model")?,
            flow_run_id: opt("flow_run_id")?,
            state: FactoryState::parse(&word("state")?).unwrap_or(FactoryState::Queued),
            cached: serde_json::from_str(&get("derived_json")?).unwrap_or_default(),
            error: opt("error")?,
            done_without_pr: r.try_get::<i64, _>("done_without_pr").map_err(db)? != 0,
            pr_draft: r.try_get::<i64, _>("pr_draft").map_err(db)? != 0,
            rev: r.try_get::<i64, _>("rev").map_err(db)?.max(0) as u64,
            created_by: get("created_by")?,
            created_at: parse_ts(Some(get("created_at")?)).unwrap_or_default(),
            updated_at: parse_ts(Some(get("updated_at")?)).unwrap_or_default(),
            finished_at: parse_ts(opt("finished_at")?),
            flow_id: opt("flow_id")?,
            config: opt("config_json")?.and_then(|j| serde_json::from_str(&j).ok()),
            extras: opt("extras_json")?
                .and_then(|j| serde_json::from_str(&j).ok())
                .unwrap_or_default(),
            folder: opt("folder")?,
            auto_start: r.try_get::<i64, _>("auto_start").map_err(db)? != 0,
            starting_run_id: opt("starting_run_id")?,
        })
    }
}

/// A new item's fields.
pub struct NewItem {
    pub id: Id,
    pub workspace_id: Id,
    pub title: String,
    pub kind: FactoryKind,
    pub request: String,
    pub repo_id: Option<Id>,
    pub repo_name: String,
    pub base_branch: Option<String>,
    pub depth: FactoryDepth,
    pub autonomy: FactoryAutonomy,
    pub source: FactorySource,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub created_by: Id,
    pub flow_id: Option<Id>,
    pub config: Option<Value>,
    pub extras: Extras,
    pub folder: Option<String>,
    /// Joins the start queue.
    pub auto_start: bool,
}

/// What an item's set-up becomes ([`Store::set_setup`]).
pub struct Setup {
    pub kind: FactoryKind,
    pub depth: FactoryDepth,
    pub autonomy: FactoryAutonomy,
    pub flow_id: Option<Id>,
    pub config: Option<Value>,
    pub extras: Extras,
}

/// The list's `state` filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListFilter {
    Active,
    Done,
    #[default]
    All,
}

/// A stored gate row with the key it was raised for.
#[derive(Debug, Clone)]
pub struct GateRow {
    pub key: String,
    pub gate: FactoryGate,
}

impl GateRow {
    pub fn stored(&self) -> StoredGate {
        StoredGate {
            id: self.gate.id.clone(),
            key: self.key.clone(),
            kind: self.gate.kind,
            stage: self.gate.stage,
            title: self.gate.title.clone(),
            status: self.gate.status,
        }
    }
}

#[derive(Clone)]
pub struct Store {
    pub pool: DbPool,
}

const FINISHED: &str = "('done','stopped','failed')";
/// Items in the start queue; they start in the order [`QUEUE_ORDER`].
const WAITS: &str = "archived_at IS NULL AND auto_start = 1 AND state = 'queued'
     AND flow_run_id IS NULL AND starting_run_id IS NULL";
const QUEUE_ORDER: &str = "enqueued_at, seq";
/// Without a run: waiting, or its start failed.
const STARTABLE: &str = "archived_at IS NULL AND state IN ('queued','failed')
     AND flow_run_id IS NULL AND starting_run_id IS NULL";
/// Nothing starts in an archived workspace.
const OPEN_WORKSPACE: &str = "NOT EXISTS (SELECT 1 FROM workspaces w
     WHERE w.id = factory_items.workspace_id AND w.archived <> 0)";
/// Items that hold a slot: being started, or with a run that is still there
/// and neither settled nor paused by a person. A daemon restart is no
/// person's pause ([`otto_flows::factory_hooks::INTERRUPTED`]): the item
/// keeps its slot until somebody resumes or stops it.
const HOLDS_SLOT: &str = "archived_at IS NULL AND (starting_run_id IS NOT NULL OR EXISTS (
       SELECT 1 FROM thread_flow_runs r WHERE r.id = factory_items.flow_run_id
         AND (factory_items.state IN ('queued','running','needs_you','waiting','failing')
              OR (factory_items.state = 'paused' AND r.status = 'paused'
                  AND r.error_message LIKE 'Daemon restarted%'))))";

impl Store {
    pub fn new(pool: DbPool) -> Self {
        Self { pool }
    }

    pub async fn create(&self, item: NewItem) -> Result<ItemRow> {
        let id = item.id.clone();
        let now = ts(Utc::now());
        // The UNIQUE (workspace_id, seq) settles two concurrent creates: the
        // loser takes the next number.
        for _ in 0..5 {
            let inserted = sqlx::query(
                "INSERT INTO factory_items (id, workspace_id, seq, title, kind, request, repo_id,
                   repo_name, base_branch, depth, autonomy, source_json, provider, model,
                   created_by, created_at, updated_at, flow_id, config_json, extras_json, folder,
                   auto_start, enqueued_at)
                 VALUES (?, ?, (SELECT COALESCE(MAX(seq), 0) + 1 FROM factory_items WHERE workspace_id = ?),
                   ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&id)
            .bind(&item.workspace_id)
            .bind(&item.workspace_id)
            .bind(&item.title)
            .bind(item.kind.as_str())
            .bind(&item.request)
            .bind(&item.repo_id)
            .bind(&item.repo_name)
            .bind(&item.base_branch)
            .bind(item.depth.as_str())
            .bind(item.autonomy.as_str())
            .bind(serde_json::to_string(&item.source)?)
            .bind(&item.provider)
            .bind(&item.model)
            .bind(&item.created_by)
            .bind(&now)
            .bind(&now)
            .bind(&item.flow_id)
            .bind(item.config.as_ref().map(Value::to_string))
            .bind(serde_json::to_string(&item.extras)?)
            .bind(&item.folder)
            .bind(item.auto_start)
            .bind(item.auto_start.then_some(&now))
            .execute(self.pool.writer())
            .await;
            match inserted {
                Ok(_) => return self.item(&id).await,
                Err(sqlx::Error::Database(e)) if e.is_unique_violation() => continue,
                Err(e) => return Err(db(e)),
            }
        }
        Err(Error::Conflict(
            "could not number the item; try again".into(),
        ))
    }

    /// A live (not archived) item.
    pub async fn item(&self, id: &str) -> Result<ItemRow> {
        let row = sqlx::query("SELECT * FROM factory_items WHERE id = ? AND archived_at IS NULL")
            .bind(id)
            .fetch_optional(self.pool.reader())
            .await
            .map_err(db)?
            .ok_or_else(|| Error::NotFound("factory item".into()))?;
        ItemRow::from_row(&row)
    }

    /// Active items first (newest change first), then those finished within
    /// the last 7 days.
    pub async fn items(&self, wid: &str, filter: ListFilter, limit: u32) -> Result<Vec<ItemRow>> {
        let since = ts(Utc::now() - Duration::days(7));
        let active = format!("state NOT IN {FINISHED}");
        let recent = format!("(state IN {FINISHED} AND COALESCE(finished_at, updated_at) >= ?)");
        let wanted = match filter {
            ListFilter::Active => active,
            ListFilter::Done => recent,
            ListFilter::All => format!("({active} OR {recent})"),
        };
        let sql = format!(
            "SELECT * FROM factory_items WHERE workspace_id = ? AND archived_at IS NULL AND {wanted}
             ORDER BY (state IN {FINISHED}), updated_at DESC LIMIT ?"
        );
        let mut q = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(wid);
        if filter != ListFilter::Active {
            q = q.bind(&since);
        }
        let rows = q
            .bind(i64::from(limit))
            .fetch_all(self.pool.reader())
            .await
            .map_err(db)?;
        rows.iter().map(ItemRow::from_row).collect()
    }

    /// The live items a flow run backs.
    pub async fn items_for_run(&self, run: &str) -> Result<Vec<Id>> {
        sqlx::query_scalar(
            "SELECT id FROM factory_items WHERE flow_run_id = ? AND archived_at IS NULL",
        )
        .bind(run)
        .fetch_all(self.pool.reader())
        .await
        .map_err(db)
    }

    /// `run`, unless an item stands (or stood) for it.
    pub async fn run_without_item(&self, run: &str) -> Result<Option<LooseRun>> {
        let row: Option<(Id, Id, String, String)> = sqlx::query_as(
            "SELECT workspace_id, created_by, title, status FROM thread_flow_runs r
             WHERE r.id = ? AND NOT EXISTS (SELECT 1 FROM factory_items i
               WHERE i.flow_run_id = r.id OR i.starting_run_id = r.id)",
        )
        .bind(run)
        .fetch_optional(self.pool.reader())
        .await
        .map_err(db)?;
        row.map(|(workspace_id, created_by, title, status)| {
            Ok(LooseRun {
                workspace_id,
                created_by,
                title,
                status: serde_json::from_value(status.into())?,
            })
        })
        .transpose()
    }

    /// Live items with a run that is not finished (to resync after a gap).
    pub async fn active_with_run(&self) -> Result<Vec<Id>> {
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT id FROM factory_items WHERE archived_at IS NULL AND flow_run_id IS NOT NULL
             AND state NOT IN {FINISHED}"
        )))
        .fetch_all(self.pool.reader())
        .await
        .map_err(db)
    }

    /// Run one UPDATE on the item that bumps `rev`; returns the new rev.
    async fn bump(&self, id: &str, set: &str, binds: Vec<Option<String>>) -> Result<u64> {
        let sql = format!(
            "UPDATE factory_items SET {set}, rev = rev + 1, updated_at = ?
             WHERE id = ? AND archived_at IS NULL RETURNING rev"
        );
        let mut q = sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(sql));
        for b in binds {
            q = q.bind(b);
        }
        let rev = q
            .bind(ts(Utc::now()))
            .bind(id)
            .fetch_optional(self.pool.writer())
            .await
            .map_err(db)?
            .ok_or_else(|| Error::NotFound("factory item".into()))?;
        Ok(rev.max(0) as u64)
    }

    /// The started run: it takes over the slot its claim held.
    pub async fn set_run(&self, id: &str, run: &str) -> Result<u64> {
        self.bump(
            id,
            "flow_run_id = ?, error = NULL, starting_run_id = NULL, auto_start = 0",
            vec![Some(run.into())],
        )
        .await
    }

    /// Claim the oldest waiting item of the workspace for `run` (one of
    /// `last` only when there is no other) when fewer than `max` items hold a
    /// slot. One statement, so two claims never take the same item nor the
    /// same last slot.
    pub async fn claim_next(
        &self,
        wid: &str,
        run: &str,
        max: u32,
        last: &[Id],
    ) -> Result<Option<Id>> {
        let sql = format!(
            "UPDATE factory_items SET starting_run_id = ?1, rev = rev + 1, updated_at = ?2
             WHERE id = (SELECT id FROM factory_items WHERE workspace_id = ?3 AND {WAITS}
                           AND {OPEN_WORKSPACE}
                         ORDER BY id IN (SELECT value FROM json_each(?5)), {QUEUE_ORDER} LIMIT 1)
               AND (SELECT COUNT(*) FROM factory_items WHERE workspace_id = ?3 AND {HOLDS_SLOT}) < ?4
             RETURNING id"
        );
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(run)
            .bind(ts(Utc::now()))
            .bind(wid)
            .bind(max)
            .bind(serde_json::to_string(last)?)
            .fetch_optional(self.pool.writer())
            .await
            .map_err(db)
    }

    /// Claim this item for `run`, whatever the limit; false when it has a
    /// run (or one is starting), was stopped or its workspace is archived.
    pub async fn claim(&self, id: &str, run: &str) -> Result<bool> {
        let done = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE factory_items SET starting_run_id = ?, state = 'queued', error = NULL,
               finished_at = NULL, rev = rev + 1, updated_at = ?
             WHERE id = ? AND {STARTABLE} AND {OPEN_WORKSPACE}"
        )))
        .bind(run)
        .bind(ts(Utc::now()))
        .bind(id)
        .execute(self.pool.writer())
        .await
        .map_err(db)?;
        Ok(done.rows_affected() == 1)
    }

    /// Give the claim for `run` back: the item waits in the queue, where it
    /// was. False when that claim is settled already.
    pub async fn requeue(&self, id: &str, run: &str) -> Result<bool> {
        let done = sqlx::query(
            "UPDATE factory_items SET starting_run_id = NULL, auto_start = 1,
               enqueued_at = COALESCE(enqueued_at, ?1), rev = rev + 1, updated_at = ?1
             WHERE id = ?2 AND starting_run_id = ?3 AND archived_at IS NULL",
        )
        .bind(ts(Utc::now()))
        .bind(id)
        .bind(run)
        .execute(self.pool.writer())
        .await
        .map_err(db)?;
        Ok(done.rows_affected() == 1)
    }

    /// The claimed run was stored after all: the item has it. False when the
    /// claim is settled already.
    pub async fn adopt(&self, id: &str, run: &str) -> Result<bool> {
        let done = sqlx::query(
            "UPDATE factory_items SET flow_run_id = ?1, error = NULL, starting_run_id = NULL,
               auto_start = 0, rev = rev + 1, updated_at = ?2
             WHERE id = ?3 AND starting_run_id = ?1 AND archived_at IS NULL",
        )
        .bind(run)
        .bind(ts(Utc::now()))
        .bind(id)
        .execute(self.pool.writer())
        .await
        .map_err(db)?;
        Ok(done.rows_affected() == 1)
    }

    /// How many items agents created in `user`'s name still wait here.
    pub async fn waiting_from_agents(&self, wid: &str, user: &str) -> Result<u32> {
        let n: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM factory_items WHERE workspace_id = ? AND created_by = ?
               AND archived_at IS NULL AND state = 'queued' AND flow_run_id IS NULL
               AND json_extract(extras_json, '$.created_as.human') = 0",
        )
        .bind(wid)
        .bind(user)
        .fetch_one(self.pool.reader())
        .await
        .map_err(db)?;
        Ok(u32::try_from(n).unwrap_or(u32::MAX))
    }

    /// Whether the workspace is archived: nothing starts in it.
    pub async fn archived(&self, wid: &str) -> Result<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM workspaces WHERE id = ? AND archived <> 0)",
        )
        .bind(wid)
        .fetch_one(self.pool.reader())
        .await
        .map_err(db)
    }

    /// Put an item without a run at the end of the start queue (it keeps its
    /// place when it is in it already), to start for `who`; false when it has
    /// a run or was stopped.
    pub async fn enqueue(&self, id: &str, who: &StartAs) -> Result<bool> {
        let done = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE factory_items SET auto_start = 1, state = 'queued', error = NULL,
               finished_at = NULL, rev = rev + 1,
               extras_json = json_set(COALESCE(extras_json, '{{}}'), '$.start_as', json(?)),
               updated_at = ?,
               enqueued_at = CASE WHEN auto_start = 1 THEN enqueued_at ELSE ? END
             WHERE id = ? AND {STARTABLE}"
        )))
        .bind(serde_json::to_string(who)?)
        .bind(ts(Utc::now()))
        .bind(ts(Utc::now()))
        .bind(id)
        .execute(self.pool.writer())
        .await
        .map_err(db)?;
        Ok(done.rows_affected() == 1)
    }

    /// Put an item without a run at the front of the start queue. One that is
    /// not in it yet joins it, to start for `who`; one that is keeps who it
    /// starts for. False when it has a run or was stopped.
    pub async fn put_first(&self, id: &str, who: &StartAs) -> Result<bool> {
        // A whole second before the first one, so the stored text sorts first.
        let done = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE factory_items SET
               extras_json = CASE WHEN auto_start = 1 AND state = 'queued' THEN extras_json
                 ELSE json_set(COALESCE(extras_json, '{{}}'), '$.start_as', json(?)) END,
               auto_start = 1, state = 'queued', error = NULL, finished_at = NULL,
               rev = rev + 1, updated_at = ?,
               enqueued_at = COALESCE((
                 SELECT strftime('%Y-%m-%dT%H:%M:%fZ', MIN(o.enqueued_at), '-1 second')
                 FROM factory_items o WHERE o.workspace_id = factory_items.workspace_id
                   AND o.id <> factory_items.id AND {WAITS}), ?)
             WHERE id = ? AND {STARTABLE}"
        )))
        .bind(serde_json::to_string(who)?)
        .bind(ts(Utc::now()))
        .bind(ts(Utc::now()))
        .bind(id)
        .execute(self.pool.writer())
        .await
        .map_err(db)?;
        Ok(done.rows_affected() == 1)
    }

    /// Take a waiting item out of the start queue; false when it is not in it.
    pub async fn hold(&self, id: &str) -> Result<bool> {
        let done = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE factory_items SET auto_start = 0, enqueued_at = NULL, rev = rev + 1,
               updated_at = ? WHERE id = ? AND {WAITS}"
        )))
        .bind(ts(Utc::now()))
        .bind(id)
        .execute(self.pool.writer())
        .await
        .map_err(db)?;
        Ok(done.rows_affected() == 1)
    }

    /// The run starts for `who`. Only that key: a set-up saved meanwhile stays.
    pub async fn set_start_as(&self, id: &str, who: &StartAs) -> Result<u64> {
        self.bump(
            id,
            "extras_json = json_set(COALESCE(extras_json, '{}'), '$.start_as', json(?))",
            vec![Some(serde_json::to_string(who)?)],
        )
        .await
    }

    pub async fn set_base(&self, id: &str, branch: Option<String>) -> Result<u64> {
        self.bump(id, "base_branch = ?", vec![branch]).await
    }

    /// Whether the run is still there (Settings → Storage deletes old ones).
    pub async fn run_exists(&self, run: &str) -> Result<bool> {
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM thread_flow_runs WHERE id = ?)")
            .bind(run)
            .fetch_one(self.pool.reader())
            .await
            .map_err(db)
    }

    /// Live items that are not settled though their run was deleted.
    pub async fn orphans(&self) -> Result<Vec<Id>> {
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT id FROM factory_items WHERE archived_at IS NULL AND flow_run_id IS NOT NULL
               AND state NOT IN {FINISHED}
               AND NOT EXISTS (SELECT 1 FROM thread_flow_runs r WHERE r.id = flow_run_id)"
        )))
        .fetch_all(self.pool.reader())
        .await
        .map_err(db)
    }

    /// The items whose start was cut short (a restart), with the run meant.
    pub async fn claimed(&self) -> Result<Vec<(Id, Id)>> {
        sqlx::query_as(
            "SELECT id, starting_run_id FROM factory_items
             WHERE archived_at IS NULL AND starting_run_id IS NOT NULL",
        )
        .fetch_all(self.pool.reader())
        .await
        .map_err(db)
    }

    /// The workspace's start queue, first to start first.
    pub async fn waiting(&self, wid: &str) -> Result<Vec<Id>> {
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT id FROM factory_items WHERE workspace_id = ? AND {WAITS} ORDER BY {QUEUE_ORDER}"
        )))
        .bind(wid)
        .fetch_all(self.pool.reader())
        .await
        .map_err(db)
    }

    /// How many items hold a slot.
    pub async fn holding(&self, wid: &str) -> Result<u32> {
        let n: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT COUNT(*) FROM factory_items WHERE workspace_id = ? AND {HOLDS_SLOT}"
        )))
        .bind(wid)
        .fetch_one(self.pool.reader())
        .await
        .map_err(db)?;
        Ok(u32::try_from(n).unwrap_or(u32::MAX))
    }

    /// The items that hold a slot, longest there first.
    pub async fn holders(&self, wid: &str) -> Result<Vec<ItemRow>> {
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT * FROM factory_items WHERE workspace_id = ? AND {HOLDS_SLOT} ORDER BY seq"
        )))
        .bind(wid)
        .fetch_all(self.pool.reader())
        .await
        .map_err(db)?;
        rows.iter().map(ItemRow::from_row).collect()
    }

    /// Workspaces with an item whose run a restart paused, but for archived
    /// ones: nothing goes on in those by itself.
    pub async fn cut_short(&self) -> Result<Vec<Id>> {
        sqlx::query_scalar(
            "SELECT DISTINCT i.workspace_id FROM factory_items i
             JOIN thread_flow_runs r ON r.id = i.flow_run_id
             JOIN workspaces w ON w.id = i.workspace_id AND w.archived = 0
             WHERE i.archived_at IS NULL AND r.status = 'paused' AND r.error_message = ?",
        )
        .bind(otto_flows::factory_hooks::INTERRUPTED)
        .fetch_all(self.pool.reader())
        .await
        .map_err(db)
    }

    /// Put a stopped or failed item in the start queue as if it had never
    /// run, to start for `who`; false when it is neither, or starting.
    pub async fn start_over(&self, id: &str, who: &StartAs) -> Result<bool> {
        let done = sqlx::query(
            "UPDATE factory_items SET flow_run_id = NULL, state = 'queued', stage = 'spec',
               derived_json = '{}', error = NULL, finished_at = NULL, done_without_pr = 0,
               auto_start = 1, enqueued_at = ?1, updated_at = ?1, rev = rev + 1,
               extras_json = json_remove(
                 json_set(COALESCE(extras_json, '{}'), '$.start_as', json(?2)),
                 '$.ran', '$.carried_on_at')
             WHERE id = ?3 AND archived_at IS NULL AND starting_run_id IS NULL
               AND state IN ('stopped','failed')",
        )
        .bind(ts(Utc::now()))
        .bind(serde_json::to_string(who)?)
        .bind(id)
        .execute(self.pool.writer())
        .await
        .map_err(db)?;
        Ok(done.rows_affected() == 1)
    }

    /// Every workspace with a start queue that may start something.
    pub async fn queues(&self) -> Result<Vec<Id>> {
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT DISTINCT workspace_id FROM factory_items WHERE {WAITS} AND {OPEN_WORKSPACE}"
        )))
        .fetch_all(self.pool.reader())
        .await
        .map_err(db)
    }

    /// Bump `rev` without a change of the row (its place in the queue moved).
    pub async fn touch(&self, id: &str) -> Result<u64> {
        self.bump(id, "error = error", Vec::new()).await
    }

    /// Replace the set-up of an item without a run; false when it started
    /// meanwhile.
    pub async fn set_setup(&self, id: &str, setup: &Setup) -> Result<bool> {
        let done = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE factory_items SET kind = ?, depth = ?, autonomy = ?, flow_id = ?,
               config_json = ?, extras_json = ?, rev = rev + 1, updated_at = ?
             WHERE id = ? AND {STARTABLE}"
        )))
        .bind(setup.kind.as_str())
        .bind(setup.depth.as_str())
        .bind(setup.autonomy.as_str())
        .bind(&setup.flow_id)
        .bind(setup.config.as_ref().map(Value::to_string))
        .bind(serde_json::to_string(&setup.extras)?)
        .bind(ts(Utc::now()))
        .bind(id)
        .execute(self.pool.writer())
        .await
        .map_err(db)?;
        Ok(done.rows_affected() == 1)
    }

    pub async fn set_extras(&self, id: &str, extras: &Extras) -> Result<u64> {
        let extras = serde_json::to_string(extras)?;
        self.bump(id, "extras_json = ?", vec![Some(extras)]).await
    }

    /// When each repository or folder last had an item in any workspace.
    pub async fn last_used(&self) -> Result<Vec<(String, DateTime<Utc>)>> {
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT p, MAX(at) FROM (
               SELECT COALESCE(i.folder, r.path) AS p, i.created_at AS at
                 FROM factory_items i LEFT JOIN repos r ON r.id = i.repo_id
               UNION ALL SELECT cwd, created_at FROM thread_flow_runs)
             WHERE p IS NOT NULL GROUP BY p",
        )
        .fetch_all(self.pool.reader())
        .await
        .map_err(db)?;
        Ok(rows
            .into_iter()
            .filter_map(|(p, at)| Some((p, parse_ts(Some(at))?)))
            .collect())
    }

    /// The workspace's settings; the defaults when it never saved any.
    pub async fn settings(&self, wid: &str) -> Result<FactorySettings> {
        let json: Option<String> =
            sqlx::query_scalar("SELECT settings_json FROM factory_settings WHERE workspace_id = ?")
                .bind(wid)
                .fetch_optional(self.pool.reader())
                .await
                .map_err(db)?;
        Ok(json
            .and_then(|j| serde_json::from_str(&j).ok())
            .unwrap_or_default())
    }

    pub async fn save_settings(&self, wid: &str, s: &FactorySettings, by: &str) -> Result<()> {
        sqlx::query(
            "INSERT INTO factory_settings (workspace_id, settings_json, updated_at, updated_by)
             VALUES (?, ?, ?, ?)
             ON CONFLICT (workspace_id) DO UPDATE SET settings_json = excluded.settings_json,
               updated_at = excluded.updated_at, updated_by = excluded.updated_by",
        )
        .bind(wid)
        .bind(serde_json::to_string(s)?)
        .bind(ts(Utc::now()))
        .bind(by)
        .execute(self.pool.writer())
        .await
        .map_err(db)?;
        Ok(())
    }

    /// Record the derived summary (and state) computed from the run.
    pub async fn save_cache(&self, id: &str, cached: &Cached) -> Result<u64> {
        let d = &cached.derived;
        self.bump(
            id,
            "state = ?, stage = ?, derived_json = ?, finished_at = ?",
            vec![
                Some(d.state.as_str().into()),
                Some(d.stage.as_str().into()),
                Some(serde_json::to_string(cached)?),
                d.finished_at.map(ts),
            ],
        )
        .await
    }

    pub async fn patch(&self, id: &str, req: &PatchFactoryItemReq) -> Result<u64> {
        self.bump(
            id,
            "title = COALESCE(?, title), kind = COALESCE(?, kind), autonomy = COALESCE(?, autonomy)",
            vec![
                req.title.clone(),
                req.kind.map(|k| k.as_str().into()),
                req.autonomy.map(|a| a.as_str().into()),
            ],
        )
        .await
    }

    /// Settle an item that has no run (stopped, or it could not start).
    pub async fn settle_without_run(
        &self,
        id: &str,
        state: FactoryState,
        error: Option<String>,
    ) -> Result<u64> {
        self.bump(
            id,
            "state = ?, error = ?, finished_at = ?, auto_start = 0, starting_run_id = NULL",
            vec![Some(state.as_str().into()), error, Some(ts(Utc::now()))],
        )
        .await
    }

    /// Stop an item that waits; false when it started (or is starting).
    pub async fn stop_waiting(&self, id: &str) -> Result<bool> {
        let done = sqlx::query(
            "UPDATE factory_items SET state = 'stopped', auto_start = 0, finished_at = ?1,
               rev = rev + 1, updated_at = ?1
             WHERE id = ?2 AND archived_at IS NULL AND state = 'queued'
               AND flow_run_id IS NULL AND starting_run_id IS NULL",
        )
        .bind(ts(Utc::now()))
        .bind(id)
        .execute(self.pool.writer())
        .await
        .map_err(db)?;
        Ok(done.rows_affected() == 1)
    }

    pub async fn finish_without_pr(&self, id: &str) -> Result<u64> {
        self.bump(
            id,
            "done_without_pr = 1, finished_at = ?",
            vec![Some(ts(Utc::now()))],
        )
        .await
    }

    pub async fn set_pr_draft(&self, id: &str, draft: bool) -> Result<u64> {
        self.bump(id, "pr_draft = ?", vec![Some(i32::from(draft).to_string())])
            .await
    }

    /// Archive (the row and its number stay; nothing else is touched).
    pub async fn archive(&self, id: &str) -> Result<u64> {
        self.bump(id, "archived_at = ?", vec![Some(ts(Utc::now()))])
            .await
    }

    pub async fn gates(&self, item: &str) -> Result<Vec<GateRow>> {
        let rows = sqlx::query(
            "SELECT * FROM factory_gates WHERE item_id = ?
             ORDER BY (status = 'open') DESC, created_at DESC, rowid DESC",
        )
        .bind(item)
        .fetch_all(self.pool.reader())
        .await
        .map_err(db)?;
        rows.iter()
            .map(|r| {
                let get = |c: &str| -> Result<String> { r.try_get(c).map_err(db) };
                let opt = |c: &str| -> Result<Option<String>> { r.try_get(c).map_err(db) };
                Ok(GateRow {
                    key: get("gate_key")?,
                    gate: FactoryGate {
                        id: get("id")?,
                        stage: FactoryStage::parse(&get("stage")?).unwrap_or(FactoryStage::Build),
                        kind: GateKind::parse(&get("kind")?).unwrap_or(GateKind::Resume),
                        title: get("title")?,
                        body: get("body")?,
                        reference: opt("ref_json")?.and_then(|j| serde_json::from_str(&j).ok()),
                        actions: serde_json::from_str(&get("actions_json")?).unwrap_or_default(),
                        status: GateStatus::parse(&get("status")?).unwrap_or(GateStatus::Expired),
                        created_at: parse_ts(Some(get("created_at")?)).unwrap_or_default(),
                        resolved_at: parse_ts(opt("resolved_at")?),
                        resolved_by: opt("resolved_by")?,
                        resolution: opt("resolution")?,
                    },
                })
            })
            .collect()
    }

    pub async fn insert_gate(&self, item: &str, g: &WantedGate) -> Result<Id> {
        let id = new_id();
        sqlx::query(
            "INSERT INTO factory_gates (id, item_id, gate_key, stage, kind, title, body, ref_json,
               actions_json, status, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 'open', ?)",
        )
        .bind(&id)
        .bind(item)
        .bind(&g.key)
        .bind(g.stage.as_str())
        .bind(g.kind.as_str())
        .bind(&g.title)
        .bind(&g.body)
        .bind(
            g.reference
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?,
        )
        .bind(serde_json::to_string(&g.actions)?)
        .bind(ts(Utc::now()))
        .execute(self.pool.writer())
        .await
        .map_err(db)?;
        Ok(id)
    }

    /// Close an open gate; `false` when it was not open any more.
    pub async fn close_gate(
        &self,
        id: &str,
        status: GateStatus,
        by: Option<&str>,
        resolution: &str,
    ) -> Result<bool> {
        let done = sqlx::query(
            "UPDATE factory_gates SET status = ?, resolved_at = ?, resolved_by = ?, resolution = ?
             WHERE id = ? AND status = 'open'",
        )
        .bind(status.as_str())
        .bind(ts(Utc::now()))
        .bind(by)
        .bind(resolution)
        .bind(id)
        .execute(self.pool.writer())
        .await
        .map_err(db)?;
        Ok(done.rows_affected() == 1)
    }

    /// Undo a claim ([`Self::close_gate`]) whose effect failed: the gate is
    /// open again, unless the reconciler already raised a new open gate of
    /// the same key meanwhile (one open gate per key). True when reopened.
    pub async fn reopen_gate(&self, id: &str) -> Result<bool> {
        let done = sqlx::query(
            "UPDATE factory_gates SET status = 'open', resolved_at = NULL, resolved_by = NULL, resolution = NULL
             WHERE id = ? AND status = 'resolved'
               AND NOT EXISTS (SELECT 1 FROM factory_gates g
                               WHERE g.item_id = factory_gates.item_id
                                 AND g.gate_key = factory_gates.gate_key
                                 AND g.status = 'open')",
        )
        .bind(id)
        .execute(self.pool.writer())
        .await
        .map_err(db)?;
        Ok(done.rows_affected() == 1)
    }

    pub async fn log(
        &self,
        item: &str,
        by: &str,
        by_name: Option<&str>,
        text: &str,
        stage: Option<FactoryStage>,
    ) -> Result<()> {
        sqlx::query(
            "INSERT INTO factory_log (item_id, at, by_kind, by_name, text, stage) VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(item)
        .bind(ts(Utc::now()))
        .bind(by)
        .bind(by_name)
        .bind(text)
        .bind(stage.map(FactoryStage::as_str))
        .execute(self.pool.writer())
        .await
        .map_err(db)?;
        Ok(())
    }

    /// The newest 200 entries, oldest first.
    pub async fn logs(&self, item: &str) -> Result<Vec<FactoryLogEntry>> {
        let rows = sqlx::query(
            "SELECT * FROM (SELECT * FROM factory_log WHERE item_id = ? ORDER BY id DESC LIMIT 200)
             ORDER BY id",
        )
        .bind(item)
        .fetch_all(self.pool.reader())
        .await
        .map_err(db)?;
        rows.iter()
            .map(|r| {
                Ok(FactoryLogEntry {
                    at: parse_ts(r.try_get("at").map_err(db)?).unwrap_or_default(),
                    by: r.try_get("by_kind").map_err(db)?,
                    by_name: r.try_get("by_name").map_err(db)?,
                    text: r.try_get("text").map_err(db)?,
                    stage: r
                        .try_get::<Option<String>, _>("stage")
                        .map_err(db)?
                        .and_then(|s| FactoryStage::parse(&s)),
                })
            })
            .collect()
    }

    pub async fn marks(&self, item: &str) -> Result<HashMap<String, Mark>> {
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT finding_id, status FROM factory_finding_marks WHERE item_id = ?",
        )
        .bind(item)
        .fetch_all(self.pool.reader())
        .await
        .map_err(db)?;
        Ok(rows
            .into_iter()
            .map(|(id, s)| {
                let mark = if s == "accepted" {
                    Mark::Accepted
                } else {
                    Mark::Dismissed
                };
                (id, mark)
            })
            .collect())
    }

    pub async fn set_mark(
        &self,
        item: &str,
        finding: &str,
        mark: Mark,
        note: Option<&str>,
        by: &str,
    ) -> Result<()> {
        sqlx::query(
            "INSERT INTO factory_finding_marks (item_id, finding_id, status, note, by_user, at)
             VALUES (?, ?, ?, ?, ?, ?)
             ON CONFLICT (item_id, finding_id) DO UPDATE SET status = excluded.status,
               note = excluded.note, by_user = excluded.by_user, at = excluded.at",
        )
        .bind(item)
        .bind(finding)
        .bind(match mark {
            Mark::Accepted => "accepted",
            Mark::Dismissed => "dismissed",
        })
        .bind(note)
        .bind(by)
        .bind(ts(Utc::now()))
        .execute(self.pool.writer())
        .await
        .map_err(db)?;
        Ok(())
    }
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
