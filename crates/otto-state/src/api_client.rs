//! API client ("Postman" section) repository.
//!
//! Workspace-scoped persistence for the API client: collections, saved
//! requests, environments and execution history. Mirrors the
//! `otto_core::domain` `Api*` structs. Free-form JSON fields (headers / query /
//! auth / variables / request / response) are stored as TEXT in `*_json`
//! columns. Timestamps are RFC3339 TEXT. At most one environment per workspace
//! is active; [`ApiClientRepo::set_active`] enforces this.
//!
//! The API client is app-wide: a repo [`ApiClientRepo::within`] a reach lists
//! and looks up across every workspace in it (`workspace_id` stays the row's
//! origin, so an older build still shows each workspace its own rows). An
//! unscoped repo reads only the workspace a method is given.

use crate::DbPool;
use chrono::{DateTime, Duration, Utc};
use otto_core::domain::{
    ApiAutomation, ApiCollection, ApiEnvironment, ApiHistoryEntry, ApiHistorySourceSummary,
    ApiHistorySummary, ApiRequest,
};
use otto_core::k8s_route::ForwardTarget;
use otto_core::{new_id, Error, Id, Result};
use sqlx::{QueryBuilder, Row, Sqlite};

use crate::convert::{dberr, fmt, json, ts};

