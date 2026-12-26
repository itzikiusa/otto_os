//! Controller registry: CRUD over `jenkins_controllers` (migration 0243),
//! the API token in the Keychain under `jenkins-<id>` (the row holds only
//! that reference), and the connection test.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use otto_core::domain::Environment;
use otto_core::signin::{Gate, SigninConsumer};
use otto_core::{new_id, Error, Id, Result};
use otto_state::convert::{dberr, fmt, ts};
use otto_state::DbPool;
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use sqlx::Row;

use crate::client::{job_path, normalize_url, precheck, JenkinsClient, JenkinsError, Target};
use crate::jobs::{job_tree, JobKind, JobNode};
use crate::JenkinsCtx;

/// Wire shape of a controller (`GET /jenkins/controllers`). Never carries
/// the token.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JenkinsController {
    pub id: Id,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<Id>,
    pub name: String,
    pub url: String,
    pub username: String,
    /// A token is stored in the Keychain.
    pub has_token: bool,
    pub environment: Environment,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Loopback / LAN address allowed.
    pub allow_private: bool,
    /// The regex build versions are read with; none = the default
    /// ([`crate::facts::DEFAULT_VERSION_PATTERN`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version_pattern: Option<String>,
    /// Production pattern (migration 0271): an input step whose message, id
    /// or stage contains one of these comma-separated words asks for the
    /// job's name before it proceeds (`crate::inputs`). Default `prod`.
    #[serde(default)]
    pub prod_pattern: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_by: Option<Id>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(skip)]
    secret_ref: Option<String>,
}

/// `POST /jenkins/controllers`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct CreateControllerReq {
    pub name: String,
    pub url: String,
    pub username: String,
    pub token: String,
    #[serde(default)]
    pub workspace_id: Option<Id>,
    #[serde(default)]
    pub environment: Option<Environment>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub allow_private: Option<bool>,
    #[serde(default)]
    pub version_pattern: Option<String>,
    #[serde(default)]
    pub prod_pattern: Option<String>,
}

/// `PATCH /jenkins/controllers/{id}`: every field optional; `token` absent
/// keeps the stored one; `""` clears `color`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct PatchControllerReq {
    pub name: Option<String>,
    pub url: Option<String>,
    pub username: Option<String>,
    pub token: Option<String>,
    pub workspace_id: Option<Id>,
    pub environment: Option<Environment>,
    pub color: Option<String>,
    pub allow_private: Option<bool>,
    /// `""` = back to the default.
    pub version_pattern: Option<String>,
    /// `""` = only the controller's `prod` tag counts.
    pub prod_pattern: Option<String>,
}

fn secret_ref_for(id: &Id) -> String {
    format!("jenkins-{id}")
}

