//! The History tab, Find builds and the "search all jobs" fill (design
//! `otto-ci-redesign` §3, §7, §10) over the build-facts cache (`facts.rs`).
//! All `ci:View`: nothing here writes to Jenkins.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use axum::extract::{Path, Query, State};
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use chrono::Utc;
use futures_util::future::{BoxFuture, FutureExt, Shared};
use futures_util::{stream, StreamExt};
use otto_core::{Error, Id, Result};
use otto_state::convert::{dberr, fmt};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::client::Reading;
use crate::controllers::{self, JenkinsController};
use crate::facts::{self, BuildFacts, VersionPattern, PAGE, PARALLEL};
use crate::http::ApiResult;
use crate::jobs::{self, JobKind, JobNode};
use crate::JenkinsCtx;

pub fn router() -> Router<Arc<dyn JenkinsCtx>> {
    Router::new()
        .route("/jenkins/controllers/{id}/history", get(history))
        .route("/jenkins/search", get(search))
        .route(
            "/jenkins/controllers/{id}/facts/fill",
            get(fill_state).post(start_fill).delete(cancel_fill),
        )
}

/// Precompiled `result` filter: Jenkins' result in lower case, or `running`.
enum WantResult {
    Any,
    Running,
    Exact(String),
}

impl WantResult {
    fn parse(want: Option<&str>) -> Self {
        match want {
            None | Some("") => Self::Any,
            Some(w) if w.eq_ignore_ascii_case("running") => Self::Running,
            Some(w) => Self::Exact(w.to_ascii_lowercase()),
        }
    }

    fn matches(&self, f: &BuildFacts) -> bool {
        match self {
            Self::Any => true,
            Self::Running => f.building,
            Self::Exact(w) => f
                .result
                .as_deref()
                .is_some_and(|r| r.eq_ignore_ascii_case(w)),
        }
    }
}

/// Precompiled text query reused across all rows in a history/search scan.
struct CompiledQuery {
    ql: String,
    ascii_q: bool,
    is_hex_prefix: bool,
    tag: Option<(String, u64)>,
}

impl CompiledQuery {
    fn new(q: &str) -> Self {
        let ql = q.trim().to_lowercase();
        let ascii_q = ql.is_ascii();
        let is_hex_prefix = ql.len() >= 4 && ql.bytes().all(|b| b.is_ascii_hexdigit());
        let tag = (!ql.is_empty()).then(|| image_tag(&ql)).flatten();
        Self {
            ql,
            ascii_q,
            is_hex_prefix,
            tag,
        }
    }

    fn matches(&self, f: &BuildFacts) -> Vec<&'static str> {
        if self.ql.is_empty() {
            return Vec::new();
        }
        let has = |s: Option<&str>| {
            s.is_some_and(|s| {
                if self.ascii_q {
                    crate::reads::contains_ascii_ci(s, &self.ql)
                } else {
                    s.to_lowercase().contains(&self.ql)
                }
            })
        };
        let mut out = Vec::new();
        if has(f.version.as_deref())
            || self
                .tag
                .as_ref()
                .is_some_and(|(v, n)| f.version.as_deref() == Some(v) && *n == f.number)
        {
            out.push("version");
        }
        if has(f.branch.as_deref()) {
            out.push("branch");
        }
        if self.is_hex_prefix
            && f.commit.as_deref().is_some_and(|c| {
                c.len() >= self.ql.len()
                    && c.as_bytes()[..self.ql.len()].eq_ignore_ascii_case(self.ql.as_bytes())
            })
        {
            out.push("commit");
        }
        if f.parameters.iter().any(|p| {
            !p.secret
                && p.value
                    .as_ref()
                    .is_some_and(|v| has(Some(value_text(v).as_ref())))
        }) {
            out.push("parameter");
        }
        if has(f.started_by.as_deref()) {
            out.push("person");
        }
        if has(Some(&f.display_name)) {
            out.push("name");
        }
        out
    }
}

/// Which fields of a build a search text matches (empty: none). `q` is
/// matched case-insensitively as a substring; a commit by prefix (4+ hex
/// characters); an image tag `<version>-<number>-<sha>` matches that build.
pub fn matches(f: &BuildFacts, q: &str) -> Vec<&'static str> {
    CompiledQuery::new(q).matches(f)
}

