//! GitHub Actions connections and pins (migration 0273): a person's own
//! git account plus the repositories to show. Both are per person — a git
//! account's token may be used only by its owner (otto-git's S4 rule), so
//! another person's connection is "not found".

use chrono::Utc;
use otto_core::domain::{GitAccount, GitProviderKind};
use otto_core::{new_id, Error, Id, Result};
use otto_state::{DbPool, GitStore};
use serde::{Deserialize, Serialize};
use sqlx::Row;

use crate::client::{check_repo, Gh};
use crate::GhaCtx;

/// Repositories one connection shows at most.
pub const MAX_REPOS: usize = 50;

#[derive(Debug, Clone, Serialize)]
pub struct GhaConnection {
    pub id: Id,
    pub name: String,
    pub account_id: Id,
    pub account_label: String,
    pub account_login: String,
    pub repos: Vec<String>,
    pub prod_pattern: String,
    pub created_at: String,
    pub updated_at: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub account_missing: bool,
}

#[derive(Debug, Deserialize)]
pub struct CreateConnectionReq {
    pub account_id: Id,
    pub name: Option<String>,
    pub repos: Vec<String>,
    pub prod_pattern: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct PatchConnectionReq {
    pub account_id: Option<Id>,
    pub name: Option<String>,
    pub repos: Option<Vec<String>>,
    pub prod_pattern: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GhaPin {
    pub repo: String,
    pub workflow_id: i64,
}

/// The caller's github.com account `id`, or why it can't be used.
async fn account(pool: &DbPool, user: &Id, id: &Id) -> Result<GitAccount> {
    let a = GitStore::new(pool.clone())
        .get_account(id)
        .await
        .map_err(|_| {
            Error::Invalid("Pick one of your git accounts (Settings ▸ Git accounts).".into())
        })?;
    if &a.user_id != user {
        return Err(Error::Invalid(
            "That git account is not yours: pick one of your own.".into(),
        ));
    }
    if a.provider != GitProviderKind::Github || a.api_base_url.is_some() {
        return Err(Error::Invalid(
            "GitHub Actions works with a github.com account: pick a GitHub account without a custom API address.".into(),
        ));
    }
    Ok(a)
}

/// Trimmed, `owner/name`, unique, at most [`MAX_REPOS`].
fn clean_repos(repos: Vec<String>) -> Result<Vec<String>> {
    let mut out: Vec<String> = Vec::with_capacity(repos.len().min(MAX_REPOS));
    let mut seen: std::collections::HashSet<String> =
        std::collections::HashSet::with_capacity(repos.len().min(MAX_REPOS));
    for r in repos {
        let r = r.trim().trim_end_matches(".git").to_string();
        check_repo(&r)?;
        if seen.insert(r.to_ascii_lowercase()) {
            out.push(r);
        }
    }
    if out.is_empty() {
        return Err(Error::Invalid(
            "Add at least one repository (owner/name).".into(),
        ));
    }
    if out.len() > MAX_REPOS {
        return Err(Error::Invalid(format!(
            "A connection shows at most {MAX_REPOS} repositories."
        )));
    }
    Ok(out)
}

fn from_joined_row(r: &sqlx::sqlite::SqliteRow) -> GhaConnection {
    let acc_id: Option<String> = r.get("acc_id");
    GhaConnection {
        id: r.get("id"),
        name: r.get("name"),
        account_label: r
            .get::<Option<String>, _>("account_label")
            .unwrap_or_default(),
        account_login: r
            .get::<Option<String>, _>("account_login")
            .unwrap_or_default(),
        account_missing: acc_id.is_none(),
        account_id: r.get("account_id"),
        repos: serde_json::from_str(r.get::<&str, _>("repos")).unwrap_or_default(),
        prod_pattern: r.get("prod_pattern"),
        created_at: r.get("created_at"),
        updated_at: r.get("updated_at"),
    }
}

fn db(e: sqlx::Error) -> Error {
    Error::Internal(format!("GitHub Actions connections: {e}"))
}

pub async fn list(pool: &DbPool, user: &Id) -> Result<Vec<GhaConnection>> {
    let rows = sqlx::query(concat!(
        "SELECT g.id, g.name, g.account_id, g.repos, g.prod_pattern, g.created_at, g.updated_at, ",
        "a.id AS acc_id, a.label AS account_label, a.username AS account_login ",
        "FROM gha_connections g ",
        "LEFT JOIN git_accounts a ON a.id = g.account_id ",
        "WHERE g.user_id = ? ORDER BY g.name COLLATE NOCASE"
    ))
    .bind(user)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    Ok(rows.iter().map(from_joined_row).collect())
}

/// The caller's connection `id` (another person's is 404).
pub async fn get(pool: &DbPool, user: &Id, id: &Id) -> Result<GhaConnection> {
    let r = sqlx::query(concat!(
        "SELECT g.id, g.name, g.account_id, g.repos, g.prod_pattern, g.created_at, g.updated_at, ",
        "a.id AS acc_id, a.label AS account_label, a.username AS account_login ",
        "FROM gha_connections g ",
        "LEFT JOIN git_accounts a ON a.id = g.account_id ",
        "WHERE g.id = ? AND g.user_id = ?"
    ))
    .bind(id)
    .bind(user)
    .fetch_optional(pool)
    .await
    .map_err(db)?
    .ok_or_else(|| Error::NotFound(format!("No GitHub Actions connection {id}.")))?;
    Ok(from_joined_row(&r))
}

pub async fn create(pool: &DbPool, user: &Id, req: CreateConnectionReq) -> Result<GhaConnection> {
    let a = account(pool, user, &req.account_id).await?;
    let repos = clean_repos(req.repos)?;
    let name = req
        .name
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| a.label.clone());
    let id = new_id();
    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO gha_connections (id, user_id, account_id, name, repos, prod_pattern, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)")
        .bind(&id)
        .bind(user)
        .bind(&a.id)
        .bind(&name)
        .bind(serde_json::to_string(&repos).unwrap_or_default())
        .bind(req.prod_pattern.map_or_else(|| "prod".into(), |p| p.trim().to_string()))
        .bind(&now)
        .bind(&now)
        .execute(pool)
        .await
        .map_err(db)?;
    get(pool, user, &id).await
}

pub async fn update(
    pool: &DbPool,
    user: &Id,
    id: &Id,
    req: PatchConnectionReq,
) -> Result<GhaConnection> {
    let cur = get(pool, user, id).await?;
    let account_id = match req.account_id {
        Some(a) => account(pool, user, &a).await?.id,
        None => cur.account_id,
    };
    let repos = match req.repos {
        Some(r) => clean_repos(r)?,
        None => cur.repos,
    };
    let name = req
        .name
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or(cur.name);
    let prod = req
        .prod_pattern
        .map_or(cur.prod_pattern, |p| p.trim().to_string());
    sqlx::query("UPDATE gha_connections SET account_id = ?, name = ?, repos = ?, prod_pattern = ?, updated_at = ? WHERE id = ? AND user_id = ?")
        .bind(&account_id)
        .bind(&name)
        .bind(serde_json::to_string(&repos).unwrap_or_default())
        .bind(&prod)
        .bind(Utc::now().to_rfc3339())
        .bind(id)
        .bind(user)
        .execute(pool)
        .await
        .map_err(db)?;
    get(pool, user, id).await
}

pub async fn delete(pool: &DbPool, user: &Id, id: &Id) -> Result<()> {
    get(pool, user, id).await?;
    sqlx::query("DELETE FROM gha_pins WHERE connection_id = ?")
        .bind(id)
        .execute(pool)
        .await
        .map_err(db)?;
    sqlx::query("DELETE FROM gha_connections WHERE id = ? AND user_id = ?")
        .bind(id)
        .bind(user)
        .execute(pool)
        .await
        .map_err(db)?;
    Ok(())
}

/// The caller's connection and a client with its account's token.
pub async fn open(ctx: &dyn GhaCtx, user: &Id, id: &Id) -> Result<(GhaConnection, Gh)> {
    let c = get(&ctx.pool(), user, id).await?;
    if c.account_missing {
        return Err(Error::Invalid(format!(
            "The git account of \"{}\" was removed: add it again in Settings ▸ Git accounts, then pick it for this connection.",
            c.name
        )));
    }
    let a = GitStore::new(ctx.pool()).get_account(&c.account_id).await?;
    let token = otto_core::secrets::get_async(ctx.secrets(), &a.token_ref)
        .await?
        .ok_or_else(|| {
            Error::Invalid(format!(
                "Git account \"{}\" has no token in the Keychain: paste it again in Settings ▸ Git accounts.",
                a.label
            ))
        })?;
    let gh = Gh::new(&ctx.api_base(), &token, &a.id, &a.label)?;
    Ok((c, gh))
}

/// A repository the connection shows (else 404: a connection is not a way to
/// reach any repository its token can see).
pub fn repo_of<'a>(c: &GhaConnection, repo: &'a str) -> Result<&'a str> {
    check_repo(repo)?;
    if c.repos.iter().any(|r| r.eq_ignore_ascii_case(repo)) {
        Ok(repo)
    } else {
        Err(Error::NotFound(format!(
            "{repo} is not one of the repositories of \"{}\": add it to the connection first.",
            c.name
        )))
    }
}