fn clean(s: Option<String>) -> Option<String> {
    s.map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

fn required(field: &str, v: &str) -> Result<String> {
    let v = v.trim();
    if v.is_empty() {
        return Err(Error::Invalid(format!("{field} is required")));
    }
    Ok(v.to_string())
}

fn from_row(r: &sqlx::sqlite::SqliteRow) -> Result<JenkinsController> {
    let secret_ref: Option<String> = r.get("secret_ref");
    Ok(JenkinsController {
        id: r.get("id"),
        workspace_id: r.get("workspace_id"),
        name: r.get("name"),
        url: r.get("url"),
        username: r.get("username"),
        has_token: secret_ref.is_some(),
        environment: Environment::parse(r.get::<String, _>("environment").as_str())
            .unwrap_or_default(),
        color: r.get("color"),
        allow_private: r.get::<i64, _>("allow_private") != 0,
        version_pattern: r.get("version_pattern"),
        prod_pattern: r.get("prod_pattern"),
        created_by: r.get("created_by"),
        created_at: ts(&r.get::<String, _>("created_at"))?,
        updated_at: ts(&r.get::<String, _>("updated_at"))?,
        secret_ref,
    })
}

/// The URL and transport rules a saved controller must meet (DNS-free; the
/// connect-time resolver vets what a name resolves to).
fn check_target(url: &str, allow_private: bool) -> Result<String> {
    let target = Target {
        url: url.into(),
        allow_private,
        ..Target::default()
    };
    let parsed = normalize_url(url)?;
    precheck(&parsed, &target)?;
    Ok(parsed.to_string())
}

pub async fn list(pool: &DbPool) -> Result<Vec<JenkinsController>> {
    let rows = sqlx::query(
        "SELECT id, workspace_id, name, url, username, secret_ref, environment, color, allow_private, version_pattern, prod_pattern, created_by, created_at, updated_at \
         FROM jenkins_controllers ORDER BY name COLLATE NOCASE",
    )
        .fetch_all(pool)
        .await
        .map_err(dberr("list jenkins controllers"))?;
    rows.iter().map(from_row).collect()
}

/// A controller by its id or, failing that, its name (case-insensitive) —
/// agents and links may name it ("ops"). A name two controllers share is
/// refused with their ids.
pub async fn get(pool: &DbPool, id: &Id) -> Result<JenkinsController> {
    let rows = sqlx::query(
        "SELECT id, workspace_id, name, url, username, secret_ref, environment, color, allow_private, version_pattern, prod_pattern, created_by, created_at, updated_at \
         FROM jenkins_controllers WHERE id = ?1 OR name = ?1 COLLATE NOCASE ORDER BY id = ?1 DESC",
    )
        .bind(id)
        .fetch_all(pool)
        .await
        .map_err(dberr("get jenkins controller"))?;
    match rows.as_slice() {
        [] => Err(Error::NotFound("Jenkins controller".into())),
        [one, ..] if rows.len() == 1 || one.get::<String, _>("id") == *id => from_row(one),
        many => {
            let ids: Vec<String> = many.iter().map(|r| r.get("id")).collect();
            Err(Error::Invalid(format!(
                "{} controllers are named {id:?} ({}): use its id.",
                ids.len(),
                ids.join(", ")
            )))
        }
    }
}

/// A version pattern as it is stored: none for blank, else it must compile.
fn version_pattern(p: Option<String>) -> Result<Option<String>> {
    let p = clean(p);
    if let Some(p) = &p {
        crate::facts::VersionPattern::new(Some(p))?;
    }
    Ok(p)
}

/// Add a controller: validate, store the token in the Keychain, insert.
pub async fn create(
    ctx: &dyn JenkinsCtx,
    actor: &Id,
    req: CreateControllerReq,
) -> Result<JenkinsController> {
    let name = required("name", &req.name)?;
    let username = required("username", &req.username)?;
    let token = required("API token", &req.token)?;
    let workspace_id = clean(req.workspace_id);
    let allow_private = req.allow_private.unwrap_or(false);
    let url = check_target(&req.url, allow_private)?;
    let pattern = version_pattern(req.version_pattern)?;
    let id = new_id();
    let sref = secret_ref_for(&id);
    otto_core::secrets::put_async(ctx.secrets(), &sref, &token).await?;
    let now = fmt(Utc::now());
    let inserted = sqlx::query(
        "INSERT INTO jenkins_controllers (id, workspace_id, name, url, username, secret_ref, environment, color, \
         allow_private, version_pattern, prod_pattern, created_by, created_at, updated_at) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
    )
    .bind(&id)
    .bind(&workspace_id)
    .bind(&name)
    .bind(&url)
    .bind(&username)
    .bind(&sref)
    .bind(req.environment.unwrap_or_default().as_str())
    .bind(clean(req.color))
    .bind(allow_private as i64)
    .bind(&pattern)
    .bind(req.prod_pattern.map_or_else(|| "prod".into(), |p| p.trim().to_string()))
    .bind(actor)
    .bind(&now)
    .bind(&now)
    .execute(&ctx.pool())
    .await;
    if let Err(e) = inserted {
        // Don't leave an orphan Keychain item behind a failed insert.
        let _ = otto_core::secrets::delete_async(ctx.secrets(), &sref).await;
        return Err(dberr("insert jenkins controller")(e));
    }
    get(&ctx.pool(), &id).await
}

/// Edit a controller. A new token replaces the Keychain item; the URL rules
/// are re-checked against the merged values.
pub async fn update(
    ctx: &dyn JenkinsCtx,
    id: &Id,
    req: PatchControllerReq,
) -> Result<JenkinsController> {
    let cur = get(&ctx.pool(), id).await?;
    let id = &cur.id;
    let pattern = match req.version_pattern {
        Some(p) => version_pattern(Some(p))?,
        None => cur.version_pattern.clone(),
    };
    let name = match req.name {
        Some(n) => required("name", &n)?,
        None => cur.name.clone(),
    };
    let username = match req.username {
        Some(u) => required("username", &u)?,
        None => cur.username.clone(),
    };
    let workspace_id = clean(req.workspace_id).or(cur.workspace_id.clone());
    let allow_private = req.allow_private.unwrap_or(cur.allow_private);
    let url = check_target(req.url.as_deref().unwrap_or(&cur.url), allow_private)?;
    let color = match req.color {
        Some(c) => clean(Some(c)),
        None => cur.color.clone(),
    };
    let token = req
        .token
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty());
    // The stored token was given for its address: a new one needs it again,
    // or an edit of the URL would send someone else's token to any host.
    if token.is_none() && origin(&url) != origin(&cur.url) {
        return Err(Error::Invalid(
            "The address changed: paste the API token again. Otto sends a stored token only to the address it was saved for."
                .into(),
        ));
    }
    let environment = req.environment.unwrap_or(cur.environment);
    let prod_pattern = req
        .prod_pattern
        .map_or(cur.prod_pattern.clone(), |p| p.trim().to_string());
    // The row is written pointing at the token it goes with: a new token goes
    // under a fresh Keychain key that replaces the old one only once the
    // UPDATE succeeded (R8) — a failed save never pairs the old URL with it.
    let write_row = |sref: Option<String>| {
        let (workspace_id, name, url, username, color, pattern, prod_pattern) = (
            &workspace_id,
            &name,
            &url,
            &username,
            &color,
            &pattern,
            &prod_pattern,
        );
        async move {
            sqlx::query(
        "UPDATE jenkins_controllers SET workspace_id = ?, name = ?, url = ?, username = ?, secret_ref = ?, \
         environment = ?, color = ?, allow_private = ?, version_pattern = ?, prod_pattern = ?, updated_at = ? WHERE id = ?",
    )
            .bind(workspace_id)
            .bind(name)
            .bind(url)
            .bind(username)
            .bind(&sref)
            .bind(environment.as_str())
            .bind(color)
            .bind(allow_private as i64)
            .bind(pattern)
            .bind(prod_pattern)
            .bind(fmt(Utc::now()))
            .bind(id)
            .execute(&ctx.pool())
            .await
            .map_err(dberr("update jenkins controller"))
            .map(|_| ())
        }
    };
    match token {
        Some(token) => {
            otto_core::secrets::swap_secret(
                ctx.secrets(),
                &secret_ref_for(id),
                cur.secret_ref.as_deref(),
                token,
                |r| write_row(Some(r)),
            )
            .await?
        }
        None => write_row(cur.secret_ref.clone()).await?,
    }
    if pattern != cur.version_pattern {
        crate::facts::reread_versions(&ctx.pool(), id, pattern.as_deref()).await?;
    }
    forget_controller_caches(id, &cur.url);
    forget_controller_caches(id, &url);
    get(&ctx.pool(), id).await
}

