//! `/gha/*` REST router (contract: `docs/contracts/api.md` "GitHub Actions").
//!
//! Page-level authorization is [`route_capability`], which the server's
//! policy table applies as `Feature::Ci`; connection writes are also
//! person-only there. Every action that sends something refuses an agent
//! session's credential here ([`AGENT_REFUSED`]): an agent acts only through
//! the governed `otto.gha_action`, replayed as the person once approved.
//! Writes are audited as `gha.*`. The log handlers in
//! [`otto_jenkins::joblog::routes`] use [`crate::log`] as their source.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use futures_util::future::join_all;
use otto_core::auth::AuthUser;
use otto_core::domain::{Capability, User};
use otto_core::redact::redact_data_text;
use otto_core::{Error, Id, Result};
use otto_jenkins::http::ApiResult;
use otto_state::{AuditRepo, NewAuditEntry};
use reqwest::Method;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::client::Gh;
use crate::conns::{self, CreateConnectionReq, GhaConnection, GhaPin, PatchConnectionReq};
use crate::runs::{self, Job, RunSummary};
use crate::GhaCtx;

/// The refusal for an action an agent session's credential asked for.
pub const AGENT_REFUSED: &str = "an agent session's credential cannot act on GitHub Actions — a \
     person signed in to Otto must confirm it, or approve the agent's otto.gha_action call";

type Ctx = State<Arc<dyn GhaCtx>>;
type Who = Extension<AuthUser>;

/// The `Feature::Ci` capability a `/gha/*` route template needs (`p`
/// without `/api/v1`), `None` for any other path. View = reads and pins;
/// Edit = the actions, saves and connection writes; Admin = clearing the log cache.
pub fn route_capability(p: &str, get: bool) -> Option<Capability> {
    if p == "/gha/log-cache" {
        return Some(if get {
            Capability::View
        } else {
            Capability::Admin
        });
    }
    if p == "/gha/connections" || p == "/gha/connections/{id}" {
        return Some(if get {
            Capability::View
        } else {
            Capability::Edit
        });
    }
    let rest = p.strip_prefix("/gha/connections/{id}/")?;
    Some(if get || rest == "pins" {
        Capability::View
    } else {
        Capability::Edit
    })
}

/// REST routes; the server nests this under `/api/v1` and supplies the state.
pub fn api_router(ctx: Arc<dyn GhaCtx>) -> Router {
    use otto_jenkins::joblog::routes::{
        agent_outline, block, blocks, cache_clear, cache_usage, download, download_save, filter,
        lines, outline, search,
    };
    type L = dyn GhaCtx;
    Router::new()
        .route(
            "/gha/connections",
            get(list_connections).post(create_connection),
        )
        .route(
            "/gha/connections/{id}",
            get(get_connection)
                .patch(update_connection)
                .delete(delete_connection),
        )
        .route("/gha/connections/{id}/status", get(status))
        .route("/gha/connections/{id}/workflows", get(workflows))
        .route("/gha/connections/{id}/runs", get(list_runs))
        .route("/gha/connections/{id}/run", get(run))
        .route(
            "/gha/connections/{id}/diagnose",
            get(crate::diagnose::handler),
        )
        .route(
            "/gha/connections/{id}/run/analysis",
            get(crate::analysis::analysis_handler),
        )
        .route(
            "/gha/connections/{id}/run/provenance",
            get(crate::analysis::provenance_handler),
        )
        .route("/gha/connections/{id}/run/annotations", get(annotations))
        .route("/gha/connections/{id}/run/artifacts", get(artifacts))
        .route("/gha/connections/{id}/run/changes", get(changes))
        .route("/gha/connections/{id}/artifact", get(artifact))
        .route("/gha/connections/{id}/artifact/save", post(artifact_save))
        .route("/gha/connections/{id}/history", get(history))
        .route("/gha/connections/{id}/dispatch-form", get(dispatch_form))
        .route("/gha/connections/{id}/pins", get(list_pins).put(put_pin))
        .route("/gha/connections/{id}/action", post(action))
        // The Jenkins log engine over GitHub's job logs (`log.rs`).
        .route("/gha/connections/{id}/log/outline", get(outline::<L>))
        .route("/gha/connections/{id}/log/blocks", get(blocks::<L>))
        .route("/gha/connections/{id}/log/block", get(block::<L>))
        .route("/gha/connections/{id}/log/lines", get(lines::<L>))
        .route("/gha/connections/{id}/log/search", get(search::<L>))
        .route("/gha/connections/{id}/log/filter", get(filter::<L>))
        .route("/gha/connections/{id}/log/download", get(download::<L>))
        .route(
            "/gha/connections/{id}/log/download/save",
            post(download_save::<L>),
        )
        .route(
            "/gha/connections/{id}/log/agent-outline",
            get(agent_outline::<L>),
        )
        .route(
            "/gha/log-cache",
            get(cache_usage::<L>).delete(cache_clear::<L>),
        )
        .with_state(ctx)
}

/// Audit a write; a failed audit insert is logged, never fatal.
async fn audit(ctx: &dyn GhaCtx, user: &User, action: &str, target: &Id, detail: Value) {
    if let Err(e) = AuditRepo::new(ctx.pool())
        .insert(NewAuditEntry {
            user_id: Some(user.id.clone()),
            action: format!("gha.{action}"),
            target: Some(target.clone()),
            detail: Some(detail),
            ip: None,
        })
        .await
    {
        tracing::warn!("gha audit ({action}): {e}");
    }
}