pub async fn pins(pool: &DbPool, user: &Id, conn: &Id) -> Result<Vec<GhaPin>> {
    let rows = sqlx::query("SELECT repo, workflow_id FROM gha_pins WHERE user_id = ? AND connection_id = ? ORDER BY created_at")
        .bind(user)
        .bind(conn)
        .fetch_all(pool)
        .await
        .map_err(db)?;
    Ok(rows
        .iter()
        .map(|r| GhaPin {
            repo: r.get("repo"),
            workflow_id: r.get("workflow_id"),
        })
        .collect())
}

pub async fn set_pin(
    pool: &DbPool,
    user: &Id,
    conn: &Id,
    pin: &GhaPin,
    pinned: bool,
) -> Result<()> {
    let q = if pinned {
        sqlx::query("INSERT OR IGNORE INTO gha_pins (user_id, connection_id, repo, workflow_id, created_at) VALUES (?, ?, ?, ?, ?)")
    } else {
        sqlx::query("DELETE FROM gha_pins WHERE user_id = ? AND connection_id = ? AND repo = ? AND workflow_id = ?")
    };
    let q = q
        .bind(user)
        .bind(conn)
        .bind(&pin.repo)
        .bind(pin.workflow_id);
    let q = if pinned {
        q.bind(Utc::now().to_rfc3339())
    } else {
        q
    };
    q.execute(pool).await.map_err(db)?;
    Ok(())
}