/// Scheme, host and port of a saved (normalized) controller URL.
fn origin(url: &str) -> Option<reqwest::Url> {
    let mut u = reqwest::Url::parse(url).ok()?;
    u.set_path("");
    Some(u)
}

/// Remove a controller and its Keychain item.
pub async fn delete(ctx: &dyn JenkinsCtx, id: &Id) -> Result<()> {
    let cur = get(&ctx.pool(), id).await?;
    let id = &cur.id;
    if let Some(sref) = &cur.secret_ref {
        otto_core::secrets::delete_async(ctx.secrets(), sref).await?;
    }
    sqlx::query("DELETE FROM jenkins_controllers WHERE id = ?")
        .bind(id)
        .execute(&ctx.pool())
        .await
        .map_err(dberr("delete jenkins controller"))?;
    forget_controller_caches(id, &cur.url);
    crate::catalog::forget(id).await;
    Ok(())
}

/// Zeroized in-memory token bytes (wiped on drop/eviction).
struct CachedToken(Vec<u8>);

impl CachedToken {
    fn new(s: String) -> Self {
        Self(s.into_bytes())
    }
    fn to_string_copy(&self) -> String {
        String::from_utf8(self.0.clone()).unwrap_or_default()
    }
}

impl Drop for CachedToken {
    fn drop(&mut self) {
        self.0.fill(0);
        std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
    }
}

