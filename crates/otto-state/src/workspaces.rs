//! Workspaces + membership repository.

use crate::DbPool;
use chrono::Utc;
use otto_core::domain::{User, Workspace, WorkspaceRole, SCRATCH_WORKSPACE_ID};
use otto_core::{new_id, Error, Id, Result};
use sqlx::Row;

use crate::convert::{dberr, fmt, json, ts};

#[derive(Clone)]
pub struct WorkspacesRepo {
    pool: DbPool,
}

/// Membership row joined with user info.
pub struct Member {
    pub user_id: Id,
    pub username: String,
    pub display_name: String,
    pub role: WorkspaceRole,
}

fn row_to_workspace(r: &sqlx::sqlite::SqliteRow) -> Result<Workspace> {
    Ok(Workspace {
        id: r.get("id"),
        name: r.get("name"),
        root_path: r.get("root_path"),
        settings: json(&r.get::<String, _>("settings_json"))?,
        archived: r.get::<i64, _>("archived") != 0,
        created_at: ts(&r.get::<String, _>("created_at"))?,
    })
}

/// A membership-joined row (`w.*` + `m.role AS my_role`).
fn row_to_workspace_with_role(r: &sqlx::sqlite::SqliteRow) -> Result<(Workspace, WorkspaceRole)> {
    let role = WorkspaceRole::parse(&r.get::<String, _>("my_role"))
        .ok_or_else(|| Error::Internal("bad role".into()))?;
    Ok((row_to_workspace(r)?, role))
}

impl WorkspacesRepo {
    pub fn new(pool: impl Into<DbPool>) -> Self {
        let pool: DbPool = pool.into();
        Self { pool }
    }

    pub async fn create(&self, name: &str, root_path: &str, creator: &Id) -> Result<Workspace> {
        let id = new_id();
        let now = fmt(Utc::now());
        sqlx::query(
            "INSERT INTO workspaces (id, name, root_path, settings_json, archived, created_at)
             VALUES (?, ?, ?, '{}', 0, ?)",
        )
        .bind(&id)
        .bind(name)
        .bind(root_path)
        .bind(&now)
        .execute(&self.pool)
        .await
        .map_err(dberr("create workspace"))?;
        self.set_member(&id, creator, WorkspaceRole::Admin).await?;
        Ok(Workspace {
            id,
            name: name.to_string(),
            root_path: root_path.to_string(),
            settings: serde_json::json!({}),
            archived: false,
            created_at: ts(&now)?,
        })
    }

    pub async fn get(&self, id: &Id) -> Result<Workspace> {
        let r = sqlx::query(
            "SELECT id, name, root_path, settings_json, archived, created_at \
             FROM workspaces WHERE id = ?",
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await
        .map_err(dberr("workspace"))?;
        row_to_workspace(&r)
    }

    /// Batch-resolve `(id -> name)` for many workspace IDs in chunked `IN (...)`
    /// queries instead of N sequential `get()` calls. Missing IDs are omitted.
    pub async fn names_by_ids(
        &self,
        ids: &[String],
    ) -> Result<std::collections::HashMap<String, String>> {
        let mut unique: Vec<&str> = Vec::with_capacity(ids.len());
        let mut seen = std::collections::HashSet::with_capacity(ids.len());
        for id in ids {
            if seen.insert(id.as_str()) {
                unique.push(id.as_str());
            }
        }
        let mut out = std::collections::HashMap::with_capacity(unique.len());
        for chunk in unique.chunks(500) {
            let mut qb: sqlx::QueryBuilder<sqlx::Sqlite> =
                sqlx::QueryBuilder::new("SELECT id, name FROM workspaces WHERE id IN (");
            {
                let mut sep = qb.separated(", ");
                for id in chunk {
                    sep.push_bind(*id);
                }
            }
            qb.push(")");
            let rows = qb
                .build()
                .fetch_all(&self.pool)
                .await
                .map_err(dberr("workspace names"))?;
            for r in rows {
                out.insert(r.get::<String, _>("id"), r.get::<String, _>("name"));
            }
        }
        Ok(out)
    }

    /// Verify every workspace id in `ids` exists in chunked `IN (...)` queries,
    /// returning `Error::NotFound` for the first missing id.
    pub async fn ensure_all_exist(&self, ids: &[Id]) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let found = self.names_by_ids(ids).await?;
        if let Some(missing) = ids.iter().find(|id| !found.contains_key(*id)) {
            return Err(Error::NotFound(format!("workspace: {missing}")));
        }
        Ok(())
    }