fn conn_detail(c: &GhaConnection) -> Value {
    json!({ "name": c.name, "account_id": c.account_id, "repos": c.repos, "prod_pattern": c.prod_pattern })
}

/// Connection writes are a person's (an agent credential: 403).
fn person() -> Result<()> {
    if otto_core::auth::request_is_agent() {
        return Err(Error::Forbidden(AGENT_REFUSED.into()));
    }
    Ok(())
}

async fn list_connections(
    State(ctx): Ctx,
    Extension(AuthUser(user)): Who,
) -> ApiResult<Json<Vec<GhaConnection>>> {
    Ok(Json(conns::list(&ctx.pool(), &user.id).await?))
}

async fn create_connection(
    State(ctx): Ctx,
    Extension(AuthUser(user)): Who,
    Json(req): Json<CreateConnectionReq>,
) -> ApiResult<(StatusCode, Json<GhaConnection>)> {
    person()?;
    let c = conns::create(&ctx.pool(), &user.id, req).await?;
    audit(
        ctx.as_ref(),
        &user,
        "connection_create",
        &c.id,
        conn_detail(&c),
    )
    .await;
    Ok((StatusCode::CREATED, Json(c)))
}

async fn get_connection(
    State(ctx): Ctx,
    Extension(AuthUser(user)): Who,
    Path(id): Path<Id>,
) -> ApiResult<Json<GhaConnection>> {
    Ok(Json(conns::get(&ctx.pool(), &user.id, &id).await?))
}

async fn update_connection(
    State(ctx): Ctx,
    Extension(AuthUser(user)): Who,
    Path(id): Path<Id>,
    Json(req): Json<PatchConnectionReq>,
) -> ApiResult<Json<GhaConnection>> {
    person()?;
    let c = conns::update(&ctx.pool(), &user.id, &id, req).await?;
    audit(
        ctx.as_ref(),
        &user,
        "connection_update",
        &id,
        conn_detail(&c),
    )
    .await;
    Ok(Json(c))
}

async fn delete_connection(
    State(ctx): Ctx,
    Extension(AuthUser(user)): Who,
    Path(id): Path<Id>,
) -> ApiResult<StatusCode> {
    person()?;
    let c = conns::get(&ctx.pool(), &user.id, &id).await?;
    conns::delete(&ctx.pool(), &user.id, &id).await?;
    audit(
        ctx.as_ref(),
        &user,
        "connection_delete",
        &id,
        conn_detail(&c),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// Every read's optional query.
#[derive(Debug, Default, Deserialize)]
pub struct Q {
    repo: Option<String>,
    workflow_id: Option<i64>,
    run_id: Option<i64>,
    attempt: Option<i64>,
    artifact_id: Option<i64>,
    branch: Option<String>,
    actor: Option<String>,
    event: Option<String>,
    status: Option<String>,
    q: Option<String>,
    page: Option<u32>,
    per_page: Option<u32>,
    limit: Option<usize>,
    #[serde(rename = "ref")]
    git_ref: Option<String>,
}

impl Q {
    fn need<T: Copy>(v: Option<T>, name: &str) -> Result<T> {
        v.ok_or_else(|| Error::Invalid(format!("{name} is required.")))
    }
}

/// The caller's connection, a client, and the asked repository (one it shows).
pub(crate) async fn open_repo(
    ctx: &dyn GhaCtx,
    user: &User,
    id: &Id,
    repo: Option<&str>,
) -> Result<(GhaConnection, Gh, String)> {
    let (c, gh) = conns::open(ctx, &user.id, id).await?;
    let repo = conns::repo_of(&c, repo.unwrap_or(""))?.to_string();
    Ok((c, gh, repo))
}

async fn open(
    ctx: &dyn GhaCtx,
    user: &User,
    id: &Id,
    q: &Q,
) -> Result<(GhaConnection, Gh, String)> {
    open_repo(ctx, user, id, q.repo.as_deref()).await
}

fn arr<'a>(v: &'a Value, k: &str) -> &'a [Value] {
    v.get(k)
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice)
}

/// Lists with no paging controls in the UI. Fetch each advertised page,
/// keeping first-seen order when a new item shifts a page boundary.
pub(crate) async fn collection(gh: &Gh, path: &str, field: &str) -> Result<Vec<Value>> {
    let mut rows = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for page in 1..=20 {
        let mut query = vec![("per_page", "100".into())];
        if page > 1 {
            query.push(("page", page.to_string()));
        }
        let v = gh.get(path, &query).await?;
        let batch = arr(&v, field);
        rows.extend(
            batch
                .iter()
                .filter(|row| {
                    row.get("id")
                        .and_then(Value::as_u64)
                        .is_none_or(|id| seen.insert(id))
                })
                .cloned(),
        );
        if batch.len() < 100 || v["total_count"].as_u64().is_some_and(|n| n <= page * 100) {
            return Ok(rows);
        }
    }
    Err(Error::Upstream(format!(
        "Too many {field} to list completely. Open the repository on GitHub."
    )))
}

fn opt(v: &Option<String>) -> String {
    v.clone().unwrap_or_default()
}