/// TTL for cached Keychain API tokens (invalidated on `update`/`delete` and
/// bypassed on 401 retry). Only Otto writes the item, so the TTL is long: a
/// page opened after an idle hour still skips the Keychain XPC (100 ms+ each,
/// and a page opening asks for it from 5 requests at once).
const TOKEN_CACHE_TTL: Duration = Duration::from_secs(60 * 60);

/// One HTTP client (connection pool) + short-TTL zeroized API token per
/// controller version, so the console's 1 s log tick and 3 s refresh reuse an
/// open connection and skip Keychain XPC. An edit changes `updated_at` and
/// explicitly invalidates both caches.
static HTTP: LazyLock<Mutex<HashMap<Id, Versioned>>> = LazyLock::new(Mutex::default);
type Versioned = (DateTime<Utc>, reqwest::Client);
type TokenCacheEntry = (DateTime<Utc>, Instant, CachedToken);
static TOKENS: LazyLock<Mutex<HashMap<Id, TokenCacheEntry>>> = LazyLock::new(Mutex::default);
/// Concurrent misses read the Keychain once: the rest wait, then hit the cache.
static TOKEN_READ: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The cached token of `controller`'s current version.
fn cached_token(controller: &JenkinsController) -> Option<String> {
    let mut tokens = TOKENS.lock().unwrap_or_else(|p| p.into_inner());
    tokens.retain(|_, (_, at, _)| at.elapsed() < TOKEN_CACHE_TTL);
    tokens
        .get(&controller.id)
        .filter(|(ver, _, _)| *ver == controller.updated_at)
        .map(|(_, _, tok)| tok.to_string_copy())
}

/// Forget the cached tokens and HTTP clients (a daemon restart does; tests).
pub fn forget_memory() {
    HTTP.lock().unwrap_or_else(|p| p.into_inner()).clear();
    TOKENS.lock().unwrap_or_else(|p| p.into_inner()).clear();
}

fn forget_token(id: &Id) {
    TOKENS.lock().unwrap_or_else(|p| p.into_inner()).remove(id);
}

fn forget_controller_caches(id: &Id, url: &str) {
    HTTP.lock().unwrap_or_else(|p| p.into_inner()).remove(id);
    forget_token(id);
    crate::builds::forget_stage_source(url);
}

/// A ready client for `controller` with its Keychain token (cached 60 s).
pub async fn client_for(
    ctx: &dyn JenkinsCtx,
    controller: &JenkinsController,
) -> std::result::Result<JenkinsClient, JenkinsError> {
    client_for_inner(ctx, controller, false)
        .await
        .map(|(c, _)| c)
}

