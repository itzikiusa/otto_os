//! Local receipts for explicit Jira follow-ups. The caller checks account
//! access. An administrator using someone else's account has separate receipts.
use super::IssuesRepo;
use crate::convert::dberr;
use chrono::Utc;
use otto_core::{new_id, Error, Result};
use sha2::{Digest, Sha256};
use sqlx::{Sqlite, SqliteConnection, Transaction};

const RETRY_MS: i64 = 5 * 60 * 1_000;

#[derive(Clone, Copy)]
pub struct Scope<'a> {
    pub user: &'a str,
    pub account: &'a str,
    pub base_url: &'a str,
    pub follow_up_id: &'a str,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Receipt {
    Clear,
    Pending {
        project_key: String,
        attempt_id: String,
        can_retry: bool,
    },
    Linked {
        key: String,
    },
}

fn conflict() -> Error {
    Error::Conflict("The follow-up or issue account changed. Reload before continuing.".into())
}

impl Scope<'_> {
    // Account URLs can be edited and later restored. Do not keep a second
    // copy of the URL or attach the original issue to a different server.
    fn server_hash(&self) -> String {
        hex::encode(Sha256::digest(
            self.base_url.trim_end_matches('/').as_bytes(),
        ))
    }

    async fn current(&self, conn: &mut SqliteConnection) -> Result<bool> {
        if self.follow_up_id.len() != 64
            || !self
                .follow_up_id
                .bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
        {
            return Err(Error::Invalid("Invalid follow-up ID.".into()));
        }
        let base = self.base_url.trim_end_matches('/');
        if base.is_empty() {
            return Err(Error::Invalid("A Jira URL is required.".into()));
        }
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM issue_accounts
             WHERE id=? AND provider='jira' AND rtrim(api_base_url,'/')=?)",
        )
        .bind(self.account)
        .bind(base)
        .fetch_one(conn)
        .await
        .map_err(dberr("check follow-up account"))
    }
}

