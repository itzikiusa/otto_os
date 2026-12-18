//! The log engine's routes (contract: `docs/contracts/api.md` "Jenkins log
//! engine"). All reads (`ci:View`) except clearing the cache (`ci:Admin`).
//! Each build read first continues the download (bounded, [`cache::sync`]),
//! then answers over what is cached; file scans run off the async runtime.

use std::collections::BTreeMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use otto_core::auth::AuthUser;
use otto_core::domain::User;
use otto_core::redact::redact_data_text;
use otto_core::{Error, Id};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::detect::{self, Part};
use super::parse::{level, split_ts, strip_ansi, Level};
use super::read::{self, Filter, Line};
use super::{cache, Block, Kind, Outline, Pos, Stage};
use crate::client::Reading;
use crate::controllers;
use crate::http::ApiResult;
use crate::JenkinsCtx;

/// A block over these is plain windowed text unless formatting is forced.
pub const FORMAT_MAX_BYTES: u64 = 2 * 1024 * 1024;
pub const FORMAT_MAX_LINES: u32 = 20_000;
/// The caps of a forced format.
pub const FORCE_MAX_BYTES: u64 = 16 * 1024 * 1024;
pub const FORCE_MAX_LINES: u32 = 200_000;
/// Time the detectors get for one body (forced: longer).
const FORMAT_TIME: Duration = Duration::from_millis(300);
const FORCE_TIME: Duration = Duration::from_secs(2);
/// Lines one window carries at most.
const WINDOW_MAX: u32 = 2_000;

/// The log engine's routes for Jenkins. Another provider (GitHub Actions)
/// mounts the same `pub` handlers over its own [`LogSource`]; the paths stay
/// literals so the route inventory and policy tests see them.
pub fn router() -> Router<Arc<dyn JenkinsCtx>> {
    Router::new()
        .route(
            "/jenkins/controllers/{id}/log/outline",
            get(outline::<dyn JenkinsCtx>),
        )
        .route(
            "/jenkins/controllers/{id}/log/blocks",
            get(blocks::<dyn JenkinsCtx>),
        )
        .route(
            "/jenkins/controllers/{id}/log/block",
            get(block::<dyn JenkinsCtx>),
        )
        .route(
            "/jenkins/controllers/{id}/log/lines",
            get(lines::<dyn JenkinsCtx>),
        )
        .route(
            "/jenkins/controllers/{id}/log/search",
            get(search::<dyn JenkinsCtx>),
        )
        .route(
            "/jenkins/controllers/{id}/log/filter",
            get(filter::<dyn JenkinsCtx>),
        )
        .route(
            "/jenkins/controllers/{id}/log/download",
            get(download::<dyn JenkinsCtx>),
        )
        .route(
            "/jenkins/controllers/{id}/log/download/save",
            post(download_save::<dyn JenkinsCtx>),
        )
        .route(
            "/jenkins/controllers/{id}/log/agent-outline",
            get(agent_outline::<dyn JenkinsCtx>),
        )
        .route(
            "/jenkins/log-cache",
            get(cache_usage::<dyn JenkinsCtx>).delete(cache_clear::<dyn JenkinsCtx>),
        )
}

/// Where a provider's build logs come from (Jenkins' console, a GitHub
/// Actions job): the routes above only read what [`LogSource::snap`] cached.
pub trait LogSource: Send + Sync + 'static {
    /// The build's cache; `step` = continue the download first (see [`snap`]).
    /// `user`: the person asking (absent in a harness without auth).
    fn snap(
        &self,
        user: Option<&User>,
        id: &Id,
        job: &str,
        number: u64,
        step: bool,
    ) -> impl Future<Output = ApiResult<Snap>> + Send;
    /// A whole-log download of a build not cached yet, streamed straight
    /// from upstream; `None` = read it from the cache.
    fn uncached(
        &self,
        user: Option<&User>,
        id: &Id,
        job: &str,
        number: u64,
    ) -> impl Future<Output = ApiResult<Option<Body>>> + Send;
    /// The cache's root folder.
    fn cache_root(&self) -> Option<PathBuf>;
    /// Where Save to Downloads writes.
    fn save_dir(&self) -> Option<PathBuf>;
}

