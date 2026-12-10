//! Connection registry: CRUD over `argocd_connections` (migration 0268),
//! the API token in the Keychain under `argocd-<id>` (the row holds only that
//! reference), the cached client, and the connection test.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use otto_core::domain::Environment;
use otto_core::{new_id, Error, Id, Result};
use otto_state::convert::{dberr, fmt, ts};
use otto_state::DbPool;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::Row;

use crate::client::{normalize_url, precheck, ArgoClient, ArgoError, Target};
use crate::ArgoCdCtx;

/// Wire shape of a connection. Never carries the token.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArgoCdConnection {
    pub id: Id,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<Id>,
    pub name: String,
    pub url: String,
    pub has_token: bool,
    pub environment: Environment,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    pub allow_private: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_by: Option<Id>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(skip)]
    secret_ref: Option<String>,
}

/// `POST /argocd/connections`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct CreateConnectionReq {
    pub name: String,
    pub url: String,
    pub token: String,
    #[serde(default)]
    pub workspace_id: Option<Id>,
    #[serde(default)]
    pub environment: Option<Environment>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub allow_private: Option<bool>,
}

/// `PATCH /argocd/connections/{id}`: every field optional; `token` absent
/// keeps the stored one; `""` clears `color`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct PatchConnectionReq {
    pub name: Option<String>,
    pub url: Option<String>,
    pub token: Option<String>,
    pub workspace_id: Option<Id>,
    pub environment: Option<Environment>,
    pub color: Option<String>,
    pub allow_private: Option<bool>,
}