    /// Atomically merge a feature's settings onto the latest workspace snapshot.
    /// The synchronous edit runs under the write transaction, so concurrent
    /// feature saves cannot overwrite each other's fields or runtime cursors.
    pub async fn edit_settings<T>(
        &self,
        id: &Id,
        edit: impl FnOnce(&mut serde_json::Value) -> T,
    ) -> Result<T> {
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(dberr("edit workspace settings"))?;
        let raw: String = sqlx::query_scalar("SELECT settings_json FROM workspaces WHERE id = ?")
            .bind(id)
            .fetch_one(&mut *tx)
            .await
            .map_err(dberr("workspace settings"))?;
        let mut settings = json(&raw)?;
        let result = edit(&mut settings);
        sqlx::query("UPDATE workspaces SET settings_json = ? WHERE id = ?")
            .bind(settings.to_string())
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(dberr("save workspace settings"))?;
        tx.commit()
            .await
            .map_err(dberr("commit workspace settings"))?;
        Ok(result)
    }

    /// Make sure the system-owned scratch workspace (`SCRATCH_WORKSPACE_ID`)
    /// exists and is healthy: insert it when missing, then pin `name` +
    /// `root_path` and un-archive it (heals a renamed/moved/archived row —
    /// `PATCH` is a 409, but the row can still be edited by hand). Idempotent;
    /// called once per daemon boot. Writes no membership rows — every user is
    /// an implicit Editor there (see [`Self::role_of`]).
    pub async fn ensure_scratch(&self, home: &str) -> Result<Workspace> {
        let now = fmt(Utc::now());
        sqlx::query(
            "INSERT OR IGNORE INTO workspaces (id, name, root_path, settings_json, archived, created_at)
             VALUES (?, 'Scratch', ?, '{}', 0, ?)",
        )
        .bind(SCRATCH_WORKSPACE_ID)
        .bind(home)
        .bind(&now)
        .execute(&self.pool)
        .await
        .map_err(dberr("ensure scratch workspace"))?;
        sqlx::query(
            "UPDATE workspaces SET name = 'Scratch', root_path = ?, archived = 0 WHERE id = ?",
        )
        .bind(home)
        .bind(SCRATCH_WORKSPACE_ID)
        .execute(&self.pool)
        .await
        .map_err(dberr("ensure scratch workspace"))?;
        self.get(&SCRATCH_WORKSPACE_ID.to_string()).await
    }

    /// All workspaces (root view), unarchived first. COMPLETE — includes the
    /// scratch row, so session restore / CLI-update restarts / mission-control
    /// backfill see scratch sessions too. User-facing lists (pickers, the
    /// sidebar, host selection) use [`Self::list_user_all`] instead.
    pub async fn list_all(&self) -> Result<Vec<Workspace>> {
        let rows = sqlx::query(
            "SELECT id, name, root_path, settings_json, archived, created_at \
             FROM workspaces ORDER BY archived, created_at",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("workspaces"))?;
        rows.iter().map(row_to_workspace).collect()
    }