impl LogSource for dyn JenkinsCtx {
    fn snap(
        &self,
        _user: Option<&User>,
        id: &Id,
        job: &str,
        number: u64,
        step: bool,
    ) -> impl Future<Output = ApiResult<Snap>> + Send {
        snap(self, id, job, number, step)
    }

    async fn uncached(
        &self,
        _user: Option<&User>,
        id: &Id,
        job: &str,
        number: u64,
    ) -> ApiResult<Option<Body>> {
        let root = root(self)?;
        let entry = cache::entry(&root, id, job, number).await?;
        if entry.lock().await.complete {
            return Ok(None);
        }
        let ctl = controllers::get(&self.pool(), id).await?;
        let c = controllers::client_for(self, &ctl).await?;
        let resp = c
            .get_stream(&format!(
                "{}{}/consoleText",
                crate::client::job_path(job),
                number
            ))
            .await?;
        Ok(Some(Body::from_stream(resp.bytes_stream())))
    }

    fn cache_root(&self) -> Option<PathBuf> {
        self.log_cache_root()
    }

    fn save_dir(&self) -> Option<PathBuf> {
        self.downloads_dir()
    }
}

/// What a build read sees: the outline so far and the file it indexes.
pub struct Snap {
    pub o: Arc<Outline>,
    pub log: PathBuf,
    pub fetched: u64,
    pub total: Option<u64>,
    pub more: bool,
    pub complete: bool,
    /// Upstream has no log yet (a GitHub job that has not finished).
    pub pending: bool,
    /// How soon asking again can show something new (a running build).
    pub poll_after_ms: Option<u64>,
}

/// The person behind a request, when the router has one.
fn who(user: &Option<Extension<AuthUser>>) -> Option<&User> {
    user.as_ref().map(|Extension(AuthUser(u))| u)
}

fn root<S: LogSource + ?Sized>(ctx: &S) -> otto_core::Result<PathBuf> {
    ctx.cache_root()
        .ok_or_else(|| Error::Internal("Otto has no data directory.".into()))
}

/// The due read of a build held in memory, after the answer (an outline
/// read with `kept=1`, marked `X-Otto-Refreshing: 1`): one at a time per
/// build; the next poll sees it.
fn behind(
    entry: std::sync::Arc<tokio::sync::Mutex<cache::Entry>>,
    c: crate::client::JenkinsClient,
    job: &str,
    number: u64,
    root: PathBuf,
    paused: Option<std::time::Duration>,
) {
    static RUNNING: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<usize>>> =
        std::sync::LazyLock::new(Default::default);
    let key = std::sync::Arc::as_ptr(&entry) as usize;
    if !RUNNING
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(key)
    {
        return;
    }
    let job = job.to_string();
    tokio::spawn(async move {
        let mut e = entry.lock().await;
        if !e.complete && e.due(paused) {
            if let Err(err) = cache::sync(&mut e, &c, &job, number, &root).await {
                tracing::debug!(job = %job, number, error = %err, "jenkins joblog: background sync failed");
            }
        }
        drop(e);
        RUNNING
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&key);
    });
}

/// The build's cache; with `step` (or nothing cached yet) after one bounded
/// download step (none once complete). The page's views of a running build
/// (blocks, block, lines, search, filter) read what is cached: the outline it
/// polls takes the step, so a poll is one Jenkins request, not one per view.
pub async fn snap(
    ctx: &dyn JenkinsCtx,
    id: &Id,
    job: &str,
    number: u64,
    step: bool,
) -> ApiResult<Snap> {
    let ctl = controllers::get(&ctx.pool(), id).await?;
    let root = root(ctx)?;
    let entry = cache::entry(&root, id, job, number).await?;
    let mut e = entry.lock().await;
    let mut paused = None;
    if !e.complete {
        let c = controllers::client_for(ctx, &ctl).await?;
        paused = crate::builds::is_paused(&c, job, number).then_some(crate::builds::PAUSED_TTL);
        if e.fetched == 0 || (step && e.due(paused)) {
            if e.fetched > 0 && Reading::now() == Reading::Kept {
                crate::client::refreshing();
                behind(entry.clone(), c, job, number, root.clone(), paused);
            } else {
                cache::sync(&mut e, &c, job, number, &root).await?;
            }
        }
    }
    Ok(Snap {
        poll_after_ms: (!e.complete).then(|| e.every(paused).as_millis() as u64),
        o: e.outline(),
        log: e.log.clone(),
        fetched: e.fetched,
        total: e.total,
        more: e.more,
        complete: e.complete,
        pending: false,
    })
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> ApiResult<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| Error::Internal(format!("Jenkins log read: {e}")))?
        .map_err(|e| Error::Internal(format!("Jenkins log read: {e}")).into())
}