/// Build a `JenkinsClient` with optional cache bypass (`force_fresh`),
/// returning `(client, token_was_cached)`.
async fn client_for_inner(
    ctx: &dyn JenkinsCtx,
    controller: &JenkinsController,
    force_fresh: bool,
) -> std::result::Result<(JenkinsClient, bool), JenkinsError> {
    let hit = || (!force_fresh).then(|| cached_token(controller)).flatten();
    let _reading = match hit() {
        None => Some(TOKEN_READ.lock().await),
        Some(_) => None,
    };
    let (token, from_cache) = match hit() {
        Some(tok) => (tok, true),
        None => {
            let tok = match &controller.secret_ref {
                Some(sref) => otto_core::secrets::get_async(ctx.secrets(), sref)
                    .await
                    .map_err(|e| {
                        JenkinsError::Auth(format!(
                            "Couldn't read the API token from the Keychain ({e})."
                        ))
                    })?,
                None => None,
            }
            .ok_or_else(|| {
                JenkinsError::Auth(
                    "No API token is stored for this controller. Edit it and paste a token.".into(),
                )
            })?;
            let mut tokens = TOKENS.lock().unwrap_or_else(|p| p.into_inner());
            tokens.retain(|_, (_, at, _)| at.elapsed() < TOKEN_CACHE_TTL);
            tokens.insert(
                controller.id.clone(),
                (
                    controller.updated_at,
                    Instant::now(),
                    CachedToken::new(tok.clone()),
                ),
            );
            (tok, false)
        }
    };
    let target = Target {
        url: controller.url.clone(),
        username: controller.username.clone(),
        token,
        allow_private: controller.allow_private,
    };
    let kept = {
        let cache = HTTP.lock().unwrap_or_else(|p| p.into_inner());
        cache
            .get(&controller.id)
            .filter(|(at, _)| *at == controller.updated_at)
            .map(|(_, h)| h.clone())
    };
    let fresh = kept.is_none();
    let gate = ctx
        .signins()
        .map(|s| Gate::new(s, SigninConsumer::Jenkins, &controller.id));
    let client = JenkinsClient::with_http(&target, kept)?.with_gate(gate);
    if fresh {
        HTTP.lock().unwrap_or_else(|p| p.into_inner()).insert(
            controller.id.clone(),
            (controller.updated_at, client.http().clone()),
        );
    }
    Ok((client, from_cache))
}

/// What the connection test could prove.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Proof {
    Yes,
    No,
    /// Nothing to probe it with (no job, no build) or an unexpected answer.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JenkinsIdentity {
    pub id: String,
    pub full_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JenkinsPermissions {
    /// Overall/Read (the root API answered).
    pub read: Proof,
    /// Job/Build on `probe_job`: its page shows the Build link.
    pub build: Proof,
    /// Run/Replay on `probe_job`'s last build (the Replay form posts to `run`).
    pub replay: Proof,
    /// Overall/Administer (the plugin manager answered).
    pub administer: Proof,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JenkinsPlugins {
    /// Pipeline Graph View (stages come from it).
    pub graph_view: Proof,
    /// Pipeline Stage View (`wfapi`, the stage fallback).
    pub stage_view: Proof,
}

/// `POST /jenkins/controllers/{id}/test`. A failure is `ok: false` with the
/// next step in `message` and its kind in `problem`, never an HTTP error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JenkinsTestResp {
    pub ok: bool,
    pub latency_ms: u64,
    pub message: String,
    /// [`JenkinsError::kind`] of a failure.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<JenkinsIdentity>,
    pub permissions: JenkinsPermissions,
    pub plugins: JenkinsPlugins,
    /// The job the build / replay probes used.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub probe_job: Option<String>,
}

fn failed(started: Instant, e: &JenkinsError) -> JenkinsTestResp {
    JenkinsTestResp {
        ok: false,
        latency_ms: started.elapsed().as_millis() as u64,
        message: e.message().to_string(),
        problem: Some(e.kind().to_string()),
        version: None,
        user: None,
        permissions: JenkinsPermissions {
            read: Proof::Unknown,
            build: Proof::Unknown,
            replay: Proof::Unknown,
            administer: Proof::Unknown,
        },
        plugins: JenkinsPlugins {
            graph_view: Proof::Unknown,
            stage_view: Proof::Unknown,
        },
        probe_job: None,
    }
}