impl IssuesRepo {
    /// Check the destination and change the receipt under the same writer lock.
    /// No transaction is held while a provider request is in flight.
    async fn follow_up_writer(&self, scope: &Scope<'_>) -> Result<Transaction<'static, Sqlite>> {
        let mut tx = self.pool.begin().await.map_err(dberr("begin follow-up"))?;
        if !scope.current(&mut tx).await? {
            return Err(conflict());
        }
        Ok(tx)
    }

    pub async fn read_follow_up(&self, scope: &Scope<'_>) -> Result<Receipt> {
        let mut tx = self
            .pool
            .begin_read()
            .await
            .map_err(dberr("read follow-up"))?;
        if !scope.current(&mut tx).await? {
            return Ok(Receipt::Clear);
        }
        let row = sqlx::query_as::<_, (String, String, i64, Option<String>)>(
            "SELECT project_key,attempt_id,started_ms,issue_key FROM issue_follow_ups
             WHERE account_id=? AND user_id=? AND server_hash=? AND follow_up_id=?",
        )
        .bind(scope.account)
        .bind(scope.user)
        .bind(scope.server_hash())
        .bind(scope.follow_up_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(dberr("read follow-up"))?;
        tx.commit().await.map_err(dberr("finish follow-up read"))?;
        Ok(match row {
            None => Receipt::Clear,
            Some((_, _, _, Some(key))) => Receipt::Linked { key },
            Some((project_key, attempt_id, started_ms, None)) => Receipt::Pending {
                project_key,
                attempt_id,
                can_retry: started_ms <= Utc::now().timestamp_millis() - RETRY_MS,
            },
        })
    }

    /// Only an explicit, current retry can replace an uncertain submission.
    pub async fn reserve_follow_up(
        &self,
        scope: &Scope<'_>,
        project: &str,
        retry: Option<&str>,
    ) -> Result<String> {
        let project = project.trim();
        if project.is_empty() {
            return Err(Error::Invalid("A Jira project key is required.".into()));
        }
        let mut tx = self.follow_up_writer(scope).await?;
        let attempt = new_id();
        let now = Utc::now().timestamp_millis();
        let result = if let Some(previous) = retry {
            sqlx::query(
                "UPDATE issue_follow_ups SET attempt_id=?,started_ms=?
                 WHERE account_id=? AND user_id=? AND server_hash=? AND follow_up_id=?
                 AND project_key=? AND attempt_id=? AND issue_key IS NULL AND started_ms<=?",
            )
            .bind(&attempt)
            .bind(now)
            .bind(scope.account)
            .bind(scope.user)
            .bind(scope.server_hash())
            .bind(scope.follow_up_id)
            .bind(project)
            .bind(previous)
            .bind(now - RETRY_MS)
            .execute(&mut *tx)
            .await
        } else {
            sqlx::query(
                "INSERT INTO issue_follow_ups
                 (account_id,user_id,server_hash,follow_up_id,project_key,attempt_id,started_ms)
                 VALUES (?,?,?,?,?,?,?) ON CONFLICT DO NOTHING",
            )
            .bind(scope.account)
            .bind(scope.user)
            .bind(scope.server_hash())
            .bind(scope.follow_up_id)
            .bind(project)
            .bind(&attempt)
            .bind(now)
            .execute(&mut *tx)
            .await
        }
        .map_err(dberr("reserve follow-up"))?;
        if result.rows_affected() != 1 {
            return Err(conflict());
        }
        tx.commit()
            .await
            .map_err(dberr("save follow-up reservation"))?;
        Ok(attempt)
    }

    pub async fn finish_follow_up(
        &self,
        scope: &Scope<'_>,
        attempt: &str,
        key: &str,
    ) -> Result<()> {
        if key.trim().is_empty() {
            return Err(Error::Invalid("A Jira issue key is required.".into()));
        }
        self.close_follow_up(scope, attempt, Some(key.trim())).await
    }

    /// Use only after a definite local rejection of the initial attempt.
    /// Transport ambiguity, including a rejected retry, must retain a receipt.
    pub async fn release_follow_up(&self, scope: &Scope<'_>, attempt: &str) -> Result<()> {
        self.close_follow_up(scope, attempt, None).await
    }

    async fn close_follow_up(
        &self,
        scope: &Scope<'_>,
        attempt: &str,
        key: Option<&str>,
    ) -> Result<()> {
        let mut tx = self.follow_up_writer(scope).await?;
        let query = match key {
            Some(key) => sqlx::query(
                "UPDATE issue_follow_ups SET issue_key=?
                 WHERE account_id=? AND user_id=? AND server_hash=? AND follow_up_id=?
                 AND attempt_id=? AND issue_key IS NULL",
            )
            .bind(key),
            None => sqlx::query(
                "DELETE FROM issue_follow_ups
                 WHERE account_id=? AND user_id=? AND server_hash=? AND follow_up_id=?
                 AND attempt_id=? AND issue_key IS NULL",
            ),
        };
        let result = query
            .bind(scope.account)
            .bind(scope.user)
            .bind(scope.server_hash())
            .bind(scope.follow_up_id)
            .bind(attempt)
            .execute(&mut *tx)
            .await
            .map_err(dberr("update follow-up"))?;
        if result.rows_affected() != 1 {
            return Err(conflict());
        }
        tx.commit().await.map_err(dberr("save follow-up"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DbPool;

    const SCOPE: Scope<'static> = Scope {
        user: "alice",
        account: "tracker",
        base_url: "https://tickets.invalid/team",
        follow_up_id: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
    };

    async fn seed(pool: &DbPool) -> IssuesRepo {
        // Only inert local database rows. Neither profile has sign-in data.
        sqlx::query(
            "INSERT INTO users(id,username,password_hash,is_root,created_at)
                     VALUES('alice','alice','',0,'2026-01-01T00:00:00Z'),
                           ('bob','bob','',1,'2026-01-01T00:00:00Z')",
        )
        .execute(pool)
        .await
        .unwrap();
        for (account, provider) in [("tracker", "jira"), ("second", "jira"), ("other", "linear")] {
            sqlx::query("INSERT INTO issue_accounts(id,user_id,provider,label,username,token_ref,api_base_url,created_at)
                         VALUES(?,'alice',?,'Sample','','',?,'2026-01-01T00:00:00Z')")
                .bind(account).bind(provider).bind(SCOPE.base_url).execute(pool).await.unwrap();
        }
        IssuesRepo::new(pool.clone())
    }

    fn pending(attempt: &str, can_retry: bool) -> Receipt {
        Receipt::Pending {
            project_key: "DEMO".into(),
            attempt_id: attempt.into(),
            can_retry,
        }
    }

    fn winner(pair: (Result<String>, Result<String>)) -> String {
        match pair {
            (Ok(id), Err(Error::Conflict(_))) | (Err(Error::Conflict(_)), Ok(id)) => id,
            other => panic!("expected one reservation and one conflict: {other:?}"),
        }
    }

    #[tokio::test]
    async fn duplicate_and_retry_races_survive_reopen_and_reject_late_results() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("follow-ups.db");
        let pool = crate::open(&path).await.unwrap();
        let repo = seed(&pool).await;
        assert_eq!(repo.read_follow_up(&SCOPE).await.unwrap(), Receipt::Clear);
        let first = winner(tokio::join!(
            repo.reserve_follow_up(&SCOPE, "DEMO", None),
            repo.reserve_follow_up(&SCOPE, "DEMO", None),
        ));
        assert_eq!(
            repo.read_follow_up(&SCOPE).await.unwrap(),
            pending(&first, false)
        );
        assert!(matches!(
            repo.reserve_follow_up(&SCOPE, "DEMO", Some(&first)).await,
            Err(Error::Conflict(_))
        ));
        pool.close().await;

        let pool = crate::open(&path).await.unwrap();
        let repo = IssuesRepo::new(pool.clone());
        assert_eq!(
            repo.read_follow_up(&SCOPE).await.unwrap(),
            pending(&first, false)
        );
        // Advance only our fixture record. A timeout must never clear it.
        sqlx::query("UPDATE issue_follow_ups SET started_ms=? WHERE attempt_id=?")
            .bind(Utc::now().timestamp_millis() - 300_000)
            .bind(&first)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            repo.read_follow_up(&SCOPE).await.unwrap(),
            pending(&first, true)
        );
        for (project, retry) in [
            ("DEMO", None),
            ("DEMO", Some("stale")),
            ("OTHER", Some(first.as_str())),
        ] {
            assert!(matches!(
                repo.reserve_follow_up(&SCOPE, project, retry).await,
                Err(Error::Conflict(_))
            ));
        }
        let next = winner(tokio::join!(
            repo.reserve_follow_up(&SCOPE, "DEMO", Some(&first)),
            repo.reserve_follow_up(&SCOPE, "DEMO", Some(&first)),
        ));
        assert_ne!(first, next);
        assert!(matches!(
            repo.finish_follow_up(&SCOPE, &first, "DEMO-1").await,
            Err(Error::Conflict(_))
        ));
        assert!(matches!(
            repo.release_follow_up(&SCOPE, &first).await,
            Err(Error::Conflict(_))
        ));
        assert_eq!(
            repo.read_follow_up(&SCOPE).await.unwrap(),
            pending(&next, false)
        );
        repo.finish_follow_up(&SCOPE, &next, "DEMO-2")
            .await
            .unwrap();
        pool.close().await;

        let pool = crate::open(&path).await.unwrap();
        let repo = IssuesRepo::new(pool.clone());
        assert!(matches!(
            repo.reserve_follow_up(&SCOPE, "DEMO", None).await,
            Err(Error::Conflict(_))
        ));
        assert!(matches!(
            repo.reserve_follow_up(&SCOPE, "DEMO", Some(&next)).await,
            Err(Error::Conflict(_))
        ));
        assert!(matches!(
            repo.release_follow_up(&SCOPE, &next).await,
            Err(Error::Conflict(_))
        ));
        assert!(matches!(
            repo.finish_follow_up(&SCOPE, &next, "DEMO-3").await,
            Err(Error::Conflict(_))
        ));
        assert_eq!(
            repo.read_follow_up(&SCOPE).await.unwrap(),
            Receipt::Linked {
                key: "DEMO-2".into()
            }
        );
        pool.close().await;
    }

    #[tokio::test]
    async fn user_account_url_and_item_scopes_are_independent() {
        let pool = crate::db::test_pool().await;
        let repo = seed(&pool).await;
        let first = repo.reserve_follow_up(&SCOPE, "DEMO", None).await.unwrap();
        let slash = Scope {
            base_url: "https://tickets.invalid/team/",
            ..SCOPE
        };
        assert_eq!(
            repo.read_follow_up(&slash).await.unwrap(),
            pending(&first, false)
        );
        let other_account = Scope {
            account: "second",
            ..SCOPE
        };
        let admin = Scope {
            user: "bob",
            ..SCOPE
        };
        let other_item = Scope {
            follow_up_id: &"b".repeat(64),
            ..SCOPE
        };
        for different in [admin, other_account, other_item] {
            assert_eq!(
                repo.read_follow_up(&different).await.unwrap(),
                Receipt::Clear
            );
            let id = repo
                .reserve_follow_up(&different, "DEMO", None)
                .await
                .unwrap();
            assert_ne!(first, id);
            assert!(matches!(
                repo.release_follow_up(&different, &first).await,
                Err(Error::Conflict(_))
            ));
            assert!(matches!(
                repo.finish_follow_up(&different, &first, "DEMO-2").await,
                Err(Error::Conflict(_))
            ));
            assert_eq!(
                repo.read_follow_up(&different).await.unwrap(),
                pending(&id, false)
            );
        }
        let moved = Scope {
            base_url: "https://tickets.invalid/other",
            ..SCOPE
        };
        sqlx::query("UPDATE issue_accounts SET api_base_url=? WHERE id=?")
            .bind(moved.base_url)
            .bind(SCOPE.account)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(repo.read_follow_up(&SCOPE).await.unwrap(), Receipt::Clear);
        assert!(matches!(
            repo.reserve_follow_up(&SCOPE, "DEMO", None).await,
            Err(Error::Conflict(_))
        ));
        assert!(matches!(
            repo.finish_follow_up(&SCOPE, &first, "DEMO-1").await,
            Err(Error::Conflict(_))
        ));
        assert_eq!(repo.read_follow_up(&moved).await.unwrap(), Receipt::Clear);
        let moved_attempt = repo.reserve_follow_up(&moved, "DEMO", None).await.unwrap();
        assert!(matches!(
            repo.finish_follow_up(&moved, &first, "DEMO-1").await,
            Err(Error::Conflict(_))
        ));
        repo.finish_follow_up(&moved, &moved_attempt, "DEMO-8")
            .await
            .unwrap();
        sqlx::query("UPDATE issue_accounts SET api_base_url=? WHERE id=?")
            .bind(slash.base_url)
            .bind(SCOPE.account)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            repo.read_follow_up(&SCOPE).await.unwrap(),
            pending(&first, false)
        );
        sqlx::query("DELETE FROM issue_accounts WHERE id=?")
            .bind(SCOPE.account)
            .execute(&pool)
            .await
            .unwrap();
        let remaining: Vec<String> = sqlx::query_scalar("SELECT account_id FROM issue_follow_ups")
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(remaining, ["second"]);
        assert_eq!(repo.read_follow_up(&SCOPE).await.unwrap(), Receipt::Clear);
        assert!(matches!(
            repo.reserve_follow_up(&SCOPE, "DEMO", None).await,
            Err(Error::Conflict(_))
        ));
    }

    #[tokio::test]
    async fn only_the_current_pending_attempt_can_be_released_for_correction() {
        let pool = crate::db::test_pool().await;
        let repo = seed(&pool).await;
        let other_provider = Scope {
            account: "other",
            ..SCOPE
        };
        assert!(matches!(
            repo.reserve_follow_up(&other_provider, "DEMO", None).await,
            Err(Error::Conflict(_))
        ));
        for bad in ["a".repeat(63), "F".repeat(64), "z".repeat(64)] {
            let invalid = Scope {
                follow_up_id: &bad,
                ..SCOPE
            };
            assert!(matches!(
                repo.reserve_follow_up(&invalid, "DEMO", None).await,
                Err(Error::Invalid(_))
            ));
        }
        let first = repo.reserve_follow_up(&SCOPE, "DEMO", None).await.unwrap();
        repo.release_follow_up(&SCOPE, &first).await.unwrap();
        assert_eq!(repo.read_follow_up(&SCOPE).await.unwrap(), Receipt::Clear);
        assert!(matches!(
            repo.reserve_follow_up(&SCOPE, "DEMO", Some(&first)).await,
            Err(Error::Conflict(_))
        ));
        let next = repo.reserve_follow_up(&SCOPE, "DEMO", None).await.unwrap();
        assert_ne!(first, next);
        assert!(matches!(
            repo.release_follow_up(&SCOPE, &first).await,
            Err(Error::Conflict(_))
        ));
        assert_eq!(
            repo.read_follow_up(&SCOPE).await.unwrap(),
            pending(&next, false)
        );
    }
}