thread_local! {
    /// Full-row `list_requests` reads made on this thread (perf N5 guard):
    /// hot paths (`/execute`, secret binding, overview) must use the
    /// projections instead. Thread-local so parallel tests don't interfere.
    static LIST_REQUESTS_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many full-row [`ApiClientRepo::list_requests`] reads ran on the
/// calling thread so far (a perf guard for tests on a current-thread runtime).
pub fn list_requests_calls_on_this_thread() -> usize {
    LIST_REQUESTS_CALLS.with(|c| c.get())
}

/// The refusal of an edit whose request was saved again after it started. Says
/// nothing about the newer row: the caller reads it like any other.
pub fn stale_request() -> Error {
    Error::Conflict(
        "this request was saved elsewhere after this edit started; load the newer version first"
            .into(),
    )
}

#[derive(Clone)]
pub struct ApiClientRepo {
    pool: DbPool,
    /// The workspaces the caller reaches; `None` = only the `ws` argument.
    reach: Option<std::sync::Arc<[Id]>>,
}

// --- inputs -----------------------------------------------------------------

/// Input for [`ApiClientRepo::create_collection`].
#[derive(Clone)]
pub struct NewApiCollection {
    pub workspace_id: Id,
    pub name: String,
    pub parent_id: Option<Id>,
    pub position: i64,
}

/// Input for [`ApiClientRepo::create_request`] / `update_request`.
#[derive(Clone)]
pub struct NewApiRequest {
    /// Pre-generated id for create (None = repo generates one). The route
    /// layer pre-generates ids so Keychain secret refs (`otto.api.request.<id>`)
    /// can be written BEFORE the row exists — a plaintext secret never
    /// transits SQLite, not even transiently. Ignored by `update_request`.
    pub id: Option<Id>,
    pub workspace_id: Id,
    pub collection_id: Option<Id>,
    pub name: String,
    pub method: String,
    pub url: String,
    pub headers: serde_json::Value,
    pub query: serde_json::Value,
    pub body_mode: String,
    pub body: String,
    pub auth: serde_json::Value,
    /// Optional `ssh`-kind connection id to tunnel executions through.
    pub ssh_connection_id: Option<Id>,
    /// Kubernetes port-forward target to send executions through.
    pub k8s_route: Option<ForwardTarget>,
    /// Versioned extension object (scripts/docs/settings/…); None = unset.
    pub extras: Option<serde_json::Value>,
    pub position: i64,
}

/// Input for [`ApiClientRepo::create_environment`].
#[derive(Clone)]
pub struct NewApiEnvironment {
    pub workspace_id: Id,
    pub name: String,
    pub variables: serde_json::Value,
    /// Names of variables whose values live in the Keychain (empty = none).
    pub secret_keys: Vec<String>,
    /// The Kubernetes route of requests that choose none themselves.
    pub k8s_route: Option<ForwardTarget>,
}

/// Input for [`ApiClientRepo::create_automation`] / `update_automation`.
pub struct NewApiAutomation {
    pub workspace_id: Id,
    pub name: String,
    pub steps: serde_json::Value,
}

/// Input for [`ApiClientRepo::insert_history`].
pub struct NewApiHistory {
    pub workspace_id: Id,
    pub method: String,
    pub url: String,
    pub status: Option<i64>,
    pub duration_ms: Option<i64>,
    pub request: serde_json::Value,
    pub response: serde_json::Value,
}

/// Filters for an API-client history listing.
pub struct ApiHistoryQuery {
    pub limit: i64,
    pub q: Option<String>,
    pub status: Option<i64>,
    pub request_id: Option<String>,
    pub source: Option<String>,
}

// --- row mappers ------------------------------------------------------------

macro_rules! api_collection_cols {
    () => {
        "id, workspace_id, name, parent_id, position, created_at"
    };
}
macro_rules! api_request_cols {
    () => {
        "id, workspace_id, collection_id, name, method, url, headers_json, \
         query_json, body_mode, body, auth_json, ssh_connection_id, k8s_route_json, extras_json, \
         position, created_at, updated_at"
    };
}
macro_rules! api_env_cols {
    () => {
        "id, workspace_id, name, variables_json, secret_keys_json, k8s_route_json, is_active, \
         created_at"
    };
}
macro_rules! api_history_cols {
    () => {
        "id, workspace_id, method, url, status, duration_ms, request_json, \
         response_json, executed_at"
    };
}
macro_rules! api_automation_cols {
    () => {
        "id, workspace_id, name, steps_json, created_at"
    };
}

fn row_to_collection(r: &sqlx::sqlite::SqliteRow) -> Result<ApiCollection> {
    Ok(ApiCollection {
        id: r.get("id"),
        workspace_id: r.get("workspace_id"),
        name: r.get("name"),
        parent_id: r.get("parent_id"),
        position: r.get("position"),
        created_at: ts(&r.get::<String, _>("created_at"))?,
    })
}

/// The stored route of a request or an environment. One that cannot be read is
/// an error, never "no route": the request would quietly go direct.
fn row_route(r: &sqlx::sqlite::SqliteRow) -> Result<Option<ForwardTarget>> {
    r.get::<Option<String>, _>("k8s_route_json")
        .map(|s| {
            serde_json::from_str(&s).map_err(|e| Error::Internal(format!("stored k8s route: {e}")))
        })
        .transpose()
}

fn route_json(route: Option<&ForwardTarget>) -> Result<Option<String>> {
    Ok(route.map(serde_json::to_string).transpose()?)
}

fn row_to_request(r: &sqlx::sqlite::SqliteRow) -> Result<ApiRequest> {
    Ok(ApiRequest {
        id: r.get("id"),
        workspace_id: r.get("workspace_id"),
        collection_id: r.get("collection_id"),
        name: r.get("name"),
        method: r.get("method"),
        url: r.get("url"),
        headers: json(&r.get::<String, _>("headers_json"))?,
        query: json(&r.get::<String, _>("query_json"))?,
        body_mode: r.get("body_mode"),
        body: r.get("body"),
        auth: json(&r.get::<String, _>("auth_json"))?,
        ssh_connection_id: r.get("ssh_connection_id"),
        k8s_route: row_route(r)?,
        extras: match r.get::<Option<String>, _>("extras_json") {
            Some(s) => Some(json(&s)?),
            None => None,
        },
        position: r.get("position"),
        created_at: ts(&r.get::<String, _>("created_at"))?,
        updated_at: ts(&r.get::<String, _>("updated_at"))?,
    })
}

fn row_to_environment(r: &sqlx::sqlite::SqliteRow) -> Result<ApiEnvironment> {
    Ok(ApiEnvironment {
        id: r.get("id"),
        workspace_id: r.get("workspace_id"),
        name: r.get("name"),
        variables: json(&r.get::<String, _>("variables_json"))?,
        secret_keys: match r.get::<Option<String>, _>("secret_keys_json") {
            Some(s) => serde_json::from_str(&s).unwrap_or_default(),
            None => Vec::new(),
        },
        k8s_route: row_route(r)?,
        is_active: r.get::<i64, _>("is_active") != 0,
        created_at: ts(&r.get::<String, _>("created_at"))?,
    })
}

fn row_to_history(r: &sqlx::sqlite::SqliteRow) -> Result<ApiHistoryEntry> {
    Ok(ApiHistoryEntry {
        id: r.get("id"),
        workspace_id: r.get("workspace_id"),
        method: r.get("method"),
        url: r.get("url"),
        status: r.get("status"),
        duration_ms: r.get("duration_ms"),
        request: json(&r.get::<String, _>("request_json"))?,
        response: json(&r.get::<String, _>("response_json"))?,
        executed_at: ts(&r.get::<String, _>("executed_at"))?,
    })
}

fn row_to_automation(r: &sqlx::sqlite::SqliteRow) -> Result<ApiAutomation> {
    Ok(ApiAutomation {
        id: r.get("id"),
        workspace_id: r.get("workspace_id"),
        name: r.get("name"),
        steps: json(&r.get::<String, _>("steps_json"))?,
        created_at: ts(&r.get::<String, _>("created_at"))?,
    })
}

impl ApiClientRepo {
    pub fn new(pool: impl Into<DbPool>) -> Self {
        let pool: DbPool = pool.into();
        Self { pool, reach: None }
    }

    /// This repo with every `ws`-taking list and lookup spanning `reach`
    /// (the workspaces the caller holds a role in) instead of one workspace.
    pub fn within(mut self, reach: Vec<Id>) -> Self {
        self.reach = Some(reach.into());
        self
    }

    /// The workspaces a `ws`-taking method reads: the reach, else `ws`.
    fn scope<'a>(&'a self, ws: &'a Id) -> &'a [Id] {
        self.reach.as_deref().unwrap_or(std::slice::from_ref(ws))
    }

    /// Whether a row of `entity_ws` is one this repo reaches from `ws`.
    pub fn reaches(&self, entity_ws: &Id, ws: &Id) -> bool {
        self.scope(ws).contains(entity_ws)
    }

    /// A query of `sql` + `workspace_id IN (…)` over [`Self::scope`].
    pub(crate) fn scoped_query(&self, sql: &'static str, ws: &Id) -> QueryBuilder<Sqlite> {
        let mut qb = QueryBuilder::new(sql);
        self.push_ws_in(&mut qb, ws);
        qb
    }

    /// Push `workspace_id IN (…)` over [`Self::scope`], bound.
    pub(crate) fn push_ws_in(&self, qb: &mut QueryBuilder<Sqlite>, ws: &Id) {
        qb.push("workspace_id IN (");
        let mut list = qb.separated(", ");
        for w in self.scope(ws) {
            list.push_bind(w);
        }
        qb.push(")");
    }

    pub fn pool(&self) -> &DbPool {
        &self.pool
    }

    // --- collections --------------------------------------------------------

    pub async fn list_collections(&self, ws: &Id) -> Result<Vec<ApiCollection>> {
        let mut qb = self.scoped_query(
            "SELECT id, workspace_id, name, parent_id, position, created_at FROM api_collections WHERE ",
            ws,
        );
        let rows = qb
            .push(" ORDER BY position, name")
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("api collections"))?;
        rows.iter().map(row_to_collection).collect()
    }

    /// `list_collections(ws).len()` without loading or decoding a row — the
    /// next `position` on create (import creates thousands in a row).
    pub async fn count_collections(&self, ws: &Id) -> Result<i64> {
        self.scoped_query("SELECT COUNT(*) FROM api_collections WHERE ", ws)
            .build_query_scalar()
            .fetch_one(&self.pool)
            .await
            .map_err(dberr("count api collections"))
    }

    pub async fn get_collection(&self, id: &Id) -> Result<ApiCollection> {
        let r = sqlx::query(concat!(
            "SELECT ",
            api_collection_cols!(),
            " FROM api_collections WHERE id = ?"
        ))
        .bind(id)
        .fetch_one(&self.pool)
        .await
        .map_err(dberr("api collection"))?;
        row_to_collection(&r)
    }

    /// The workspace a collection belongs to, or `None` when no such row
    /// exists. The `parent_id` / `collection_id` FKs only prove the id exists
    /// in SOME workspace, so callers check this against their own workspace
    /// before filing a row under it (data-integrity-2-05).
    pub async fn collection_workspace(&self, id: &str) -> Result<Option<Id>> {
        sqlx::query_scalar("SELECT workspace_id FROM api_collections WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(dberr("api collection workspace"))
    }

    /// Whether filing collection `id` under `new_parent` would create a cycle:
    /// `new_parent` is `id` itself or one of its descendants (i.e. `id` is on
    /// `new_parent`'s ancestor chain). A cycle detaches the subtree from every
    /// root, so the UI tree never reaches it (data-integrity-2-05).
    pub async fn collection_parent_would_cycle(&self, id: &str, new_parent: &str) -> Result<bool> {
        if id == new_parent {
            return Ok(true);
        }
        // Walk up from `new_parent`. `UNION` (not ALL) de-duplicates, so a
        // cycle already in the data terminates the walk instead of looping.
        let hit: Option<i64> = sqlx::query_scalar(
            "WITH RECURSIVE up(id) AS (
                SELECT ?
                UNION
                SELECT c.parent_id FROM api_collections c JOIN up ON c.id = up.id
                 WHERE c.parent_id IS NOT NULL
             )
             SELECT 1 FROM up WHERE id = ? LIMIT 1",
        )
        .bind(new_parent)
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(dberr("api collection ancestry"))?;
        Ok(hit.is_some())
    }

    pub async fn create_collection(&self, c: NewApiCollection) -> Result<ApiCollection> {
        Self::insert_collection(&self.pool, new_id(), c).await
    }

    /// [`Self::create_collection`] under a given id, on a pool or as part of a
    /// caller's transaction (several rows that must be stored together).
    pub async fn insert_collection<'e>(
        db: impl sqlx::Executor<'e, Database = Sqlite>,
        id: Id,
        c: NewApiCollection,
    ) -> Result<ApiCollection> {
        let now = fmt(Utc::now());
        sqlx::query(
            "INSERT INTO api_collections (id, workspace_id, name, parent_id, position, created_at)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(&c.workspace_id)
        .bind(&c.name)
        .bind(&c.parent_id)
        .bind(c.position)
        .bind(&now)
        .execute(db)
        .await
        .map_err(dberr("create api collection"))?;
        Ok(ApiCollection {
            id,
            workspace_id: c.workspace_id,
            name: c.name,
            parent_id: c.parent_id,
            position: c.position,
            created_at: ts(&now)?,
        })
    }

    pub async fn update_collection(
        &self,
        id: &Id,
        name: Option<&str>,
        parent_id: Option<Option<&str>>,
    ) -> Result<ApiCollection> {
        // One statement (data-integrity-2-03) with RETURNING *: avoids a
        // redundant second SELECT round-trip. `parent_id` is tri-state
        // (absent / null / id), so it is a CASE on a "present" flag.
        let r = sqlx::query(
            "UPDATE api_collections SET
                name = COALESCE(?, name),
                parent_id = CASE WHEN ? THEN ? ELSE parent_id END
             WHERE id = ?
             RETURNING *",
        )
        .bind(name)
        .bind(parent_id.is_some())
        .bind(parent_id.flatten())
        .bind(id)
        .fetch_one(&self.pool)
        .await
        .map_err(dberr("update api collection"))?;
        row_to_collection(&r)
    }

    /// Move collection `id`, its sub-collections and their requests into
    /// `ws` — it was filed under a parent of another workspace. A row and
    /// its collection always share a workspace (data-integrity-2-05): an
    /// older build shows each workspace only its own tree, and a workspace's
    /// delete cascades through it.
    pub async fn rehome_collection(&self, id: &Id, ws: &Id) -> Result<()> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(dberr("move api collection"))?;
        for sql in [
            "WITH RECURSIVE t(id) AS (SELECT ? UNION SELECT c.id FROM api_collections c \
               JOIN t ON c.parent_id = t.id) \
             UPDATE api_requests SET workspace_id = ? WHERE collection_id IN (SELECT id FROM t)",
            "WITH RECURSIVE t(id) AS (SELECT ? UNION SELECT c.id FROM api_collections c \
               JOIN t ON c.parent_id = t.id) \
             UPDATE api_collections SET workspace_id = ? WHERE id IN (SELECT id FROM t)",
        ] {
            sqlx::query(sql)
                .bind(id)
                .bind(ws)
                .execute(&mut *tx)
                .await
                .map_err(dberr("move api collection"))?;
        }
        tx.commit().await.map_err(dberr("move api collection"))
    }

    pub async fn delete_collection(&self, id: &Id) -> Result<()> {
        sqlx::query("DELETE FROM api_collections WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("delete api collection"))?;
        Ok(())
    }

    // --- requests -----------------------------------------------------------

    /// `list_requests(ws, collection_id).len()` without loading every row's
    /// headers/body — the next `position` on create.
    pub async fn count_requests(&self, ws: &Id, collection_id: Option<&Id>) -> Result<i64> {
        let mut qb = self.scoped_query("SELECT COUNT(*) FROM api_requests WHERE ", ws);
        if let Some(cid) = collection_id {
            qb.push(" AND collection_id = ").push_bind(cid);
        }
        qb.build_query_scalar()
            .fetch_one(&self.pool)
            .await
            .map_err(dberr("count api requests"))
    }

    pub async fn list_requests(
        &self,
        ws: &Id,
        collection_id: Option<&Id>,
    ) -> Result<Vec<ApiRequest>> {
        LIST_REQUESTS_CALLS.with(|c| c.set(c.get() + 1));
        let mut qb = self.scoped_query(
            "SELECT id, workspace_id, collection_id, name, method, url, headers_json, \
                    query_json, body_mode, body, auth_json, ssh_connection_id, k8s_route_json, \
                    extras_json, position, created_at, updated_at FROM api_requests WHERE ",
            ws,
        );
        if let Some(cid) = collection_id {
            qb.push(" AND collection_id = ").push_bind(cid);
        }
        let rows = qb
            .push(" ORDER BY position, name")
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("api requests"))?;
        rows.iter().map(row_to_request).collect()
    }

    /// The sidebar / discovery projection of [`Self::list_requests`] — scalar
    /// columns plus `auth.type` (the saved login's, when it uses one), the SSH flag and the agent stamp, never the
    /// body, headers, scripts, docs or multipart files (perf F3/F4: the
    /// overview and the API page's tree loaded every request in full).
    pub async fn list_request_summaries(
        &self,
        ws: &Id,
        collection_id: Option<&Id>,
    ) -> Result<Vec<otto_core::api::ApiOverviewRequest>> {
        let mut qb = self.scoped_query(
            "SELECT id, name, method, url, collection_id, \
                    COALESCE((SELECT json_extract(p.data_json, '$.auth.type') \
                                FROM api_saved_parts p \
                               WHERE p.id = CASE WHEN json_valid(extras_json) \
                                     THEN json_extract(extras_json, '$.saved.auth') END), \
                             CASE WHEN json_valid(auth_json) \
                                  THEN json_extract(auth_json, '$.type') END, 'none') AS auth_type, \
                    ssh_connection_id IS NOT NULL AS has_ssh, \
                    k8s_route_json IS NOT NULL AS has_k8s, \
                    (CASE WHEN json_valid(extras_json) \
                          THEN json_type(extras_json, '$.agent') END) IS 'object' AS agent_authored, \
                    updated_at, position \
               FROM api_requests WHERE ",
            ws,
        );
        if let Some(cid) = collection_id {
            qb.push(" AND collection_id = ").push_bind(cid);
        }
        let rows = qb
            .push(" ORDER BY position, name")
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("api request summaries"))?;
        rows.iter()
            .map(|r| {
                Ok(otto_core::api::ApiOverviewRequest {
                    id: r.get("id"),
                    name: r.get("name"),
                    method: r.get("method"),
                    url: r.get("url"),
                    collection_id: r.get("collection_id"),
                    auth_type: r
                        .try_get::<Option<String>, _>("auth_type")
                        .ok()
                        .flatten()
                        .unwrap_or_else(|| "none".into()),
                    has_ssh: r.get::<bool, _>("has_ssh"),
                    has_k8s: r.get::<bool, _>("has_k8s"),
                    agent_authored: r.get::<bool, _>("agent_authored"),
                    updated_at: ts(&r.get::<String, _>("updated_at"))?,
                    position: r.get("position"),
                })
            })
            .collect()
    }

    pub async fn get_request(&self, id: &Id) -> Result<ApiRequest> {
        let r = sqlx::query(concat!(
            "SELECT ",
            api_request_cols!(),
            " FROM api_requests WHERE id = ?"
        ))
        .bind(id)
        .fetch_one(&self.pool)
        .await
        .map_err(dberr("api request"))?;
        row_to_request(&r)
    }

    pub async fn create_request(&self, q: NewApiRequest) -> Result<ApiRequest> {
        Self::insert_request(&self.pool, q).await
    }

    /// [`Self::create_request`] on a pool or a caller's transaction.
    pub async fn insert_request<'e>(
        db: impl sqlx::Executor<'e, Database = Sqlite>,
        q: NewApiRequest,
    ) -> Result<ApiRequest> {
        let id = q.id.unwrap_or_else(new_id);
        let now = fmt(Utc::now());
        sqlx::query(
            "INSERT INTO api_requests
                (id, workspace_id, collection_id, name, method, url, headers_json, query_json,
                 body_mode, body, auth_json, ssh_connection_id, k8s_route_json, extras_json,
                 position, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(&q.workspace_id)
        .bind(&q.collection_id)
        .bind(&q.name)
        .bind(&q.method)
        .bind(&q.url)
        .bind(q.headers.to_string())
        .bind(q.query.to_string())
        .bind(&q.body_mode)
        .bind(&q.body)
        .bind(q.auth.to_string())
        .bind(&q.ssh_connection_id)
        .bind(route_json(q.k8s_route.as_ref())?)
        .bind(q.extras.as_ref().map(|v| v.to_string()))
        .bind(q.position)
        .bind(&now)
        .bind(&now)
        .execute(db)
        .await
        .map_err(dberr("create api request"))?;
        let now_ts = ts(&now)?;
        Ok(ApiRequest {
            id,
            workspace_id: q.workspace_id,
            collection_id: q.collection_id,
            name: q.name,
            method: q.method,
            url: q.url,
            headers: q.headers,
            query: q.query,
            body_mode: q.body_mode,
            body: q.body,
            auth: q.auth,
            ssh_connection_id: q.ssh_connection_id,
            k8s_route: q.k8s_route,
            extras: q.extras,
            position: q.position,
            created_at: now_ts,
            updated_at: now_ts,
        })
    }

    /// Full overwrite of the mutable fields of a request (the route handler
    /// builds the new state from the existing row + the patch body), its
    /// workspace included (a request moved into another workspace's collection).
    pub async fn update_request(&self, id: &Id, q: NewApiRequest) -> Result<ApiRequest> {
        self.update_request_from(id, q, None).await
    }

    /// [`Self::update_request`] for an edit that started from the row as it was
    /// at `expected` (its `updated_at`): a row saved since is left alone and
    /// answers `Conflict`. The UPDATE itself checks it, so of two edits of the
    /// same version only one is stored.
    pub async fn update_request_from(
        &self,
        id: &Id,
        q: NewApiRequest,
        expected: Option<DateTime<Utc>>,
    ) -> Result<ApiRequest> {
        match Self::replace_request(&self.pool, id, q, expected).await? {
            Some(saved) => Ok(saved),
            // Not stored: gone (NotFound, from this read) or saved since.
            None => Err(self
                .get_request(id)
                .await
                .map_or_else(|e| e, |_| stale_request())),
        }
    }

    /// The UPDATE of [`Self::update_request_from`], on a pool or a caller's
    /// transaction. `None`: the row is gone or was saved since `expected`.
    pub async fn replace_request<'e>(
        db: impl sqlx::Executor<'e, Database = Sqlite>,
        id: &Id,
        q: NewApiRequest,
        expected: Option<DateTime<Utc>>,
    ) -> Result<Option<ApiRequest>> {
        // Never the version it replaces, whatever the clock did in between.
        let now = Utc::now();
        let now = fmt(expected.map_or(now, |v| now.max(v + Duration::microseconds(1))));
        let expected = expected.map(fmt);
        let r = sqlx::query(
            "UPDATE api_requests SET
                workspace_id = ?, collection_id = ?, name = ?, method = ?, url = ?, headers_json = ?,
                query_json = ?, body_mode = ?, body = ?, auth_json = ?, ssh_connection_id = ?,
                k8s_route_json = ?, extras_json = ?, updated_at = ?
             WHERE id = ? AND (? IS NULL OR replace(updated_at, 'Z', '+00:00') = ?)
             RETURNING *",
        )
        .bind(&q.workspace_id)
        .bind(&q.collection_id)
        .bind(&q.name)
        .bind(&q.method)
        .bind(&q.url)
        .bind(q.headers.to_string())
        .bind(q.query.to_string())
        .bind(&q.body_mode)
        .bind(&q.body)
        .bind(q.auth.to_string())
        .bind(&q.ssh_connection_id)
        .bind(route_json(q.k8s_route.as_ref())?)
        .bind(q.extras.as_ref().map(|v| v.to_string()))
        .bind(&now)
        .bind(id)
        .bind(&expected)
        .bind(&expected)
        .fetch_optional(db)
        .await
        .map_err(dberr("update api request"))?;
        r.as_ref().map(row_to_request).transpose()
    }

    pub async fn delete_request(&self, id: &Id) -> Result<()> {
        sqlx::query("DELETE FROM api_requests WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("delete api request"))?;
        Ok(())
    }

    // --- environments -------------------------------------------------------

    pub async fn list_environments(&self, ws: &Id) -> Result<Vec<ApiEnvironment>> {
        let mut qb = self.scoped_query(
            "SELECT id, workspace_id, name, variables_json, secret_keys_json, k8s_route_json, \
                    is_active, created_at FROM api_environments WHERE ",
            ws,
        );
        let rows = qb
            .push(" ORDER BY name, id")
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("api environments"))?;
        let mut envs = rows
            .iter()
            .map(row_to_environment)
            .collect::<Result<Vec<_>>>()?;
        // Each workspace kept its own active environment; across a reach the
        // first by name is THE active one (as [`Self::active_environment`]).
        let mut seen = false;
        for env in &mut envs {
            env.is_active = env.is_active && !seen;
            seen |= env.is_active;
        }
        Ok(envs)
    }

    pub async fn get_environment(&self, id: &Id) -> Result<ApiEnvironment> {
        Self::read_environment(&self.pool, id).await
    }

    /// [`Self::get_environment`] on a pool or a caller's transaction.
    pub async fn read_environment<'e>(
        db: impl sqlx::Executor<'e, Database = Sqlite>,
        id: &Id,
    ) -> Result<ApiEnvironment> {
        let r = sqlx::query(concat!(
            "SELECT ",
            api_env_cols!(),
            " FROM api_environments WHERE id = ?"
        ))
        .bind(id)
        .fetch_one(db)
        .await
        .map_err(dberr("api environment"))?;
        row_to_environment(&r)
    }

    /// The active environment, if any (the first by name across a reach).
    pub async fn active_environment(&self, ws: &Id) -> Result<Option<ApiEnvironment>> {
        let mut qb = self.scoped_query(
            "SELECT id, workspace_id, name, variables_json, secret_keys_json, k8s_route_json, \
                    is_active, created_at FROM api_environments WHERE ",
            ws,
        );
        let row = qb
            .push(" AND is_active = 1 ORDER BY name, id LIMIT 1")
            .build()
            .fetch_optional(&self.pool)
            .await
            .map_err(dberr("active api environment"))?;
        match row {
            Some(r) => Ok(Some(row_to_environment(&r)?)),
            None => Ok(None),
        }
    }

    pub async fn create_environment(&self, e: NewApiEnvironment) -> Result<ApiEnvironment> {
        Self::insert_environment(&self.pool, new_id(), e).await
    }

    /// [`Self::create_environment`] under a given id, on a pool or a caller's
    /// transaction.
    pub async fn insert_environment<'e>(
        db: impl sqlx::Executor<'e, Database = Sqlite>,
        id: Id,
        e: NewApiEnvironment,
    ) -> Result<ApiEnvironment> {
        let now = fmt(Utc::now());
        sqlx::query(
            "INSERT INTO api_environments
                (id, workspace_id, name, variables_json, secret_keys_json, k8s_route_json,
                 is_active, created_at)
             VALUES (?, ?, ?, ?, ?, ?, 0, ?)",
        )
        .bind(&id)
        .bind(&e.workspace_id)
        .bind(&e.name)
        .bind(e.variables.to_string())
        .bind(serde_json::to_string(&e.secret_keys).unwrap_or_else(|_| "[]".into()))
        .bind(route_json(e.k8s_route.as_ref())?)
        .bind(&now)
        .execute(db)
        .await
        .map_err(dberr("create api environment"))?;
        Ok(ApiEnvironment {
            id,
            workspace_id: e.workspace_id,
            name: e.name,
            variables: e.variables,
            secret_keys: e.secret_keys,
            k8s_route: e.k8s_route,
            is_active: false,
            created_at: ts(&now)?,
        })
    }

    pub async fn update_environment(
        &self,
        id: &Id,
        name: Option<&str>,
        variables: Option<&serde_json::Value>,
        secret_keys: Option<&[String]>,
    ) -> Result<ApiEnvironment> {
        Self::write_environment(&self.pool, id, name, variables, secret_keys).await
    }

    /// [`Self::update_environment`] on a pool or a caller's transaction.
    pub async fn write_environment<'e>(
        db: impl sqlx::Executor<'e, Database = Sqlite>,
        id: &Id,
        name: Option<&str>,
        variables: Option<&serde_json::Value>,
        secret_keys: Option<&[String]>,
    ) -> Result<ApiEnvironment> {
        // One statement (data-integrity-2-03) with RETURNING *: a new variable
        // and its secret marker commit together without a redundant SELECT.
        let r = sqlx::query(
            "UPDATE api_environments SET
                name = COALESCE(?, name),
                variables_json = COALESCE(?, variables_json),
                secret_keys_json = COALESCE(?, secret_keys_json)
             WHERE id = ?
             RETURNING *",
        )
        .bind(name)
        .bind(variables.map(|v| v.to_string()))
        .bind(secret_keys.map(|v| serde_json::to_string(v).unwrap_or_else(|_| "[]".into())))
        .bind(id)
        .fetch_one(db)
        .await
        .map_err(dberr("update api environment"))?;
        row_to_environment(&r)
    }

    /// Set or clear (`None`) the route of the requests that choose none.
    pub async fn set_environment_route(
        &self,
        id: &Id,
        route: Option<&ForwardTarget>,
    ) -> Result<ApiEnvironment> {
        let r =
            sqlx::query("UPDATE api_environments SET k8s_route_json = ? WHERE id = ? RETURNING *")
                .bind(route_json(route)?)
                .bind(id)
                .fetch_one(&self.pool)
                .await
                .map_err(dberr("api environment route"))?;
        row_to_environment(&r)
    }

    pub async fn delete_environment(&self, id: &Id) -> Result<()> {
        sqlx::query("DELETE FROM api_environments WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("delete api environment"))?;
        Ok(())
    }

    /// Mark `id` the single active environment of `ws` (of the whole reach
    /// when scoped), deactivating any others. `id` must be in that scope.
    pub async fn set_active(&self, ws: &Id, id: &Id) -> Result<ApiEnvironment> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(dberr("activate api environment"))?;
        self.scoped_query("UPDATE api_environments SET is_active = 0 WHERE ", ws)
            .build()
            .execute(&mut *tx)
            .await
            .map_err(dberr("deactivate api environments"))?;
        let mut qb = QueryBuilder::new("UPDATE api_environments SET is_active = 1 WHERE id = ");
        qb.push_bind(id).push(" AND ");
        self.push_ws_in(&mut qb, ws);
        qb.build()
            .execute(&mut *tx)
            .await
            .map_err(dberr("activate api environment"))?;
        tx.commit()
            .await
            .map_err(dberr("activate api environment"))?;
        self.get_environment(id).await
    }

    // --- automations --------------------------------------------------------

    pub async fn list_automations(&self, ws: &Id) -> Result<Vec<ApiAutomation>> {
        let mut qb = self.scoped_query(
            "SELECT id, workspace_id, name, steps_json, created_at FROM api_automations WHERE ",
            ws,
        );
        let rows = qb
            .push(" ORDER BY created_at, name")
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("api automations"))?;
        rows.iter().map(row_to_automation).collect()
    }

    pub async fn get_automation(&self, id: &Id) -> Result<ApiAutomation> {
        let r = sqlx::query(concat!(
            "SELECT ",
            api_automation_cols!(),
            " FROM api_automations WHERE id = ?"
        ))
        .bind(id)
        .fetch_one(&self.pool)
        .await
        .map_err(dberr("api automation"))?;
        row_to_automation(&r)
    }

    pub async fn create_automation(&self, a: NewApiAutomation) -> Result<ApiAutomation> {
        let id = new_id();
        let now = fmt(Utc::now());
        sqlx::query(
            "INSERT INTO api_automations (id, workspace_id, name, steps_json, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(&a.workspace_id)
        .bind(&a.name)
        .bind(a.steps.to_string())
        .bind(&now)
        .bind(&now)
        .execute(&self.pool)
        .await
        .map_err(dberr("create api automation"))?;
        Ok(ApiAutomation {
            id,
            workspace_id: a.workspace_id,
            name: a.name,
            steps: a.steps,
            created_at: ts(&now)?,
        })
    }

    /// Update the mutable fields (name and/or steps) of an automation. Each
    /// argument is applied only when present, mirroring the collection updater.
    pub async fn update_automation(
        &self,
        id: &Id,
        name: Option<&str>,
        steps: Option<&serde_json::Value>,
    ) -> Result<ApiAutomation> {
        let now = fmt(Utc::now());
        // One statement (data-integrity-2-03) with RETURNING *; `updated_at`
        // moves only when something was actually patched, as before.
        let r = sqlx::query(
            "UPDATE api_automations SET
                name = COALESCE(?, name),
                steps_json = COALESCE(?, steps_json),
                updated_at = CASE WHEN ? THEN ? ELSE updated_at END
             WHERE id = ?
             RETURNING *",
        )
        .bind(name)
        .bind(steps.map(|v| v.to_string()))
        .bind(name.is_some() || steps.is_some())
        .bind(&now)
        .bind(id)
        .fetch_one(&self.pool)
        .await
        .map_err(dberr("update api automation"))?;
        row_to_automation(&r)
    }

    pub async fn delete_automation(&self, id: &Id) -> Result<()> {
        sqlx::query("DELETE FROM api_automations WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("delete api automation"))?;
        Ok(())
    }

    // --- history ------------------------------------------------------------

    pub async fn list_history(&self, ws: &Id, limit: i64) -> Result<Vec<ApiHistoryEntry>> {
        self.list_history_filtered(
            ws,
            &ApiHistoryQuery {
                limit,
                q: None,
                status: None,
                request_id: None,
                source: None,
            },
        )
        .await
    }

    /// List history newest-first with optional request/status/source filters.
    pub async fn list_history_filtered(
        &self,
        ws: &Id,
        f: &ApiHistoryQuery,
    ) -> Result<Vec<ApiHistoryEntry>> {
        let mut qb = QueryBuilder::<Sqlite>::new(concat!(
            "SELECT ",
            api_history_cols!(),
            " FROM api_history WHERE "
        ));
        self.push_ws_in(&mut qb, ws);
        if let Some(q) = &f.q {
            // Escape the LIKE metacharacters so `a_b` matches `a_b`, not `a-b`.
            let pattern = format!(
                "%{}%",
                q.replace('\\', "\\\\")
                    .replace('%', "\\%")
                    .replace('_', "\\_")
            );
            qb.push(" AND (url LIKE ")
                .push_bind(pattern.clone())
                .push(" ESCAPE '\\' OR method LIKE ")
                .push_bind(pattern)
                .push(" ESCAPE '\\')");
        }
        if let Some(status) = f.status {
            qb.push(" AND status = ").push_bind(status);
        }
        // The indexed 0132 columns (kept in sync by trigger), like
        // `list_history_summaries` — not a json_extract per scanned row (perf
        // F9). `source_kind` is already COALESCEd to 'human' for legacy rows.
        if let Some(request_id) = &f.request_id {
            qb.push(" AND request_id = ").push_bind(request_id);
        }
        if let Some(source) = &f.source {
            qb.push(" AND source_kind = ").push_bind(source);
        }
        qb.push(" ORDER BY executed_at DESC, id DESC LIMIT ")
            .push_bind(f.limit);
        let rows = qb
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("api history"))?;
        rows.iter().map(row_to_history).collect()
    }

    /// The URLs the agent "new host" check needs, and nothing else (r3-07-06:
    /// it loaded every saved request with bodies, scripts and docs plus 500
    /// full history rows — request and ≤64 KB response JSON each — to read one
    /// field): the raw `url` of every saved request NOT stamped as agent
    /// authored (`extras.agent` is an object), and the distinct urls of the
    /// newest 500 human / legacy runs (`source_kind`, index
    /// `api_history_workspace_source_time`). Request urls are returned
    /// unsubstituted; the caller applies its variables.
    pub async fn known_host_urls(&self, ws: &Id) -> Result<(Vec<String>, Vec<String>)> {
        let history_fut = async {
            let mut qb = self.scoped_query(
                "SELECT DISTINCT url FROM (SELECT url FROM api_history WHERE ",
                ws,
            );
            qb.push(" AND source_kind = 'human' ORDER BY executed_at DESC, id DESC LIMIT 500)")
                .build_query_scalar()
                .fetch_all(&self.pool)
                .await
                .map_err(dberr("api history urls"))
        };
        tokio::try_join!(self.request_host_urls(ws), history_fut)
    }

    /// Explicit scalar projection: never reads retained request/response bodies.
    pub async fn list_history_summaries(
        &self,
        ws: &Id,
        f: &ApiHistoryQuery,
    ) -> Result<Vec<ApiHistorySummary>> {
        let mut qb = QueryBuilder::<Sqlite>::new("SELECT id,workspace_id,method,url,status,duration_ms,executed_at,request_id,CAST(source_kind AS TEXT) AS source_kind,source_session_id,source_via FROM api_history WHERE ");
        self.push_ws_in(&mut qb, ws);
        if let Some(q) = &f.q {
            // Escape the LIKE metacharacters so `a_b` matches `a_b`, not `a-b`.
            let pattern = format!(
                "%{}%",
                q.replace('\\', "\\\\")
                    .replace('%', "\\%")
                    .replace('_', "\\_")
            );
            qb.push(" AND (url LIKE ")
                .push_bind(pattern.clone())
                .push(" ESCAPE '\\' OR method LIKE ")
                .push_bind(pattern)
                .push(" ESCAPE '\\')");
        }
        if let Some(status) = f.status {
            qb.push(" AND status = ").push_bind(status);
        }
        if let Some(request_id) = &f.request_id {
            qb.push(" AND request_id = ").push_bind(request_id);
        }
        if let Some(source) = &f.source {
            qb.push(" AND source_kind = ").push_bind(source);
        }
        qb.push(" ORDER BY executed_at DESC, id DESC LIMIT ")
            .push_bind(f.limit);
        let rows = qb
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("api history"))?;
        rows.iter()
            .map(|r| {
                Ok(ApiHistorySummary {
                    id: r.get("id"),
                    workspace_id: r.get("workspace_id"),
                    method: r.get("method"),
                    url: r.get("url"),
                    status: r.get("status"),
                    duration_ms: r.get("duration_ms"),
                    executed_at: ts(&r.get::<String, _>("executed_at"))?,
                    request_id: r.get("request_id"),
                    source: ApiHistorySourceSummary {
                        kind: r.get("source_kind"),
                        session_id: r.get("source_session_id"),
                        via: r.get("source_via"),
                    },
                })
            })
            .collect()
    }

    /// Fetch one history entry by id.
    pub async fn get_history(&self, id: &Id) -> Result<ApiHistoryEntry> {
        let r = sqlx::query(concat!(
            "SELECT ",
            api_history_cols!(),
            " FROM api_history WHERE id = ?"
        ))
        .bind(id)
        .fetch_one(&self.pool)
        .await
        .map_err(dberr("api history"))?;
        row_to_history(&r)
    }

    pub async fn insert_history(&self, h: NewApiHistory) -> Result<ApiHistoryEntry> {
        let id = new_id();
        let now = fmt(Utc::now());
        sqlx::query(
            "INSERT INTO api_history
                (id, workspace_id, method, url, status, duration_ms, request_json,
                 response_json, executed_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(&h.workspace_id)
        .bind(&h.method)
        .bind(&h.url)
        .bind(h.status)
        .bind(h.duration_ms)
        .bind(h.request.to_string())
        .bind(h.response.to_string())
        .bind(&now)
        .execute(&self.pool)
        .await
        .map_err(dberr("insert api history"))?;
        // Built from what was just written — no read-back (perf F5: the
        // re-SELECT re-read and re-parsed up to a 64 KB response per send).
        Ok(ApiHistoryEntry {
            id,
            workspace_id: h.workspace_id,
            method: h.method,
            url: h.url,
            status: h.status,
            duration_ms: h.duration_ms,
            request: h.request,
            response: h.response,
            executed_at: ts(&now)?,
        })
    }

    /// The raw `url` of every saved request NOT stamped as agent authored —
    /// the `api_requests` half of [`Self::known_host_urls`], for the
    /// secret ↔ host binding (perf F3: it loaded every saved request in full,
    /// bodies, scripts and docs included, to read one column).
    pub async fn request_host_urls(&self, ws: &Id) -> Result<Vec<String>> {
        let mut qb = self.scoped_query("SELECT url FROM api_requests WHERE ", ws);
        qb.push(
            " AND (CASE WHEN json_valid(extras_json) \
                   THEN json_type(extras_json, '$.agent') END) IS NOT 'object'",
        )
        .build_query_scalar()
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("api request urls"))
    }

    /// The Kubernetes routes a PERSON chose in reach: every environment's, and
    /// those of saved requests NOT stamped as agent authored. A stored secret
    /// goes through one of these without asking (secret ↔ route binding).
    pub async fn known_routes(&self, ws: &Id) -> Result<Vec<ForwardTarget>> {
        let mut requests = self.scoped_query(
            "SELECT DISTINCT k8s_route_json FROM api_requests WHERE k8s_route_json IS NOT NULL AND ",
            ws,
        );
        let mut rows: Vec<String> = requests
            .push(
                " AND (CASE WHEN json_valid(extras_json) \
                       THEN json_type(extras_json, '$.agent') END) IS NOT 'object'",
            )
            .build_query_scalar()
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("api request routes"))?;
        let mut environments = self.scoped_query(
            "SELECT DISTINCT k8s_route_json FROM api_environments \
             WHERE k8s_route_json IS NOT NULL AND ",
            ws,
        );
        rows.extend(
            environments
                .build_query_scalar::<String>()
                .fetch_all(&self.pool)
                .await
                .map_err(dberr("api environment routes"))?,
        );
        Ok(rows
            .iter()
            .filter_map(|s| serde_json::from_str(s).ok())
            .collect())
    }

    /// Retention for `ws`'s request history: drop rows older than
    /// `max_age_days` (0 = no age limit), then keep only the newest `max_rows`
    /// (0 = no row cap). Runs after each insert — a runtime cap, no migration;
    /// existing rows beyond the cap are trimmed on the workspace's next run.
    /// Returns the number of rows deleted.
    pub async fn prune_history(&self, ws: &Id, max_rows: i64, max_age_days: i64) -> Result<u64> {
        let mut deleted = 0u64;
        // Checked math (backend-correctness-2-01): `Utc::now() - days(n)`
        // panics for a huge "keep N days" (~95.7 M days reaches chrono's
        // lower bound). A cutoff before the representable range means "no
        // age limit", so the DELETE is skipped.
        let cutoff = (max_age_days > 0)
            .then(|| chrono::TimeDelta::try_days(max_age_days))
            .flatten()
            .and_then(|d| Utc::now().checked_sub_signed(d));
        if let Some(cutoff) = cutoff {
            let cutoff = fmt(cutoff);
            deleted +=
                sqlx::query("DELETE FROM api_history WHERE workspace_id = ? AND executed_at < ?")
                    .bind(ws)
                    .bind(&cutoff)
                    .execute(&self.pool)
                    .await
                    .map_err(dberr("prune api history"))?
                    .rows_affected();
        }
        if max_rows > 0 {
            // Find the (executed_at, id) boundary of the oldest kept row and
            // delete strictly older rows in one indexed range scan instead of
            // materializing `IN (SELECT id ... LIMIT -1 OFFSET ?)`.
            let boundary: Option<(String, String)> = sqlx::query_as(
                "SELECT executed_at, id FROM api_history
                  WHERE workspace_id = ?
                  ORDER BY executed_at DESC, id DESC
                  LIMIT 1 OFFSET ?",
            )
            .bind(ws)
            .bind(max_rows - 1)
            .fetch_optional(&self.pool)
            .await
            .map_err(dberr("prune api history boundary"))?;
            if let Some((cut_ts, cut_id)) = boundary {
                deleted += sqlx::query(
                    "DELETE FROM api_history
                      WHERE workspace_id = ?
                        AND (executed_at < ? OR (executed_at = ? AND id < ?))",
                )
                .bind(ws)
                .bind(&cut_ts)
                .bind(&cut_ts)
                .bind(&cut_id)
                .execute(&self.pool)
                .await
                .map_err(dberr("prune api history"))?
                .rows_affected();
            }
        }
        Ok(deleted)
    }

    /// Storage gauge for `ws` (perf N2): history + automation-run row counts
    /// and stored bytes. Every query is bounded by a `workspace_id` index and
    /// sizes come from `octet_length`, which SQLite answers from the record
    /// header without loading the (possibly overflowing) JSON text.
    pub async fn storage_stats(&self, ws: &Id) -> Result<otto_core::api::ApiClientStorage> {
        let history_fut = async {
            sqlx::query(
                "SELECT COUNT(*) AS n,
                        COALESCE(SUM(octet_length(request_json) + octet_length(response_json)), 0) AS b
                   FROM api_history WHERE workspace_id = ?",
            )
            .bind(ws)
            .fetch_one(&self.pool)
            .await
            .map_err(dberr("api history storage"))
        };
        let runs_fut = async {
            sqlx::query(
                "SELECT COALESCE(SUM(c), 0) AS n,
                        COALESCE(SUM(steps), 0) AS steps,
                        COALESCE(SUM(b), 0) AS b,
                        COALESCE(MAX(c), 0) AS max_runs
                   FROM (
                     SELECT COUNT(*) AS c,
                            COALESCE(SUM(steps_total), 0) AS steps,
                            COALESCE(SUM(octet_length(record_json)), 0) AS b
                       FROM api_automation_runs
                      WHERE workspace_id = ?
                      GROUP BY automation_id
                   )",
            )
            .bind(ws)
            .fetch_one(&self.pool)
            .await
            .map_err(dberr("api run storage"))
        };
        let step_bytes_fut = async {
            sqlx::query_scalar::<_, i64>(
                "SELECT COALESCE(SUM(octet_length(s.result_json)), 0)
                   FROM api_automation_runs r JOIN api_automation_run_steps s ON s.run_id = r.id
                  WHERE r.workspace_id = ?",
            )
            .bind(ws)
            .fetch_one(&self.pool)
            .await
            .map_err(dberr("api run step storage"))
        };
        let (h, r, step_bytes) = tokio::try_join!(history_fut, runs_fut, step_bytes_fut)?;
        Ok(otto_core::api::ApiClientStorage {
            history_rows: h.get("n"),
            history_bytes: h.get("b"),
            run_rows: r.get("n"),
            step_rows: r.get("steps"),
            run_bytes: r.get::<i64, _>("b") + step_bytes,
            max_runs_per_automation: r.get("max_runs"),
        })
    }

    /// Automation ids that have recorded runs in `ws` (for an on-demand
    /// retention pass over every automation).
    pub async fn run_automation_ids(&self, ws: &Id) -> Result<Vec<String>> {
        sqlx::query_scalar(
            "SELECT DISTINCT automation_id FROM api_automation_runs WHERE workspace_id = ?",
        )
        .bind(ws)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("api run automations"))
    }

    pub async fn clear_history(&self, ws: &Id) -> Result<()> {
        self.scoped_query("DELETE FROM api_history WHERE ", ws)
            .build()
            .execute(&self.pool)
            .await
            .map_err(dberr("clear api history"))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use otto_core::new_id;
    use serde_json::json as jval;

    async fn setup() -> (DbPool, Id) {
        let pool = DbPool::connect("sqlite::memory:").await.unwrap();
        crate::migrator().run(&pool).await.unwrap();
        // A workspace row is required for the FK.
        let ws = new_id();
        let user = new_id();
        let now = chrono::Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, created_at) VALUES (?, ?, '', ?)",
        )
        .bind(&user)
        .bind(format!("u-{user}"))
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO workspaces (id, name, root_path, created_at) VALUES (?, 'ws', '/tmp', ?)",
        )
        .bind(&ws)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
        (pool, ws)
    }

    async fn mk_col(repo: &ApiClientRepo, ws: &Id, name: &str, parent: Option<&Id>) -> Id {
        repo.create_collection(NewApiCollection {
            workspace_id: ws.clone(),
            name: name.into(),
            parent_id: parent.cloned(),
            position: 0,
        })
        .await
        .unwrap()
        .id
    }

    #[tokio::test]
    async fn collection_parent_cycle_and_workspace_checks() {
        let (pool, ws) = setup().await;
        let repo = ApiClientRepo::new(pool);
        let a = mk_col(&repo, &ws, "a", None).await;
        let b = mk_col(&repo, &ws, "b", Some(&a)).await;
        let c = mk_col(&repo, &ws, "c", Some(&b)).await;
        let other = mk_col(&repo, &ws, "other", None).await;

        // Self-parent and any descendant are cycles; a sibling root is not.
        assert!(repo.collection_parent_would_cycle(&a, &a).await.unwrap());
        assert!(repo.collection_parent_would_cycle(&a, &b).await.unwrap());
        assert!(repo.collection_parent_would_cycle(&a, &c).await.unwrap());
        assert!(!repo
            .collection_parent_would_cycle(&a, &other)
            .await
            .unwrap());
        // Moving a leaf under an ancestor's sibling is fine.
        assert!(!repo.collection_parent_would_cycle(&c, &a).await.unwrap());

        assert_eq!(
            repo.collection_workspace(&a).await.unwrap(),
            Some(ws.clone())
        );
        assert_eq!(repo.collection_workspace("missing").await.unwrap(), None);
    }

    #[tokio::test]
    async fn multi_field_patches_apply_together_and_keep_omitted_fields() {
        let (pool, ws) = setup().await;
        let repo = ApiClientRepo::new(pool);
        let root = mk_col(&repo, &ws, "root", None).await;
        let col = mk_col(&repo, &ws, "col", Some(&root)).await;

        // Rename only: the parent survives. Reparent to null only: the name
        // survives.
        let c = repo
            .update_collection(&col, Some("renamed"), None)
            .await
            .unwrap();
        assert_eq!(c.name, "renamed");
        assert_eq!(c.parent_id.as_deref(), Some(root.as_str()));
        let c = repo
            .update_collection(&col, None, Some(None))
            .await
            .unwrap();
        assert_eq!(c.name, "renamed");
        assert_eq!(c.parent_id, None);

        let env = repo
            .create_environment(NewApiEnvironment {
                workspace_id: ws.clone(),
                name: "dev".into(),
                variables: jval!({"a": "1"}),
                secret_keys: vec![],
                k8s_route: None,
            })
            .await
            .unwrap();
        let keys = vec!["token".to_string()];
        let e = repo
            .update_environment(
                &env.id,
                None,
                Some(&jval!({"a":"1","token":"x"})),
                Some(&keys),
            )
            .await
            .unwrap();
        assert_eq!(e.name, "dev");
        assert_eq!(e.variables["token"], "x");
        assert_eq!(e.secret_keys, keys);
        let e = repo
            .update_environment(&env.id, Some("prod"), None, None)
            .await
            .unwrap();
        assert_eq!(e.name, "prod");
        assert_eq!(e.variables["token"], "x");
        assert_eq!(e.secret_keys, keys);
    }

    #[tokio::test]
    async fn prune_history_with_huge_age_limit_does_not_panic() {
        let (pool, ws) = setup().await;
        let repo = ApiClientRepo::new(pool);
        // ~273k years: past chrono's lower bound, so `now - days(n)` used to
        // panic. It now means "no age limit" and deletes nothing.
        assert_eq!(repo.prune_history(&ws, 0, 99_999_999).await.unwrap(), 0);
        assert_eq!(repo.prune_history(&ws, 0, i64::MAX).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn collection_and_request_crud() {
        let (pool, ws) = setup().await;
        let repo = ApiClientRepo::new(pool);

        let col = repo
            .create_collection(NewApiCollection {
                workspace_id: ws.clone(),
                name: "My API".into(),
                parent_id: None,
                position: 0,
            })
            .await
            .unwrap();
        assert_eq!(col.name, "My API");
        assert_eq!(repo.list_collections(&ws).await.unwrap().len(), 1);

        let col = repo
            .update_collection(&col.id, Some("Renamed"), None)
            .await
            .unwrap();
        assert_eq!(col.name, "Renamed");

        let req = repo
            .create_request(NewApiRequest {
                id: None,
                workspace_id: ws.clone(),
                collection_id: Some(col.id.clone()),
                name: "list users".into(),
                method: "GET".into(),
                url: "https://api.test/users".into(),
                headers: jval!([{"key":"Accept","value":"application/json","enabled":true}]),
                query: jval!([]),
                body_mode: "none".into(),
                body: String::new(),
                auth: jval!({"type":"none"}),
                ssh_connection_id: None,
                k8s_route: None,
                extras: None,
                position: 0,
            })
            .await
            .unwrap();
        assert_eq!(req.method, "GET");
        assert_eq!(req.headers[0]["key"], "Accept");

        // filter by collection
        let in_col = repo.list_requests(&ws, Some(&col.id)).await.unwrap();
        assert_eq!(in_col.len(), 1);
        // Counts (next `position` on create) agree with the list lengths.
        assert_eq!(repo.count_requests(&ws, Some(&col.id)).await.unwrap(), 1);
        assert_eq!(repo.count_requests(&ws, Some(&new_id())).await.unwrap(), 0);
        assert_eq!(repo.count_requests(&ws, None).await.unwrap(), 1);
        assert_eq!(repo.count_collections(&ws).await.unwrap(), 1);
        assert_eq!(repo.count_collections(&new_id()).await.unwrap(), 0);

        // update
        let updated = repo
            .update_request(
                &req.id,
                NewApiRequest {
                    id: None,
                    workspace_id: ws.clone(),
                    collection_id: Some(col.id.clone()),
                    name: "list users".into(),
                    method: "POST".into(),
                    url: "https://api.test/users".into(),
                    headers: jval!([]),
                    query: jval!([]),
                    body_mode: "json".into(),
                    body: "{}".into(),
                    auth: jval!({"type":"none"}),
                    ssh_connection_id: None,
                    k8s_route: None,
                    extras: None,
                    position: 0,
                },
            )
            .await
            .unwrap();
        assert_eq!(updated.method, "POST");
        assert_eq!(updated.body_mode, "json");

        // deleting the collection nulls the request's collection_id (SET NULL)
        repo.delete_collection(&col.id).await.unwrap();
        let after = repo.get_request(&req.id).await.unwrap();
        assert!(after.collection_id.is_none());

        repo.delete_request(&req.id).await.unwrap();
        assert!(repo.list_requests(&ws, None).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn environment_single_active() {
        let (pool, ws) = setup().await;
        let repo = ApiClientRepo::new(pool);

        let a = repo
            .create_environment(NewApiEnvironment {
                workspace_id: ws.clone(),
                name: "dev".into(),
                variables: jval!({"base":"http://localhost"}),
                secret_keys: Vec::new(),
                k8s_route: None,
            })
            .await
            .unwrap();
        let b = repo
            .create_environment(NewApiEnvironment {
                workspace_id: ws.clone(),
                name: "prod".into(),
                variables: jval!({"base":"https://api.test"}),
                secret_keys: Vec::new(),
                k8s_route: None,
            })
            .await
            .unwrap();
        assert!(!a.is_active && !b.is_active);
        assert!(repo.active_environment(&ws).await.unwrap().is_none());

        repo.set_active(&ws, &a.id).await.unwrap();
        assert_eq!(
            repo.active_environment(&ws).await.unwrap().unwrap().id,
            a.id
        );

        // activating b deactivates a — only one active per workspace
        repo.set_active(&ws, &b.id).await.unwrap();
        let active = repo.active_environment(&ws).await.unwrap().unwrap();
        assert_eq!(active.id, b.id);
        assert!(!repo.get_environment(&a.id).await.unwrap().is_active);

        let updated = repo
            .update_environment(&b.id, Some("production"), Some(&jval!({"k":"v"})), None)
            .await
            .unwrap();
        assert_eq!(updated.name, "production");
        assert_eq!(updated.variables["k"], "v");

        repo.delete_environment(&a.id).await.unwrap();
        assert_eq!(repo.list_environments(&ws).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn request_extras_round_trip() {
        let (pool, ws) = setup().await;
        let repo = ApiClientRepo::new(pool);

        let extras = jval!({
            "v": 1,
            "transport": "http",
            "graphql_variables": "{\"id\": 1}",
            "docs_md": "# Users\nList them.",
            "scripts": { "pre": "pm.environment.set('a','1')", "post": "pm.test('ok', () => {})" },
            "settings": { "timeout_ms": 30000, "follow_redirects": false, "tls_verify": true },
        });
        let base = NewApiRequest {
            id: None,
            workspace_id: ws.clone(),
            collection_id: None,
            name: "with extras".into(),
            method: "GET".into(),
            url: "https://api.test/x".into(),
            headers: jval!([]),
            query: jval!([]),
            body_mode: "none".into(),
            body: String::new(),
            auth: jval!({"type":"none"}),
            ssh_connection_id: None,
            k8s_route: None,
            extras: Some(extras.clone()),
            position: 0,
        };
        let req = repo.create_request(base).await.unwrap();
        assert_eq!(req.extras.as_ref().unwrap(), &extras);

        // list round-trips too
        let listed = repo.list_requests(&ws, None).await.unwrap();
        assert_eq!(
            listed[0].extras.as_ref().unwrap()["docs_md"],
            "# Users\nList them."
        );

        // update to None clears the column
        let cleared = repo
            .update_request(
                &req.id,
                NewApiRequest {
                    id: None,
                    workspace_id: ws.clone(),
                    collection_id: None,
                    name: "with extras".into(),
                    method: "GET".into(),
                    url: "https://api.test/x".into(),
                    headers: jval!([]),
                    query: jval!([]),
                    body_mode: "none".into(),
                    body: String::new(),
                    auth: jval!({"type":"none"}),
                    ssh_connection_id: None,
                    k8s_route: None,
                    extras: None,
                    position: 0,
                },
            )
            .await
            .unwrap();
        assert!(cleared.extras.is_none());
    }

    /// Real connections racing on a file (the route's per-request lock is not
    /// involved): edits that started from one version store exactly one of
    /// them, and a gone request is NotFound, not a conflict.
    #[tokio::test]
    async fn edits_of_one_version_store_exactly_one() {
        let dir = tempfile::tempdir().unwrap();
        let pool = crate::open(&dir.path().join("t.db")).await.unwrap();
        let (_, ws) = setup().await;
        sqlx::query(
            "INSERT INTO workspaces (id, name, root_path, created_at) VALUES (?, 'ws', '/tmp', ?)",
        )
        .bind(&ws)
        .bind(fmt(Utc::now()))
        .execute(&pool)
        .await
        .unwrap();
        let repo = ApiClientRepo::new(pool);
        let edit = |url: String| NewApiRequest {
            id: None,
            workspace_id: ws.clone(),
            collection_id: None,
            name: "r".into(),
            method: "GET".into(),
            url,
            headers: jval!([]),
            query: jval!([]),
            body_mode: "none".into(),
            body: String::new(),
            auth: jval!({"type":"none"}),
            ssh_connection_id: None,
            k8s_route: None,
            extras: None,
            position: 0,
        };
        let v1 = repo.create_request(edit("v1".into())).await.unwrap();
        let mut saves = tokio::task::JoinSet::new();
        for i in 0..8 {
            let (repo, id, q) = (repo.clone(), v1.id.clone(), edit(format!("save {i}")));
            saves.spawn(async move { repo.update_request_from(&id, q, Some(v1.updated_at)).await });
        }
        let mut stored = Vec::new();
        while let Some(done) = saves.join_next().await {
            match done.unwrap() {
                Ok(r) => stored.push(r.url),
                Err(e) => assert!(matches!(e, Error::Conflict(_)), "{e}"),
            }
        }
        let now = repo.get_request(&v1.id).await.unwrap();
        assert_eq!(stored, vec![now.url]);

        repo.delete_request(&v1.id).await.unwrap();
        let gone = repo
            .update_request_from(&v1.id, edit("late".into()), Some(now.updated_at))
            .await
            .unwrap_err();
        assert!(matches!(gone, Error::NotFound(_)), "{gone}");
    }

    #[tokio::test]
    async fn environment_secret_keys_round_trip() {
        let (pool, ws) = setup().await;
        let repo = ApiClientRepo::new(pool);

        let env = repo
            .create_environment(NewApiEnvironment {
                workspace_id: ws.clone(),
                name: "prod".into(),
                variables: jval!({"base":"https://api.test"}),
                secret_keys: vec!["api_token".into()],
                k8s_route: None,
            })
            .await
            .unwrap();
        assert_eq!(env.secret_keys, vec!["api_token".to_string()]);
        // Secret values never live in the row.
        assert!(env.variables.get("api_token").is_none());

        let updated = repo
            .update_environment(
                &env.id,
                None,
                None,
                Some(&["api_token".to_string(), "db_pass".to_string()]),
            )
            .await
            .unwrap();
        assert_eq!(updated.secret_keys.len(), 2);

        // name/variables untouched by a secret-keys-only update
        assert_eq!(updated.name, "prod");
        assert_eq!(updated.variables["base"], "https://api.test");
    }

    #[tokio::test]
    async fn history_insert_list_clear() {
        let (pool, ws) = setup().await;
        let repo = ApiClientRepo::new(pool);

        for i in 0..3 {
            repo.insert_history(NewApiHistory {
                workspace_id: ws.clone(),
                method: "GET".into(),
                url: format!("https://api.test/{i}"),
                status: Some(200),
                duration_ms: Some(12),
                request: jval!({"method":"GET"}),
                response: jval!({"status":200}),
            })
            .await
            .unwrap();
        }
        let all = repo.list_history(&ws, 10).await.unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].status, Some(200));

        let limited = repo.list_history(&ws, 2).await.unwrap();
        assert_eq!(limited.len(), 2);

        repo.clear_history(&ws).await.unwrap();
        assert!(repo.list_history(&ws, 10).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn prune_history_caps_rows_and_age_per_workspace() {
        let (pool, ws) = setup().await;
        let repo = ApiClientRepo::new(pool.clone());
        let row = |url: &str| NewApiHistory {
            workspace_id: ws.clone(),
            method: "GET".into(),
            url: url.into(),
            status: Some(200),
            duration_ms: Some(1),
            request: jval!({}),
            response: jval!({"status": 200}),
        };
        for i in 0..5 {
            repo.insert_history(row(&format!("https://h.test/{i}")))
                .await
                .unwrap();
        }
        // Age out one row by back-dating it well past the limit.
        let old = fmt(Utc::now() - chrono::Duration::days(400));
        sqlx::query("UPDATE api_history SET executed_at = ? WHERE url = 'https://h.test/0'")
            .bind(&old)
            .execute(&pool)
            .await
            .unwrap();

        // Limits of 0 disable pruning entirely.
        assert_eq!(repo.prune_history(&ws, 0, 0).await.unwrap(), 0);
        assert_eq!(repo.list_history(&ws, 10).await.unwrap().len(), 5);

        // Age: the back-dated row goes; then the row cap keeps the newest 2.
        let deleted = repo.prune_history(&ws, 2, 90).await.unwrap();
        assert_eq!(deleted, 3);
        let left = repo.list_history(&ws, 10).await.unwrap();
        assert_eq!(left.len(), 2);
        assert!(left.iter().all(|h| h.url != "https://h.test/0"));
    }

    #[tokio::test]
    async fn history_filter_by_q_status_source_and_request_id() {
        let (pool, ws) = setup().await;
        let repo = ApiClientRepo::new(pool);

        let agent = repo
            .insert_history(NewApiHistory {
                workspace_id: ws.clone(),
                method: "POST".into(),
                url: "https://agent.test/login".into(),
                status: Some(201),
                duration_ms: Some(20),
                request: jval!({
                    "request_id": "req-agent",
                    "source": {"kind": "agent", "session_id": "s1"},
                }),
                response: jval!({"status": 201}),
            })
            .await
            .unwrap();
        repo.insert_history(NewApiHistory {
            workspace_id: ws.clone(),
            method: "GET".into(),
            url: "https://human.test/users".into(),
            status: Some(200),
            duration_ms: Some(10),
            request: jval!({
                "request_id": "req-human",
                "source": {"kind": "human", "session_id": null},
            }),
            response: jval!({"status": 200}),
        })
        .await
        .unwrap();
        repo.insert_history(NewApiHistory {
            workspace_id: ws.clone(),
            method: "DELETE".into(),
            url: "https://legacy.test/users/1".into(),
            status: Some(204),
            duration_ms: Some(11),
            request: jval!({"method": "DELETE"}),
            response: jval!({"status": 204}),
        })
        .await
        .unwrap();

        let filter = |q, status, request_id, source| ApiHistoryQuery {
            limit: 10,
            q,
            status,
            request_id,
            source,
        };
        let by_q = repo
            .list_history_filtered(&ws, &filter(Some("LOGIN".into()), None, None, None))
            .await
            .unwrap();
        assert_eq!(by_q.len(), 1);
        assert_eq!(by_q[0].id, agent.id);

        let by_status = repo
            .list_history_filtered(&ws, &filter(None, Some(201), None, None))
            .await
            .unwrap();
        assert_eq!(by_status.len(), 1);
        assert_eq!(by_status[0].id, agent.id);

        let by_request = repo
            .list_history_filtered(&ws, &filter(None, None, Some("req-agent".into()), None))
            .await
            .unwrap();
        assert_eq!(by_request.len(), 1);
        assert_eq!(by_request[0].id, agent.id);

        let by_agent = repo
            .list_history_filtered(&ws, &filter(None, None, None, Some("agent".into())))
            .await
            .unwrap();
        assert_eq!(by_agent.len(), 1);
        assert_eq!(by_agent[0].id, agent.id);

        let by_human = repo
            .list_history_filtered(&ws, &filter(None, None, None, Some("human".into())))
            .await
            .unwrap();
        assert_eq!(by_human.len(), 2, "explicit human + legacy row");
    }

    #[tokio::test]
    async fn get_history_round_trips() {
        let (pool, ws) = setup().await;
        let repo = ApiClientRepo::new(pool);
        let inserted = repo
            .insert_history(NewApiHistory {
                workspace_id: ws,
                method: "PATCH".into(),
                url: "https://api.test/items/1".into(),
                status: Some(202),
                duration_ms: Some(42),
                request: jval!({"name": "update item"}),
                response: jval!({"status": 202, "body": "ok"}),
            })
            .await
            .unwrap();

        let fetched = repo.get_history(&inserted.id).await.unwrap();
        assert_eq!(fetched.id, inserted.id);
        assert_eq!(fetched.method, "PATCH");
        assert_eq!(fetched.response["body"], "ok");
    }

    #[tokio::test]
    async fn automation_crud() {
        let (pool, ws) = setup().await;
        let repo = ApiClientRepo::new(pool);

        let steps = jval!([
            {
                "request_id": "r1",
                "assertions": [{"kind": "status", "op": "eq", "value": 200}],
                "extract": [{"path": "token", "var": "auth"}],
            }
        ]);
        let auto = repo
            .create_automation(NewApiAutomation {
                workspace_id: ws.clone(),
                name: "login flow".into(),
                steps: steps.clone(),
            })
            .await
            .unwrap();
        assert_eq!(auto.name, "login flow");
        assert_eq!(auto.steps[0]["request_id"], "r1");
        assert_eq!(repo.list_automations(&ws).await.unwrap().len(), 1);

        let renamed = repo
            .update_automation(&auto.id, Some("auth flow"), None)
            .await
            .unwrap();
        assert_eq!(renamed.name, "auth flow");
        // steps preserved when only name changes
        assert_eq!(renamed.steps[0]["request_id"], "r1");

        let new_steps = jval!([{"request_id": "r2", "assertions": [], "extract": []}]);
        let restepped = repo
            .update_automation(&auto.id, None, Some(&new_steps))
            .await
            .unwrap();
        assert_eq!(restepped.name, "auth flow");
        assert_eq!(restepped.steps[0]["request_id"], "r2");

        repo.delete_automation(&auto.id).await.unwrap();
        assert!(repo.list_automations(&ws).await.unwrap().is_empty());
    }
    #[tokio::test]
    async fn history_summaries_do_not_transfer_bodies_and_preserve_detail() {
        let (pool, ws) = setup().await;
        let repo = ApiClientRepo::new(pool);
        let body = format!("BODY_SENTINEL{}", "x".repeat(512 * 1024));
        let request = jval!({"request_id":"request-1","body":"REQUEST_BODY_SENTINEL","source":{"kind":"agent","session_id":"session-1","via":"mcp"}});
        let mut last_id = String::new();
        for _ in 0..100 {
            last_id = repo
                .insert_history(NewApiHistory {
                    workspace_id: ws.clone(),
                    method: "POST".into(),
                    url: "https://fixture.invalid/a_b".into(),
                    status: Some(201),
                    duration_ms: Some(3),
                    request: request.clone(),
                    response: jval!({"body":body}),
                })
                .await
                .unwrap()
                .id;
        }
        let filter = ApiHistoryQuery {
            limit: 100,
            q: Some("a_b".into()),
            status: Some(201),
            request_id: Some("request-1".into()),
            source: Some("agent".into()),
        };
        let rows = repo.list_history_summaries(&ws, &filter).await.unwrap();
        assert_eq!(rows.len(), 100);
        assert_eq!(rows[0].source.session_id.as_deref(), Some("session-1"));
        let payload = serde_json::to_string(&rows).unwrap();
        assert!(!payload.contains("BODY_SENTINEL"));
        assert!(!payload.contains("REQUEST_BODY_SENTINEL"));
        assert!(payload.len() < 100 * 1024);
        let detail = repo.get_history(&last_id).await.unwrap();
        assert_eq!(detail.request, request);
        assert_eq!(detail.response["body"], body);
        assert_eq!(repo.list_history(&ws, 100).await.unwrap().len(), 100);
        assert!(repo
            .list_history_summaries(&"other-workspace".into(), &filter)
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn history_summary_metadata_tracks_direct_legacy_writes_and_malformed_json() {
        let (pool, ws) = setup().await;
        let repo = ApiClientRepo::new(pool.clone());
        let samples = [
            ("legacy", r#"{"source":"automation_run"}"#, "human"),
            ("null", r#"{"source":{"kind":null}}"#, "human"),
            (
                "agent",
                r#"{"request_id":"req","source":{"kind":"agent","session_id":"s"}}"#,
                "agent",
            ),
            ("custom", r#"{"source":{"kind":"custom"}}"#, "custom"),
            ("malformed", "{broken", "human"),
        ];
        for (id, request, _) in &samples {
            sqlx::query("INSERT INTO api_history(id,workspace_id,method,url,request_json,response_json,executed_at) VALUES(?,?,'GET','https://fixture.invalid',?,'{}','2026-09-13T10:00:00Z')").bind(id).bind(&ws).bind(request).execute(&pool).await.unwrap();
        }
        let filter = ApiHistoryQuery {
            limit: 100,
            q: None,
            status: None,
            request_id: None,
            source: None,
        };
        let rows = repo.list_history_summaries(&ws, &filter).await.unwrap();
        assert_eq!(rows.len(), samples.len());
        for (id, request, kind) in samples {
            assert_eq!(rows.iter().find(|r| r.id == id).unwrap().source.kind, kind);
            let preserved: String =
                sqlx::query_scalar("SELECT request_json FROM api_history WHERE id=?")
                    .bind(id)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            assert_eq!(preserved, request);
        }
        sqlx::query("UPDATE api_history SET request_json=? WHERE id='legacy'")
            .bind(r#"{"request_id":"updated","source":{"kind":"agent","via":"fixture"}}"#)
            .execute(&pool)
            .await
            .unwrap();
        let changed = repo
            .list_history_summaries(
                &ws,
                &ApiHistoryQuery {
                    request_id: Some("updated".into()),
                    source: Some("agent".into()),
                    ..filter
                },
            )
            .await
            .unwrap();
        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0].source.via.as_deref(), Some("fixture"));
    }

    #[tokio::test]
    async fn history_summary_backfill_preserves_original_bytes_and_filter_types() {
        let pool = DbPool::connect("sqlite::memory:").await.unwrap();
        sqlx::raw_sql("CREATE TABLE api_history(id TEXT PRIMARY KEY,workspace_id TEXT,executed_at TEXT,request_json TEXT,response_json TEXT)").execute(&pool).await.unwrap();
        let samples = [
            (
                "a",
                r#"{"source":{"kind":"agent","session_id":"s","via":"mcp"},"request_id":"r","body":"retain"}"#,
            ),
            ("b", "{malformed"),
            ("c", r#"{"source":{"kind":1}}"#),
            ("d", r#"{"source":{"kind":"1"}}"#),
        ];
        for (id, request) in samples {
            sqlx::query("INSERT INTO api_history VALUES(?,'workspace','2026-09-13',?,'  {\"body\":\"retain\"}  ')").bind(id).bind(request).execute(&pool).await.unwrap();
        }
        sqlx::raw_sql(include_str!("../migrations/0132_api_history_summaries.sql"))
            .execute(&pool)
            .await
            .unwrap();
        for (id, request) in samples {
            let row = sqlx::query("SELECT request_json,response_json FROM api_history WHERE id=?")
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap();
            assert_eq!(row.get::<String, _>("request_json"), request);
            assert_eq!(
                row.get::<String, _>("response_json"),
                "  {\"body\":\"retain\"}  "
            );
        }
        let ids: Vec<String> = sqlx::query_scalar("SELECT id FROM api_history WHERE source_kind=?")
            .bind("1")
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(ids, vec!["d"]);
        let source: String = sqlx::query_scalar("SELECT source_kind FROM api_history WHERE id='b'")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(source, "human");
        for query in ["EXPLAIN QUERY PLAN SELECT id FROM api_history WHERE workspace_id='workspace' AND source_kind='agent' ORDER BY executed_at DESC,id DESC LIMIT 100","EXPLAIN QUERY PLAN SELECT id FROM api_history WHERE workspace_id='workspace' AND request_id='r' ORDER BY executed_at DESC,id DESC LIMIT 100"] {
            let rows=sqlx::query(query).fetch_all(&pool).await.unwrap();
            assert!(rows.iter().any(|r| r.get::<String,_>("detail").contains("USING COVERING INDEX")));
            assert!(!rows.iter().any(|r| r.get::<String,_>("detail").contains("TEMP B-TREE")));
        }
    }

    /// r3-07-06: the narrow url read returns exactly what the old
    /// full-row path used — non-agent saved requests, human + legacy runs
    /// (agent runs excluded), distinct, bounded to the newest 500 runs.
    #[tokio::test]
    async fn known_host_urls_selects_human_requests_and_runs() {
        let (pool, ws) = setup().await;
        let repo = ApiClientRepo::new(pool.clone());
        let req = |name: &str, url: &str, extras: Option<serde_json::Value>| NewApiRequest {
            id: None,
            workspace_id: ws.clone(),
            collection_id: None,
            name: name.into(),
            method: "GET".into(),
            url: url.into(),
            headers: jval!([]),
            query: jval!([]),
            body_mode: "none".into(),
            body: String::new(),
            auth: jval!({}),
            ssh_connection_id: None,
            k8s_route: None,
            extras,
            position: 0,
        };
        repo.create_request(req("human", "https://{{host}}/v1", None))
            .await
            .unwrap();
        repo.create_request(req(
            "docs",
            "https://docs.test/v1",
            Some(jval!({"docs":"x"})),
        ))
        .await
        .unwrap();
        repo.create_request(req(
            "agent",
            "https://agent-only.test/v1",
            Some(jval!({"agent":{"session_id":"s1"}})),
        ))
        .await
        .unwrap();
        for (url, source) in [
            ("https://human-run.test/x", Some("human")),
            ("https://human-run.test/x", Some("human")),
            ("https://agent-run.test/x", Some("agent")),
            ("https://legacy.test/x", None),
        ] {
            let request = match source {
                Some(kind) => jval!({"source":{"kind":kind}}),
                None => jval!({}),
            };
            repo.insert_history(NewApiHistory {
                workspace_id: ws.clone(),
                method: "GET".into(),
                url: url.into(),
                status: Some(200),
                duration_ms: Some(1),
                request,
                response: jval!({"body":"x".repeat(1000)}),
            })
            .await
            .unwrap();
        }
        let (mut requests, mut history) = repo.known_host_urls(&ws).await.unwrap();
        requests.sort();
        history.sort();
        assert_eq!(
            requests,
            vec!["https://docs.test/v1", "https://{{host}}/v1"]
        );
        assert_eq!(
            history,
            vec!["https://human-run.test/x", "https://legacy.test/x"]
        );
        assert_eq!(
            repo.known_host_urls(&new_id()).await.unwrap(),
            (vec![], vec![])
        );
    }

    /// perf F3/F4: the summary projection agrees with the full rows (auth
    /// type, SSH flag, agent stamp, collection filter) and the history insert
    /// returns exactly what a read-back would.
    #[tokio::test]
    async fn request_summaries_match_full_rows_and_insert_needs_no_readback() {
        let (pool, ws) = setup().await;
        let repo = ApiClientRepo::new(pool.clone());
        let req = |name: &str, auth: serde_json::Value, extras: Option<serde_json::Value>| {
            NewApiRequest {
                id: None,
                workspace_id: ws.clone(),
                collection_id: None,
                name: name.into(),
                method: "POST".into(),
                url: format!("https://{name}.test/"),
                headers: jval!([]),
                query: jval!([]),
                body_mode: "raw".into(),
                body: "b".repeat(10_000),
                auth,
                ssh_connection_id: None,
                k8s_route: None,
                extras,
                position: if name == "b" { 7 } else { 0 },
            }
        };
        repo.create_request(req("a", jval!({"type":"bearer","token":"t"}), None))
            .await
            .unwrap();
        repo.create_request(req(
            "b",
            jval!({}),
            Some(jval!({"agent":{"session_id":"s"}})),
        ))
        .await
        .unwrap();
        let full = repo.list_requests(&ws, None).await.unwrap();
        let sums = repo.list_request_summaries(&ws, None).await.unwrap();
        assert_eq!(full.len(), sums.len());
        for (f, s) in full.iter().zip(&sums) {
            assert_eq!(f.id, s.id);
            assert_eq!(f.url, s.url);
            assert_eq!(f.updated_at, s.updated_at);
            assert_eq!(f.position, s.position);
            assert_eq!(
                f.auth
                    .get("type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("none"),
                s.auth_type
            );
            assert_eq!(
                f.extras
                    .as_ref()
                    .and_then(|e| e.get("agent"))
                    .is_some_and(|a| a.is_object()),
                s.agent_authored
            );
            assert!(!s.has_ssh);
        }
        assert!(repo
            .list_request_summaries(&ws, Some(&"nope".to_string()))
            .await
            .unwrap()
            .is_empty());
        assert_eq!(repo.request_host_urls(&ws).await.unwrap().len(), 1);

        let entry = repo
            .insert_history(NewApiHistory {
                workspace_id: ws.clone(),
                method: "GET".into(),
                url: "https://a.test/".into(),
                status: Some(201),
                duration_ms: Some(7),
                request: jval!({"source":{"kind":"human"}}),
                response: jval!({"body":"ok"}),
            })
            .await
            .unwrap();
        let stored = repo.get_history(&entry.id).await.unwrap();
        assert_eq!(
            serde_json::to_value(&entry).unwrap(),
            serde_json::to_value(&stored).unwrap()
        );
    }

    /// perf N2: the storage gauge counts rows and stored bytes per workspace
    /// (octet_length over the JSON snapshots) and sees run reports + steps.
    #[tokio::test]
    async fn storage_stats_count_rows_and_bytes() {
        let (pool, ws) = setup().await;
        let repo = ApiClientRepo::new(pool.clone());
        assert_eq!(
            repo.storage_stats(&ws).await.unwrap(),
            otto_core::api::ApiClientStorage::default()
        );
        let big = "x".repeat(10_000);
        for i in 0..3 {
            repo.insert_history(NewApiHistory {
                workspace_id: ws.clone(),
                method: "GET".into(),
                url: format!("https://h.test/{i}"),
                status: Some(200),
                duration_ms: Some(1),
                request: jval!({}),
                response: jval!({ "body": big }),
            })
            .await
            .unwrap();
        }
        let now = Utc::now().to_rfc3339();
        for (id, auto, steps) in [("r1", "a1", 4), ("r2", "a1", 2), ("r3", "a2", 1)] {
            sqlx::query(
                "INSERT INTO api_automation_runs
                    (id, workspace_id, automation_id, status, created_at, record_json, steps_total)
                 VALUES (?, ?, ?, 'passed', ?, '{}', ?)",
            )
            .bind(id)
            .bind(&ws)
            .bind(auto)
            .bind(&now)
            .bind(steps)
            .execute(&pool)
            .await
            .unwrap();
        }
        let s = repo.storage_stats(&ws).await.unwrap();
        assert_eq!(s.history_rows, 3);
        assert!(s.history_bytes >= 30_000, "{s:?}");
        assert!(s.history_bytes < 31_000, "{s:?}");
        assert_eq!(s.run_rows, 3);
        assert_eq!(s.step_rows, 7);
        assert_eq!(s.run_bytes, 6);
        assert_eq!(s.max_runs_per_automation, 2);
        let mut autos = repo.run_automation_ids(&ws).await.unwrap();
        autos.sort();
        assert_eq!(autos, vec!["a1".to_string(), "a2".to_string()]);
    }

    fn route(name: &str) -> ForwardTarget {
        serde_json::from_value(jval!({
            "cluster_id": "c1", "namespace": "shop", "kind": "service",
            "name": name, "port": 8080
        }))
        .unwrap()
    }

    fn routed_request(
        ws: &Id,
        route: Option<ForwardTarget>,
        extras: Option<serde_json::Value>,
    ) -> NewApiRequest {
        NewApiRequest {
            id: None,
            workspace_id: ws.clone(),
            collection_id: None,
            name: "orders".into(),
            method: "GET".into(),
            url: "http://orders.shop.svc/".into(),
            headers: jval!([]),
            query: jval!([]),
            body_mode: "none".into(),
            body: String::new(),
            auth: jval!({"type":"none"}),
            ssh_connection_id: None,
            k8s_route: route,
            extras,
            position: 0,
        }
    }

    #[tokio::test]
    async fn a_request_keeps_its_kubernetes_route_and_can_drop_it() {
        let (pool, ws) = setup().await;
        let repo = ApiClientRepo::new(pool);
        let saved = repo
            .create_request(routed_request(&ws, Some(route("orders")), None))
            .await
            .unwrap();
        let read = repo.get_request(&saved.id).await.unwrap();
        assert_eq!(read.k8s_route, Some(route("orders")));
        let rows = repo.list_request_summaries(&ws, None).await.unwrap();
        assert!(rows[0].has_k8s && !rows[0].has_ssh);

        let direct = routed_request(&ws, None, None);
        let updated = repo.update_request(&saved.id, direct).await.unwrap();
        assert_eq!(updated.k8s_route, None);
        let rows = repo.list_request_summaries(&ws, None).await.unwrap();
        assert!(!rows[0].has_k8s);
    }

    #[tokio::test]
    async fn an_environment_route_outlives_other_edits() {
        let (pool, ws) = setup().await;
        let repo = ApiClientRepo::new(pool);
        let env = repo
            .create_environment(NewApiEnvironment {
                workspace_id: ws.clone(),
                name: "staging".into(),
                variables: jval!({}),
                secret_keys: vec![],
                k8s_route: Some(route("ingress")),
            })
            .await
            .unwrap();
        let renamed = repo
            .update_environment(&env.id, Some("stage"), None, None)
            .await
            .unwrap();
        assert_eq!(renamed.k8s_route, Some(route("ingress")));
        let cleared = repo.set_environment_route(&env.id, None).await.unwrap();
        assert_eq!(cleared.k8s_route, None);
        assert_eq!(cleared.name, "stage");
    }

    #[tokio::test]
    async fn known_routes_are_the_ones_a_person_chose() {
        let (pool, ws) = setup().await;
        let repo = ApiClientRepo::new(pool);
        let by_agent = Some(jval!({"agent": {"session_id": "s1"}}));
        for new in [
            routed_request(&ws, Some(route("orders")), None),
            routed_request(&ws, Some(route("sneaky")), by_agent),
            routed_request(&ws, None, None),
        ] {
            repo.create_request(new).await.unwrap();
        }
        let env = repo
            .create_environment(NewApiEnvironment {
                workspace_id: ws.clone(),
                name: "staging".into(),
                variables: jval!({}),
                secret_keys: vec![],
                k8s_route: None,
            })
            .await
            .unwrap();
        let ingress = route("ingress");
        repo.set_environment_route(&env.id, Some(&ingress))
            .await
            .unwrap();
        let mut known = repo.known_routes(&ws).await.unwrap();
        known.sort();
        assert_eq!(known, [route("ingress"), route("orders")]);
    }
}