#[derive(Debug, Deserialize)]
pub struct BuildQ {
    pub job: String,
    pub number: u64,
}

/// A page with `next_offset` only when there is a next page (the contract's
/// `next_offset?`: the UI reads a `null` as "more to load" and asks again).
fn paged(mut v: Value, next: Option<usize>) -> Json<Value> {
    if let Some(n) = next {
        v["next_offset"] = n.into();
    }
    Json(v)
}

fn oversize(b: &Block) -> bool {
    b.bytes[1].saturating_sub(b.bytes[0]) > FORMAT_MAX_BYTES
        || b.lines[1].saturating_sub(b.lines[0]) > FORMAT_MAX_LINES
}

fn header_of(b: &Block) -> Block {
    let mut h = b.clone();
    h.oversize = oversize(b);
    h
}

#[derive(Serialize)]
pub struct OutlineView<'a> {
    job: &'a str,
    number: u64,
    fetched: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    total: Option<u64>,
    lines: u32,
    more: bool,
    complete: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<&'a str>,
    errors: u32,
    warnings: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    first_error: Option<Pos>,
    stages: &'a [Stage],
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    log_pending: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    poll_after_ms: Option<u64>,
}

/// GET …/log/outline — the stages, and where the download stands.
pub async fn outline<S: LogSource + ?Sized>(
    State(ctx): State<Arc<S>>,
    user: Option<Extension<AuthUser>>,
    Path(id): Path<Id>,
    Query(q): Query<BuildQ>,
) -> ApiResult<Response> {
    let s = ctx.snap(who(&user), &id, &q.job, q.number, true).await?;
    let o = &s.o;
    Ok(Json(OutlineView {
        job: &q.job,
        number: q.number,
        fetched: s.fetched,
        total: s.total,
        lines: o.lines,
        more: s.more,
        complete: s.complete,
        result: o.result.as_deref(),
        errors: o.errors,
        warnings: o.warnings,
        first_error: o.first_error.and_then(|p| o.pos(p.line)),
        stages: &o.stages,
        log_pending: s.pending,
        poll_after_ms: s.poll_after_ms,
    })
    .into_response())
}

#[derive(Debug, Deserialize)]
pub struct BlocksQ {
    job: String,
    number: u64,
    #[serde(default)]
    stage: u32,
    #[serde(default)]
    offset: usize,
    limit: Option<usize>,
    at_line: Option<u32>,
}

/// GET …/log/blocks — a stage's top-level blocks, one page.
pub async fn blocks<S: LogSource + ?Sized>(
    State(ctx): State<Arc<S>>,
    user: Option<Extension<AuthUser>>,
    Path(id): Path<Id>,
    Query(q): Query<BlocksQ>,
) -> ApiResult<Json<Value>> {
    let s = ctx.snap(who(&user), &id, &q.job, q.number, false).await?;
    let o = &s.o;
    if o.stages.get(q.stage as usize).is_none() {
        return Err(Error::NotFound(format!("No stage {} in this log.", q.stage)).into());
    }
    let all = o.stage_blocks(q.stage);
    let limit = q.limit.unwrap_or(200).clamp(1, 1000);
    let mut offset = q.offset.min(all.len());
    if let Some(line) = q.at_line {
        if let Some(i) = all
            .iter()
            .position(|b| b.lines[0] <= line && line < b.lines[1])
        {
            offset = i / limit * limit;
        }
    }
    let page: Vec<Block> = all[offset..]
        .iter()
        .take(limit)
        .map(|b| header_of(b))
        .collect();
    let next = (offset + page.len() < all.len()).then_some(offset + page.len());
    Ok(paged(
        json!({ "stage": q.stage, "blocks": page, "total": all.len(), "offset": offset }),
        next,
    ))
}