/// 200 / 404 of a GET as present / absent.
fn presence(status: StatusCode) -> Proof {
    match status {
        s if s.is_success() => Proof::Yes,
        StatusCode::NOT_FOUND => Proof::No,
        _ => Proof::Unknown,
    }
}

/// The first Pipeline/Freestyle job (folders and multibranch projects searched
/// two levels deep, like the page's first load) that has a build, with that
/// build's number — read directly from `job_tree()`'s `lastBuild` without
/// making extra per-job HTTP calls.
async fn probe_target(c: &JenkinsClient) -> Option<(String, Option<u64>)> {
    fn collect_jobs(nodes: &[JobNode], out: &mut Vec<(String, Option<u64>)>) {
        for n in nodes {
            if matches!(n.kind, JobKind::Pipeline | JobKind::Freestyle) {
                out.push((n.full_name.clone(), n.last_build.as_ref().map(|b| b.number)));
            }
            if let Some(kids) = &n.children {
                collect_jobs(kids, out);
            }
        }
    }
    let tree = job_tree(c, None, crate::console::DEFAULT_TREE_DEPTH)
        .await
        .ok()?;
    let mut jobs = Vec::new();
    collect_jobs(&tree, &mut jobs);
    if let Some((job, Some(n))) = jobs.iter().find(|(_, b)| b.is_some()) {
        return Some((job.clone(), Some(*n)));
    }
    jobs.into_iter().next()
}