async fn status(
    State(ctx): Ctx,
    Extension(AuthUser(user)): Who,
    Path(id): Path<Id>,
) -> ApiResult<Json<Value>> {
    let (c, gh) = conns::open(ctx.as_ref(), &user.id, &id).await?;
    let reads = c.repos.iter().map(|r| {
        let gh = gh.clone();
        async move {
            let v = gh
                .get(
                    &format!("repos/{r}/actions/runs"),
                    &[("per_page", "30".into())],
                )
                .await;
            (r, v)
        }
    });
    let repos: Vec<Value> = join_all(reads)
        .await
        .into_iter()
        .map(|(r, v)| match v {
            Ok(v) => {
                let rows = runs::run_rows(r, &v);
                let mut waiting = Vec::new();
                let mut running = Vec::new();
                let mut recent = Vec::new();
                for row in &rows {
                    if row.status == "waiting" {
                        if waiting.len() < 30 {
                            waiting.push(row);
                        }
                    } else if row.status == "completed" {
                        if recent.len() < 10 {
                            recent.push(row);
                        }
                    } else if running.len() < 30 {
                        running.push(row);
                    }
                }
                json!({
                    "repo": r,
                    "waiting": waiting,
                    "running": running,
                    "recent": recent,
                })
            }
            Err(e) => {
                if matches!(e, Error::Internal(_)) {
                    tracing::error!(repo = %r, error = %e, "gha status internal error");
                }
                json!({ "repo": r, "waiting": [], "running": [], "recent": [], "error": e.public_message() })
            }
        })
        .collect();
    Ok(Json(json!({ "repos": repos, "rate": gh.rate() })))
}

async fn workflows(
    State(ctx): Ctx,
    Extension(AuthUser(user)): Who,
    Path(id): Path<Id>,
    Query(q): Query<Q>,
) -> ApiResult<Json<Vec<runs::Workflow>>> {
    let (_, gh, repo) = open(ctx.as_ref(), &user, &id, &q).await?;
    let v = collection(&gh, &format!("repos/{repo}/actions/workflows"), "workflows").await?;
    let mut rows: Vec<runs::Workflow> = v.iter().map(runs::workflow).collect();
    rows.sort_by_cached_key(|w| w.name.to_lowercase());
    Ok(Json(rows))
}

pub(crate) fn runs_path(repo: &str, workflow: Option<i64>) -> String {
    match workflow {
        Some(w) => format!("repos/{repo}/actions/workflows/{w}/runs"),
        None => format!("repos/{repo}/actions/runs"),
    }
}

async fn list_runs(
    State(ctx): Ctx,
    Extension(AuthUser(user)): Who,
    Path(id): Path<Id>,
    Query(q): Query<Q>,
) -> ApiResult<Json<Value>> {
    let (_, gh, repo) = open(ctx.as_ref(), &user, &id, &q).await?;
    let per = q.per_page.unwrap_or(30).clamp(1, 100);
    let page = q.page.unwrap_or(1).max(1);
    let v = gh
        .get(
            &runs_path(&repo, q.workflow_id),
            &[
                ("branch", opt(&q.branch)),
                ("actor", opt(&q.actor)),
                ("event", opt(&q.event)),
                ("status", opt(&q.status)),
                ("per_page", per.to_string()),
                ("page", page.to_string()),
            ],
        )
        .await?;
    let total = v
        .get("total_count")
        .and_then(Value::as_u64)
        .unwrap_or_default();
    let mut out = json!({ "runs": runs::run_rows(&repo, &v), "total": total, "page": page, "rate": gh.rate() });
    if u64::from(page) * u64::from(per) < total && page < u32::MAX {
        out["next_page"] = (page + 1).into();
    }
    Ok(Json(out))
}

/// The jobs of one attempt (all pages, ≤ 500 jobs).
pub(crate) async fn jobs_of(gh: &Gh, repo: &str, run_id: i64, attempt: i64) -> Result<Vec<Job>> {
    let mut jobs = Vec::new();
    for page in 1..=5 {
        let v = gh
            .get(
                &format!("repos/{repo}/actions/runs/{run_id}/attempts/{attempt}/jobs"),
                &[("per_page", "100".into()), ("page", page.to_string())],
            )
            .await?;
        let got = arr(&v, "jobs");
        jobs.extend(got.iter().map(runs::job));
        let total = v
            .get("total_count")
            .and_then(Value::as_u64)
            .unwrap_or_default();
        if got.len() < 100 || jobs.len() as u64 >= total {
            break;
        }
    }
    Ok(jobs)
}

/// A file of the repository at `git_ref`, as text.
async fn file_at(
    gh: &Gh,
    repo: &str,
    path: &str,
    git_ref: &str,
) -> std::result::Result<String, String> {
    use base64::Engine;
    let path = path.split('@').next().unwrap_or(path);
    let v = gh
        .get(
            &format!("repos/{repo}/contents/{path}"),
            &[("ref", git_ref.into())],
        )
        .await
        .map_err(|e| {
            if matches!(e, Error::Internal(_)) {
                tracing::error!(repo = %repo, path = %path, git_ref = %git_ref, error = %e, "gha file_at internal error");
            }
            format!("Couldn't read {path} at {git_ref}: {}", e.public_message())
        })?;
    let raw_b64 = v.get("content").and_then(Value::as_str).unwrap_or_default();
    let mut b64 = Vec::with_capacity(raw_b64.len());
    for &b in raw_b64.as_bytes() {
        if !b.is_ascii_whitespace() {
            b64.push(b);
        }
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(&b64)
        .map_err(|e| format!("{path} came back unreadable ({e})."))?;
    String::from_utf8(bytes).map_err(|_| format!("{path} is not text."))
}

/// Workflow files by (connection, repo, path, commit): a commit's file never
/// changes, so a live run's 5 s refresh reads it from GitHub once. Small and
/// bounded (emptied when full).
static FILES: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Mutex::default);
const FILES_MAX: usize = 64;