fn value_text(v: &Value) -> Cow<'_, str> {
    match v {
        Value::String(s) => Cow::Borrowed(s.as_str()),
        other => Cow::Owned(other.to_string()),
    }
}

/// `1.02.03-12-abc1234` → `("1.02.03", 12)`.
fn image_tag(q: &str) -> Option<(String, u64)> {
    let mut parts = q.trim_start_matches('v').rsplitn(3, '-');
    let (sha, number, version) = (parts.next()?, parts.next()?, parts.next()?);
    let ok = sha.len() >= 6
        && sha.bytes().all(|b| b.is_ascii_hexdigit())
        && version.contains('.')
        && version.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    if !ok {
        return None;
    }
    Some((version.to_string(), number.parse().ok()?))
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FailingStage {
    pub name: String,
    pub failures: usize,
    pub of_failures: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DurationBar {
    pub number: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    pub duration_ms: i64,
}

/// The summary strip (`JenkinsHistorySummary`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Summary {
    pub builds: usize,
    pub finished: usize,
    pub succeeded: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub success_rate: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub median_duration_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failing_stage: Option<FailingStage>,
    pub durations: Vec<DurationBar>,
}

fn failed(f: &BuildFacts) -> bool {
    matches!(f.result.as_deref(), Some("FAILURE" | "UNSTABLE"))
}

/// The strip over the newest [`PAGE`] of `rows` (newest first).
pub fn summary(rows: &[BuildFacts]) -> Summary {
    let window = &rows[..rows.len().min(PAGE)];
    let finished: Vec<&BuildFacts> = window.iter().filter(|f| !f.building).collect();
    let succeeded = finished
        .iter()
        .filter(|f| f.result.as_deref() == Some("SUCCESS"))
        .count();
    let mut times: Vec<i64> = finished.iter().map(|f| f.duration_ms).collect();
    times.sort_unstable();
    let median =
        (!times.is_empty()).then(|| times[(times.len() - 1) / 2].midpoint(times[times.len() / 2]));
    let fails: Vec<&BuildFacts> = window.iter().filter(|f| failed(f)).collect();
    let mut counts: Vec<(String, usize)> = Vec::new();
    for f in &fails {
        let ticks = f.stages.as_deref().unwrap_or_default();
        let tick = ticks
            .iter()
            // Graph View says "failure", Stage View "failed".
            .find(|t| matches!(t.status.as_str(), "failed" | "failure"))
            .or_else(|| ticks.iter().find(|t| t.status == "unstable"));
        if let Some(t) = tick {
            match counts.iter_mut().find(|(n, _)| *n == t.name) {
                Some((_, c)) => *c += 1,
                None => counts.push((t.name.clone(), 1)),
            }
        }
    }
    // The most failures; on a tie the one that failed most recently (first seen).
    let mut best: Option<(String, usize)> = None;
    for (name, c) in counts {
        if best.as_ref().is_none_or(|(_, b)| c > *b) {
            best = Some((name, c));
        }
    }
    Summary {
        builds: window.len(),
        finished: finished.len(),
        succeeded,
        success_rate: (!finished.is_empty()).then(|| succeeded as f64 / finished.len() as f64),
        median_duration_ms: median,
        failing_stage: best.map(|(name, failures)| FailingStage {
            name,
            failures,
            of_failures: fails.len(),
        }),
        durations: window
            .iter()
            .rev()
            .map(|f| DurationBar {
                number: f.number,
                result: f.result.clone(),
                duration_ms: f.duration_ms,
            })
            .collect(),
    }
}

#[derive(Deserialize)]
struct HistoryQ {
    job: String,
    offset: Option<usize>,
    limit: Option<usize>,
    result: Option<String>,
    q: Option<String>,
    refresh: Option<bool>,
    stages: Option<bool>,
}

/// `GET …/history` (`JenkinsHistory`).
#[derive(Debug, Serialize)]
pub struct History {
    pub rows: Vec<BuildFacts>,
    pub total: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<usize>,
    pub more_in_jenkins: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refreshed_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_error: Option<String>,
    pub summary: Summary,
}

/// Work on a job that runs behind the answers (its list refresh, its stage
/// ticks): one at a time per (controller, job, what); later reads join it.
type Behind = Shared<BoxFuture<'static, std::result::Result<(), String>>>;
type Key = (Id, String, &'static str);
static BEHIND: LazyLock<Mutex<HashMap<Key, Behind>>> = LazyLock::new(Mutex::default);

/// The `key` work running behind, if any.
fn in_flight(key: &Key) -> Option<Behind> {
    let m = BEHIND.lock().unwrap_or_else(|p| p.into_inner());
    m.get(key).filter(|b| b.peek().is_none()).cloned()
}

/// Join the `key` work running behind, or start `work` as it.
fn behind<F>(key: Key, work: F) -> Behind
where
    F: std::future::Future<Output = Result<()>> + Send + 'static,
{
    let mut m = BEHIND.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(b) = m.get(&key).filter(|b| b.peek().is_none()) {
        return b.clone();
    }
    let b = work.map(|r| r.map_err(|e| e.to_string())).boxed().shared();
    m.insert(key.clone(), b.clone());
    let done = b.clone();
    tokio::spawn(async move {
        let _ = done.clone().await;
        let mut m = BEHIND.lock().unwrap_or_else(|p| p.into_inner());
        if m.get(&key).is_some_and(|b| b.ptr_eq(&done)) {
            m.remove(&key);
        }
    });
    b
}

/// GET …/history?job=&offset=&limit=&result=&q=&refresh=&stages=&kept=&fresh= —
/// one job's builds. With `kept=1` a job the controller's identity has read
/// answers from the cache at once (the refresh and the missing stage ticks run
/// behind, `X-Otto-Refreshing: 1`); any other read waits for them. A job it
/// never read always waits for its first page (one request), and a page past
/// the cache for the older one.
async fn history(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Path(id): Path<Id>,
    Query(q): Query<HistoryQ>,
) -> ApiResult<Response> {
    let ctl = controllers::get(&ctx.pool(), &id).await?;
    let pool = ctx.pool();
    let pattern = VersionPattern::new(ctl.version_pattern.as_deref())?;
    let offset = q.offset.unwrap_or(0);
    let limit = q.limit.unwrap_or(PAGE).clamp(1, 100);
    let text = q.q.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let unfiltered = text.is_none() && q.result.as_deref().is_none_or(str::is_empty);
    let kept = facts::kept(&pool, &ctl, &q.job).await?;
    let mut work = Vec::new();
    let mut refresh_error = None;
    let mut refreshed_at = None;
    if kept.is_none() || (offset == 0 && (q.refresh == Some(true) || kept == Some(false))) {
        let (ctx, ctl, job, force) = (
            ctx.clone(),
            ctl.clone(),
            q.job.clone(),
            q.refresh == Some(true),
        );
        let list = behind((ctl.id.clone(), job.clone(), "list"), async move {
            let pattern = VersionPattern::new(ctl.version_pattern.as_deref())?;
            let c = controllers::client_for(ctx.as_ref(), &ctl)
                .await
                .map_err(Error::from)?;
            facts::refresh(&ctx.pool(), &c, &ctl.id, &pattern, &job, None, force)
                .await
                .map(drop)
        });
        if kept.is_none() {
            // Never read under this identity: the one request the rows wait for.
            match list.await {
                Ok(()) => refreshed_at = Some(fmt(Utc::now())),
                Err(e) => refresh_error = Some(e),
            }
        } else {
            work.push(list);
        }
    } else if let Some(list) = in_flight(&(ctl.id.clone(), q.job.clone(), "list")) {
        work.push(list);
    }
    let wait = Reading::now() != Reading::Kept;
    if wait {
        // The rows the refresh brings, then their ticks below.
        for w in std::mem::take(&mut work) {
            if let Err(e) = w.await {
                refresh_error = Some(e);
            }
            refreshed_at = Some(fmt(Utc::now()));
        }
    }
    let mut rows = facts::job_rows(&pool, &ctl.id, &q.job).await?;
    if unfiltered
        && refresh_error.is_none()
        && offset + limit > rows.len()
        && facts::more_in_jenkins(&pool, &ctl.id, &q.job).await?
    {
        // Paging past the cache: builds Otto never read.
        let older = match controllers::client_for(ctx.as_ref(), &ctl).await {
            Ok(c) => facts::fetch_older(
                &pool,
                &c,
                &ctl.id,
                &pattern,
                &q.job,
                rows.len(),
                offset + limit - rows.len(),
            )
            .await
            .map(drop),
            Err(e) => Err(e.into()),
        };
        if let Err(e) = older {
            refresh_error = Some(e.to_string());
        }
        rows = facts::job_rows(&pool, &ctl.id, &q.job).await?;
    }
    let want_result = WantResult::parse(q.result.as_deref());
    let compiled_q = text.map(CompiledQuery::new);
    let mut prefiltered_mask: Option<Vec<bool>> = None;
    if q.stages == Some(true) {
        // The page's rows and the failed builds the summary looks at that
        // have no ticks yet, and the running ones (theirs move).
        let mask: Vec<bool> = rows
            .iter()
            .map(|f| {
                want_result.matches(f)
                    && compiled_q
                        .as_ref()
                        .is_none_or(|cq| !cq.matches(f).is_empty())
            })
            .collect();
        let page: HashSet<u64> = rows
            .iter()
            .enumerate()
            .filter(|(i, _)| mask[*i])
            .skip(offset)
            .take(limit)
            .map(|(_, f)| f.number)
            .collect();
        let wanted: HashSet<u64> = rows
            .iter()
            .enumerate()
            .filter(|(i, f)| page.contains(&f.number) || (*i < PAGE && failed(f)))
            .filter(|(_, f)| f.stages.is_none() || f.building)
            .map(|(_, f)| f.number)
            .collect();
        prefiltered_mask = Some(mask);
        if !wanted.is_empty() {
            let (ctx, ctl, job) = (ctx.clone(), ctl.clone(), q.job.clone());
            work.push(behind((ctl.id.clone(), job.clone(), "ticks"), async move {
                let c = controllers::client_for(ctx.as_ref(), &ctl)
                    .await
                    .map_err(Error::from)?;
                let mut rows = facts::job_rows(&ctx.pool(), &ctl.id, &job).await?;
                let mut rows: Vec<&mut BuildFacts> = rows
                    .iter_mut()
                    .filter(|f| wanted.contains(&f.number))
                    .collect();
                facts::fill_ticks(&ctx.pool(), &c, &mut rows).await
            }));
        }
    }
    if wait && !work.is_empty() {
        for w in &work {
            if let Err(e) = w.clone().await {
                refresh_error = Some(e);
            }
        }
        rows = facts::job_rows(&pool, &ctl.id, &q.job).await?;
        prefiltered_mask = None;
    }
    let summary = summary(&rows);
    let more_in_jenkins = facts::more_in_jenkins(&pool, &ctl.id, &q.job).await?;
    let hits: Vec<BuildFacts> = if let Some(mask) = prefiltered_mask {
        rows.into_iter()
            .zip(mask)
            .filter_map(|(f, keep)| keep.then_some(f))
            .collect()
    } else {
        rows.into_iter()
            .filter(|f| {
                want_result.matches(f)
                    && compiled_q
                        .as_ref()
                        .is_none_or(|cq| !cq.matches(f).is_empty())
            })
            .collect()
    };
    let total = hits.len();
    let page: Vec<BuildFacts> = hits.into_iter().skip(offset).take(limit).collect();
    let next = offset + page.len();
    let mut res = Json(History {
        rows: page,
        total,
        next_offset: (next < total).then_some(next),
        more_in_jenkins,
        refreshed_at,
        refresh_error,
        summary,
    })
    .into_response();
    if work.iter().any(|w| w.peek().is_none()) {
        res.headers_mut()
            .insert(REFRESHING, HeaderValue::from_static("1"));
    }
    Ok(res)
}

/// The answer came from the cache and a refresh runs behind it.
pub const REFRESHING: &str = "x-otto-refreshing";

#[derive(Deserialize)]
struct SearchQ {
    q: Option<String>,
    controller: Option<String>,
    result: Option<String>,
    offset: Option<usize>,
    limit: Option<usize>,
}

/// One Find-builds hit (`JenkinsBuildHit`).
#[derive(Debug, Serialize)]
pub struct BuildHit {
    #[serde(flatten)]
    pub facts: BuildFacts,
    pub controller_name: String,
    pub matched: Vec<&'static str>,
}

#[derive(Debug, Serialize)]
pub struct BuildSearch {
    pub rows: Vec<BuildHit>,
    pub total: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<usize>,
    pub jobs_searched: usize,
}

/// GET /jenkins/search?q=&controller=&result=&offset=&limit= — builds across
/// jobs from the cache only (no request to Jenkins), newest first.
async fn search(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Query(q): Query<SearchQ>,
) -> ApiResult<Json<BuildSearch>> {
    let text =
        q.q.as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Error::Invalid("Send q, the text to search for.".into()))?;
    let pool = ctx.pool();
    let scope = match q.controller.as_deref().filter(|c| !c.is_empty()) {
        Some(c) => Some(controllers::get(&pool, &c.to_string()).await?.id),
        None => None,
    };
    let compiled = CompiledQuery::new(text);
    let want_result = WantResult::parse(q.result.as_deref());
    let tag_ver = compiled.tag.as_ref().map(|(v, _)| v.clone());
    let tag_num = compiled.tag.as_ref().map(|(_, n)| *n as i64);
    // Split scoped vs unscoped queries so SQLite uses `idx_jenkins_build_facts_time`
    // without `(?1 IS NULL OR ...)` defeating the index; run build fetch and
    // per-job count concurrently.
    let rows_fut = async {
        match &scope {
            Some(cid) => sqlx::query(concat!(
                "SELECT f.controller_id, f.job, f.number, f.result, f.building, f.timestamp, f.duration_ms, f.display_name, \
                 f.description, f.version, f.branch, f.commit_sha, f.parameters, f.started_by, f.stages, c.name AS controller_name \
                 FROM jenkins_build_facts f JOIN jenkins_controllers c ON c.id = f.controller_id \
                 WHERE f.controller_id = ?1 AND ",
                facts::mine!(),
                " AND (instr(lower(coalesce(f.version, '') || char(10) || \
                 coalesce(f.branch, '') || char(10) || coalesce(f.commit_sha, '') || char(10) || f.parameters || char(10) || \
                 coalesce(f.started_by, '') || char(10) || f.display_name), ?2) > 0 OR (f.version = ?3 AND f.number = ?4)) \
                 ORDER BY f.timestamp DESC, f.number DESC",
            ))
            .bind(cid)
            .bind(&compiled.ql)
            .bind(&tag_ver)
            .bind(tag_num)
            .fetch_all(&pool)
            .await,
            None => sqlx::query(concat!(
                "SELECT f.controller_id, f.job, f.number, f.result, f.building, f.timestamp, f.duration_ms, f.display_name, \
                 f.description, f.version, f.branch, f.commit_sha, f.parameters, f.started_by, f.stages, c.name AS controller_name \
                 FROM jenkins_build_facts f JOIN jenkins_controllers c ON c.id = f.controller_id \
                 WHERE ",
                facts::mine!(),
                " AND (instr(lower(coalesce(f.version, '') || char(10) || \
                 coalesce(f.branch, '') || char(10) || coalesce(f.commit_sha, '') || char(10) || f.parameters || char(10) || \
                 coalesce(f.started_by, '') || char(10) || f.display_name), ?1) > 0 OR (f.version = ?2 AND f.number = ?3)) \
                 ORDER BY f.timestamp DESC, f.number DESC",
            ))
            .bind(&compiled.ql)
            .bind(&tag_ver)
            .bind(tag_num)
            .fetch_all(&pool)
            .await,
        }
        .map_err(dberr("search jenkins build facts"))
    };
    let jobs_fut = async {
        let count: i64 = match &scope {
            Some(cid) => sqlx::query_scalar(
                "SELECT COUNT(*) FROM jenkins_job_facts s \
                 JOIN jenkins_controllers c ON c.id = s.controller_id \
                 WHERE s.controller_id = ?1 \
                   AND s.reader = c.url || char(10) || c.username \
                   AND EXISTS (SELECT 1 FROM jenkins_build_facts f WHERE f.controller_id = s.controller_id AND f.job = s.job)",
            )
            .bind(cid)
            .fetch_one(&pool)
            .await,
            None => sqlx::query_scalar(
                "SELECT COUNT(*) FROM jenkins_job_facts s \
                 JOIN jenkins_controllers c ON c.id = s.controller_id \
                 WHERE s.reader = c.url || char(10) || c.username \
                   AND EXISTS (SELECT 1 FROM jenkins_build_facts f WHERE f.controller_id = s.controller_id AND f.job = s.job)",
            )
            .fetch_one(&pool)
            .await,
        }
        .map_err(dberr("count jenkins jobs"))?;
        Ok::<i64, Error>(count)
    };
    let (rows, jobs_searched) = tokio::try_join!(rows_fut, jobs_fut)?;
    use sqlx::Row;
    let hits: Vec<BuildHit> = rows
        .iter()
        .filter_map(|r| {
            let f = facts::from_row(r);
            if !want_result.matches(&f) {
                return None;
            }
            let matched = compiled.matches(&f);
            (!matched.is_empty()).then(|| BuildHit {
                controller_name: r.get("controller_name"),
                facts: f,
                matched,
            })
        })
        .collect();
    let total = hits.len();
    let offset = q.offset.unwrap_or(0).min(total);
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    let page: Vec<BuildHit> = hits.into_iter().skip(offset).take(limit).collect();
    let next = offset + page.len();
    Ok(Json(BuildSearch {
        rows: page,
        total,
        next_offset: (next < total).then_some(next),
        jobs_searched: jobs_searched as usize,
    }))
}

/// The "search all jobs" fill of one controller (`JenkinsFillState`).
#[derive(Debug, Clone, Default, Serialize)]
pub struct FillState {
    /// `idle`, `running`, `done`, `cancelled`, `failed`.
    pub state: &'static str,
    pub jobs_total: usize,
    pub jobs_done: usize,
    pub builds_added: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

type Fill = (Arc<Mutex<FillState>>, Arc<AtomicBool>);
static FILLS: LazyLock<Mutex<HashMap<Id, Fill>>> = LazyLock::new(Mutex::default);

fn fill_of(id: &Id) -> Option<Fill> {
    FILLS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(id)
        .cloned()
}

fn snapshot(f: Option<Fill>) -> FillState {
    f.map(|(s, _)| s.lock().unwrap_or_else(|p| p.into_inner()).clone())
        .unwrap_or(FillState {
            state: "idle",
            ..FillState::default()
        })
}

/// Jobs that hold builds, depth-first, with their newest build number.
fn buildable(nodes: Vec<JobNode>, out: &mut Vec<(String, Option<u64>, bool)>) {
    for n in nodes {
        if matches!(
            n.kind,
            JobKind::Pipeline | JobKind::Freestyle | JobKind::Other
        ) {
            let last = n.last_build.as_ref();
            out.push((
                n.full_name,
                last.map(|b| b.number),
                last.is_some_and(|b| b.building),
            ));
        }
        if let Some(kids) = n.children {
            buildable(kids, out);
        }
    }
}

/// Fill the cache for every job of the controller, [`PARALLEL`] jobs at a
/// time; a job whose newest build is cached and finished costs nothing.
pub async fn run_fill(
    ctx: Arc<dyn JenkinsCtx>,
    ctl: JenkinsController,
    state: Arc<Mutex<FillState>>,
    stop: Arc<AtomicBool>,
) -> Result<()> {
    let pool = ctx.pool();
    let pattern = VersionPattern::new(ctl.version_pattern.as_deref())?;
    let c = controllers::client_for(ctx.as_ref(), &ctl)
        .await
        .map_err(Error::from)?;
    let tree = jobs::job_tree(&c, None, 4).await.map_err(Error::from)?;
    let mut all = Vec::new();
    buildable(tree, &mut all);
    state.lock().unwrap_or_else(|p| p.into_inner()).jobs_total = all.len();
    let (pool, c, pattern, id, stop) = (&pool, &c, &pattern, &ctl.id, &*stop);
    let mut runs = stream::iter(all)
        .map(|(job, newest, building)| async move {
            if stop.load(Ordering::Relaxed) {
                return Ok(0);
            }
            let cached = facts::newest(pool, id, &job).await?;
            let up_to_date = newest.is_none()
                || (!building && cached.is_some_and(|f| Some(f.number) == newest && !f.building));
            if up_to_date {
                return Ok(0);
            }
            facts::refresh(pool, c, id, pattern, &job, Some(newest), false)
                .await
                .map(|r| r.builds)
        })
        .buffer_unordered(PARALLEL);
    while let Some(r) = runs.next().await {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let mut s = state.lock().unwrap_or_else(|p| p.into_inner());
        s.jobs_done += 1;
        match r {
            Ok(n) => s.builds_added += n,
            Err(e) => s.error = Some(e.to_string()),
        }
    }
    Ok(())
}

/// POST …/facts/fill → 202 — start the fill, or answer the running one.
async fn start_fill(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Path(id): Path<Id>,
) -> ApiResult<(StatusCode, Json<FillState>)> {
    let ctl = controllers::get(&ctx.pool(), &id).await?;
    let fill = {
        let mut fills = FILLS.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(f) = fills
            .get(&ctl.id)
            .filter(|(s, _)| s.lock().unwrap_or_else(|p| p.into_inner()).state == "running")
        {
            return Ok((StatusCode::ACCEPTED, Json(snapshot(Some(f.clone())))));
        }
        let f: Fill = (
            Arc::new(Mutex::new(FillState {
                state: "running",
                started_at: Some(fmt(Utc::now())),
                ..FillState::default()
            })),
            Arc::new(AtomicBool::new(false)),
        );
        fills.insert(ctl.id.clone(), f.clone());
        f
    };
    let (state, stop) = fill.clone();
    tokio::spawn(async move {
        let r = run_fill(ctx, ctl, state.clone(), stop.clone()).await;
        let mut s = state.lock().unwrap_or_else(|p| p.into_inner());
        s.finished_at = Some(fmt(Utc::now()));
        s.state = match r {
            _ if stop.load(Ordering::Relaxed) => "cancelled",
            Ok(()) => "done",
            Err(e) => {
                s.error = Some(e.to_string());
                "failed"
            }
        };
    });
    Ok((StatusCode::ACCEPTED, Json(snapshot(Some(fill)))))
}

/// GET …/facts/fill — the progress line.
async fn fill_state(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Path(id): Path<Id>,
) -> ApiResult<Json<FillState>> {
    let ctl = controllers::get(&ctx.pool(), &id).await?;
    Ok(Json(snapshot(fill_of(&ctl.id))))
}

/// DELETE …/facts/fill — cancel; what it cached stays.
async fn cancel_fill(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Path(id): Path<Id>,
) -> ApiResult<Json<FillState>> {
    let ctl = controllers::get(&ctx.pool(), &id).await?;
    let fill = fill_of(&ctl.id);
    if let Some((s, stop)) = &fill {
        let mut s = s.lock().unwrap_or_else(|p| p.into_inner());
        if s.state == "running" {
            stop.store(true, Ordering::Relaxed);
            s.state = "cancelled";
        }
    }
    Ok(Json(snapshot(fill)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builds::BuildParam;
    use crate::facts::StageTick;
    use serde_json::json;

    fn build(number: u64, result: Option<&str>, duration_ms: i64) -> BuildFacts {
        BuildFacts {
            controller_id: "c1".into(),
            job: "shop/api".into(),
            number,
            result: result.map(str::to_string),
            building: result.is_none(),
            timestamp: number as i64,
            duration_ms,
            display_name: format!("#{number} - release/1.02.03 [abc{number:04}]"),
            description: None,
            version: Some("1.02.03".into()),
            branch: Some("origin/release/1.02.03".into()),
            commit: Some(format!("abc{number:04}ff")),
            parameters: vec![
                BuildParam {
                    name: "TARGET".into(),
                    value: Some(json!("staging-eu")),
                    secret: false,
                },
                BuildParam {
                    name: "PASS".into(),
                    value: None,
                    secret: true,
                },
            ],
            started_by: Some("A. Person".into()),
            stages: None,
        }
    }

    #[test]
    fn a_search_names_the_fields_it_matched() {
        let f = build(12, Some("SUCCESS"), 1);
        assert_eq!(matches(&f, "1.02.03"), ["version", "branch", "name"]);
        assert_eq!(matches(&f, "STAGING"), ["parameter"]);
        assert_eq!(matches(&f, "a. per"), ["person"]);
        assert_eq!(matches(&f, "abc0012"), ["commit", "name"]);
        assert_eq!(
            matches(&f, "c0012ff"),
            Vec::<&str>::new(),
            "a commit matches by prefix"
        );
        assert_eq!(
            matches(&f, "abc"),
            ["name"],
            "under 4 characters is not a commit"
        );
        assert!(
            matches(&f, "PASS").is_empty(),
            "a parameter's name is not its value"
        );
        assert!(matches(&f, "  ").is_empty());
        // An image tag finds exactly its build.
        assert_eq!(matches(&f, "1.02.03-12-abc0012"), ["version"]);
        assert!(matches(&build(13, Some("SUCCESS"), 1), "1.02.03-12-abc0012").is_empty());
    }

    #[test]
    fn image_tags_split_into_version_and_number() {
        assert_eq!(
            image_tag("1.02.03-12-abc1234"),
            Some(("1.02.03".into(), 12))
        );
        assert_eq!(image_tag("v4.1.2-217-5e0c9ab"), Some(("4.1.2".into(), 217)));
        assert_eq!(image_tag("1.02.03"), None);
        assert_eq!(image_tag("feature-12-abc1234"), None);
        assert_eq!(image_tag("1.2-x-abc1234"), None);
        assert_eq!(image_tag("1.2-3-xyz"), None);
    }

    #[test]
    fn results_filter_by_word_or_running() {
        let ok = build(1, Some("SUCCESS"), 1);
        let run = build(2, None, 1);
        assert!(
            WantResult::parse(Some("success")).matches(&ok)
                && !WantResult::parse(Some("failure")).matches(&ok)
        );
        assert!(
            WantResult::parse(Some("running")).matches(&run)
                && !WantResult::parse(Some("running")).matches(&ok)
        );
        assert!(WantResult::parse(None).matches(&run) && WantResult::parse(Some("")).matches(&run));
    }

    #[test]
    fn the_summary_counts_finished_builds_and_the_stage_that_fails_most() {
        let tick = |name: &str, status: &str| StageTick {
            name: name.into(),
            status: status.into(),
            duration_ms: 1,
        };
        let mut rows = vec![
            build(6, None, 999_999),
            build(5, Some("FAILURE"), 40),
            build(4, Some("SUCCESS"), 10),
            build(3, Some("FAILURE"), 30),
            build(2, Some("UNSTABLE"), 20),
            build(1, Some("ABORTED"), 50),
        ];
        rows[1].stages = Some(vec![tick("Build", "success"), tick("Test", "failure")]);
        rows[3].stages = Some(vec![tick("Build", "failed"), tick("Test", "skipped")]);
        rows[4].stages = Some(vec![tick("Build", "success"), tick("Test", "unstable")]);
        let s = summary(&rows);
        assert_eq!((s.builds, s.finished, s.succeeded), (6, 5, 1));
        assert_eq!(s.success_rate, Some(0.2));
        assert_eq!(
            s.median_duration_ms,
            Some(30),
            "running builds are left out"
        );
        assert_eq!(
            s.failing_stage,
            Some(FailingStage {
                name: "Test".into(),
                failures: 2,
                of_failures: 3
            })
        );
        assert_eq!(
            s.durations.first().map(|d| d.number),
            Some(1),
            "oldest first"
        );
        assert_eq!(s.durations.last().map(|d| d.number), Some(6));
        // Even count: the mean of the two middle ones; nothing finished: no rate.
        assert_eq!(summary(&rows[2..]).median_duration_ms, Some(25));
        let none = summary(&rows[..1]);
        assert_eq!(
            (
                none.success_rate,
                none.median_duration_ms,
                none.failing_stage
            ),
            (None, None, None)
        );
        // Only the newest PAGE builds count.
        let many: Vec<BuildFacts> = (1..=40)
            .rev()
            .map(|n| build(n, Some("SUCCESS"), n as i64))
            .collect();
        assert_eq!(summary(&many).builds, PAGE);
    }
}
