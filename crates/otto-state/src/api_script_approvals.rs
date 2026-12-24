//! Which scripts of the API client a person approved (`api_script_approvals`):
//! hashes of the exact text, never the text itself. And the digests of the
//! compiled ones (`api_script_programs`).

use chrono::Utc;
use otto_core::{Id, Result};

use crate::api_client::ApiClientRepo;
use crate::convert::{dberr, fmt};

impl ApiClientRepo {
    pub async fn script_approved(&self, user: &Id, code_hash: &str) -> Result<bool> {
        let known: Option<i64> = sqlx::query_scalar(
            "SELECT 1 FROM api_script_approvals WHERE user_id = ? AND code_hash = ?",
        )
        .bind(user)
        .bind(code_hash)
        .fetch_optional(self.pool())
        .await
        .map_err(dberr("script approval"))?;
        Ok(known.is_some())
    }

    pub async fn approve_script(&self, user: &Id, code_hash: &str, lang: &str) -> Result<()> {
        sqlx::query(
            "INSERT INTO api_script_approvals (user_id, code_hash, lang, approved_at) \
             VALUES (?, ?, ?, ?) ON CONFLICT DO NOTHING",
        )
        .bind(user)
        .bind(code_hash)
        .bind(lang)
        .bind(fmt(Utc::now()))
        .execute(self.pool())
        .await
        .map_err(dberr("script approval"))?;
        Ok(())
    }
}

impl ApiClientRepo {
    /// The digest the program `entry` was kept with.
    pub async fn script_program(&self, entry: &str) -> Result<Option<String>> {
        sqlx::query_scalar("SELECT digest FROM api_script_programs WHERE entry = ?")
            .bind(entry)
            .fetch_optional(self.pool())
            .await
            .map_err(dberr("script program"))
    }

    pub async fn keep_script_program(&self, entry: &str, digest: &str) -> Result<()> {
        sqlx::query(
            "INSERT INTO api_script_programs (entry, digest, kept_at) VALUES (?, ?, ?) \
             ON CONFLICT (entry) DO UPDATE SET digest = excluded.digest, kept_at = excluded.kept_at",
        )
        .bind(entry)
        .bind(digest)
        .bind(fmt(Utc::now()))
        .execute(self.pool())
        .await
        .map_err(dberr("script program"))?;
        Ok(())
    }

    /// Forget all programs but `entries`.
    pub async fn forget_script_programs(&self, entries: &[String]) -> Result<()> {
        let entries = serde_json::json!(entries).to_string();
        sqlx::query(
            "DELETE FROM api_script_programs WHERE entry NOT IN (SELECT value FROM json_each(?))",
        )
        .bind(entries)
        .execute(self.pool())
        .await
        .map_err(dberr("script program"))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DbPool;

    #[tokio::test]
    async fn an_approval_is_for_one_person_and_goes_with_them() {
        let pool = DbPool::connect("sqlite::memory:").await.unwrap();
        crate::migrator().run(&pool).await.unwrap();
        for id in ["a", "b"] {
            sqlx::query(
                "INSERT INTO users (id, username, password_hash, created_at) VALUES (?, ?, '', '')",
            )
            .bind(id)
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
        }
        let repo = ApiClientRepo::new(pool.clone());
        let (a, b) = ("a".to_string(), "b".to_string());
        assert!(!repo.script_approved(&a, "h").await.unwrap());
        for _ in 0..2 {
            repo.approve_script(&a, "h", "go").await.unwrap();
        }
        assert!(repo.script_approved(&a, "h").await.unwrap());
        assert!(!repo.script_approved(&a, "other").await.unwrap());
        assert!(!repo.script_approved(&b, "h").await.unwrap());
        sqlx::query("DELETE FROM users WHERE id = 'a'")
            .execute(&pool)
            .await
            .unwrap();
        assert!(!repo.script_approved(&a, "h").await.unwrap());
    }

    #[tokio::test]
    async fn a_program_has_the_digest_it_was_last_kept_with() {
        let pool = DbPool::connect("sqlite::memory:").await.unwrap();
        crate::migrator().run(&pool).await.unwrap();
        let repo = ApiClientRepo::new(pool);
        for (entry, digest) in [("a", "1"), ("b", "2"), ("a", "3")] {
            repo.keep_script_program(entry, digest).await.unwrap();
        }
        assert_eq!(
            repo.script_program("a").await.unwrap().as_deref(),
            Some("3")
        );
        repo.forget_script_programs(&["b".into()]).await.unwrap();
        assert_eq!(repo.script_program("a").await.unwrap(), None);
        assert_eq!(
            repo.script_program("b").await.unwrap().as_deref(),
            Some("2")
        );
    }
}
