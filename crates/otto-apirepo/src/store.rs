//! The two tables behind a collection read from a repository
//! (migration 0320).

use otto_core::{Error, Id, Result};
use otto_state::DbPool;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use sqlx::sqlite::SqliteRow;
use sqlx::{Row, SqliteConnection};

use crate::plan::{Generated, Naming};
use crate::types::{OpSource, RepoLink, Report};

/// The link of a collection to its repository.
#[derive(Debug, Clone)]
pub struct Source {
    pub collection_id: Id,
    pub repo_id: Option<Id>,
    pub root_path: String,
    pub name: String,
    pub names: Naming,
    pub branch: Option<String>,
    pub commit: Option<String>,
    pub environment_id: Option<Id>,
    pub spec: Value,
    pub report: Report,
    pub gaps: Option<Value>,
    pub created_by: Option<Id>,
    pub created_at: String,
    pub updated_at: String,
}

/// What Otto generated for one operation, and the request it became.
#[derive(Debug, Clone)]
pub struct OpRecord {
    pub key: String,
    pub request_id: Option<Id>,
    pub fingerprint: String,
    pub generated: Generated,
    pub source: OpSource,
    /// `{ request?, response?, auth? }` as accepted from an agent.
    pub agent: Option<Value>,
    pub removed: bool,
    pub last_change: Option<String>,
}

fn db(e: sqlx::Error) -> Error {
    match e {
        sqlx::Error::RowNotFound => Error::NotFound("this collection has no repository".into()),
        other => Error::Internal(format!("api repo source: {other}")),
    }
}

fn read<T: DeserializeOwned>(text: &str) -> Result<T> {
    serde_json::from_str(text).map_err(|e| Error::Internal(format!("api repo source: {e}")))
}

fn text<T: Serialize>(v: &T) -> Result<String> {
    serde_json::to_string(v).map_err(|e| Error::Internal(format!("api repo source: {e}")))
}

fn source_row(r: &SqliteRow) -> Result<Source> {
    let gaps: Option<String> = r.try_get("gaps_json").map_err(db)?;
    Ok(Source {
        collection_id: r.try_get("collection_id").map_err(db)?,
        repo_id: r.try_get("repo_id").map_err(db)?,
        root_path: r.try_get("root_path").map_err(db)?,
        name: r.try_get("name").map_err(db)?,
        names: Naming {
            slug: r.try_get("slug").map_err(db)?,
        },
        branch: r.try_get("branch").map_err(db)?,
        commit: r.try_get("commit_sha").map_err(db)?,
        environment_id: r.try_get("environment_id").map_err(db)?,
        spec: read(&r.try_get::<String, _>("spec_json").map_err(db)?)?,
        report: read(&r.try_get::<String, _>("report_json").map_err(db)?)?,
        gaps: gaps.as_deref().map(read).transpose()?,
        created_by: r.try_get("created_by").map_err(db)?,
        created_at: r.try_get("created_at").map_err(db)?,
        updated_at: r.try_get("updated_at").map_err(db)?,
    })
}

fn op_row(r: &SqliteRow) -> Result<OpRecord> {
    let agent: Option<String> = r.try_get("agent_json").map_err(db)?;
    Ok(OpRecord {
        key: r.try_get("op_key").map_err(db)?,
        request_id: r.try_get("request_id").map_err(db)?,
        fingerprint: r.try_get("fingerprint").map_err(db)?,
        generated: read(&r.try_get::<String, _>("generated_json").map_err(db)?)?,
        source: read(&r.try_get::<String, _>("source_json").map_err(db)?)?,
        agent: agent.as_deref().map(read).transpose()?,
        removed: r.try_get::<i64, _>("removed").map_err(db)? != 0,
        last_change: r.try_get("last_change").map_err(db)?,
    })
}

pub struct Store {
    pool: DbPool,
}

impl Store {
    pub fn new(pool: DbPool) -> Self {
        Self { pool }
    }