fn clean(s: Option<String>) -> Option<String> {
    s.map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

fn required(field: &str, v: &str) -> Result<String> {
    clean(Some(v.into())).ok_or_else(|| Error::Invalid(format!("{field} is required")))
}

/// The URL and transport rules a saved connection must meet (DNS-free).
fn check_url(url: &str, allow_private: bool) -> Result<String> {
    let parsed = normalize_url(url)?;
    precheck(&parsed, allow_private)?;
    Ok(parsed.to_string())
}

fn from_row(r: &sqlx::sqlite::SqliteRow) -> Result<ArgoCdConnection> {
    let secret_ref: Option<String> = r.get("secret_ref");
    Ok(ArgoCdConnection {
        id: r.get("id"),
        workspace_id: r.get("workspace_id"),
        name: r.get("name"),
        url: r.get("url"),
        has_token: secret_ref.is_some(),
        environment: Environment::parse(r.get::<String, _>("environment").as_str())
            .unwrap_or_default(),
        color: r.get("color"),
        allow_private: r.get::<i64, _>("allow_private") != 0,
        created_by: r.get("created_by"),
        created_at: ts(&r.get::<String, _>("created_at"))?,
        updated_at: ts(&r.get::<String, _>("updated_at"))?,
        secret_ref,
    })
}

pub async fn list(pool: &DbPool) -> Result<Vec<ArgoCdConnection>> {
    sqlx::query(
        "SELECT id, workspace_id, name, url, secret_ref, environment, color, allow_private, created_by, created_at, updated_at \
         FROM argocd_connections ORDER BY name COLLATE NOCASE",
    )
    .fetch_all(pool)
    .await
    .map_err(dberr("list argocd connections"))?
    .iter()
    .map(from_row)
    .collect()
}

pub async fn get(pool: &DbPool, id: &Id) -> Result<ArgoCdConnection> {
    let row = sqlx::query(
        "SELECT id, workspace_id, name, url, secret_ref, environment, color, allow_private, created_by, created_at, updated_at \
         FROM argocd_connections WHERE id = ?",
    )
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(dberr("get argocd connection"))?
        .ok_or_else(|| Error::NotFound("Argo CD connection".into()))?;
    from_row(&row)
}

/// Add a connection: validate, store the token in the Keychain, insert.
pub async fn create(
    ctx: &dyn ArgoCdCtx,
    actor: &Id,
    req: CreateConnectionReq,
) -> Result<ArgoCdConnection> {
    let name = required("name", &req.name)?;
    let token = required("API token", &req.token)?;
    let allow_private = req.allow_private.unwrap_or(false);
    let url = check_url(&req.url, allow_private)?;
    let id = new_id();
    let sref = format!("argocd-{id}");
    otto_core::secrets::put_async(ctx.secrets(), &sref, &token).await?;
    let now = fmt(Utc::now());
    let inserted = sqlx::query(
        "INSERT INTO argocd_connections (id, workspace_id, name, url, secret_ref, environment, color, \
         allow_private, created_by, created_at, updated_at) VALUES (?,?,?,?,?,?,?,?,?,?,?)",
    )
    .bind(&id)
    .bind(clean(req.workspace_id))
    .bind(&name)
    .bind(&url)
    .bind(&sref)
    .bind(req.environment.unwrap_or_default().as_str())
    .bind(clean(req.color))
    .bind(allow_private as i64)
    .bind(actor)
    .bind(&now)
    .bind(&now)
    .execute(&ctx.pool())
    .await;
    if let Err(e) = inserted {
        // Don't leave an orphan Keychain item behind a failed insert.
        let _ = otto_core::secrets::delete_async(ctx.secrets(), &sref).await;
        return Err(dberr("insert argocd connection")(e));
    }
    get(&ctx.pool(), &id).await
}

/// Scheme, host and port of a normalized URL.
fn origin(url: &str) -> Option<String> {
    reqwest::Url::parse(url)
        .ok()
        .map(|u| u.origin().ascii_serialization())
}

/// Edit a connection. A new token replaces the Keychain item; the URL rules
/// are re-checked against the merged values; another origin needs the token
/// again (a stored token goes only to the address it was saved for).
pub async fn update(
    ctx: &dyn ArgoCdCtx,
    id: &Id,
    req: PatchConnectionReq,
) -> Result<ArgoCdConnection> {
    let cur = get(&ctx.pool(), id).await?;
    let name = match req.name {
        Some(n) => required("name", &n)?,
        None => cur.name.clone(),
    };
    let allow_private = req.allow_private.unwrap_or(cur.allow_private);
    let url = check_url(req.url.as_deref().unwrap_or(&cur.url), allow_private)?;
    let token = clean(req.token);
    if token.is_none() && origin(&url) != origin(&cur.url) {
        return Err(Error::Invalid(
            "The address changed: paste the API token again. Otto sends a stored token only to the address it was saved for."
                .into(),
        ));
    }
    let mut sref = cur.secret_ref.clone();
    if let Some(token) = token {
        let r = format!("argocd-{id}");
        otto_core::secrets::put_async(ctx.secrets(), &r, &token).await?;
        sref = Some(r);
    }
    let color = match req.color {
        Some(c) => clean(Some(c)),
        None => cur.color.clone(),
    };
    sqlx::query(
        "UPDATE argocd_connections SET workspace_id = ?, name = ?, url = ?, secret_ref = ?, \
         environment = ?, color = ?, allow_private = ?, updated_at = ? WHERE id = ?",
    )
    .bind(clean(req.workspace_id).or(cur.workspace_id.clone()))
    .bind(&name)
    .bind(&url)
    .bind(&sref)
    .bind(req.environment.unwrap_or(cur.environment).as_str())
    .bind(&color)
    .bind(allow_private as i64)
    .bind(fmt(Utc::now()))
    .bind(id)
    .execute(&ctx.pool())
    .await
    .map_err(dberr("update argocd connection"))?;
    forget(id);
    get(&ctx.pool(), id).await
}

/// Remove a connection and its Keychain item.
pub async fn delete(ctx: &dyn ArgoCdCtx, id: &Id) -> Result<()> {
    let cur = get(&ctx.pool(), id).await?;
    if let Some(sref) = &cur.secret_ref {
        otto_core::secrets::delete_async(ctx.secrets(), sref).await?;
    }
    sqlx::query("DELETE FROM argocd_connections WHERE id = ?")
        .bind(id)
        .execute(&ctx.pool())
        .await
        .map_err(dberr("delete argocd connection"))?;
    forget(id);
    Ok(())
}

/// How long a client (with its Keychain token) is reused: the page's
/// visible-only polling then skips Keychain XPC. An edit or delete drops it.
const CLIENT_TTL: Duration = Duration::from_secs(60);

type Cached = (DateTime<Utc>, Instant, ArgoClient);
static CLIENTS: LazyLock<Mutex<HashMap<Id, Cached>>> = LazyLock::new(Mutex::default);

fn forget(id: &Id) {
    CLIENTS.lock().unwrap_or_else(|p| p.into_inner()).remove(id);
}

/// A ready client for `c` with its Keychain token (cached 60 s per version).
pub async fn client_for(
    ctx: &dyn ArgoCdCtx,
    c: &ArgoCdConnection,
) -> std::result::Result<ArgoClient, ArgoError> {
    {
        let mut cache = CLIENTS.lock().unwrap_or_else(|p| p.into_inner());
        cache.retain(|_, (_, at, _)| at.elapsed() < CLIENT_TTL);
        if let Some((_, _, client)) = cache.get(&c.id).filter(|(v, _, _)| *v == c.updated_at) {
            return Ok(client.clone());
        }
    }
    let token = match &c.secret_ref {
        Some(sref) => otto_core::secrets::get_async(ctx.secrets(), sref)
            .await
            .map_err(|e| {
                ArgoError::Auth(format!(
                    "Couldn't read the API token from the Keychain ({e})."
                ))
            })?,
        None => None,
    }
    .ok_or_else(|| {
        ArgoError::Auth(
            "No API token is stored for this connection. Edit it and paste a token.".into(),
        )
    })?;
    let client = ArgoClient::new(
        &Target {
            url: c.url.clone(),
            token,
            allow_private: c.allow_private,
        },
        None,
    )?;
    CLIENTS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(c.id.clone(), (c.updated_at, Instant::now(), client.clone()));
    Ok(client)
}

/// What the connection test could prove.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Proof {
    Yes,
    No,
    Unknown,
}