    /// [`Self::list_all`] minus the system-owned scratch workspace — the
    /// user-facing variant (`GET /workspaces` for root, vault/insights/
    /// self-improvement host selection).
    pub async fn list_user_all(&self) -> Result<Vec<Workspace>> {
        let rows = sqlx::query(
            "SELECT id, name, root_path, settings_json, archived, created_at \
             FROM workspaces WHERE id <> ? ORDER BY archived, created_at",
        )
        .bind(SCRATCH_WORKSPACE_ID)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("workspaces"))?;
        rows.iter().map(row_to_workspace).collect()
    }

    /// Workspaces `user` is a member of, with the user's role. COMPLETE like
    /// [`Self::list_all`] (the scratch row has no members, so it only shows up
    /// here if someone wrote a membership row by hand); the user-facing
    /// variant is [`Self::list_user_for_user`].
    pub async fn list_for_user(&self, user_id: &Id) -> Result<Vec<(Workspace, WorkspaceRole)>> {
        let rows = sqlx::query(
            "SELECT w.id, w.name, w.root_path, w.settings_json, w.archived, w.created_at, \
                    m.role AS my_role FROM workspaces w
             JOIN workspace_members m ON m.workspace_id = w.id
             WHERE m.user_id = ? ORDER BY w.archived, w.created_at",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("workspaces"))?;
        rows.iter().map(row_to_workspace_with_role).collect()
    }

    /// [`Self::list_for_user`] minus the system-owned scratch workspace.
    pub async fn list_user_for_user(
        &self,
        user_id: &Id,
    ) -> Result<Vec<(Workspace, WorkspaceRole)>> {
        let rows = sqlx::query(
            "SELECT w.id, w.name, w.root_path, w.settings_json, w.archived, w.created_at, \
                    m.role AS my_role FROM workspaces w
             JOIN workspace_members m ON m.workspace_id = w.id
             WHERE m.user_id = ? AND w.id <> ? ORDER BY w.archived, w.created_at",
        )
        .bind(user_id)
        .bind(SCRATCH_WORKSPACE_ID)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("workspaces"))?;
        rows.iter().map(row_to_workspace_with_role).collect()
    }

    /// Unarchived workspaces (root view, SQL-filtered using
    /// `idx_workspaces_archived_created`), ordered by `created_at`.
    pub async fn list_active(&self, include_archived: bool) -> Result<Vec<Workspace>> {
        if include_archived {
            return self.list_all().await;
        }
        let rows = sqlx::query(
            "SELECT id, name, root_path, settings_json, archived, created_at \
             FROM workspaces WHERE archived = 0 ORDER BY archived, created_at",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("workspaces"))?;
        rows.iter().map(row_to_workspace).collect()
    }

    /// User-facing active workspaces (excludes scratch; filters `archived = 0`
    /// in SQL when `include_archived == false`).
    pub async fn list_user_active(&self, include_archived: bool) -> Result<Vec<Workspace>> {
        if include_archived {
            return self.list_user_all().await;
        }
        let rows = sqlx::query(
            "SELECT id, name, root_path, settings_json, archived, created_at \
             FROM workspaces WHERE archived = 0 AND id <> ? ORDER BY archived, created_at",
        )
        .bind(SCRATCH_WORKSPACE_ID)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("workspaces"))?;
        rows.iter().map(row_to_workspace).collect()
    }

    /// User-facing workspaces for `user_id` with SQL-level `archived = 0` filter
    /// when `include_archived == false`.
    pub async fn list_user_active_for_user(
        &self,
        user_id: &Id,
        include_archived: bool,
    ) -> Result<Vec<(Workspace, WorkspaceRole)>> {
        if include_archived {
            return self.list_user_for_user(user_id).await;
        }
        let rows = sqlx::query(
            "SELECT w.id, w.name, w.root_path, w.settings_json, w.archived, w.created_at, \
                    m.role AS my_role FROM workspaces w
             JOIN workspace_members m ON m.workspace_id = w.id
             WHERE m.user_id = ? AND w.archived = 0 AND w.id <> ? ORDER BY w.archived, w.created_at",
        )
        .bind(user_id)
        .bind(SCRATCH_WORKSPACE_ID)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("workspaces"))?;
        rows.iter().map(row_to_workspace_with_role).collect()
    }

    /// Fast scalar projection of `settings_json`'s `api_client.allow_local`
    /// flag without deserializing the entire workspace settings JSON document.
    pub async fn api_client_allow_local(&self, id: &Id) -> Result<bool> {
        let flag: Option<i64> = sqlx::query_scalar(
            "SELECT CASE WHEN json_valid(settings_json)
                          AND json_type(settings_json, '$.api_client.allow_local') = 'true'
                         THEN 1 ELSE 0 END
               FROM workspaces WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(dberr("workspace api_client.allow_local"))?;
        Ok(flag.unwrap_or(0) != 0)
    }

    pub async fn update(
        &self,
        id: &Id,
        name: Option<&str>,
        root_path: Option<&str>,
        settings: Option<&serde_json::Value>,
        archived: Option<bool>,
    ) -> Result<Workspace> {
        // One statement (data-integrity-2-03): a multi-field PATCH applies
        // together or not at all; omitted fields keep their value.
        // Context has its own versioned API. A stale settings snapshot from
        // another feature must never erase shared knowledge or repo rules, so
        // the stored `$.context` is carried over into a new settings value.
        let settings = settings.map(|v| v.to_string());
        sqlx::query(
            "UPDATE workspaces SET
                name = COALESCE(?, name),
                root_path = COALESCE(?, root_path),
                settings_json = CASE WHEN ? IS NULL THEN settings_json
                    WHEN json_type(settings_json, '$.context') IS NULL THEN json_remove(?, '$.context')
                    ELSE json_set(?, '$.context', json_extract(settings_json, '$.context')) END,
                archived = COALESCE(?, archived)
             WHERE id = ?",
        )
        .bind(name)
        .bind(root_path)
        .bind(&settings)
        .bind(&settings)
        .bind(&settings)
        .bind(archived.map(|v| v as i64))
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("update workspace"))?;
        self.get(id).await
    }

    /// Atomically patch only the named settings, against the value at write
    /// time (never a caller's cached snapshot). SQLite's RFC 7396 json_patch
    /// recursively merges objects, removes null members, and replaces arrays.
    /// Context remains exclusively owned by its versioned API.
    pub async fn patch_settings(&self, id: &Id, patch: &serde_json::Value) -> Result<Workspace> {
        Self::validate_settings_patch(patch)?;
        let changed = sqlx::query(
            "UPDATE workspaces SET settings_json = json_patch(settings_json, ?) WHERE id = ?",
        )
        .bind(patch.to_string())
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("patch workspace settings"))?
        .rows_affected();
        if changed == 0 {
            return Err(Error::NotFound("workspace".into()));
        }
        self.get(id).await
    }

    /// Validate before applying any other fields in a workspace PATCH.
    pub fn validate_settings_patch(patch: &serde_json::Value) -> Result<()> {
        let fields = patch
            .as_object()
            .ok_or_else(|| Error::Invalid("settings_patch must be an object".into()))?;
        if fields.contains_key("context") {
            return Err(Error::Invalid(
                "context must be updated through the workspace context API".into(),
            ));
        }
        Ok(())
    }

    /// Patch user-owned context with optimistic concurrency. Compare the raw
    /// settings snapshot as well as the context revision so a concurrent machine
    /// rule or unrelated settings write is re-read rather than overwritten.
    pub async fn update_context(
        &self,
        id: &Id,
        req: &otto_core::api::UpdateWorkspaceContextReq,
    ) -> Result<Workspace> {
        let mut patch = serde_json::to_value(req)
            .map_err(|e| Error::Invalid(format!("workspace context: {e}")))?;
        let fields = patch
            .as_object_mut()
            .ok_or_else(|| Error::Invalid("workspace context request must be an object".into()))?;
        fields.remove("context_version");
        let has_knowledge = [
            "goal_md",
            "memory_md",
            "decisions_md",
            "references",
            "artifacts",
            "thread_context_providers",
        ]
        .iter()
        .any(|key| fields.contains_key(*key));
        if has_knowledge && req.context_version.is_none() {
            return Err(Error::Invalid(
                "context_version is required when editing workspace knowledge".into(),
            ));
        }
        if let Some(providers) = &req.thread_context_providers {
            if providers.len() > 2
                || providers
                    .iter()
                    .any(|p| !matches!(p.as_str(), "gemini" | "muse"))
                || (providers.len() == 2 && providers[0] == providers[1])
            {
                return Err(Error::Invalid(
                    "thread_context_providers accepts gemini and muse at most once each".into(),
                ));
            }
        }
        for _ in 0..8 {
            let old: String =
                sqlx::query_scalar("SELECT settings_json FROM workspaces WHERE id = ?")
                    .bind(id)
                    .fetch_one(&self.pool)
                    .await
                    .map_err(dberr("workspace"))?;
            let mut settings: serde_json::Value = json(&old)?;
            let mut context = settings
                .get("context")
                .and_then(|v| v.as_object())
                .cloned()
                .unwrap_or_default();
            let version = context
                .get("context_version")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            if req
                .context_version
                .is_some_and(|expected| expected != version)
            {
                return Err(Error::Conflict(
                    "workspace context changed; reload before saving".into(),
                ));
            }
            context.extend(fields.clone());
            context.insert("context_version".into(), (version + 1).into());
            let context = serde_json::Value::Object(context);
            validate_workspace_context(&context)?;
            if !settings.is_object() {
                settings = serde_json::json!({});
            }
            settings["context"] = context;
            let changed = sqlx::query(
                "UPDATE workspaces SET settings_json = ? WHERE id = ? AND settings_json = ?",
            )
            .bind(settings.to_string())
            .bind(id)
            .bind(&old)
            .execute(&self.pool)
            .await
            .map_err(dberr("update workspace context"))?
            .rows_affected();
            if changed == 1 {
                return self.get(id).await;
            }
        }
        Err(Error::Conflict(
            "workspace settings changed repeatedly; retry saving".into(),
        ))
    }

    /// A rule refresh owns exactly one machine-managed field, without changing
    /// the user context revision or replacing any user-edited settings.
    pub async fn update_repo_rules(&self, id: &Id, rules: &str) -> Result<()> {
        let changed = sqlx::query("UPDATE workspaces SET settings_json = json_set(settings_json, '$.context.repo_rules_md', ?) WHERE id = ?")
            .bind(rules).bind(id).execute(&self.pool).await.map_err(dberr("update workspace repo rules"))?.rows_affected();
        if changed == 0 {
            return Err(Error::NotFound("workspace".into()));
        }
        Ok(())
    }

    /// Replace access atomically: a bad user or failed insert must preserve
    /// the complete previous membership, including the caller's access.
    pub async fn replace_members(
        &self,
        ws: &Id,
        members: &[otto_core::api::SetMemberEntry],
    ) -> Result<()> {
        let mut seen = std::collections::HashSet::new();
        for member in members {
            if !seen.insert(&member.user_id) {
                return Err(Error::Invalid("duplicate workspace member".into()));
            }
        }
        let mut tx = self.pool.begin().await.map_err(dberr("replace members"))?;
        sqlx::query("DELETE FROM workspace_members WHERE workspace_id = ?")
            .bind(ws)
            .execute(&mut *tx)
            .await
            .map_err(dberr("replace members"))?;
        for chunk in members.chunks(250) {
            let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                "INSERT INTO workspace_members (workspace_id, user_id, role) ",
            );
            qb.push_values(chunk, |mut b, member| {
                b.push_bind(ws)
                    .push_bind(&member.user_id)
                    .push_bind(member.role.as_str());
            });
            qb.build().execute(&mut *tx).await.map_err(|e| match &e {
                sqlx::Error::Database(db) if db.is_foreign_key_violation() => {
                    Error::Invalid("workspace member does not exist".into())
                }
                _ => dberr("replace members")(e),
            })?;
        }
        tx.commit().await.map_err(dberr("replace members"))
    }

    pub async fn set_member(&self, ws: &Id, user: &Id, role: WorkspaceRole) -> Result<()> {
        sqlx::query(
            "INSERT INTO workspace_members (workspace_id, user_id, role) VALUES (?, ?, ?)
             ON CONFLICT (workspace_id, user_id) DO UPDATE SET role = excluded.role",
        )
        .bind(ws)
        .bind(user)
        .bind(role.as_str())
        .execute(&self.pool)
        .await
        .map_err(dberr("set member"))?;
        Ok(())
    }

    pub async fn remove_member(&self, ws: &Id, user: &Id) -> Result<()> {
        sqlx::query("DELETE FROM workspace_members WHERE workspace_id = ? AND user_id = ?")
            .bind(ws)
            .bind(user)
            .execute(&self.pool)
            .await
            .map_err(dberr("remove member"))?;
        Ok(())
    }

    pub async fn members(&self, ws: &Id) -> Result<Vec<Member>> {
        let rows = sqlx::query(
            "SELECT m.user_id, m.role, u.username, u.display_name
             FROM workspace_members m JOIN users u ON u.id = m.user_id
             WHERE m.workspace_id = ? ORDER BY u.username",
        )
        .bind(ws)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("members"))?;
        rows.iter()
            .map(|r| {
                Ok(Member {
                    user_id: r.get("user_id"),
                    username: r.get("username"),
                    display_name: r.get("display_name"),
                    role: WorkspaceRole::parse(&r.get::<String, _>("role"))
                        .ok_or_else(|| Error::Internal("bad role".into()))?,
                })
            })
            .collect()
    }

    /// Role of `user` in `ws`; root users are admin everywhere, and every
    /// authenticated user is an Editor of the scratch workspace (no membership
    /// rows exist for it). Editor — not Admin — so the owner-or-admin gates on
    /// sessions keep a user's scratch sessions private to them.
    pub async fn role_of(&self, user: &User, ws: &Id) -> Result<Option<WorkspaceRole>> {
        if user.is_root {
            return Ok(Some(WorkspaceRole::Admin));
        }
        if ws == SCRATCH_WORKSPACE_ID {
            return Ok(Some(WorkspaceRole::Editor));
        }
        let row = sqlx::query(
            "SELECT role FROM workspace_members WHERE workspace_id = ? AND user_id = ?",
        )
        .bind(ws)
        .bind(&user.id)
        .fetch_optional(&self.pool)
        .await
        .map_err(dberr("role"))?;
        Ok(row.and_then(|r| WorkspaceRole::parse(&r.get::<String, _>("role"))))
    }

    /// All workspace IDs where `user` holds at least `min` role, in 1 SQL query.
    /// Mirrors [`Self::role_of`]: root sees every workspace, every authenticated
    /// user holds implicit `Editor` on [`SCRATCH_WORKSPACE_ID`], and ordinary
    /// workspaces come from `workspace_members` via `idx_ws_members_user`.
    pub async fn ids_for_role(&self, user: &User, min: WorkspaceRole) -> Result<Vec<Id>> {
        if user.is_root {
            return sqlx::query_scalar("SELECT id FROM workspaces ORDER BY archived, created_at")
                .fetch_all(&self.pool)
                .await
                .map_err(dberr("workspace ids for role"));
        }
        let sql = match min {
            WorkspaceRole::Viewer => {
                "SELECT workspace_id FROM workspace_members \
                 WHERE user_id = ? AND role IN ('viewer', 'editor', 'admin')"
            }
            WorkspaceRole::Editor => {
                "SELECT workspace_id FROM workspace_members \
                 WHERE user_id = ? AND role IN ('editor', 'admin')"
            }
            WorkspaceRole::Admin => {
                "SELECT workspace_id FROM workspace_members \
                 WHERE user_id = ? AND role = 'admin'"
            }
        };
        let mut ids: Vec<Id> = sqlx::query_scalar(sql)
            .bind(&user.id)
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("workspace ids for role"))?;
        if WorkspaceRole::Editor >= min && !ids.iter().any(|id| id == SCRATCH_WORKSPACE_ID) {
            ids.push(SCRATCH_WORKSPACE_ID.to_string());
        }
        Ok(ids)
    }
}