pub(crate) async fn file_at_commit(
    gh: &Gh,
    conn: &Id,
    repo: &str,
    path: &str,
    sha: &str,
) -> std::result::Result<String, String> {
    let key = format!("{conn}\n{repo}\n{path}\n{sha}");
    let files = || FILES.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(f) = files().get(&key) {
        return Ok(f.clone());
    }
    let f = file_at(gh, repo, path, sha).await?;
    let mut m = files();
    if m.len() >= FILES_MAX && !m.contains_key(&key) {
        let evict_n = (FILES_MAX / 8).max(1);
        let doomed: Vec<_> = m.keys().take(evict_n).cloned().collect();
        for k in doomed {
            m.remove(&k);
        }
    }
    m.insert(key, f.clone());
    Ok(f)
}

pub(crate) fn resolve_run_attempt(latest: &Value, requested: Option<i64>) -> (i64, i64) {
    let attempts = latest
        .get("run_attempt")
        .and_then(Value::as_i64)
        .unwrap_or(1)
        .max(1);
    let attempt = requested.unwrap_or(attempts).clamp(1, attempts);
    (attempts, attempt)
}

async fn run(
    State(ctx): Ctx,
    Extension(AuthUser(user)): Who,
    Path(id): Path<Id>,
    Query(q): Query<Q>,
) -> ApiResult<Json<Value>> {
    let (c, gh, repo) = open(ctx.as_ref(), &user, &id, &q).await?;
    let run_id = Q::need(q.run_id, "run_id")?;
    let latest = gh
        .get(&format!("repos/{repo}/actions/runs/{run_id}"), &[])
        .await?;
    let (attempts, attempt) = resolve_run_attempt(&latest, q.attempt);
    let shown = if attempt == attempts {
        latest.clone()
    } else {
        gh.get(
            &format!("repos/{repo}/actions/runs/{run_id}/attempts/{attempt}"),
            &[],
        )
        .await?
    };
    let r = runs::run(&repo, &shown, attempts);
    let mut jobs = jobs_of(&gh, &repo, run_id, attempt).await?;
    let pending =
        if latest.get("status").and_then(Value::as_str) == Some("waiting") && attempt == attempts {
            let v = gh
                .get(
                    &format!("repos/{repo}/actions/runs/{run_id}/pending_deployments"),
                    &[],
                )
                .await?;
            runs::pending(&v, &c.prod_pattern)
        } else {
            Vec::new()
        };
    let file = file_at_commit(&gh, &c.id, &repo, &r.path, &r.summary.head_sha).await;
    let graph = runs::graph(
        file.as_deref().map_err(Clone::clone),
        &mut jobs,
        r.summary.status == "completed",
    );
    Ok(Json(
        json!({ "run": r, "jobs": jobs, "pending": pending, "graph": graph, "rate": gh.rate() }),
    ))
}

async fn annotations(
    State(ctx): Ctx,
    Extension(AuthUser(user)): Who,
    Path(id): Path<Id>,
    Query(q): Query<Q>,
) -> ApiResult<Json<Value>> {
    const JOBS_MAX: usize = 30;
    let (_, gh, repo) = open(ctx.as_ref(), &user, &id, &q).await?;
    let run_id = Q::need(q.run_id, "run_id")?;
    let attempt = match q.attempt {
        Some(a) => a,
        None => gh
            .get(&format!("repos/{repo}/actions/runs/{run_id}"), &[])
            .await?
            .get("run_attempt")
            .and_then(Value::as_i64)
            .unwrap_or(1),
    };
    let jobs: Vec<Job> = jobs_of(&gh, &repo, run_id, attempt)
        .await?
        .into_iter()
        .filter(|j| j.status == "completed")
        .collect();
    const MAX_NOTES: usize = 50;
    let mut truncated = jobs.len() > JOBS_MAX;
    let reads = jobs.iter().take(JOBS_MAX).map(|j| {
        let (gh, repo) = (gh.clone(), repo.clone());
        async move {
            let v = gh
                .get(
                    &format!("repos/{repo}/check-runs/{}/annotations", j.id),
                    &[("per_page", (MAX_NOTES + 1).to_string())],
                )
                .await;
            (j, v)
        }
    });
    let clean = |s: &str| redact_data_text(s).value;
    let mut out: Vec<Value> = Vec::new();
    for (j, v) in join_all(reads).await {
        let Ok(v) = v else {
            truncated = true;
            continue;
        };
        let notes = v.as_array().map_or(&[][..], Vec::as_slice);
        truncated |= notes.len() > MAX_NOTES;
        for a in notes.iter().take(MAX_NOTES) {
            let s = |k: &str| a.get(k).and_then(Value::as_str).unwrap_or_default();
            let mut row = json!({
                "job_id": j.id, "job_name": j.name, "level": s("annotation_level"),
                "message": clean(s("message")), "path": s("path"),
                "start_line": a.get("start_line").and_then(Value::as_i64).unwrap_or_default(),
                "end_line": a.get("end_line").and_then(Value::as_i64).unwrap_or_default(),
            });
            if !s("title").is_empty() {
                row["title"] = clean(s("title")).into();
            }
            if !s("raw_details").is_empty() {
                row["raw_details"] = clean(s("raw_details")).into();
            }
            out.push(row);
        }
    }
    let rank = |a: &Value| match a["level"].as_str() {
        Some("failure") => 0,
        Some("warning") => 1,
        _ => 2,
    };
    out.sort_by_key(rank);
    Ok(Json(json!({ "annotations": out, "truncated": truncated })))
}