#[derive(Debug, Deserialize)]
pub struct BlockQ {
    job: String,
    number: u64,
    block: u32,
    #[serde(default)]
    force: bool,
}

/// GET …/log/block — a block's formatted body.
pub async fn block<S: LogSource + ?Sized>(
    State(ctx): State<Arc<S>>,
    user: Option<Extension<AuthUser>>,
    Path(id): Path<Id>,
    Query(q): Query<BlockQ>,
) -> ApiResult<Json<Value>> {
    let s = ctx.snap(who(&user), &id, &q.job, q.number, false).await?;
    let o = s.o.clone();
    let b = o
        .blocks
        .get(q.block as usize)
        .cloned()
        .ok_or_else(|| Error::NotFound(format!("No block {} in this log.", q.block)))?;
    let (bytes, n) = (
        b.bytes[1].saturating_sub(b.bytes[0]),
        b.lines[1].saturating_sub(b.lines[0]),
    );
    let fits = if q.force {
        bytes <= FORCE_MAX_BYTES && n <= FORCE_MAX_LINES
    } else {
        bytes <= FORMAT_MAX_BYTES && n <= FORMAT_MAX_LINES
    };
    let plain = || Part {
        kind: Kind::Plain,
        lines: b.lines,
        title: None,
        data: None,
    };
    if !fits {
        return Ok(Json(
            json!({ "block": header_of(&b), "parts": [plain()], "formatted": false }),
        ));
    }
    let (log, bb) = (s.log.clone(), b.clone());
    let deadline = Instant::now() + if q.force { FORCE_TIME } else { FORMAT_TIME };
    let parts = blocking(move || {
        let texts: Vec<String> = read::lines(
            &log,
            &o,
            bb.lines[0],
            bb.lines[1].saturating_sub(bb.lines[0]),
        )?
        .into_iter()
        .map(|l| l.text)
        .collect();
        Ok(if bb.kind == Kind::Loop {
            loop_parts(&o, &bb, &texts)
        } else {
            detect::parts(&texts, bb.lines[0], deadline)
        })
    })
    .await?;
    Ok(Json(
        json!({ "block": header_of(&b), "parts": parts, "formatted": true }),
    ))
}

/// A loop's body: one part per check, with its key=value line(s) as rows and
/// the keys that changed since the previous check.
fn loop_parts(o: &Outline, l: &Block, texts: &[String]) -> Vec<Part> {
    let mut members: Vec<&Block> = o.blocks.iter().filter(|b| b.parent == Some(l.id)).collect();
    members.sort_by_key(|b| b.lines[0]);
    let period = l
        .fields
        .get("period")
        .and_then(Value::as_u64)
        .unwrap_or(1)
        .max(1) as usize;
    let mut prev: BTreeMap<Vec<String>, Vec<(String, String)>> = BTreeMap::new();
    members
        .chunks(period)
        .filter_map(|it| {
            let (first, last) = (it.first()?, it.last()?);
            let lines = [first.lines[0], last.lines[1]];
            let mut rows = Vec::new();
            let mut title = first.title.clone();
            for n in lines[0]..lines[1] {
                let Some(raw) = n
                    .checked_sub(l.lines[0])
                    .and_then(|idx| texts.get(idx as usize))
                else {
                    continue;
                };
                let t = strip_ansi(raw).trim().to_string();
                if !t.contains('=') || super::parse::kv_pairs(&t) < 3 {
                    continue;
                }
                let fields = detect::logfmt(&t);
                let keys: Vec<String> = fields.iter().map(|(k, _)| k.clone()).collect();
                let changed: Vec<String> = prev
                    .get(&keys)
                    .map(|p| {
                        fields
                            .iter()
                            .zip(p)
                            .filter(|(a, b)| a.1 != b.1)
                            .map(|(a, _)| a.0.clone())
                            .collect()
                    })
                    .unwrap_or_default();
                if rows.is_empty() {
                    title = super::parse::clip(&t);
                }
                rows.push(json!({ "line": n, "fields": fields, "changed": changed }));
                prev.insert(keys, fields);
            }
            Some(Part {
                kind: Kind::Fields,
                lines,
                title: Some(title),
                data: Some(json!({ "rows": rows })),
            })
        })
        .collect()
}

