//! Users repository.

use crate::DbPool;
use chrono::Utc;
use otto_core::domain::User;
use otto_core::{new_id, Error, Id, Result};
use sqlx::Row;

use crate::convert::{dberr, fmt, ts};

#[derive(Clone)]
pub struct UsersRepo {
    pool: DbPool,
}

/// A user row including the password hash (kept out of `domain::User`).
pub struct UserRecord {
    pub user: User,
    pub password_hash: String,
}

fn row_to_user(r: &sqlx::sqlite::SqliteRow) -> Result<User> {
    Ok(User {
        id: r.get("id"),
        username: r.get("username"),
        display_name: r.get("display_name"),
        is_root: r.get::<i64, _>("is_root") != 0,
        disabled: r.get::<i64, _>("disabled") != 0,
        created_at: ts(&r.get::<String, _>("created_at"))?,
    })
}

impl UsersRepo {
    pub fn new(pool: impl Into<DbPool>) -> Self {
        let pool: DbPool = pool.into();
        Self { pool }
    }

    pub async fn count(&self) -> Result<i64> {
        let r = sqlx::query("SELECT COUNT(*) AS n FROM users")
            .fetch_one(&self.pool)
            .await
            .map_err(dberr("count users"))?;
        Ok(r.get("n"))
    }