async fn artifacts(
    State(ctx): Ctx,
    Extension(AuthUser(user)): Who,
    Path(id): Path<Id>,
    Query(q): Query<Q>,
) -> ApiResult<Json<Value>> {
    let (_, gh, repo) = open(ctx.as_ref(), &user, &id, &q).await?;
    let run_id = Q::need(q.run_id, "run_id")?;
    let v = collection(
        &gh,
        &format!("repos/{repo}/actions/runs/{run_id}/artifacts"),
        "artifacts",
    )
    .await?;
    let rows: Vec<Value> = v
        .iter()
        .map(|a| {
            let mut row = json!({
                "id": a["id"], "name": a["name"], "size_in_bytes": a["size_in_bytes"],
                "expired": a.get("expired").and_then(Value::as_bool).unwrap_or(false),
            });
            for k in ["created_at", "expires_at", "digest"] {
                if let Some(x) = a.get(k).filter(|x| x.is_string()) {
                    row[k] = x.clone();
                }
            }
            row
        })
        .collect();
    Ok(Json(json!({ "artifacts": rows })))
}

/// The artefact's zip, streamed from GitHub's storage, and its file name.
async fn artifact_body(ctx: &dyn GhaCtx, user: &User, id: &Id, q: &Q) -> Result<(String, Body)> {
    let (_, gh, repo) = open(ctx, user, id, q).await?;
    let aid = Q::need(q.artifact_id, "artifact_id")?;
    let meta = gh
        .get(&format!("repos/{repo}/actions/artifacts/{aid}"), &[])
        .await?;
    let name = meta
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("artifact")
        .to_string();
    if meta.get("expired").and_then(Value::as_bool) == Some(true) {
        return Err(Error::Conflict(format!(
            "The artefact \"{name}\" has expired on GitHub."
        )));
    }
    let resp = gh
        .download(&format!("repos/{repo}/actions/artifacts/{aid}/zip"))
        .await?;
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    Ok((
        format!("{safe}.zip"),
        Body::from_stream(resp.bytes_stream()),
    ))
}

async fn artifact(
    State(ctx): Ctx,
    Extension(AuthUser(user)): Who,
    Path(id): Path<Id>,
    Query(q): Query<Q>,
) -> ApiResult<Response> {
    let (name, body) = artifact_body(ctx.as_ref(), &user, &id, &q).await?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/zip".to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{name}\""),
            ),
            (header::CACHE_CONTROL, "no-store".to_string()),
        ],
        body,
    )
        .into_response())
}

async fn artifact_save(
    State(ctx): Ctx,
    Extension(AuthUser(user)): Who,
    Path(id): Path<Id>,
    Query(q): Query<Q>,
) -> ApiResult<Json<otto_jenkins::save::Saved>> {
    otto_jenkins::save::person_only()?;
    let dir = ctx
        .downloads_dir()
        .ok_or_else(|| Error::Invalid("Otto can't find your Downloads folder.".into()))?;
    let (name, body) = artifact_body(ctx.as_ref(), &user, &id, &q).await?;
    Ok(Json(
        otto_jenkins::save::to_dir(&dir, &name, body.into_data_stream()).await?,
    ))
}

async fn changes(
    State(ctx): Ctx,
    Extension(AuthUser(user)): Who,
    Path(id): Path<Id>,
    Query(q): Query<Q>,
) -> ApiResult<Json<Value>> {
    const MAX: usize = 50;
    let (_, gh, repo) = open(ctx.as_ref(), &user, &id, &q).await?;
    let run_id = Q::need(q.run_id, "run_id")?;
    let r = runs::run(
        &repo,
        &gh.get(&format!("repos/{repo}/actions/runs/{run_id}"), &[])
            .await?,
        1,
    );
    let head = r.summary.head_sha.clone();
    let prev = match &r.summary.head_branch {
        Some(b) => {
            let v = gh
                .get(
                    &runs_path(&repo, Some(r.summary.workflow_id)),
                    &[("branch", b.clone()), ("per_page", "30".into())],
                )
                .await?;
            runs::run_rows(&repo, &v)
                .into_iter()
                .find(|x| x.run_number < r.summary.run_number)
                .map(|x| x.head_sha)
        }
        None => None,
    };
    let commit = |sha: &str, c: &Value| {
        json!({
            "sha": sha,
            "message": c.get("message").and_then(Value::as_str).unwrap_or_default(),
            "author": c.get("author").and_then(|a| a.get("name")),
            "date": c.get("author").and_then(|a| a.get("date")).or_else(|| c.get("timestamp")),
            "html_url": format!("https://github.com/{repo}/commit/{sha}"),
        })
    };
    let Some(base) = prev else {
        let commits: Vec<Value> = r
            .head_commit
            .iter()
            .map(|c| commit(&c.id, &json!({ "message": c.message, "author": { "name": c.author }, "timestamp": c.timestamp })))
            .collect();
        return Ok(Json(
            json!({ "head_sha": head, "commits": commits, "truncated": false }),
        ));
    };
    if base == head {
        return Ok(Json(
            json!({"head_sha":head,"base_sha":base,"commits":[],"truncated":false}),
        ));
    }
    let v = gh
        .get(&format!("repos/{repo}/compare/{base}...{head}"), &[])
        .await?;
    let all = arr(&v, "commits");
    let commits: Vec<Value> = all
        .iter()
        .rev()
        .take(MAX)
        .map(|c| {
            commit(
                c.get("sha").and_then(Value::as_str).unwrap_or_default(),
                c.get("commit").unwrap_or(&Value::Null),
            )
        })
        .collect();
    let total = v
        .get("total_commits")
        .and_then(Value::as_u64)
        .unwrap_or(all.len() as u64);
    Ok(Json(json!({
        "head_sha": head, "base_sha": base, "commits": commits,
        "truncated": total as usize > commits.len(), "compare_url": v.get("html_url"),
    })))
}