/// `name` holds a word of `pattern` (comma-separated, case-insensitive).
pub fn is_prod(pattern: &str, name: &str) -> bool {
    if name.is_ascii() && pattern.is_ascii() {
        let nb = name.as_bytes();
        return pattern.split(',').map(str::trim).any(|w| {
            let wb = w.as_bytes();
            !wb.is_empty() && nb.windows(wb.len()).any(|win| win.eq_ignore_ascii_case(wb))
        });
    }
    let name = name.to_lowercase();
    pattern
        .split(',')
        .map(|w| w.trim().to_lowercase())
        .any(|w| !w.is_empty() && name.contains(&w))
}

#[cfg(test)]
mod tests {
    use super::*;
    use otto_state::git::NewGitAccount;

    #[tokio::test]
    async fn perf_guard_gha_conns_list_runs_in_1_query() {
        let dir = tempfile::tempdir().unwrap();
        let pool = otto_state::open(&dir.path().join("otto.db")).await.unwrap();
        let user = otto_state::UsersRepo::new(pool.clone())
            .create("dev", "Dev", "hash", false)
            .await
            .unwrap();
        let acc = GitStore::new(pool.clone())
            .create_account(NewGitAccount {
                user_id: user.id.clone(),
                provider: GitProviderKind::Github,
                label: "Work GH".into(),
                username: "octocat".into(),
                token_ref: "git-acc-1".into(),
                api_base_url: None,
                namespace: None,
                token_expires_at: None,
            })
            .await
            .unwrap();
        for i in 0..20 {
            create(
                &pool,
                &user.id,
                CreateConnectionReq {
                    account_id: acc.id.clone(),
                    name: Some(format!("conn-{i:02}")),
                    repos: vec![format!("acme/repo-{i:02}")],
                    prod_pattern: None,
                },
            )
            .await
            .unwrap();
        }
        let ops_before = pool.op_count();
        let conns = list(&pool, &user.id).await.unwrap();
        let ops = pool.op_count() - ops_before;
        assert_eq!(conns.len(), 20);
        assert_eq!(ops, 1, "conns::list must run in 1 SQLite query, got {ops}");
        assert_eq!(conns[0].account_label, "Work GH");
        assert_eq!(conns[0].account_login, "octocat");
        assert!(!conns[0].account_missing);
        eprintln!("[IC-7a] gha conns::list 20 connections: sqlite_ops={ops} (was 21 queries)");
    }
}