fn validate_workspace_context(context: &serde_json::Value) -> Result<()> {
    let mut total = 0;
    for key in ["extra_context_md", "goal_md", "memory_md", "decisions_md"] {
        let text = context.get(key).and_then(|v| v.as_str()).unwrap_or("");
        if text.len() > 32_000 {
            return Err(Error::Invalid(format!(
                "{key} exceeds 32 KB; use references for longer documents"
            )));
        }
        total += text.len();
    }
    for key in ["references", "artifacts"] {
        if let Some(items) = context.get(key).and_then(|v| v.as_array()) {
            if items.len() > 100
                || items
                    .iter()
                    .any(|v| v.as_str().is_none_or(|s| s.len() > 2000))
            {
                return Err(Error::Invalid(format!("{key} exceeds 100 entries of 2 KB")));
            }
            total += items
                .iter()
                .filter_map(|v| v.as_str())
                .map(str::len)
                .sum::<usize>();
        }
    }
    if total > 64 * 1024 {
        return Err(Error::Invalid(
            "workspace knowledge must fit within 64 KB; use references for longer documents".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn mem_pool() -> DbPool {
        let opts = sqlx::sqlite::SqliteConnectOptions::new()
            .in_memory(true)
            .foreign_keys(true);
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .unwrap();
        crate::migrator().run(&pool).await.unwrap();
        pool.into()
    }

    async fn seed_user(pool: &DbPool, is_root: bool) -> User {
        let id = new_id();
        let now = Utc::now();
        sqlx::query("INSERT INTO users (id, username, password_hash, display_name, is_root, created_at) VALUES (?, ?, ?, ?, ?, ?)")
            .bind(&id).bind(&id).bind("x").bind("U").bind(is_root as i64).bind(fmt(now))
            .execute(pool).await.unwrap();
        User {
            id,
            username: "u".into(),
            display_name: "U".into(),
            is_root,
            disabled: false,
            created_at: now,
        }
    }

    async fn count_scratch_rows(pool: &DbPool) -> i64 {
        sqlx::query("SELECT COUNT(*) AS n FROM workspaces WHERE id = ?")
            .bind(SCRATCH_WORKSPACE_ID)
            .fetch_one(pool)
            .await
            .unwrap()
            .get("n")
    }

    #[tokio::test]
    async fn ensure_scratch_is_idempotent_and_heals() {
        let pool = mem_pool().await;
        let repo = WorkspacesRepo::new(pool.clone());
        let scratch_id = SCRATCH_WORKSPACE_ID.to_string();

        let ws = repo.ensure_scratch("/Users/me").await.unwrap();
        assert_eq!(ws.id, SCRATCH_WORKSPACE_ID);
        assert!(ws.is_system());
        assert_eq!(ws.name, "Scratch");
        assert_eq!(ws.root_path, "/Users/me");
        assert!(!ws.archived);
        assert!(repo.members(&scratch_id).await.unwrap().is_empty());

        // Second boot: still exactly one row.
        repo.ensure_scratch("/Users/me").await.unwrap();
        assert_eq!(count_scratch_rows(&pool).await, 1);

        // A tampered row (renamed + archived + moved) is healed on the next boot.
        repo.update(
            &scratch_id,
            Some("Not Scratch"),
            Some("/elsewhere"),
            None,
            Some(true),
        )
        .await
        .unwrap();
        let healed = repo.ensure_scratch("/Users/me").await.unwrap();
        assert!(!healed.archived);
        assert_eq!(healed.name, "Scratch");
        assert_eq!(healed.root_path, "/Users/me");
        assert_eq!(count_scratch_rows(&pool).await, 1);
    }

    #[tokio::test]
    async fn list_user_variants_omit_scratch_but_list_all_includes_it() {
        let pool = mem_pool().await;
        let repo = WorkspacesRepo::new(pool.clone());
        let user = seed_user(&pool, false).await;
        repo.ensure_scratch("/Users/me").await.unwrap();
        let mine = repo.create("Mine", "/tmp/mine", &user.id).await.unwrap();

        let all = repo.list_all().await.unwrap();
        assert!(all.iter().any(|w| w.is_system()));
        assert!(all.iter().any(|w| w.id == mine.id));

        let user_all = repo.list_user_all().await.unwrap();
        assert!(user_all.iter().all(|w| !w.is_system()));
        assert_eq!(user_all.len(), 1);
        assert_eq!(user_all[0].id, mine.id);

        // A hand-written membership row must not leak scratch into the
        // user-facing join either.
        repo.set_member(
            &SCRATCH_WORKSPACE_ID.to_string(),
            &user.id,
            WorkspaceRole::Viewer,
        )
        .await
        .unwrap();
        let joined = repo.list_for_user(&user.id).await.unwrap();
        assert!(joined.iter().any(|(w, _)| w.is_system()));
        let user_joined = repo.list_user_for_user(&user.id).await.unwrap();
        assert_eq!(user_joined.len(), 1);
        assert_eq!(user_joined[0].0.id, mine.id);
        assert_eq!(user_joined[0].1, WorkspaceRole::Admin);
    }

    #[tokio::test]
    async fn role_of_gives_editor_on_scratch_to_non_member_and_admin_to_root() {
        let pool = mem_pool().await;
        let repo = WorkspacesRepo::new(pool.clone());
        repo.ensure_scratch("/Users/me").await.unwrap();
        let scratch_id = SCRATCH_WORKSPACE_ID.to_string();
        let member = seed_user(&pool, false).await;
        let root = seed_user(&pool, true).await;

        assert_eq!(
            repo.role_of(&member, &scratch_id).await.unwrap(),
            Some(WorkspaceRole::Editor)
        );
        assert_eq!(
            repo.role_of(&root, &scratch_id).await.unwrap(),
            Some(WorkspaceRole::Admin)
        );
        // Membership semantics elsewhere are untouched: a non-member of an
        // ordinary workspace still has no role there.
        let other = repo.create("Other", "/tmp/other", &root.id).await.unwrap();
        assert_eq!(repo.role_of(&member, &other.id).await.unwrap(), None);
    }

    #[tokio::test]
    async fn ids_for_role_batches_memberships_and_matches_role_of() {
        let pool = mem_pool().await;
        let repo = WorkspacesRepo::new(pool.clone());
        repo.ensure_scratch("/Users/me").await.unwrap();
        let root = seed_user(&pool, true).await;
        let user = seed_user(&pool, false).await;

        let w_view = repo.create("View", "/tmp/v", &root.id).await.unwrap();
        let w_edit = repo.create("Edit", "/tmp/e", &root.id).await.unwrap();
        let w_admin = repo.create("Admin", "/tmp/a", &root.id).await.unwrap();
        let w_none = repo.create("None", "/tmp/n", &root.id).await.unwrap();
        repo.set_member(&w_view.id, &user.id, WorkspaceRole::Viewer)
            .await
            .unwrap();
        repo.set_member(&w_edit.id, &user.id, WorkspaceRole::Editor)
            .await
            .unwrap();
        repo.set_member(&w_admin.id, &user.id, WorkspaceRole::Admin)
            .await
            .unwrap();

        let as_set = |v: Vec<Id>| -> std::collections::HashSet<Id> { v.into_iter().collect() };
        let scratch = SCRATCH_WORKSPACE_ID.to_string();

        let viewers = as_set(
            repo.ids_for_role(&user, WorkspaceRole::Viewer)
                .await
                .unwrap(),
        );
        assert!(viewers.contains(&w_view.id));
        assert!(viewers.contains(&w_edit.id));
        assert!(viewers.contains(&w_admin.id));
        assert!(viewers.contains(&scratch));
        assert!(!viewers.contains(&w_none.id));

        let editors = as_set(
            repo.ids_for_role(&user, WorkspaceRole::Editor)
                .await
                .unwrap(),
        );
        assert!(!editors.contains(&w_view.id));
        assert!(editors.contains(&w_edit.id));
        assert!(editors.contains(&w_admin.id));
        assert!(editors.contains(&scratch));

        let admins = as_set(
            repo.ids_for_role(&user, WorkspaceRole::Admin)
                .await
                .unwrap(),
        );
        assert_eq!(
            admins,
            std::collections::HashSet::from([w_admin.id.clone()])
        );

        let root_ids = as_set(
            repo.ids_for_role(&root, WorkspaceRole::Admin)
                .await
                .unwrap(),
        );
        assert!(root_ids.contains(&w_none.id));
        assert!(root_ids.contains(&scratch));
    }

    #[tokio::test]
    async fn perf_guard_names_by_ids_batches_in_single_query() {
        let pool = mem_pool().await;
        let repo = WorkspacesRepo::new(pool.clone());
        let root = seed_user(&pool, true).await;
        let mut ids = Vec::new();
        for i in 0..25 {
            let w = repo
                .create(&format!("WS-{i}"), &format!("/tmp/ws-{i}"), &root.id)
                .await
                .unwrap();
            ids.push(w.id);
        }
        let mut query_ids = ids.clone();
        query_ids.push(ids[0].clone()); // duplicate
        query_ids.push("missing-ws".into());

        let probe = pool.statement_probe();
        probe.reset();
        assert!(repo.names_by_ids(&[]).await.unwrap().is_empty());
        assert_eq!(probe.take().len(), 0, "empty input issues 0 SQL statements");

        let map = repo.names_by_ids(&query_ids).await.unwrap();
        assert_eq!(
            probe.take().len(),
            1,
            "25 workspace names must resolve in 1 SQL query"
        );
        assert_eq!(map.len(), 25);
        assert_eq!(map.get(&ids[0]).map(String::as_str), Some("WS-0"));
        assert_eq!(map.get(&ids[24]).map(String::as_str), Some("WS-24"));
        assert!(!map.contains_key("missing-ws"));
    }
}