#[derive(Debug, Deserialize)]
pub struct LinesQ {
    job: String,
    number: u64,
    from: Option<u32>,
    count: Option<u32>,
    block: Option<u32>,
    stage: Option<u32>,
    tail: Option<u32>,
}

#[derive(Serialize)]
pub struct LinesView {
    from: u32,
    lines: Vec<Line>,
    total: u32,
    complete: bool,
}

/// GET …/log/lines — a window of lines (of the log, a block or a stage).
pub async fn lines<S: LogSource + ?Sized>(
    State(ctx): State<Arc<S>>,
    user: Option<Extension<AuthUser>>,
    Path(id): Path<Id>,
    Query(q): Query<LinesQ>,
) -> ApiResult<Json<LinesView>> {
    let s = ctx.snap(who(&user), &id, &q.job, q.number, false).await?;
    let o = s.o.clone();
    let range = if let Some(b) = q.block {
        o.blocks
            .get(b as usize)
            .map(|b| b.lines)
            .ok_or_else(|| Error::NotFound(format!("No block {b} in this log.")))?
    } else if let Some(st) = q.stage {
        o.stages
            .get(st as usize)
            .map(|s| s.lines)
            .ok_or_else(|| Error::NotFound(format!("No stage {st} in this log.")))?
    } else {
        [0, o.lines]
    };
    let range = [range[0].min(o.lines), range[1].min(o.lines)];
    let (from, count) = match q.tail {
        Some(t) => {
            let t = t.clamp(1, WINDOW_MAX);
            (range[1].saturating_sub(t).max(range[0]), t)
        }
        None => (
            q.from.unwrap_or(range[0]).clamp(range[0], range[1]),
            q.count.unwrap_or(500).clamp(1, WINDOW_MAX),
        ),
    };
    let count = count.min(range[1] - from);
    let total = o.lines;
    let log = s.log.clone();
    let lines = blocking(move || read::lines(&log, &o, from, count)).await?;
    Ok(Json(LinesView {
        from,
        lines,
        total,
        complete: s.complete,
    }))
}

#[derive(Debug, Deserialize)]
pub struct SearchQ {
    job: String,
    number: u64,
    q: String,
    #[serde(default)]
    case: bool,
    #[serde(default)]
    offset: usize,
    limit: Option<usize>,
}

/// GET …/log/search — every line containing `q`, counted; one page of hits.
pub async fn search<S: LogSource + ?Sized>(
    State(ctx): State<Arc<S>>,
    user: Option<Extension<AuthUser>>,
    Path(id): Path<Id>,
    Query(q): Query<SearchQ>,
) -> ApiResult<Json<Value>> {
    if q.q.is_empty() {
        return Err(Error::Invalid("Type something to search for.".into()).into());
    }
    let s = ctx.snap(who(&user), &id, &q.job, q.number, false).await?;
    let limit = q.limit.unwrap_or(100).clamp(1, 500);
    let (o, log, needle, case, offset) =
        (s.o.clone(), s.log.clone(), q.q.clone(), q.case, q.offset);
    let (count, hits) =
        blocking(move || read::search(&log, &o, &needle, case, offset, limit)).await?;
    let next = (offset + hits.len() < count).then_some(offset + hits.len());
    Ok(paged(
        json!({ "q": q.q, "count": count, "hits": hits, "offset": q.offset, "complete": s.complete }),
        next,
    ))
}

#[derive(Debug, Deserialize)]
pub struct FilterQ {
    job: String,
    number: u64,
    #[serde(default)]
    errors: bool,
    #[serde(default)]
    warnings: bool,
    stage: Option<u32>,
    kind: Option<String>,
    contains: Option<String>,
    #[serde(default)]
    case: bool,
    #[serde(default)]
    offset: usize,
    limit: Option<usize>,
}

impl FilterQ {
    fn filter(&self) -> otto_core::Result<Filter> {
        let kind = match self.kind.as_deref().filter(|k| !k.is_empty()) {
            Some(k) => Some(
                Kind::parse(k)
                    .ok_or_else(|| Error::Invalid(format!("Unknown block kind \"{k}\".")))?,
            ),
            None => None,
        };
        Ok(Filter {
            errors: self.errors,
            warnings: self.warnings,
            stage: self.stage,
            kind,
            contains: self.contains.clone().filter(|c| !c.is_empty()),
            case: self.case,
        })
    }
}

