//! `signins`, `signin_bindings` and `signin_password_marks` (migration 0330).

use chrono::Utc;
use otto_core::signin::SigninConsumer;
use otto_core::{Error, Id, Result};
use otto_state::convert::{dberr, fmt};
use otto_state::DbPool;
use sqlx::Row;

use crate::types::{BindingOptions, Reason, SigninState};

#[derive(Debug, Clone, PartialEq)]
pub struct SigninRow {
    pub id: Id,
    pub user_id: Id,
    pub name: String,
    pub url: String,
    pub credential_id: Option<Id>,
    pub hosts: Vec<String>,
    pub provider: Option<String>,
    pub state: SigninState,
    pub reason: Option<Reason>,
    pub last_success_at: Option<String>,
    pub expires_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

fn row(r: &sqlx::sqlite::SqliteRow) -> Result<SigninRow> {
    let hosts: String = r.get("hosts_json");
    Ok(SigninRow {
        id: r.get("id"),
        user_id: r.get("user_id"),
        name: r.get("name"),
        url: r.get("url"),
        credential_id: r.get("credential_id"),
        // A row Otto cannot read allows no host at all.
        hosts: serde_json::from_str(&hosts).unwrap_or_default(),
        provider: r.get("provider"),
        state: SigninState::from_stored(&r.get::<String, _>("state")),
        reason: r
            .get::<Option<String>, _>("reason")
            .and_then(|s| Reason::parse(&s)),
        last_success_at: r.get("last_success_at"),
        expires_at: r.get("expires_at"),
        created_at: r.get("created_at"),
        updated_at: r.get("updated_at"),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    pub kind: SigninConsumer,
    pub consumer_id: String,
    pub signin_id: Id,
    pub options: BindingOptions,
}

fn binding(r: &sqlx::sqlite::SqliteRow) -> Option<Binding> {
    Some(Binding {
        kind: SigninConsumer::parse(&r.get::<String, _>("consumer_kind"))?,
        consumer_id: r.get("consumer_id"),
        signin_id: r.get("signin_id"),
        options: serde_json::from_str(&r.get::<String, _>("options_json")).unwrap_or_default(),
    })
}

#[derive(Clone)]
pub struct SigninsRepo {
    pool: DbPool,
}

impl SigninsRepo {
    pub fn new(pool: DbPool) -> Self {
        Self { pool }
    }

    pub async fn list(&self, user_id: &str) -> Result<Vec<SigninRow>> {
        sqlx::query("SELECT * FROM signins WHERE user_id = ? ORDER BY name COLLATE NOCASE, id")
            .bind(user_id)
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("sign-ins"))?
            .iter()
            .map(row)
            .collect()
    }

    pub async fn all(&self) -> Result<Vec<SigninRow>> {
        sqlx::query("SELECT * FROM signins")
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("sign-ins"))?
            .iter()
            .map(row)
            .collect()
    }

    /// Every sign-in the renewal loop looks at.
    pub async fn signed_in(&self) -> Result<Vec<SigninRow>> {
        sqlx::query("SELECT * FROM signins WHERE state = 'signed_in' AND expires_at IS NOT NULL")
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("sign-ins"))?
            .iter()
            .map(row)
            .collect()
    }

    pub async fn get(&self, id: &str) -> Result<Option<SigninRow>> {
        sqlx::query("SELECT * FROM signins WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(dberr("sign-in"))?
            .as_ref()
            .map(row)
            .transpose()
    }

    /// State columns are written by [`Self::rest`] only.
    pub async fn insert(&self, s: &SigninRow) -> Result<()> {
        let hosts = serde_json::to_string(&s.hosts)?;
        sqlx::query(
            "INSERT INTO signins (id, user_id, name, url, credential_id, hosts_json, provider,
                 created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&s.id)
        .bind(&s.user_id)
        .bind(&s.name)
        .bind(&s.url)
        .bind(&s.credential_id)
        .bind(hosts)
        .bind(&s.provider)
        .bind(&s.created_at)
        .bind(fmt(Utc::now()))
        .execute(&self.pool)
        .await
        .map_err(dberr("save sign-in"))?;
        Ok(())
    }

    /// Replace what a person can edit. `false`: it is not there any more.
    pub async fn edit(&self, s: &SigninRow) -> Result<bool> {
        let hosts = serde_json::to_string(&s.hosts)?;
        let done = sqlx::query(
            "UPDATE signins SET name = ?, url = ?, credential_id = ?, hosts_json = ?,
                 provider = ?, updated_at = ? WHERE id = ?",
        )
        .bind(&s.name)
        .bind(&s.url)
        .bind(&s.credential_id)
        .bind(hosts)
        .bind(&s.provider)
        .bind(fmt(Utc::now()))
        .bind(&s.id)
        .execute(&self.pool)
        .await
        .map_err(dberr("save sign-in"))?;
        Ok(done.rows_affected() > 0)
    }

    /// The state a finished run leaves behind.
    pub async fn rest(&self, id: &str, state: SigninState, reason: Option<Reason>) -> Result<()> {
        let stored = state
            .as_stored()
            .ok_or_else(|| Error::Internal("a running sign-in is not stored".into()))?;
        sqlx::query("UPDATE signins SET state = ?, reason = ?, updated_at = ? WHERE id = ?")
            .bind(stored)
            .bind(reason.map(Reason::code))
            .bind(fmt(Utc::now()))
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("sign-in state"))?;
        Ok(())
    }

