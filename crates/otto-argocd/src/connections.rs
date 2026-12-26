//! Connection registry: CRUD over `argocd_connections` (migration 0268),
//! the API token in the Keychain under `argocd-<id>` (the row holds only that
//! reference), the cached client, and the connection test.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use otto_core::domain::Environment;
use otto_core::keyed_lock::KeyedLocks;
use otto_core::signin::{Gate, SigninConsumer};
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
        if let Err(del_err) = otto_core::secrets::delete_async(ctx.secrets(), &sref).await {
            tracing::warn!(secret_ref = %sref, error = %del_err, "failed to clean up orphaned argocd secret after DB insert failure");
        }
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
    let color = match req.color {
        Some(c) => clean(Some(c)),
        None => cur.color.clone(),
    };
    let workspace_id = clean(req.workspace_id).or(cur.workspace_id.clone());
    let environment = req.environment.unwrap_or(cur.environment);
    // The row is written pointing at the token it goes with: a new token goes
    // under a fresh Keychain key that replaces the old one only once the
    // UPDATE succeeded (R8) — a failed save never pairs the old URL with it.
    let write_row = |sref: Option<String>| {
        let (workspace_id, name, url, color) = (&workspace_id, &name, &url, &color);
        async move {
            sqlx::query(
                "UPDATE argocd_connections SET workspace_id = ?, name = ?, url = ?, secret_ref = ?, \
                 environment = ?, color = ?, allow_private = ?, updated_at = ? WHERE id = ?",
            )
            .bind(workspace_id)
            .bind(name)
            .bind(url)
            .bind(&sref)
            .bind(environment.as_str())
            .bind(color)
            .bind(allow_private as i64)
            .bind(fmt(Utc::now()))
            .bind(id)
            .execute(&ctx.pool())
            .await
            .map_err(dberr("update argocd connection"))
            .map(|_| ())
        }
    };
    match token {
        Some(token) => {
            otto_core::secrets::swap_secret(
                ctx.secrets(),
                &format!("argocd-{id}"),
                cur.secret_ref.as_deref(),
                &token,
                |r| write_row(Some(r)),
            )
            .await?
        }
        None => write_row(cur.secret_ref.clone()).await?,
    }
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

/// Zeroized API token stored in the in-memory token cache.
struct CachedToken(Vec<u8>);

impl CachedToken {
    fn new(s: String) -> Self {
        Self(s.into_bytes())
    }

    fn to_string_copy(&self) -> String {
        String::from_utf8_lossy(&self.0).into_owned()
    }
}

impl Drop for CachedToken {
    fn drop(&mut self) {
        self.0.fill(0);
        std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
    }
}

/// TTL for cached Keychain API tokens (invalidated on `update`/`delete` and
/// bypassed on 401 retry). Keeps the HTTP keep-alive pool warm independently.
const TOKEN_CACHE_TTL: Duration = Duration::from_secs(60 * 60);

/// Persistent per-connection HTTP client pools (evicted only on `updated_at`
/// change or `delete`, never on token TTL expiry).
type VersionedHttp = (DateTime<Utc>, reqwest::Client);
static HTTP: LazyLock<Mutex<HashMap<Id, VersionedHttp>>> = LazyLock::new(Mutex::default);

/// Cached Keychain tokens (60 min TTL, invalidated on edit/delete/401).
type TokenCacheEntry = (DateTime<Utc>, Instant, CachedToken);
static TOKENS: LazyLock<Mutex<HashMap<Id, TokenCacheEntry>>> = LazyLock::new(Mutex::default);

/// Per-connection single-flight lock: concurrent misses read Keychain and build
/// the HTTP pool once; waiters reuse both.
static TOKEN_LOCKS: KeyedLocks<Id> = KeyedLocks::new();

fn cached_token(c: &ArgoCdConnection) -> Option<String> {
    let mut tokens = TOKENS.lock().unwrap_or_else(|p| p.into_inner());
    tokens.retain(|_, (_, at, _)| at.elapsed() < TOKEN_CACHE_TTL);
    tokens
        .get(&c.id)
        .filter(|(ver, _, _)| *ver == c.updated_at)
        .map(|(_, _, tok)| tok.to_string_copy())
}