/// GET …/log/filter — matching lines with their stage and block headers.
pub async fn filter<S: LogSource + ?Sized>(
    State(ctx): State<Arc<S>>,
    user: Option<Extension<AuthUser>>,
    Path(id): Path<Id>,
    Query(q): Query<FilterQ>,
) -> ApiResult<Json<Value>> {
    let flt = q.filter()?;
    let s = ctx.snap(who(&user), &id, &q.job, q.number, false).await?;
    if let Some(st) = flt
        .stage
        .filter(|&st| s.o.stages.get(st as usize).is_none())
    {
        return Err(Error::NotFound(format!("No stage {st} in this log.")).into());
    }
    let limit = q.limit.unwrap_or(500).clamp(1, 2000);
    let (o, log, offset) = (s.o.clone(), s.log.clone(), q.offset);
    let (total, hits) = blocking(move || read::filter(&log, &o, &flt, offset, limit)).await?;
    let mut ids: Vec<u32> = hits.iter().map(|h| h.block).collect();
    ids.dedup();
    let headers: Vec<Block> = ids
        .iter()
        .filter_map(|&b| s.o.blocks.get(b as usize))
        .map(header_of)
        .collect();
    let next = (offset + hits.len() < total).then_some(offset + hits.len());
    Ok(paged(
        json!({ "total": total, "hits": hits, "blocks": headers, "offset": offset, "complete": s.complete }),
        next,
    ))
}

/// The file name a download offers: `<job's last segment>-<number>…log`.
fn file_name(job: &str, number: u64, stage: Option<&str>, filtered: bool) -> String {
    let safe = |s: &str| -> String {
        s.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                    c
                } else {
                    '_'
                }
            })
            .collect()
    };
    let mut name = format!(
        "{}-{number}",
        safe(job.rsplit('/').next().unwrap_or("build"))
    );
    if let Some(s) = stage {
        name.push('-');
        name.push_str(&safe(s));
    }
    if filtered {
        name.push_str("-filtered");
    }
    name.push_str(".log");
    name
}

fn attachment(name: &str, body: Body) -> Response {
    (
        [
            (
                header::CONTENT_TYPE,
                "text/plain; charset=utf-8".to_string(),
            ),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{name}\""),
            ),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
            (header::CACHE_CONTROL, "no-store".to_string()),
        ],
        body,
    )
        .into_response()
}

/// A body fed by a blocking producer through a small channel: the file is
/// read in pieces and never held whole.
fn streamed(
    produce: impl FnOnce(&mut dyn FnMut(&[u8]) -> bool) -> std::io::Result<()> + Send + 'static,
) -> Body {
    let (tx, rx) = tokio::sync::mpsc::channel::<std::io::Result<bytes::Bytes>>(8);
    tokio::task::spawn_blocking(move || {
        let mut buf: Vec<u8> = Vec::with_capacity(64 * 1024);
        let mut send = |chunk: &[u8]| -> bool {
            buf.extend_from_slice(chunk);
            if buf.len() >= 64 * 1024 {
                let out = std::mem::replace(&mut buf, Vec::with_capacity(64 * 1024));
                return tx.blocking_send(Ok(out.into())).is_ok();
            }
            true
        };
        let res = produce(&mut send);
        if let Err(e) = res {
            let _ = tx.blocking_send(Err(e));
        } else if !buf.is_empty() {
            let _ = tx.blocking_send(Ok(buf.into()));
        }
    });
    Body::from_stream(futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    }))
}

/// GET …/log/download — the whole log, a stage, or a filter's result, streamed.
pub async fn download<S: LogSource + ?Sized>(
    State(ctx): State<Arc<S>>,
    user: Option<Extension<AuthUser>>,
    Path(id): Path<Id>,
    Query(q): Query<FilterQ>,
) -> ApiResult<Response> {
    let (name, body) = download_body(ctx.as_ref(), who(&user), &id, &q).await?;
    Ok(attachment(&name, body))
}

