//! SQLite persistence (migration 0313): items, gates, log and finding marks.

use std::collections::HashMap;

use chrono::{DateTime, Duration, Utc};
use otto_core::{Error, Id, Result, new_id};
use otto_state::DbPool;
use serde::{Deserialize, Serialize};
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
}

impl ItemRow {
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
        })
    }
}

/// A new item's fields.
pub struct NewItem {
    pub workspace_id: Id,
    pub title: String,
    pub kind: FactoryKind,
    pub request: String,
    pub repo_id: Id,
    pub repo_name: String,
    pub base_branch: Option<String>,
    pub depth: FactoryDepth,
    pub autonomy: FactoryAutonomy,
    pub source: FactorySource,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub created_by: Id,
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

impl Store {
    pub fn new(pool: DbPool) -> Self {
        Self { pool }
    }

    pub async fn create(&self, item: NewItem) -> Result<ItemRow> {
        let id = new_id();
        let now = ts(Utc::now());
        // The UNIQUE (workspace_id, seq) settles two concurrent creates: the
        // loser takes the next number.
        for _ in 0..5 {
            let inserted = sqlx::query(
                "INSERT INTO factory_items (id, workspace_id, seq, title, kind, request, repo_id,
                   repo_name, base_branch, depth, autonomy, source_json, provider, model,
                   created_by, created_at, updated_at)
                 VALUES (?, ?, (SELECT COALESCE(MAX(seq), 0) + 1 FROM factory_items WHERE workspace_id = ?),
                   ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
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

    pub async fn set_run(&self, id: &str, run: &str) -> Result<u64> {
        self.bump(id, "flow_run_id = ?, error = NULL", vec![Some(run.into())])
            .await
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
            "state = ?, error = ?, finished_at = ?",
            vec![Some(state.as_str().into()), error, Some(ts(Utc::now()))],
        )
        .await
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