async fn history(
    State(ctx): Ctx,
    Extension(AuthUser(user)): Who,
    Path(id): Path<Id>,
    Query(q): Query<Q>,
) -> ApiResult<Json<Value>> {
    let (_, gh, repo) = open(ctx.as_ref(), &user, &id, &q).await?;
    let wid = Q::need(q.workflow_id, "workflow_id")?;
    let limit = q.limit.unwrap_or(100).clamp(1, 300);
    let mut all: Vec<RunSummary> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for page in 1..=limit.div_ceil(100) {
        let v = gh
            .get(
                &runs_path(&repo, Some(wid)),
                &[("per_page", "100".into()), ("page", page.to_string())],
            )
            .await?;
        let rows = runs::run_rows(&repo, &v);
        let done = rows.len() < 100;
        all.extend(rows.into_iter().filter(|r| seen.insert(r.id)));
        if done {
            break;
        }
    }
    all.truncate(limit);
    let f = runs::HistoryFilter {
        status: q.status.clone(),
        branch: q.branch.clone(),
        actor: q.actor.clone(),
        event: q.event.clone(),
        q: q.q.clone(),
    };
    let kept: Vec<&RunSummary> = all.iter().filter(|r| f.keeps(r)).collect();
    let stats = runs::stats(&all, &kept);
    // The job that fails most, over the newest 10 failed runs.
    let failed: Vec<&&RunSummary> = kept
        .iter()
        .filter(|r| runs::failed(r.conclusion.as_deref()))
        .take(10)
        .collect();
    let reads = failed
        .iter()
        .map(|r| jobs_of(&gh, &repo, r.id, r.run_attempt));
    let worst = runs::most_failing_job(join_all(reads).await);
    let mut out = json!({ "runs": kept, "total": kept.len(), "scanned": all.len() });
    if let (Value::Object(o), Ok(Value::Object(s))) = (&mut out, serde_json::to_value(&stats)) {
        o.extend(s);
    }
    if let Some((name, failures, of)) = worst {
        out["most_failing_job"] = json!({ "name": name, "failures": failures, "of": of });
    }
    Ok(Json(out))
}

/// A workflow's name, file and dispatch inputs at `git_ref` (default branch).
struct Form {
    name: String,
    git_ref: String,
    default_branch: String,
    path: String,
    parsed: std::result::Result<(bool, Vec<runs::Input>), String>,
}

async fn form_of(gh: &Gh, repo: &str, wid: i64, git_ref: Option<&str>) -> Result<Form> {
    let explicit_ref = git_ref
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .map(str::to_string);
    let wf_path = format!("repos/{repo}/actions/workflows/{wid}");
    let (wf_json, default_branch) = if let Some(ref r) = explicit_ref {
        // Caller already supplied `ref`: skip `GET repos/{repo}` completely.
        (gh.get(&wf_path, &[]).await?, r.clone())
    } else {
        // Overlap workflow metadata + default-branch lookup in 1 RTT instead of 2.
        let repo_path = format!("repos/{repo}");
        let (wf_json, repo_json) =
            tokio::try_join!(gh.get(&wf_path, &[]), gh.get(&repo_path, &[]))?;
        let def = repo_json
            .get("default_branch")
            .and_then(Value::as_str)
            .unwrap_or("main")
            .to_string();
        (wf_json, def)
    };
    let wf = runs::workflow(&wf_json);
    let git_ref = explicit_ref.unwrap_or_else(|| default_branch.clone());
    let parsed = match file_at(gh, repo, &wf.path, &git_ref).await {
        Ok(text) => runs::dispatch_inputs(&text),
        Err(e) => Err(e),
    };
    Ok(Form {
        name: wf.name,
        path: wf.path,
        git_ref,
        default_branch,
        parsed,
    })
}

async fn dispatch_form(
    State(ctx): Ctx,
    Extension(AuthUser(user)): Who,
    Path(id): Path<Id>,
    Query(q): Query<Q>,
) -> ApiResult<Json<Value>> {
    let (_, gh, repo) = open(ctx.as_ref(), &user, &id, &q).await?;
    let wid = Q::need(q.workflow_id, "workflow_id")?;
    let env_path = format!("repos/{repo}/environments");
    let (form_res, env_res) = tokio::join!(
        form_of(&gh, &repo, wid, q.git_ref.as_deref()),
        collection(&gh, &env_path, "environments"),
    );
    let f = form_res?;
    let environments: Vec<Value> = match env_res {
        Ok(v) => v.iter().filter_map(|e| e.get("name").cloned()).collect(),
        Err(_) => Vec::new(),
    };
    let (dispatchable, inputs, error) = match f.parsed {
        Ok((d, i)) => (d, i, None),
        Err(e) => (false, Vec::new(), Some(e)),
    };
    let mut out = json!({
        "workflow_id": wid, "name": f.name, "path": f.path, "ref": f.git_ref,
        "default_branch": f.default_branch, "dispatchable": dispatchable,
        "inputs": inputs, "environments": environments,
    });
    if let Some(e) = error {
        out["error"] = e.into();
    }
    Ok(Json(out))
}