/// POST …/log/download/save — the same stream written into the person's
/// Downloads folder (the desktop app's download; see `crate::save`).
pub async fn download_save<S: LogSource + ?Sized>(
    State(ctx): State<Arc<S>>,
    user: Option<Extension<AuthUser>>,
    Path(id): Path<Id>,
    Query(q): Query<FilterQ>,
) -> ApiResult<Json<crate::save::Saved>> {
    crate::save::person_only()?;
    let dir = ctx
        .save_dir()
        .ok_or_else(|| Error::Invalid("Otto can't find your Downloads folder.".into()))?;
    let (name, body) = download_body(ctx.as_ref(), who(&user), &id, &q).await?;
    Ok(Json(
        crate::save::to_dir(&dir, &name, body.into_data_stream()).await?,
    ))
}

/// The download's file name and its streamed body.
async fn download_body<S: LogSource + ?Sized>(
    ctx: &S,
    user: Option<&User>,
    id: &Id,
    q: &FilterQ,
) -> ApiResult<(String, Body)> {
    let flt = q.filter()?;
    let whole = flt.is_empty();
    if whole {
        // Not cached yet: straight from upstream.
        if let Some(body) = ctx.uncached(user, id, &q.job, q.number).await? {
            return Ok((file_name(&q.job, q.number, None, false), body));
        }
    }
    let s = ctx.snap(user, id, &q.job, q.number, true).await?;
    let stage_name = flt.stage.map(|st| {
        s.o.stages
            .get(st as usize)
            .map_or_else(|| format!("stage-{st}"), |s| s.name.clone())
    });
    let filtered = !whole
        && !(flt.stage.is_some()
            && !flt.errors
            && !flt.warnings
            && flt.kind.is_none()
            && flt.contains.is_none());
    let name = file_name(&q.job, q.number, stage_name.as_deref(), filtered);
    let (o, log) = (s.o.clone(), s.log.clone());
    let body = streamed(move |send| {
        if whole {
            let mut f = std::io::Read::take(std::fs::File::open(&log)?, o.bytes);
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                let n = std::io::Read::read(&mut f, &mut buf)?;
                if n == 0 || !send(&buf[..n]) {
                    return Ok(());
                }
            }
        }
        read::scan_filter(&log, &o, &flt, |_, raw, _, _| send(raw) && send(b"\n"))
    });
    Ok((name, body))
}

#[derive(Debug, Deserialize)]
pub struct AgentQ {
    job: String,
    number: u64,
    block: Option<u32>,
}

/// Lines of the excerpt around a failing block's first error.
const EXCERPT_LINES: u32 = 20;
const EXCERPT_BYTES: usize = 4 * 1024;
const BLOCK_TEXT_LINES: u32 = 400;
const BLOCK_TEXT_BYTES: usize = 64 * 1024;
const FAILING_MAX: usize = 10;

/// GET …/log/agent-outline — the compact, redacted outline behind
/// `otto.jenkins_build_outline`: stage paths, failing blocks with excerpts,
/// and optionally one block's text.
pub async fn agent_outline<S: LogSource + ?Sized>(
    State(ctx): State<Arc<S>>,
    user: Option<Extension<AuthUser>>,
    Path(id): Path<Id>,
    Query(q): Query<AgentQ>,
) -> ApiResult<Json<Value>> {
    let s = ctx.snap(who(&user), &id, &q.job, q.number, true).await?;
    let (o, log, want) = (s.o.clone(), s.log.clone(), q.block);
    if let Some(b) = want.filter(|&b| o.blocks.get(b as usize).is_none()) {
        return Err(Error::NotFound(format!("No block {b} in this log.")).into());
    }
    let mut v = blocking(move || agent_view(&log, &o, want)).await?;
    v["job"] = q.job.into();
    v["number"] = q.number.into();
    v["complete"] = s.complete.into();
    Ok(Json(v))
}

fn path_of(o: &Outline, mut id: u32) -> String {
    let mut names = Vec::new();
    while id != 0 {
        let s = &o.stages[id as usize];
        names.push(s.name.as_str());
        id = s.parent.unwrap_or(0);
    }
    names.reverse();
    names.join(" › ")
}