fn cached_http(c: &ArgoCdConnection) -> Option<reqwest::Client> {
    HTTP.lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&c.id)
        .filter(|(ver, _)| *ver == c.updated_at)
        .map(|(_, h)| h.clone())
}

/// Drop only the cached token (e.g. after HTTP 401) while keeping the HTTP pool warm.
pub fn forget_token(id: &Id) {
    TOKENS.lock().unwrap_or_else(|p| p.into_inner()).remove(id);
}

fn forget(id: &Id) {
    HTTP.lock().unwrap_or_else(|p| p.into_inner()).remove(id);
    forget_token(id);
}

/// A ready client for `c` with its persistent HTTP pool and single-flight
/// 60-minute Keychain token cache.
pub async fn client_for(
    ctx: &dyn ArgoCdCtx,
    c: &ArgoCdConnection,
) -> std::result::Result<ArgoClient, ArgoError> {
    client_for_inner(ctx, c, false)
        .await
        .map(|(client, _)| client)
}

async fn client_for_inner(
    ctx: &dyn ArgoCdCtx,
    c: &ArgoCdConnection,
    force_fresh: bool,
) -> std::result::Result<(ArgoClient, bool), ArgoError> {
    if !force_fresh {
        if let (Some(token), Some(http)) = (cached_token(c), cached_http(c)) {
            let client = ArgoClient::new(
                &Target {
                    url: c.url.clone(),
                    token,
                    allow_private: c.allow_private,
                },
                Some(http),
            )?;
            return Ok((client.with_gate(gate(ctx, c)), true));
        }
    }

    let _flight = TOKEN_LOCKS.lock(&c.id).await;
    let (token, from_cache) = match (!force_fresh).then(|| cached_token(c)).flatten() {
        Some(tok) => (tok, true),
        None => {
            let tok = match &c.secret_ref {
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
            let mut tokens = TOKENS.lock().unwrap_or_else(|p| p.into_inner());
            tokens.retain(|_, (_, at, _)| at.elapsed() < TOKEN_CACHE_TTL);
            tokens.insert(
                c.id.clone(),
                (c.updated_at, Instant::now(), CachedToken::new(tok.clone())),
            );
            (tok, false)
        }
    };

    let target = Target {
        url: c.url.clone(),
        token,
        allow_private: c.allow_private,
    };
    let kept = cached_http(c);
    let fresh_http = kept.is_none();
    let client = ArgoClient::new(&target, kept)?;
    if fresh_http {
        HTTP.lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(c.id.clone(), (c.updated_at, client.http().clone()));
    }
    Ok((client.with_gate(gate(ctx, c)), from_cache))
}

/// The sign-in `c` may use to pass the access gate in front of its server.
fn gate(ctx: &dyn ArgoCdCtx, c: &ArgoCdConnection) -> Option<Gate> {
    let source = ctx.signins()?;
    Some(Gate::new(source, SigninConsumer::Argocd, &c.id))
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
    let (mut client, from_cache) = match client_for_inner(ctx, c, false).await {
        Ok(pair) => pair,
        Err(e) => return failed(e),
    };
    let (mut version, mut user, mut can) = tokio::join!(
        client.get(&["api", "version"], &[]),
        client.get(&["api", "v1", "session", "userinfo"], &[]),
        client.get(
            &["api", "v1", "account", "can-i", "applications", "sync", "*"],
            &[]
        ),
    );
    if from_cache && matches!(user, Err(ArgoError::Auth(_))) {
        forget_token(&c.id);
        client = match client_for_inner(ctx, c, true).await {
            Ok((fresh, _)) => fresh,
            Err(e) => return failed(e),
        };
        (version, user, can) = tokio::join!(
            client.get(&["api", "version"], &[]),
            client.get(&["api", "v1", "session", "userinfo"], &[]),
            client.get(
                &["api", "v1", "account", "can-i", "applications", "sync", "*"],
                &[]
            ),
        );
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use otto_core::secrets::SecretStore;

    struct CountingSecrets {
        gets: Arc<AtomicUsize>,
    }

    impl SecretStore for CountingSecrets {
        fn put(&self, _: &str, _: &str) -> Result<()> {
            Ok(())
        }
        fn get(&self, _: &str) -> Result<Option<String>> {
            self.gets.fetch_add(1, Ordering::SeqCst);
            // Simulate Keychain XPC latency so 6 concurrent callers genuinely race.
            std::thread::sleep(Duration::from_millis(25));
            Ok(Some("argo-test-token".into()))
        }
        fn delete(&self, _: &str) -> Result<()> {
            Ok(())
        }
    }

    struct TestCtx {
        pool: DbPool,
        secrets: Arc<dyn SecretStore>,
    }

    impl ArgoCdCtx for TestCtx {
        fn pool(&self) -> DbPool {
            self.pool.clone()
        }
        fn secrets(&self) -> &Arc<dyn SecretStore> {
            &self.secrets
        }
    }

    #[tokio::test]
    async fn perf_guard_argocd_6_concurrent_callers_single_flight_and_persistent_http() {
        let db_path = std::env::temp_dir().join(format!("otto-argocd-test-{}.db", new_id()));
        let pool = otto_state::open(&db_path).await.unwrap();
        let gets = Arc::new(AtomicUsize::new(0));
        let ctx = TestCtx {
            pool,
            secrets: Arc::new(CountingSecrets { gets: gets.clone() }),
        };
        let now = Utc::now();
        let conn = ArgoCdConnection {
            id: format!("argo-sf-{}", new_id()),
            workspace_id: None,
            name: "prod".into(),
            url: "https://argocd.example.com/".into(),
            has_token: true,
            environment: Environment::Prod,
            color: None,
            allow_private: false,
            created_by: None,
            created_at: now,
            updated_at: now,
            secret_ref: Some("argocd-sf-ref".into()),
        };

        // 6 concurrent cold callers must coalesce into 1 Keychain read and 1 HTTP pool.
        let started = Instant::now();
        let (r1, r2, r3, r4, r5, r6) = tokio::join!(
            client_for(&ctx, &conn),
            client_for(&ctx, &conn),
            client_for(&ctx, &conn),
            client_for(&ctx, &conn),
            client_for(&ctx, &conn),
            client_for(&ctx, &conn),
        );
        let cold_elapsed = started.elapsed();
        assert!(r1.is_ok() && r2.is_ok() && r3.is_ok() && r4.is_ok() && r5.is_ok() && r6.is_ok());
        assert_eq!(
            gets.load(Ordering::SeqCst),
            1,
            "6 concurrent callers must share 1 Keychain XPC read"
        );
        assert!(
            cached_http(&conn).is_some(),
            "persistent HTTP pool must be cached"
        );

        // Expiring only the token keeps the persistent HTTP pool intact and still coalesces 6 callers into 1 read.
        forget_token(&conn.id);
        assert!(
            cached_http(&conn).is_some(),
            "token expiry must NOT destroy the persistent HTTP keep-alive pool"
        );
        let (a1, a2, a3, a4, a5, a6) = tokio::join!(
            client_for(&ctx, &conn),
            client_for(&ctx, &conn),
            client_for(&ctx, &conn),
            client_for(&ctx, &conn),
            client_for(&ctx, &conn),
            client_for(&ctx, &conn),
        );
        assert!(a1.is_ok() && a2.is_ok() && a3.is_ok() && a4.is_ok() && a5.is_ok() && a6.is_ok());
        assert_eq!(
            gets.load(Ordering::SeqCst),
            2,
            "6 concurrent callers after token expiry must coalesce into 1 read"
        );

        forget(&conn.id);
        assert!(cached_http(&conn).is_none());
        let _ = std::fs::remove_file(&db_path);
        let _ = std::fs::remove_file(db_path.with_extension("db-wal"));
        let _ = std::fs::remove_file(db_path.with_extension("db-shm"));
        eprintln!(
            "[IC-6] ArgoCD 6 concurrent cold callers: keychain_reads=1 (was 6), persistent_http_pool=true, elapsed={cold_elapsed:?}"
        );
    }
}