async fn list_pins(
    State(ctx): Ctx,
    Extension(AuthUser(user)): Who,
    Path(id): Path<Id>,
) -> ApiResult<Json<Vec<GhaPin>>> {
    conns::get(&ctx.pool(), &user.id, &id).await?;
    Ok(Json(conns::pins(&ctx.pool(), &user.id, &id).await?))
}

#[derive(Debug, Deserialize)]
struct PinReq {
    repo: String,
    workflow_id: i64,
    pinned: bool,
}

async fn put_pin(
    State(ctx): Ctx,
    Extension(AuthUser(user)): Who,
    Path(id): Path<Id>,
    Json(req): Json<PinReq>,
) -> ApiResult<Json<Vec<GhaPin>>> {
    let c = conns::get(&ctx.pool(), &user.id, &id).await?;
    let repo = conns::repo_of(&c, &req.repo)?.to_string();
    let pin = GhaPin {
        repo,
        workflow_id: req.workflow_id,
    };
    conns::set_pin(&ctx.pool(), &user.id, &id, &pin, req.pinned).await?;
    Ok(Json(conns::pins(&ctx.pool(), &user.id, &id).await?))
}

// ---- actions --------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
pub struct ActionReq {
    pub action: String,
    pub repo: String,
    pub run_id: Option<i64>,
    pub job_id: Option<i64>,
    pub workflow_id: Option<i64>,
    #[serde(rename = "ref")]
    pub git_ref: Option<String>,
    #[serde(default)]
    pub inputs: Map<String, Value>,
    #[serde(default)]
    pub debug: bool,
    pub state: Option<String>,
    pub environment_ids: Option<Vec<i64>>,
    pub comment: Option<String>,
    pub confirm_name: Option<String>,
    #[serde(default)]
    pub dry_run: bool,
}

/// What an action will send, after every check.
struct Plan {
    name: String,
    path: String,
    body: Option<Value>,
    production: bool,
    run_id: Option<i64>,
    workflow_id: Option<i64>,
    environments: Vec<String>,
    what: String,
}

async fn plan(gh: &Gh, c: &GhaConnection, repo: &str, req: &ActionReq) -> Result<Plan> {
    let debug = json!({ "enable_debug_logging": req.debug });
    let get_run = |run_id: i64| async move {
        gh.get(&format!("repos/{repo}/actions/runs/{run_id}"), &[])
            .await
    };
    let mut p = Plan {
        name: String::new(),
        path: String::new(),
        body: None,
        production: false,
        run_id: req.run_id,
        workflow_id: req.workflow_id,
        environments: Vec::new(),
        what: String::new(),
    };
    match req.action.as_str() {
        "dispatch" => {
            let wid = Q::need(req.workflow_id, "workflow_id")?;
            let f = form_of(gh, repo, wid, req.git_ref.as_deref()).await?;
            let (dispatchable, decl) = f.parsed.map_err(Error::Invalid)?;
            if !dispatchable {
                return Err(Error::Invalid(format!(
                    "\"{}\" has no workflow_dispatch trigger at {}: it can't be run by hand.",
                    f.name, f.git_ref
                )));
            }
            let inputs = runs::check_inputs(&decl, &req.inputs)?;
            for d in decl.iter().filter(|d| d.kind == "environment") {
                if let Some(env) = inputs.get(&d.name).and_then(Value::as_str) {
                    if conns::is_prod(&c.prod_pattern, env) {
                        p.production = true;
                        p.environments.push(env.to_string());
                    }
                }
            }
            p.what = format!("run {} on {}", f.name, f.git_ref);
            p.name = f.name;
            p.path = format!("repos/{repo}/actions/workflows/{wid}/dispatches");
            p.body = Some(json!({ "ref": f.git_ref, "inputs": inputs }));
        }
        "rerun" | "rerun_failed" | "cancel" | "review" => {
            let run_id = Q::need(req.run_id, "run_id")?;
            let r = runs::run_summary(repo, &get_run(run_id).await?);
            p.workflow_id = Some(r.workflow_id);
            p.name = r.name.clone();
            let label = format!("{} #{}", r.name, r.run_number);
            match req.action.as_str() {
                "rerun" => {
                    p.path = format!("repos/{repo}/actions/runs/{run_id}/rerun");
                    p.body = Some(debug);
                    p.what = format!("re-run every job of {label}");
                }
                "rerun_failed" => {
                    p.path = format!("repos/{repo}/actions/runs/{run_id}/rerun-failed-jobs");
                    p.body = Some(debug);
                    p.what = format!("re-run the failed jobs of {label}");
                }
                "cancel" => {
                    if r.status == "completed" {
                        return Err(Error::Conflict(format!(
                            "{label} already finished ({}): nothing was cancelled.",
                            r.conclusion.as_deref().unwrap_or("completed")
                        )));
                    }
                    p.path = format!("repos/{repo}/actions/runs/{run_id}/cancel");
                    p.what = format!("cancel {label}");
                }
                _ => {
                    let state = req.state.as_deref().unwrap_or("");
                    if state != "approved" && state != "rejected" {
                        return Err(Error::Invalid("state is approved or rejected.".into()));
                    }
                    let v = gh.get(&format!("repos/{repo}/actions/runs/{run_id}/pending_deployments"), &[]).await?;
                    let pending = runs::pending(&v, &c.prod_pattern);
                    let ids: Vec<i64> = match &req.environment_ids {
                        Some(ids) if !ids.is_empty() => ids.clone(),
                        _ => pending.iter().filter(|x| x.current_user_can_approve).map(|x| x.environment.id).collect(),
                    };
                    if ids.is_empty() {
                        return Err(Error::Conflict(format!(
                            "Nothing of {label} waits for a review you can give any more."
                        )));
                    }
                    for i in &ids {
                        let Some(x) = pending.iter().find(|x| x.environment.id == *i) else {
                            return Err(Error::Conflict(format!(
                                "Environment {i} no longer waits for a review on {label}."
                            )));
                        };
                        p.production |= x.production;
                        p.environments.push(x.environment.name.clone());
                    }
                    p.what = format!(
                        "{} the deployment of {label} to {}",
                        if state == "approved" { "approve" } else { "reject" },
                        p.environments.join(", ")
                    );
                    p.path = format!("repos/{repo}/actions/runs/{run_id}/pending_deployments");
                    p.body = Some(json!({ "environment_ids": ids, "state": state, "comment": req.comment.clone().unwrap_or_default() }));
                }
            }
        }
        "rerun_job" => {
            let job_id = Q::need(req.job_id, "job_id")?;
            let j = gh.get(&format!("repos/{repo}/actions/jobs/{job_id}"), &[]).await?;
            let run_id = j.get("run_id").and_then(Value::as_i64).unwrap_or_default();
            let r = runs::run_summary(repo, &get_run(run_id).await?);
            p.run_id = Some(run_id);
            p.workflow_id = Some(r.workflow_id);
            p.what = format!(
                "re-run the job {} of {} #{}",
                j.get("name").and_then(Value::as_str).unwrap_or_default(),
                r.name,
                r.run_number
            );
            p.name = r.name;
            p.path = format!("repos/{repo}/actions/jobs/{job_id}/rerun");
            p.body = Some(debug);
        }
        other => {
            return Err(Error::Invalid(format!(
                "Unknown action \"{other}\": dispatch, rerun, rerun_failed, rerun_job, cancel or review."
            )))
        }
    }
    Ok(p)
}