    pub async fn create(
        &self,
        username: &str,
        password_hash: &str,
        display_name: &str,
        is_root: bool,
    ) -> Result<User> {
        let id = new_id();
        let now = fmt(Utc::now());
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, display_name, is_root, disabled, created_at)
             VALUES (?, ?, ?, ?, ?, 0, ?)",
        )
        .bind(&id)
        .bind(username)
        .bind(password_hash)
        .bind(display_name)
        .bind(is_root as i64)
        .bind(&now)
        .execute(&self.pool)
        .await
        .map_err(|e| match e {
            sqlx::Error::Database(ref d) if d.message().contains("UNIQUE") => {
                Error::Conflict(format!("username '{username}' already exists"))
            }
            other => Error::Internal(format!("create user: {other}")),
        })?;
        self.get(&id).await
    }

    /// Create the FIRST (root) user — atomically conditional on the table being
    /// empty. A single `INSERT … SELECT … WHERE NOT EXISTS` statement, so two
    /// racing onboarding requests can't both pass a separate `count() == 0`
    /// check: exactly one row lands, the loser gets `Conflict`.
    pub async fn create_first_root(
        &self,
        username: &str,
        password_hash: &str,
        display_name: &str,
    ) -> Result<User> {
        let id = new_id();
        let now = fmt(Utc::now());
        let res = sqlx::query(
            "INSERT INTO users (id, username, password_hash, display_name, is_root, disabled, created_at)
             SELECT ?, ?, ?, ?, 1, 0, ?
             WHERE NOT EXISTS (SELECT 1 FROM users)",
        )
        .bind(&id)
        .bind(username)
        .bind(password_hash)
        .bind(display_name)
        .bind(&now)
        .execute(&self.pool)
        .await
        .map_err(|e| match e {
            sqlx::Error::Database(ref d) if d.message().contains("UNIQUE") => {
                Error::Conflict("already onboarded".into())
            }
            other => Error::Internal(format!("create root user: {other}")),
        })?;
        if res.rows_affected() == 0 {
            return Err(Error::Conflict("already onboarded".into()));
        }
        self.get(&id).await
    }

    pub async fn get(&self, id: &Id) -> Result<User> {
        let r = sqlx::query(
            "SELECT id, username, display_name, is_root, disabled, created_at \
             FROM users WHERE id = ?",
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await
        .map_err(dberr("user"))?;
        row_to_user(&r)
    }

    /// Batch-resolve `(id -> display_name)` for many user IDs in chunked `IN (...)`
    /// queries instead of N sequential `get()` calls. Missing IDs are omitted.
    pub async fn display_names_by_ids(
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
                sqlx::QueryBuilder::new("SELECT id, display_name FROM users WHERE id IN (");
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
                .map_err(dberr("user display names"))?;
            for r in rows {
                out.insert(r.get::<String, _>("id"), r.get::<String, _>("display_name"));
            }
        }
        Ok(out)
    }

    pub async fn get_by_username(&self, username: &str) -> Result<UserRecord> {
        let r = sqlx::query(
            "SELECT id, username, display_name, is_root, disabled, created_at, password_hash \
             FROM users WHERE username = ?",
        )
        .bind(username)
        .fetch_one(&self.pool)
        .await
        .map_err(dberr("user"))?;
        Ok(UserRecord {
            password_hash: r.get("password_hash"),
            user: row_to_user(&r)?,
        })
    }

    /// The first enabled root user (`None` before onboarding).
    pub async fn active_root(&self) -> Result<Option<User>> {
        Ok(self
            .list()
            .await?
            .into_iter()
            .find(|u| u.is_root && !u.disabled))
    }

    pub async fn list(&self) -> Result<Vec<User>> {
        let rows = sqlx::query(
            "SELECT id, username, display_name, is_root, disabled, created_at \
             FROM users ORDER BY created_at",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("users"))?;
        rows.iter().map(row_to_user).collect()
    }

    pub async fn update(
        &self,
        id: &Id,
        display_name: Option<&str>,
        password_hash: Option<&str>,
        disabled: Option<bool>,
    ) -> Result<User> {
        // One statement (data-integrity-2-03): a password reset + disable
        // can't half-apply. Omitted fields keep their value.
        sqlx::query(
            "UPDATE users SET
                display_name = COALESCE(?, display_name),
                password_hash = COALESCE(?, password_hash),
                disabled = COALESCE(?, disabled)
             WHERE id = ?",
        )
        .bind(display_name)
        .bind(password_hash)
        .bind(disabled.map(|d| d as i64))
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("update user"))?;
        self.get(id).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn first_root_insert_is_conditional_on_an_empty_table() {
        let users = UsersRepo::new(crate::db::test_pool().await);
        let root = users
            .create_first_root("root", "hash", "Root")
            .await
            .unwrap();
        assert!(root.is_root);
        // A second onboarding — even under a different username — loses.
        let err = users
            .create_first_root("root2", "hash", "Mallory")
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Conflict(_)), "{err:?}");
        assert_eq!(users.count().await.unwrap(), 1);
    }

    #[tokio::test]
    async fn first_root_refused_once_any_user_exists() {
        let users = UsersRepo::new(crate::db::test_pool().await);
        users.create("alice", "hash", "Alice", false).await.unwrap();
        let err = users
            .create_first_root("root", "hash", "Root")
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Conflict(_)), "{err:?}");
    }

    #[tokio::test]
    async fn perf_guard_display_names_by_ids_batches_in_single_query() {
        let pool = crate::db::test_pool().await;
        let users = UsersRepo::new(pool.clone());
        let mut ids = Vec::new();
        for i in 0..20 {
            let u = users
                .create(&format!("u{i}"), "hash", &format!("User {i}"), false)
                .await
                .unwrap();
            ids.push(u.id);
        }
        let mut req = ids.clone();
        req.push(ids[0].clone());
        req.push("missing-user".into());

        let probe = pool.statement_probe();
        probe.reset();
        assert!(users.display_names_by_ids(&[]).await.unwrap().is_empty());
        assert_eq!(probe.take().len(), 0);

        let map = users.display_names_by_ids(&req).await.unwrap();
        assert_eq!(
            probe.take().len(),
            1,
            "20 user display names must resolve in 1 SQL query"
        );
        assert_eq!(map.len(), 20);
        assert_eq!(map.get(&ids[0]).map(String::as_str), Some("User 0"));
        assert_eq!(map.get(&ids[19]).map(String::as_str), Some("User 19"));
        assert!(!map.contains_key("missing-user"));
    }
}