    pub async fn succeeded(&self, id: &str, expires_at: Option<String>) -> Result<()> {
        let now = fmt(Utc::now());
        sqlx::query(
            "UPDATE signins SET state = 'signed_in', reason = NULL,
                 last_success_at = ?, expires_at = ?, updated_at = ? WHERE id = ?",
        )
        .bind(&now)
        .bind(expires_at)
        .bind(&now)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("sign-in state"))?;
        Ok(())
    }

    /// Whether this very password was typed and never accepted.
    pub async fn password_marked(&self, credential: &str, secret_ref: &str) -> Result<bool> {
        let marked: Option<String> = sqlx::query_scalar(
            "SELECT secret_ref FROM signin_password_marks WHERE credential_id = ?",
        )
        .bind(credential)
        .fetch_optional(&self.pool)
        .await
        .map_err(dberr("sign-in password"))?;
        Ok(marked.as_deref() == Some(secret_ref))
    }

    /// Before the password goes out.
    pub async fn mark_password(&self, credential: &str, secret_ref: &str) -> Result<()> {
        sqlx::query(
            "INSERT INTO signin_password_marks (credential_id, secret_ref, created_at)
             VALUES (?, ?, ?)
             ON CONFLICT(credential_id) DO UPDATE SET
                 secret_ref = excluded.secret_ref, created_at = excluded.created_at",
        )
        .bind(credential)
        .bind(secret_ref)
        .bind(fmt(Utc::now()))
        .execute(&self.pool)
        .await
        .map_err(dberr("sign-in password"))?;
        Ok(())
    }

    /// The page took this password, or never got it.
    pub async fn unmark_password(&self, credential: &str, secret_ref: &str) -> Result<()> {
        sqlx::query("DELETE FROM signin_password_marks WHERE credential_id = ? AND secret_ref = ?")
            .bind(credential)
            .bind(secret_ref)
            .execute(&self.pool)
            .await
            .map_err(dberr("sign-in password"))?;
        Ok(())
    }

    pub async fn delete(&self, id: &str) -> Result<()> {
        sqlx::query("DELETE FROM signins WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("delete sign-in"))?;
        Ok(())
    }

    pub async fn bindings_of(&self, signin_id: &str) -> Result<Vec<Binding>> {
        Ok(sqlx::query(
            "SELECT * FROM signin_bindings WHERE signin_id = ? ORDER BY consumer_kind, consumer_id",
        )
        .bind(signin_id)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("sign-in uses"))?
        .iter()
        .filter_map(binding)
        .collect())
    }

    pub async fn binding(&self, kind: SigninConsumer, id: &str) -> Result<Option<Binding>> {
        Ok(
            sqlx::query(
                "SELECT * FROM signin_bindings WHERE consumer_kind = ? AND consumer_id = ?",
            )
            .bind(kind.as_str())
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(dberr("sign-in use"))?
            .as_ref()
            .and_then(binding),
        )
    }

    /// The consumer's own name; `None` when it no longer exists.
    pub async fn consumer_name(&self, kind: SigninConsumer, id: &str) -> Result<Option<String>> {
        let sql = match kind {
            SigninConsumer::Jenkins => "SELECT name FROM jenkins_controllers WHERE id = ?",
            SigninConsumer::Argocd => "SELECT name FROM argocd_connections WHERE id = ?",
            SigninConsumer::K8s => "SELECT name FROM k8s_clusters WHERE id = ?",
            SigninConsumer::ApiEnv => "SELECT name FROM api_environments WHERE id = ?",
        };
        sqlx::query_scalar(sql)
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(dberr("sign-in use"))
    }

    pub async fn bind(&self, b: &Binding) -> Result<()> {
        sqlx::query(
            "INSERT INTO signin_bindings (consumer_kind, consumer_id, signin_id, options_json, created_at)
             VALUES (?, ?, ?, ?, ?)
             ON CONFLICT(consumer_kind, consumer_id) DO UPDATE SET
                 signin_id = excluded.signin_id, options_json = excluded.options_json",
        )
        .bind(b.kind.as_str())
        .bind(&b.consumer_id)
        .bind(&b.signin_id)
        .bind(serde_json::to_string(&b.options)?)
        .bind(fmt(Utc::now()))
        .execute(&self.pool)
        .await
        .map_err(dberr("use sign-in"))?;
        Ok(())
    }

    pub async fn unbind(&self, kind: SigninConsumer, id: &str) -> Result<()> {
        sqlx::query("DELETE FROM signin_bindings WHERE consumer_kind = ? AND consumer_id = ?")
            .bind(kind.as_str())
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("stop using sign-in"))?;
        Ok(())
    }
}