/// Plain text of lines (no timestamps, no ANSI), capped in lines and bytes.
fn text_of(
    log: &std::path::Path,
    o: &Outline,
    from: u32,
    to: u32,
    max_bytes: usize,
) -> std::io::Result<(String, bool)> {
    let mut out = String::new();
    let mut cut = false;
    read::each(log, o, from, to, |_, raw| {
        let text = String::from_utf8_lossy(raw);
        let line = strip_ansi(split_ts(&text).1).into_owned();
        if out.len() + line.len() + 1 > max_bytes {
            cut = true;
            return false;
        }
        out.push_str(&line);
        out.push('\n');
        true
    })?;
    Ok((out, cut))
}

fn agent_view(log: &std::path::Path, o: &Outline, want: Option<u32>) -> std::io::Result<Value> {
    let mut hits = 0usize;
    let mut clean = |s: &str| -> String {
        let r = redact_data_text(s);
        hits = r
            .hits
            .iter()
            .fold(hits, |acc, h| acc.saturating_add(h.count));
        r.value
    };
    let stages: Vec<Value> = o.stages[1..]
        .iter()
        .map(|s| json!({ "id": s.id, "path": clean(&path_of(o, s.id)), "status": s.status, "lines": s.lines, "errors": s.errors }))
        .collect();
    // Failing top-level blocks: failed first, the deepest stage first.
    let mut failing: Vec<&Block> = o
        .blocks
        .iter()
        .filter(|b| b.parent.is_none() && b.kind != Kind::Marker)
        .filter(|b| b.status == super::BlockStatus::Failed || b.errors > 0)
        .collect();
    failing.sort_by_key(|b| {
        (
            b.status != super::BlockStatus::Failed,
            std::cmp::Reverse(o.stages[b.stage as usize].depth),
            b.lines[0],
        )
    });
    failing.truncate(FAILING_MAX);
    let mut out_failing = Vec::new();
    for b in failing {
        // Around its first error line, else its last lines.
        let mut first_err = None;
        read::each(
            log,
            o,
            b.lines[0],
            b.lines[1].min(b.lines[0] + 50_000),
            |n, raw| {
                let text = String::from_utf8_lossy(raw);
                if level(split_ts(&text).1) == Level::Error {
                    first_err = Some(n);
                    return false;
                }
                true
            },
        )?;
        let (from, to) = match first_err {
            Some(n) => (
                n.saturating_sub(EXCERPT_LINES / 2).max(b.lines[0]),
                (n + EXCERPT_LINES / 2).min(b.lines[1]),
            ),
            None => (
                b.lines[1].saturating_sub(EXCERPT_LINES).max(b.lines[0]),
                b.lines[1],
            ),
        };
        let (text, _) = text_of(log, o, from, to, EXCERPT_BYTES)?;
        let mut f = json!({
            "block": b.id, "stage": clean(&path_of(o, b.stage)), "kind": b.kind,
            "title": clean(&b.title), "lines": b.lines, "excerpt": clean(&text),
        });
        if let Some(sm) = &b.summary {
            f["summary"] = clean(sm).into();
        }
        out_failing.push(f);
    }
    let mut v = json!({ "lines": o.lines, "stages": stages, "failing": out_failing });
    if let Some(r) = &o.result {
        v["result"] = r.clone().into();
    }
    if let Some(id) = want {
        let b = &o.blocks[id as usize];
        let to = b.lines[1].min(b.lines[0] + BLOCK_TEXT_LINES);
        let (text, cut) = text_of(log, o, b.lines[0], to, BLOCK_TEXT_BYTES)?;
        v["block_text"] = json!({ "block": id, "lines": b.lines, "text": clean(&text), "truncated": cut || to < b.lines[1] });
    }
    v["redacted"] = hits.into();
    Ok(v)
}

/// GET /jenkins/log-cache — its size on disk.
pub async fn cache_usage<S: LogSource + ?Sized>(
    State(ctx): State<Arc<S>>,
) -> ApiResult<Json<cache::Usage>> {
    let root = root(ctx.as_ref())?;
    Ok(Json(blocking(move || Ok(cache::usage(&root))).await?))
}

/// DELETE /jenkins/log-cache — remove every cached log.
pub async fn cache_clear<S: LogSource + ?Sized>(
    State(ctx): State<Arc<S>>,
) -> ApiResult<Json<cache::Cleared>> {
    let root = root(ctx.as_ref())?;
    Ok(Json(blocking(move || Ok(cache::clear(&root))).await?))
}
