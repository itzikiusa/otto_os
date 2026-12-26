//! Browser history (per person and workspace) and the pages pinned to Home's
//! Status box (per workspace). The callers clean the address and check the
//! file; this module only stores.

use chrono::{DateTime, Duration, Utc};
use otto_core::{new_id, Id, Result};
use serde::{Deserialize, Serialize};

use crate::convert::{dberr, fmt};
use crate::DbPool;

/// Addresses kept per person and workspace; the oldest go first.
pub const HISTORY_MAX_ROWS: i64 = 5_000;
/// Days an address stays after its last visit.
pub const HISTORY_KEEP_DAYS: i64 = 180;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowserHistoryEntry {
    pub id: Id,
    pub workspace_id: Id,
    pub url: String,
    pub title: String,
    pub visits: i64,
    pub last_visited_at: String,
}

impl<'r> sqlx::FromRow<'r, sqlx::sqlite::SqliteRow> for BrowserHistoryEntry {
    fn from_row(row: &'r sqlx::sqlite::SqliteRow) -> sqlx::Result<Self> {
        Ok(Self {
            id: sqlx::Row::try_get(row, "id")?,
            workspace_id: sqlx::Row::try_get(row, "workspace_id")?,
            url: sqlx::Row::try_get(row, "url")?,
            title: sqlx::Row::try_get(row, "title")?,
            visits: sqlx::Row::try_get(row, "visits")?,
            last_visited_at: sqlx::Row::try_get(row, "last_visited_at")?,
        })
    }
}

const HISTORY_COLUMNS: &str = "id, workspace_id, url, title, visits, last_visited_at";

#[derive(Clone)]
pub struct BrowserHistoryRepo {
    pool: DbPool,
}

/// `text` as a LIKE pattern that finds it anywhere, its own wildcards literal.
fn like_anywhere(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('%');
    for c in text.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('%');
    out
}

impl BrowserHistoryRepo {
    pub fn new(pool: impl Into<DbPool>) -> Self {
        Self { pool: pool.into() }
    }

    /// One visit: a new row, or the known address moved to now. An empty title
    /// keeps the one already stored (an address is recorded before its title
    /// is known, then again with it: `count` is false for the second call).
    pub async fn record(
        &self,
        workspace_id: &str,
        user_id: &str,
        url: &str,
        title: &str,
        count: bool,
        at: DateTime<Utc>,
    ) -> Result<()> {
        sqlx::query(
            "INSERT INTO browser_history (id, workspace_id, user_id, url, title, visits, last_visited_at)
             VALUES (?, ?, ?, ?, ?, 1, ?)
             ON CONFLICT (workspace_id, user_id, url) DO UPDATE SET
                title = CASE WHEN excluded.title <> '' THEN excluded.title ELSE browser_history.title END,
                visits = browser_history.visits + ?,
                last_visited_at = excluded.last_visited_at",
        )
        .bind(new_id())
        .bind(workspace_id)
        .bind(user_id)
        .bind(url)
        .bind(title)
        .bind(fmt(at))
        .bind(i64::from(count))
        .execute(&self.pool)
        .await
        .map_err(dberr("record browser history"))?;
        self.prune(workspace_id, user_id, at).await
    }

    async fn prune(&self, workspace_id: &str, user_id: &str, now: DateTime<Utc>) -> Result<()> {
        sqlx::query(
            "DELETE FROM browser_history
             WHERE workspace_id = ?1 AND user_id = ?2 AND (
                last_visited_at < ?3
                OR last_visited_at < (
                    SELECT last_visited_at FROM browser_history
                    WHERE workspace_id = ?1 AND user_id = ?2
                    ORDER BY last_visited_at DESC LIMIT 1 OFFSET ?4))",
        )
        .bind(workspace_id)
        .bind(user_id)
        .bind(fmt(now - Duration::days(HISTORY_KEEP_DAYS)))
        .bind(HISTORY_MAX_ROWS - 1)
        .execute(&self.pool)
        .await
        .map_err(dberr("prune browser history"))?;
        Ok(())
    }