/// `POST /argocd/connections/{id}/test`: a failure is `ok: false` with the
/// next step in `message`, never an HTTP error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArgoCdTestResp {
    pub ok: bool,
    pub latency_ms: u64,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    pub can_sync: Proof,
}

/// Connect with the token and report the version, the account and whether
/// it may sync.
pub async fn test(ctx: &dyn ArgoCdCtx, c: &ArgoCdConnection) -> ArgoCdTestResp {
    let started = Instant::now();
    let failed = |e: ArgoError| ArgoCdTestResp {
        ok: false,
        latency_ms: started.elapsed().as_millis() as u64,
        message: e.message().to_string(),
        problem: Some(e.kind().to_string()),
        version: None,
        username: None,
        can_sync: Proof::Unknown,
    };
    let client = match client_for(ctx, c).await {
        Ok(client) => client,
        Err(e) => return failed(e),
    };
    let (version, user, can) = tokio::join!(
        client.get(&["api", "version"], &[]),
        client.get(&["api", "v1", "session", "userinfo"], &[]),
        client.get(
            &["api", "v1", "account", "can-i", "applications", "sync", "*"],
            &[]
        ),
    );
    let user = match user {
        Ok(u) => u,
        Err(e) => return failed(e),
    };
    if user.get("loggedIn").and_then(Value::as_bool) != Some(true) {
        return failed(ArgoError::Auth(
            "Argo CD did not accept the API token (it answered as an anonymous user). Generate a new one for the local account and edit this connection.".into(),
        ));
    }
    let version = version
        .ok()
        .and_then(|v| v.get("Version").and_then(Value::as_str).map(str::to_string));
    let username = user
        .get("username")
        .and_then(Value::as_str)
        .map(str::to_string);
    let can_sync = match can
        .ok()
        .as_ref()
        .and_then(|v| v.get("value"))
        .and_then(Value::as_str)
    {
        Some("yes") => Proof::Yes,
        Some("no") => Proof::No,
        _ => Proof::Unknown,
    };
    ArgoCdTestResp {
        ok: true,
        latency_ms: started.elapsed().as_millis() as u64,
        message: format!(
            "Connected to Argo CD {} as {}{}.",
            version.as_deref().unwrap_or("(version hidden)"),
            username.as_deref().unwrap_or("(unknown account)"),
            match can_sync {
                Proof::Yes => ", which may sync applications",
                Proof::No => ", which may not sync applications",
                Proof::Unknown => "",
            }
        ),
        problem: None,
        version,
        username,
        can_sync,
    }
}