    pub async fn find(&self, collection_id: &str) -> Result<Option<Source>> {
        sqlx::query("SELECT * FROM api_repo_sources WHERE collection_id = ?")
            .bind(collection_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?
            .as_ref()
            .map(source_row)
            .transpose()
    }

    /// 404 for a collection that was not read from a repository.
    pub async fn get(&self, collection_id: &str) -> Result<Source> {
        self.find(collection_id)
            .await?
            .ok_or_else(|| Error::NotFound("this collection has no repository".into()))
    }

    pub async fn operations(&self, collection_id: &str) -> Result<Vec<OpRecord>> {
        sqlx::query("SELECT * FROM api_repo_operations WHERE collection_id = ? ORDER BY rowid")
            .bind(collection_id)
            .fetch_all(&self.pool)
            .await
            .map_err(db)?
            .iter()
            .map(op_row)
            .collect()
    }

    /// Every linked collection with its workspace, without the spec.
    pub async fn links(&self) -> Result<Vec<(Id, RepoLink)>> {
        let rows = sqlx::query(
            "SELECT c.workspace_id, s.collection_id, s.name, s.branch, s.commit_sha, s.updated_at
             FROM api_repo_sources s JOIN api_collections c ON c.id = s.collection_id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        rows.iter()
            .map(|r| {
                Ok((
                    r.try_get("workspace_id").map_err(db)?,
                    RepoLink {
                        collection_id: r.try_get("collection_id").map_err(db)?,
                        name: r.try_get("name").map_err(db)?,
                        branch: r.try_get("branch").map_err(db)?,
                        commit: r.try_get("commit_sha").map_err(db)?,
                        updated_at: r.try_get("updated_at").map_err(db)?,
                    },
                ))
            })
            .collect()
    }

    /// Keep (or drop) the draft of the "Fill gaps" step.
    pub async fn set_gaps(&self, collection_id: &str, gaps: Option<&Value>) -> Result<()> {
        sqlx::query("UPDATE api_repo_sources SET gaps_json = ? WHERE collection_id = ?")
            .bind(gaps.map(text).transpose()?)
            .bind(collection_id)
            .execute(&self.pool)
            .await
            .map_err(db)?;
        Ok(())
    }
}

/// Write the link and all of its operations. Part of the caller's transaction:
/// they are stored together with the requests they describe.
pub async fn save_on(tx: &mut SqliteConnection, s: &Source, ops: &[OpRecord]) -> Result<()> {
    sqlx::query(
        "INSERT INTO api_repo_sources
            (collection_id, repo_id, root_path, name, slug, branch, commit_sha,
             environment_id, spec_json, report_json, gaps_json, created_by, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(collection_id) DO UPDATE SET
            repo_id = excluded.repo_id, root_path = excluded.root_path,
            name = excluded.name, slug = excluded.slug, branch = excluded.branch,
            commit_sha = excluded.commit_sha, environment_id = excluded.environment_id,
            spec_json = excluded.spec_json, report_json = excluded.report_json,
            gaps_json = excluded.gaps_json, updated_at = excluded.updated_at",
    )
    .bind(&s.collection_id)
    .bind(&s.repo_id)
    .bind(&s.root_path)
    .bind(&s.name)
    .bind(&s.names.slug)
    .bind(&s.branch)
    .bind(&s.commit)
    .bind(&s.environment_id)
    .bind(text(&s.spec)?)
    .bind(text(&s.report)?)
    .bind(s.gaps.as_ref().map(text).transpose()?)
    .bind(&s.created_by)
    .bind(&s.created_at)
    .bind(&s.updated_at)
    .execute(&mut *tx)
    .await
    .map_err(db)?;
    sqlx::query("DELETE FROM api_repo_operations WHERE collection_id = ?")
        .bind(&s.collection_id)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    for op in ops {
        insert_op(tx, &s.collection_id, op).await?;
    }
    Ok(())
}

/// A request nobody touches here may have been deleted meanwhile: its operation
/// is kept without a request, as if it had been deleted a moment later.
async fn insert_op(tx: &mut SqliteConnection, collection_id: &str, op: &OpRecord) -> Result<()> {
    sqlx::query(
        "INSERT INTO api_repo_operations
            (collection_id, op_key, request_id, fingerprint, generated_json, source_json,
             agent_json, removed, last_change)
         VALUES (?, ?, (SELECT id FROM api_requests WHERE id = ?), ?, ?, ?, ?, ?, ?)",
    )
    .bind(collection_id)
    .bind(&op.key)
    .bind(&op.request_id)
    .bind(&op.fingerprint)
    .bind(text(&op.generated)?)
    .bind(text(&op.source)?)
    .bind(op.agent.as_ref().map(text).transpose()?)
    .bind(op.removed as i64)
    .bind(&op.last_change)
    .execute(tx)
    .await
    .map_err(db)?;
    Ok(())
}