    /// Newest first; with `query`, the addresses and titles that hold every
    /// word of it, the often visited ones first.
    pub async fn list(
        &self,
        workspace_id: &str,
        user_id: &str,
        query: &str,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<BrowserHistoryEntry>> {
        let words: Vec<String> = query
            .split_whitespace()
            .take(8)
            .map(like_anywhere)
            .collect();
        let mut sql = format!(
            "SELECT {HISTORY_COLUMNS} FROM browser_history WHERE workspace_id = ? AND user_id = ?"
        );
        for _ in &words {
            sql.push_str(" AND (url LIKE ? ESCAPE '\\' OR title LIKE ? ESCAPE '\\')");
        }
        sql.push_str(if words.is_empty() {
            " ORDER BY last_visited_at DESC, id DESC LIMIT ? OFFSET ?"
        } else {
            " ORDER BY visits DESC, last_visited_at DESC, id DESC LIMIT ? OFFSET ?"
        });
        let mut q = sqlx::query_as::<_, BrowserHistoryEntry>(sqlx::AssertSqlSafe(sql))
            .bind(workspace_id)
            .bind(user_id);
        for word in &words {
            q = q.bind(word).bind(word);
        }
        q.bind(limit)
            .bind(offset)
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("browser history"))
    }

    /// Forget one address — only a row of `user_id`'s own.
    pub async fn delete(&self, user_id: &str, id: &str) -> Result<bool> {
        let done = sqlx::query("DELETE FROM browser_history WHERE id = ? AND user_id = ?")
            .bind(id)
            .bind(user_id)
            .execute(&self.pool)
            .await
            .map_err(dberr("delete browser history"))?;
        Ok(done.rows_affected() > 0)
    }