async fn action(
    State(ctx): Ctx,
    Extension(AuthUser(user)): Who,
    Path(id): Path<Id>,
    Json(req): Json<ActionReq>,
) -> ApiResult<Json<Value>> {
    if !req.dry_run {
        person()?;
    }
    let (c, gh) = conns::open(ctx.as_ref(), &user.id, &id).await?;
    let repo = conns::repo_of(&c, &req.repo)?.to_string();
    let p = plan(&gh, &c, &repo, &req).await?;
    let plan_v = json!({ "method": "POST", "path": format!("/{}", p.path), "body": p.body });
    let mut out = json!({
        "action": req.action, "repo": repo, "production": p.production,
        "plan": plan_v, "environments": p.environments,
    });
    for (k, v) in [("run_id", p.run_id), ("workflow_id", p.workflow_id)] {
        if let Some(v) = v {
            out[k] = v.into();
        }
    }
    if req.dry_run {
        out["sent"] = false.into();
        out["message"] = format!("Nothing was sent. Otto would {} in {repo}.", p.what).into();
        return Ok(Json(out));
    }
    if req.confirm_name.as_deref().map(str::trim) != Some(p.name.as_str()) {
        return Err(Error::Invalid(format!(
            "To {}, confirm with the workflow's name, \"{}\"{}.",
            p.what,
            p.name,
            if p.production { " (production)" } else { "" }
        ))
        .into());
    }
    let (_, body) = gh.send(Method::POST, &p.path, p.body.as_ref()).await?;
    if let Some(r) = body.get("workflow_run_id").and_then(Value::as_i64) {
        out["run_id"] = r.into();
    }
    let mut detail =
        json!({ "connection": c.name, "repo": repo, "what": p.what, "production": p.production });
    if let Some(Value::Object(b)) = &p.body {
        let mut sent = b.clone();
        if let Some(Value::Object(inputs)) = sent.get_mut("inputs") {
            for v in inputs.values_mut() {
                *v = redact_data_text(v.as_str().unwrap_or_default())
                    .value
                    .into();
            }
        }
        detail["sent"] = Value::Object(sent);
    }
    for (k, v) in [
        ("run_id", &out["run_id"]),
        ("workflow_id", &out["workflow_id"]),
    ] {
        detail[k] = v.clone();
    }
    let verb = if req.action == "review" {
        "review"
    } else {
        req.action.as_str()
    };
    audit(ctx.as_ref(), &user, verb, &id, detail).await;
    out["sent"] = true.into();
    out["message"] = format!("Done: {} in {repo}.", p.what).into();
    Ok(Json(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_run_attempt_handles_zero_and_negative_without_panic() {
        assert_eq!(
            resolve_run_attempt(&json!({"run_attempt": 0}), None),
            (1, 1)
        );
        assert_eq!(
            resolve_run_attempt(&json!({"run_attempt": -1}), Some(2)),
            (1, 1)
        );
        assert_eq!(
            resolve_run_attempt(&json!({"run_attempt": 3}), Some(0)),
            (3, 1)
        );
        assert_eq!(
            resolve_run_attempt(&json!({"run_attempt": 3}), Some(9)),
            (3, 3)
        );
    }
}