/// Connect as the controller's user and report the version, who it is and
/// what it may do (parallelized into 2 `tokio::join!` waves).
pub async fn test(ctx: &dyn JenkinsCtx, controller: &JenkinsController) -> JenkinsTestResp {
    let started = Instant::now();
    let (mut c, from_cache) = match client_for_inner(ctx, controller, false).await {
        Ok(pair) => pair,
        Err(e) => return failed(started, &e),
    };
    let root = match c.get("api/json?tree=_class").await {
        Ok(r) => r,
        Err(JenkinsError::Auth(_)) if from_cache => {
            forget_token(&controller.id);
            match client_for_inner(ctx, controller, true).await {
                Ok((fresh, _)) => {
                    c = fresh;
                    match c.get("api/json?tree=_class").await {
                        Ok(r) => r,
                        Err(e) => return failed(started, &e),
                    }
                }
                Err(e) => return failed(started, &e),
            }
        }
        Err(e) => return failed(started, &e),
    };
    let latency_ms = started.elapsed().as_millis() as u64;
    let version = root.header("x-jenkins").map(str::to_string);

    // Wave 1: user identity, admin permission, and job tree probe in parallel.
    let (user_res, admin, probe) = tokio::join!(
        c.get_json::<serde_json::Value>("me/api/json?tree=id,fullName"),
        c.probe_status("pluginManager/api/json?tree=plugins[shortName]"),
        probe_target(&c),
    );
    let user = user_res.ok().map(|v| JenkinsIdentity {
        id: v
            .get("id")
            .and_then(|x| x.as_str())
            .unwrap_or(c.username())
            .to_string(),
        full_name: v
            .get("fullName")
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_string(),
    });
    let administer = match admin {
        Ok(s) if s.is_success() => Proof::Yes,
        Ok(StatusCode::FORBIDDEN) => Proof::No,
        _ => Proof::Unknown,
    };
    let mut perms = JenkinsPermissions {
        read: Proof::Yes,
        build: Proof::Unknown,
        replay: Proof::Unknown,
        administer,
    };
    let mut plugins = JenkinsPlugins {
        graph_view: Proof::Unknown,
        stage_view: Proof::Unknown,
    };

    // Wave 2: build permission, replay permission, and stage-plugin probes in parallel.
    if let Some((job, last)) = &probe {
        let jpath = job_path(job);
        let build_fut = c.get(&jpath);
        let replay_fut = async {
            match last {
                Some(n) => Some(crate::actions::replay_form(&c, job, *n).await),
                None => None,
            }
        };
        let graph_fut = async {
            match last {
                Some(n) => Some(c.probe_status(&format!("{jpath}{n}/stages/tree")).await),
                None => None,
            }
        };
        let stage_fut = async {
            match last {
                Some(n) => Some(c.probe_status(&format!("{jpath}{n}/wfapi/describe")).await),
                None => None,
            }
        };
        let (build_res, replay_res, graph_res, stage_res) =
            tokio::join!(build_fut, replay_fut, graph_fut, stage_fut);
        // The job page draws "Build Now" / "Build with Parameters" only with
        // Job/Build. (`GET {job}/build` can't tell: a parameterized job
        // answers 405 to everyone, checking POST before the permission.)
        perms.build = match build_res {
            Ok(page) if page.text().contains("build?delay=0sec\"") => Proof::Yes,
            Ok(_) => Proof::No,
            Err(_) => Proof::Unknown,
        };
        if let Some(res) = replay_res {
            perms.replay = match res {
                Ok(f) if f.can_replay => Proof::Yes,
                Ok(_) | Err(JenkinsError::NotFound(_)) | Err(JenkinsError::Permission(_)) => {
                    Proof::No
                }
                Err(_) => Proof::Unknown,
            };
        }
        if let Some(Ok(s)) = graph_res {
            plugins.graph_view = presence(s);
        }
        if let Some(Ok(s)) = stage_res {
            plugins.stage_view = presence(s);
        }
        if plugins.graph_view == Proof::Yes {
            crate::builds::remember_stage_source(
                c.base().as_str(),
                crate::builds::StageSource::GraphView,
            );
        } else if plugins.graph_view == Proof::No && plugins.stage_view == Proof::Yes {
            crate::builds::remember_stage_source(
                c.base().as_str(),
                crate::builds::StageSource::StageView,
            );
        }
    }
    let who = user
        .as_ref()
        .map_or(c.username(), |u| u.id.as_str())
        .to_string();
    let can: Vec<&str> = [
        ("read", perms.read),
        ("build", perms.build),
        ("replay", perms.replay),
        ("administer", perms.administer),
    ]
    .iter()
    .filter(|(_, p)| *p == Proof::Yes)
    .map(|(n, _)| *n)
    .collect();
    JenkinsTestResp {
        ok: true,
        latency_ms,
        message: format!(
            "Connected to Jenkins {} as {who}. It may: {}.",
            version.as_deref().unwrap_or("(version hidden)"),
            can.join(", ")
        ),
        problem: None,
        version,
        user,
        permissions: perms,
        plugins,
        probe_job: probe.map(|(j, _)| j),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_follow_the_transport_and_private_rules() {
        assert_eq!(
            check_target("https://ci.example.com/jenkins", false).unwrap(),
            "https://ci.example.com/jenkins/"
        );
        // Loopback needs the opt-in; plain http on a LAN is refused (token in clear).
        assert!(check_target("http://127.0.0.1:18080", false).is_err());
        assert!(check_target("http://127.0.0.1:18080", true).is_ok());
        let e = check_target("http://10.0.0.5:8080", true).unwrap_err();
        assert!(e.to_string().contains("https address"), "{e}");
        assert!(check_target("http://169.254.169.254/", true).is_err());
    }

    #[test]
    fn the_token_never_serializes() {
        let c = JenkinsController {
            id: "c1".into(),
            workspace_id: None,
            name: "ci".into(),
            url: "https://ci/".into(),
            username: "u".into(),
            has_token: true,
            environment: Environment::Prod,
            color: None,
            allow_private: false,
            version_pattern: None,
            prod_pattern: "prod".into(),
            created_by: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            secret_ref: Some("jenkins-c1".into()),
        };
        let v = serde_json::to_value(&c).unwrap();
        assert!(v.get("secret_ref").is_none());
        assert_eq!(v["environment"], "prod");
        assert_eq!(v["has_token"], true);
    }
}