    /// Forget everything visited at or after `since` (`None`: everything).
    pub async fn clear(
        &self,
        workspace_id: &str,
        user_id: &str,
        since: Option<DateTime<Utc>>,
    ) -> Result<u64> {
        let done = sqlx::query(
            "DELETE FROM browser_history
             WHERE workspace_id = ? AND user_id = ? AND last_visited_at >= ?",
        )
        .bind(workspace_id)
        .bind(user_id)
        .bind(since.map(fmt).unwrap_or_default())
        .execute(&self.pool)
        .await
        .map_err(dberr("clear browser history"))?;
        Ok(done.rows_affected())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusPage {
    pub id: Id,
    pub workspace_id: Id,
    pub title: String,
    /// `file` or `url`.
    pub kind: String,
    pub target: String,
    /// The agent session that published it; `None` for a person.
    pub session_id: Option<Id>,
    pub publisher_name: String,
    pub created_by: Id,
    pub created_at: String,
    pub updated_at: String,
}

impl<'r> sqlx::FromRow<'r, sqlx::sqlite::SqliteRow> for StatusPage {
    fn from_row(row: &'r sqlx::sqlite::SqliteRow) -> sqlx::Result<Self> {
        Ok(Self {
            id: sqlx::Row::try_get(row, "id")?,
            workspace_id: sqlx::Row::try_get(row, "workspace_id")?,
            title: sqlx::Row::try_get(row, "title")?,
            kind: sqlx::Row::try_get(row, "kind")?,
            target: sqlx::Row::try_get(row, "target")?,
            session_id: sqlx::Row::try_get(row, "session_id")?,
            publisher_name: sqlx::Row::try_get(row, "publisher_name")?,
            created_by: sqlx::Row::try_get(row, "created_by")?,
            created_at: sqlx::Row::try_get(row, "created_at")?,
            updated_at: sqlx::Row::try_get(row, "updated_at")?,
        })
    }
}

pub struct NewStatusPage {
    pub workspace_id: Id,
    pub title: String,
    pub kind: String,
    pub target: String,
    pub session_id: Option<Id>,
    pub publisher_name: String,
    pub created_by: Id,
    /// An agent session that has ended and whose page this one may take over.
    pub replaces: Option<Id>,
}

const STATUS_COLUMNS: &str = "id, workspace_id, title, kind, target, session_id, \
     publisher_name, created_by, created_at, updated_at";

#[derive(Clone)]
pub struct StatusPagesRepo {
    pool: DbPool,
}

impl StatusPagesRepo {
    pub fn new(pool: impl Into<DbPool>) -> Self {
        Self { pool: pool.into() }
    }

    /// Pin a page; the same target again renames it and takes the new
    /// publisher instead of making a second one. `None`: an agent asked, and
    /// the page is a person's or another session's.
    pub async fn upsert(&self, new: NewStatusPage) -> Result<Option<StatusPage>> {
        let now = fmt(Utc::now());
        sqlx::query_as::<_, StatusPage>(sqlx::AssertSqlSafe(format!(
            "INSERT INTO status_pages
                (id, workspace_id, title, kind, target, session_id, publisher_name, created_by, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)
             ON CONFLICT (workspace_id, kind, target) DO UPDATE SET
                title = excluded.title, session_id = excluded.session_id,
                publisher_name = excluded.publisher_name, created_by = excluded.created_by,
                updated_at = excluded.updated_at
             WHERE excluded.session_id IS NULL
                OR status_pages.session_id IN (excluded.session_id, ?10)
             RETURNING {STATUS_COLUMNS}"
        )))
        .bind(new_id())
        .bind(&new.workspace_id)
        .bind(&new.title)
        .bind(&new.kind)
        .bind(&new.target)
        .bind(&new.session_id)
        .bind(&new.publisher_name)
        .bind(&new.created_by)
        .bind(&now)
        .bind(&new.replaces)
        .fetch_optional(&self.pool)
        .await
        .map_err(dberr("pin status page"))
    }

    pub async fn list(&self, workspace_id: &str) -> Result<Vec<StatusPage>> {
        sqlx::query_as::<_, StatusPage>(sqlx::AssertSqlSafe(format!(
            "SELECT {STATUS_COLUMNS} FROM status_pages WHERE workspace_id = ? ORDER BY created_at, id"
        )))
        .bind(workspace_id)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("status pages"))
    }

    pub async fn count(&self, workspace_id: &str) -> Result<i64> {
        sqlx::query_scalar("SELECT COUNT(*) FROM status_pages WHERE workspace_id = ?")
            .bind(workspace_id)
            .fetch_one(&self.pool)
            .await
            .map_err(dberr("count status pages"))
    }

    pub async fn get(&self, id: &str) -> Result<Option<StatusPage>> {
        sqlx::query_as::<_, StatusPage>(sqlx::AssertSqlSafe(format!(
            "SELECT {STATUS_COLUMNS} FROM status_pages WHERE id = ?"
        )))
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(dberr("status page"))
    }

    pub async fn delete(&self, id: &str) -> Result<()> {
        sqlx::query("DELETE FROM status_pages WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("remove status page"))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn seeded() -> DbPool {
        let pool = crate::db::test_pool().await;
        let now = Utc::now().to_rfc3339();
        for user in ["u1", "u2"] {
            sqlx::query(
                "INSERT INTO users (id, username, password_hash, display_name, is_root, created_at)
                 VALUES (?, ?, 'x', ?, 0, ?)",
            )
            .bind(user)
            .bind(user)
            .bind(user)
            .bind(&now)
            .execute(&pool)
            .await
            .unwrap();
        }
        for ws in ["w1", "w2"] {
            sqlx::query(
                "INSERT INTO workspaces (id, name, root_path, settings_json, archived, created_at)
                 VALUES (?, 'ws', '/tmp', '{}', 0, ?)",
            )
            .bind(ws)
            .bind(&now)
            .execute(&pool)
            .await
            .unwrap();
        }
        pool
    }

    #[tokio::test]
    async fn a_repeat_visit_moves_the_row_and_keeps_the_known_title() {
        let repo = BrowserHistoryRepo::new(seeded().await);
        let t0 = Utc::now() - Duration::hours(1);
        repo.record("w1", "u1", "https://a.example/", "A", true, t0)
            .await
            .unwrap();
        repo.record(
            "w1",
            "u1",
            "https://b.example/",
            "B",
            true,
            t0 + Duration::minutes(1),
        )
        .await
        .unwrap();
        repo.record(
            "w1",
            "u1",
            "https://a.example/",
            "",
            true,
            t0 + Duration::minutes(2),
        )
        .await
        .unwrap();
        // The title that arrives after the visit is not a second visit.
        repo.record(
            "w1",
            "u1",
            "https://a.example/",
            "A2",
            false,
            t0 + Duration::minutes(3),
        )
        .await
        .unwrap();
        let rows = repo.list("w1", "u1", "", 10, 0).await.unwrap();
        let seen: Vec<_> = rows.iter().map(|r| (r.title.as_str(), r.visits)).collect();
        assert_eq!(seen, [("A2", 2), ("B", 1)]);
    }

    #[tokio::test]
    async fn history_is_the_persons_own_in_reading_deleting_and_clearing() {
        let repo = BrowserHistoryRepo::new(seeded().await);
        let now = Utc::now();
        repo.record("w1", "u1", "https://mine.example/", "", true, now)
            .await
            .unwrap();
        repo.record("w2", "u1", "https://other-ws.example/", "", true, now)
            .await
            .unwrap();
        let mine = repo.list("w1", "u1", "", 10, 0).await.unwrap();
        assert_eq!(mine.len(), 1);
        assert!(repo.list("w1", "u2", "", 10, 0).await.unwrap().is_empty());
        assert!(
            !repo.delete("u2", &mine[0].id).await.unwrap(),
            "someone else's row"
        );
        assert_eq!(repo.clear("w1", "u2", None).await.unwrap(), 0);
        assert_eq!(repo.clear("w1", "u1", None).await.unwrap(), 1);
        assert_eq!(repo.list("w2", "u1", "", 10, 0).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn search_takes_wildcards_literally_and_needs_every_word() {
        let repo = BrowserHistoryRepo::new(seeded().await);
        let now = Utc::now();
        repo.record(
            "w1",
            "u1",
            "https://x.example/a_b",
            "Build board",
            true,
            now,
        )
        .await
        .unwrap();
        repo.record("w1", "u1", "https://x.example/acb", "Other", true, now)
            .await
            .unwrap();
        assert_eq!(repo.list("w1", "u1", "a_b", 10, 0).await.unwrap().len(), 1);
        assert_eq!(repo.list("w1", "u1", "%", 10, 0).await.unwrap().len(), 0);
        assert_eq!(
            repo.list("w1", "u1", "board x.example", 10, 0)
                .await
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            repo.list("w1", "u1", "board missing", 10, 0)
                .await
                .unwrap()
                .len(),
            0
        );
    }

    #[tokio::test]
    async fn old_addresses_go_and_clearing_the_last_hour_keeps_the_rest() {
        let repo = BrowserHistoryRepo::new(seeded().await);
        let now = Utc::now();
        repo.record(
            "w1",
            "u1",
            "https://old.example/",
            "",
            true,
            now - Duration::days(HISTORY_KEEP_DAYS + 1),
        )
        .await
        .unwrap();
        repo.record(
            "w1",
            "u1",
            "https://day.example/",
            "",
            true,
            now - Duration::hours(5),
        )
        .await
        .unwrap();
        repo.record("w1", "u1", "https://now.example/", "", true, now)
            .await
            .unwrap();
        assert_eq!(
            repo.list("w1", "u1", "", 10, 0).await.unwrap().len(),
            2,
            "the old one went"
        );
        assert_eq!(
            repo.clear("w1", "u1", Some(now - Duration::hours(1)))
                .await
                .unwrap(),
            1
        );
        let left = repo.list("w1", "u1", "", 10, 0).await.unwrap();
        assert_eq!(left[0].url, "https://day.example/");
    }

    #[tokio::test]
    async fn publishing_the_same_target_again_updates_the_one_page() {
        let repo = StatusPagesRepo::new(seeded().await);
        let page = |title: &str, session: Option<&str>| NewStatusPage {
            workspace_id: "w1".into(),
            title: title.into(),
            kind: "file".into(),
            target: "/tmp/status.html".into(),
            session_id: session.map(Into::into),
            publisher_name: session.unwrap_or("Dana").into(),
            created_by: "u1".into(),
            replaces: None,
        };
        let first = repo.upsert(page("One", Some("s1"))).await.unwrap().unwrap();
        let again = repo.upsert(page("Two", Some("s1"))).await.unwrap().unwrap();
        assert_eq!(first.id, again.id);
        assert_eq!(again.title, "Two");

        // Another agent does not get it, unless the first one's session ended.
        assert!(repo
            .upsert(page("Mine", Some("s2")))
            .await
            .unwrap()
            .is_none());
        let next = NewStatusPage {
            replaces: Some("s1".into()),
            ..page("Three", Some("s2"))
        };
        let next = repo.upsert(next).await.unwrap().unwrap();
        assert_eq!(
            (next.id.as_str(), next.session_id.as_deref()),
            (first.id.as_str(), Some("s2"))
        );

        // A person may take an agent's page. No agent takes a person's.
        let theirs = repo.upsert(page("Dana's", None)).await.unwrap().unwrap();
        assert_eq!(
            (theirs.id.clone(), theirs.session_id),
            (first.id.clone(), None)
        );
        let grab = NewStatusPage {
            replaces: Some("s2".into()),
            ..page("Mine", Some("s2"))
        };
        assert!(repo.upsert(grab).await.unwrap().is_none());
        assert_eq!(repo.get(&first.id).await.unwrap().unwrap().title, "Dana's");
        assert_eq!(repo.count("w1").await.unwrap(), 1);
        assert!(repo.list("w2").await.unwrap().is_empty());
        repo.delete(&first.id).await.unwrap();
        assert!(repo.get(&first.id).await.unwrap().is_none());
    }
}
