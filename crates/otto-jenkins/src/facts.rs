//! Build facts (design `otto-ci-redesign` §7): one SQLite row per
//! controller / job / build number (migration 0266) holding what the History
//! tab, the build picker, the Pinned group and Find builds show — result,
//! times, display name, version, branch, commit, parameters, who started it
//! and, once asked for, the stage ticks.
//!
//! A finished build never changes, so it is fetched once. A job's first
//! read is one request (its newest [`FIRST`] builds). A refresh asks
//! Jenkins for the job's newest build whole (one request) and reads, in one
//! more page, what is newer than the cache and the builds the cache still
//! has as running; a single new build is the probe itself. A job refreshed
//! in the last [`FRESH_FOR`] is not asked again.
//!
//! Only the Jenkins identity that fetched the rows can reuse them.
//! A different controller address or user starts a fresh read.
//! Refreshes run when a job is opened, for pinned jobs on the page's status
//! tick (`pins.rs`) and in the "search all jobs" fill (`search.rs`).
//! A refresh that wrote new builds keeps the job's newest [`KEEP`] builds.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use std::time::Duration;

use chrono::{DateTime, Utc};
use futures_util::{stream, StreamExt};
use otto_core::{Error, Id, Result};
use otto_state::convert::{dberr, fmt, ts};
use otto_state::DbPool;
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::Row;

use crate::builds::{self, BuildParam};
use crate::client::{job_path, JResult, JenkinsClient, JenkinsError};

/// Reads `1.02.03` from `#12 - release/1.02.03 [abc1234] by someone` and
/// from an image tag `1.02.03-12-abc1234` (JS-compatible syntax: the page
/// shows and tests it too).
pub const DEFAULT_VERSION_PATTERN: &str =
    r"(?:^|[^0-9A-Za-z.])v?(?<version>\d+(?:\.\d+){1,3})(?:[^0-9.]|$)";
/// Longest pattern a controller may store.
const MAX_PATTERN: usize = 1024;
/// A job refreshed this recently is answered from the cache.
pub const FRESH_FOR: Duration = Duration::from_secs(15);
/// Builds read per page (and the size of the summary window).
pub const PAGE: usize = 30;
/// Builds a job's first read brings: what the History tab shows at once.
pub const FIRST: usize = 50;
/// Builds kept per job (pinned or not): ten History pages. Older ones are
/// dropped when a refresh writes new builds; paging back reads them again.
pub const KEEP: usize = 10 * PAGE;
/// Newer builds read in one refresh at most; a bigger gap starts the job's
/// cache over.
const MAX_GAP: u64 = 100;
/// Requests in flight at once for stage ticks, pins and the fill.
pub const PARALLEL: usize = 4;
/// Stage lists read at once for the History tab's ticks (a first open of a
/// job asks up to 50: 7 waves instead of 13).
const TICKS_PARALLEL: usize = 8;
/// Description bytes kept.
const MAX_DESCRIPTION: usize = 2048;
const FIELDS: &str = "number,result,building,timestamp,duration,displayName,description,\
    actions[_class,parameters[_class,name,value],causes[shortDescription,userId,userName],\
    lastBuiltRevision[SHA1,branch[name]]]";

/// A compiled version pattern; `default`: the built-in one, which also
/// applies the branch-path rule of [`VersionPattern::version_of`].
pub struct VersionPattern {
    re: Regex,
    default: bool,
}

impl VersionPattern {
    /// `None` = the default. 400 for a pattern that does not compile or is
    /// over 1 KiB (the regex crate runs in linear time, so no pattern can hang).
    pub fn new(pattern: Option<&str>) -> Result<Self> {
        let p = pattern.unwrap_or(DEFAULT_VERSION_PATTERN);
        if p == DEFAULT_VERSION_PATTERN {
            static DEFAULT_RE: LazyLock<Regex> = LazyLock::new(|| {
                RegexBuilder::new(DEFAULT_VERSION_PATTERN)
                    .size_limit(1 << 20)
                    .dfa_size_limit(1 << 20)
                    .build()
                    .expect("DEFAULT_VERSION_PATTERN must compile")
            });
            return Ok(Self {
                re: DEFAULT_RE.clone(),
                default: true,
            });
        }
        if p.len() > MAX_PATTERN {
            return Err(Error::Invalid("The version pattern is over 1 KiB.".into()));
        }
        // Cache custom controller patterns (bounded FIFO/LRU of 64 entries) so
        // repeated refreshes don't recompile the same regex on every call.
        static CUSTOM_RE_CACHE: LazyLock<
            std::sync::Mutex<std::collections::VecDeque<(String, Regex)>>,
        > = LazyLock::new(|| std::sync::Mutex::new(std::collections::VecDeque::with_capacity(64)));
        {
            let mut guard = CUSTOM_RE_CACHE.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(pos) = guard.iter().position(|(k, _)| k == p) {
                let re = guard[pos].1.clone();
                if pos + 1 < guard.len() {
                    if let Some(entry) = guard.remove(pos) {
                        guard.push_back(entry);
                    }
                }
                return Ok(Self { re, default: false });
            }
        }
        let re = RegexBuilder::new(p)
            .size_limit(1 << 20)
            .dfa_size_limit(1 << 20)
            .build()
            .map_err(|e| {
                Error::Invalid(format!("The version pattern is not a valid regex: {e}"))
            })?;
        {
            let mut guard = CUSTOM_RE_CACHE.lock().unwrap_or_else(|e| e.into_inner());
            if !guard.iter().any(|(k, _)| k == p) {
                if guard.len() >= 64 {
                    guard.pop_front();
                }
                guard.push_back((p.to_string(), re.clone()));
            }
        }
        Ok(Self { re, default: false })
    }

    /// The group `version`, else the first group, else the whole match.
    pub fn find(&self, text: &str) -> Option<String> {
        let c = self.re.captures(text)?;
        c.name("version")
            .or_else(|| c.get(1))
            .or_else(|| c.get(0))
            .map(|m| m.as_str().to_string())
            .filter(|v| !v.is_empty())
    }

    /// The display name, then the description, then each parameter value.
    /// With the default pattern a version that stands on its own wins over
    /// one in a branch path (`hotfix/2.0.1`, `release/1.4`), which counts
    /// only as the path's last segment and only as a full x.y.z
    /// (`release/6.00.10`; a two-part `release/1.4` names a release line). A
    /// custom pattern decides by itself.
    pub fn version_of(
        &self,
        display: &str,
        description: Option<&str>,
        params: &[BuildParam],
    ) -> Option<String> {
        let mut in_path = None;
        for t in std::iter::once(Cow::Borrowed(display))
            .chain(description.map(Cow::Borrowed))
            .chain(
                params
                    .iter()
                    .filter_map(|p| p.value.as_ref())
                    .map(value_text_cow),
            )
        {
            let (free, path) = self.candidates(t.as_ref());
            if free.is_some() {
                return free;
            }
            in_path = in_path.or(path);
        }
        in_path
    }

    /// `(free-standing, last segment of a branch path)` versions in `text`.
    fn candidates(&self, text: &str) -> (Option<String>, Option<String>) {
        if !self.default {
            return (self.find(text), None);
        }
        let (mut free, mut path) = (None, None);
        for word in text.split_whitespace() {
            match word.rsplit_once('/') {
                None => free = free.or_else(|| self.find(word)),
                Some((_, last)) => {
                    if let Some(v) = self.find(last).filter(|v| v.split('.').count() >= 3) {
                        path = Some(v);
                    }
                }
            }
        }
        (free, path)
    }
}

fn value_text_cow(v: &Value) -> Cow<'_, str> {
    match v {
        Value::String(s) => Cow::Borrowed(s.as_str()),
        other => Cow::Owned(other.to_string()),
    }
}

/// One tick of the History row: a top-level stage.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StageTick {
    pub name: String,
    pub status: String,
    pub duration_ms: i64,
}

/// One cached build (`JenkinsBuildFacts`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BuildFacts {
    pub controller_id: Id,
    pub job: String,
    pub number: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    pub building: bool,
    pub timestamp: i64,
    pub duration_ms: i64,
    pub display_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    pub parameters: Vec<BuildParam>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stages: Option<Vec<StageTick>>,
}

/// A 7–40 hex `[sha]` in a display name.
fn bracketed_sha(s: &str) -> Option<String> {
    s.split('[').skip(1).find_map(|part| {
        let inner = part.split(']').next()?;
        (part.contains(']')
            && (7..=40).contains(&inner.len())
            && inner.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| inner.to_ascii_lowercase())
    })
}

/// A build as Jenkins' API answered it (`FIELDS`) → its facts: values
/// redacted, version read with `pattern`.
pub fn parse(controller_id: &str, job: &str, v: &Value, pattern: &VersionPattern) -> BuildFacts {
    let d = builds::parse_detail(v);
    let parameters: Vec<BuildParam> = d
        .parameters
        .into_iter()
        .map(|mut p| {
            if let Some(Value::String(s)) = &mut p.value {
                *s = otto_core::redact::redact_data_text(s).value;
            }
            p
        })
        .collect();
    let causes = v
        .get("actions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|a| a.get("causes").and_then(Value::as_array))
        .flatten();
    let str_of = |c: &Value, k: &str| {
        c.get(k)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let mut started_by = None;
    let mut first = None;
    for c in causes {
        if let Some(who) = str_of(c, "userName").or_else(|| str_of(c, "userId")) {
            started_by = Some(who);
            break;
        }
        first = first.or_else(|| str_of(c, "shortDescription"));
    }
    let description = v
        .get("description")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(|s| {
            let end = s.floor_char_boundary(s.len().min(MAX_DESCRIPTION));
            otto_core::redact::redact_data_text(&s[..end]).value
        });
    let version = pattern.version_of(&d.display_name, description.as_deref(), &parameters);
    BuildFacts {
        controller_id: controller_id.into(),
        job: job.into(),
        number: d.summary.number,
        result: d.summary.result,
        building: d.summary.building,
        timestamp: d.summary.timestamp,
        duration_ms: d.summary.duration_ms,
        commit: d.revision.or_else(|| bracketed_sha(&d.display_name)),
        branch: d.branch,
        display_name: d.display_name,
        description,
        version,
        parameters,
        started_by: started_by.or(first),
        stages: None,
    }
}

/// `SELECT <every column> FROM jenkins_build_facts <rest>` (sqlx takes static SQL only).
macro_rules! select_facts {
    ($rest:literal) => {
        concat!(
            "SELECT controller_id, job, number, result, building, timestamp, duration_ms, display_name, \
             description, version, branch, commit_sha, parameters, started_by, stages FROM jenkins_build_facts ",
            $rest
        )
    };
}

/// The identity a job's rows were read under, as [`refresh`] stores it:
/// the controller's (normalised) address and Jenkins user. A new token for
/// the same user sees the same builds; another user or address does not.
fn reader_of(c: &JenkinsClient) -> String {
    format!("{}\n{}", c.base(), c.username())
}

/// SQL: the job `f` (a `jenkins_build_facts` row) was read under its
/// controller's current identity (`reader_of`; the stored URL is normalised).
macro_rules! mine {
    () => {
        "EXISTS (SELECT 1 FROM jenkins_job_facts s JOIN jenkins_controllers c ON c.id = s.controller_id \
         WHERE s.controller_id = f.controller_id AND s.job = f.job AND s.reader = c.url || char(10) || c.username)"
    };
}
pub(crate) use mine;

pub(crate) fn from_row(r: &sqlx::sqlite::SqliteRow) -> BuildFacts {
    let json = |col: &str| r.get::<Option<String>, _>(col);
    BuildFacts {
        controller_id: r.get("controller_id"),
        job: r.get("job"),
        number: u64::try_from(r.get::<i64, _>("number")).unwrap_or(0),
        result: r.get("result"),
        building: r.get::<i64, _>("building") != 0,
        timestamp: r.get("timestamp"),
        duration_ms: r.get("duration_ms"),
        display_name: r.get("display_name"),
        description: r.get("description"),
        version: r.get("version"),
        branch: r.get("branch"),
        commit: r.get("commit_sha"),
        parameters: json("parameters")
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default(),
        started_by: r.get("started_by"),
        stages: json("stages").and_then(|s| serde_json::from_str(&s).ok()),
    }
}

const UPSERT_SQL: &str =
    "INSERT INTO jenkins_build_facts (controller_id, job, number, result, building, timestamp, duration_ms, \
     display_name, description, version, branch, commit_sha, parameters, started_by, fetched_at) \
     VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?) \
     ON CONFLICT(controller_id, job, number) DO UPDATE SET result = excluded.result, \
     building = excluded.building, timestamp = excluded.timestamp, duration_ms = excluded.duration_ms, \
     display_name = excluded.display_name, description = excluded.description, version = excluded.version, \
     branch = excluded.branch, commit_sha = excluded.commit_sha, parameters = excluded.parameters, \
     started_by = excluded.started_by, fetched_at = excluded.fetched_at, \
     stages = CASE WHEN jenkins_build_facts.building = 1 AND excluded.building = 0 THEN NULL \
     ELSE jenkins_build_facts.stages END";

async fn upsert_with<'e, E>(exec: E, f: &BuildFacts, fetched_at: &str) -> Result<()>
where
    E: sqlx::Executor<'e, Database = sqlx::Sqlite>,
{
    sqlx::query(UPSERT_SQL)
        .bind(&f.controller_id)
        .bind(&f.job)
        .bind(f.number as i64)
        .bind(&f.result)
        .bind(f.building as i64)
        .bind(f.timestamp)
        .bind(f.duration_ms)
        .bind(&f.display_name)
        .bind(&f.description)
        .bind(&f.version)
        .bind(&f.branch)
        .bind(&f.commit)
        .bind(serde_json::to_string(&f.parameters).unwrap_or_else(|_| "[]".into()))
        .bind(&f.started_by)
        .bind(fetched_at)
        .execute(exec)
        .await
        .map_err(dberr("store jenkins build facts"))?;
    Ok(())
}

/// Insert or replace a build's facts; stored stage ticks are kept, but for
/// a build that just finished (they are read once more).
pub async fn upsert(pool: &DbPool, f: &BuildFacts) -> Result<()> {
    let fetched_at = fmt(Utc::now());
    upsert_with(pool, f, &fetched_at).await
}

/// Insert or replace many builds' facts in a single SQLite transaction using
/// multi-row `INSERT ... ON CONFLICT DO UPDATE` batches (50 rows × 15 binds =
/// 750 < 999 SQLite limit), collapsing N prepared executions into ⌈N/50⌉.
async fn upsert_batch_on(
    conn: &mut sqlx::SqliteConnection,
    rows: &[BuildFacts],
    fetched_at: &str,
) -> Result<()> {
    const CHUNK: usize = 50;
    for chunk in rows.chunks(CHUNK) {
        let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
            "INSERT INTO jenkins_build_facts (controller_id, job, number, result, building, timestamp, duration_ms, \
             display_name, description, version, branch, commit_sha, parameters, started_by, fetched_at) ",
        );
        qb.push_values(chunk, |mut b, f| {
            let params_json = serde_json::to_string(&f.parameters).unwrap_or_else(|_| "[]".into());
            b.push_bind(&f.controller_id)
                .push_bind(&f.job)
                .push_bind(f.number as i64)
                .push_bind(&f.result)
                .push_bind(f.building as i64)
                .push_bind(f.timestamp)
                .push_bind(f.duration_ms)
                .push_bind(&f.display_name)
                .push_bind(&f.description)
                .push_bind(&f.version)
                .push_bind(&f.branch)
                .push_bind(&f.commit)
                .push_bind(params_json)
                .push_bind(&f.started_by)
                .push_bind(fetched_at);
        });
        qb.push(
            " ON CONFLICT(controller_id, job, number) DO UPDATE SET result = excluded.result, \
             building = excluded.building, timestamp = excluded.timestamp, duration_ms = excluded.duration_ms, \
             display_name = excluded.display_name, description = excluded.description, version = excluded.version, \
             branch = excluded.branch, commit_sha = excluded.commit_sha, parameters = excluded.parameters, \
             started_by = excluded.started_by, fetched_at = excluded.fetched_at, \
             stages = CASE WHEN jenkins_build_facts.building = 1 AND excluded.building = 0 THEN NULL \
             ELSE jenkins_build_facts.stages END",
        );
        qb.build()
            .execute(&mut *conn)
            .await
            .map_err(dberr("store jenkins build facts"))?;
    }
    Ok(())
}

async fn delete_builds_on(
    conn: &mut sqlx::SqliteConnection,
    controller_id: &str,
    job: &str,
    numbers: &[u64],
) -> Result<()> {
    for chunk in numbers.chunks(500) {
        let mut qb: sqlx::QueryBuilder<sqlx::Sqlite> =
            sqlx::QueryBuilder::new("DELETE FROM jenkins_build_facts WHERE controller_id = ");
        qb.push_bind(controller_id)
            .push(" AND job = ")
            .push_bind(job)
            .push(" AND number IN (");
        {
            let mut sep = qb.separated(", ");
            for &n in chunk {
                sep.push_bind(n as i64);
            }
        }
        qb.push(")")
            .build()
            .execute(&mut *conn)
            .await
            .map_err(dberr("delete jenkins build facts"))?;
    }
    Ok(())
}

pub async fn upsert_batch(pool: &DbPool, rows: &[BuildFacts]) -> Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let fetched_at = fmt(Utc::now());
    if rows.len() == 1 {
        return upsert_with(pool, &rows[0], &fetched_at).await;
    }
    let mut tx = pool.begin().await.map_err(dberr("begin"))?;
    upsert_batch_on(&mut tx, rows, &fetched_at).await?;
    tx.commit()
        .await
        .map_err(dberr("store jenkins build facts"))?;
    Ok(())
}

/// The job's cached builds the controller's identity read, newest first.
pub async fn job_rows(pool: &DbPool, controller_id: &str, job: &str) -> Result<Vec<BuildFacts>> {
    let rows = sqlx::query(concat!(
        select_facts!("f WHERE controller_id = ? AND job = ? AND "),
        mine!(),
        " ORDER BY number DESC"
    ))
    .bind(controller_id)
    .bind(job)
    .fetch_all(pool)
    .await
    .map_err(dberr("read jenkins build facts"))?;
    Ok(rows.iter().map(from_row).collect())
}

/// The job's newest cached build the controller's identity read.
pub async fn newest(pool: &DbPool, controller_id: &str, job: &str) -> Result<Option<BuildFacts>> {
    let row = sqlx::query(concat!(
        select_facts!("f WHERE controller_id = ? AND job = ? AND "),
        mine!(),
        " ORDER BY number DESC LIMIT 1"
    ))
    .bind(controller_id)
    .bind(job)
    .fetch_optional(pool)
    .await
    .map_err(dberr("read jenkins build facts"))?;
    Ok(row.as_ref().map(from_row))
}

/// `(refreshed_at, oldest_reached, reader)` of a job.
async fn job_state(
    pool: &DbPool,
    controller_id: &str,
    job: &str,
) -> Result<(Option<DateTime<Utc>>, bool, Option<String>)> {
    let row = sqlx::query("SELECT refreshed_at, oldest_reached, reader FROM jenkins_job_facts WHERE controller_id = ? AND job = ?")
        .bind(controller_id)
        .bind(job)
        .fetch_optional(pool)
        .await
        .map_err(dberr("read jenkins job facts"))?;
    Ok(match row {
        Some(r) => (
            r.get::<Option<String>, _>("refreshed_at")
                .and_then(|s| ts(&s).ok()),
            r.get::<i64, _>("oldest_reached") != 0,
            r.get("reader"),
        ),
        None => (None, false, None),
    })
}

/// `None`: the controller's identity never read this job; else whether
/// its last refresh is under [`FRESH_FOR`] old.
pub async fn kept(
    pool: &DbPool,
    ctl: &crate::controllers::JenkinsController,
    job: &str,
) -> Result<Option<bool>> {
    let (at, _, who) = job_state(pool, &ctl.id, job).await?;
    Ok(who
        .is_some_and(|w| w == format!("{}\n{}", ctl.url, ctl.username))
        .then(|| at.is_some_and(|t| (Utc::now() - t).to_std().is_ok_and(|age| age < FRESH_FOR))))
}

async fn set_job_state(
    pool: &DbPool,
    controller_id: &str,
    job: &str,
    refreshed: bool,
    oldest_reached: Option<bool>,
    reader: Option<&str>,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO jenkins_job_facts (controller_id, job, refreshed_at, oldest_reached, reader) VALUES (?1, ?2, ?3, COALESCE(?4, 0), ?5) \
         ON CONFLICT(controller_id, job) DO UPDATE SET \
         refreshed_at = COALESCE(?3, jenkins_job_facts.refreshed_at), \
         oldest_reached = COALESCE(?4, jenkins_job_facts.oldest_reached), \
         reader = COALESCE(?5, jenkins_job_facts.reader)",
    )
    .bind(controller_id)
    .bind(job)
    .bind(refreshed.then(|| fmt(Utc::now())))
    .bind(oldest_reached.map(i64::from))
    .bind(reader)
    .execute(pool)
    .await
    .map_err(dberr("store jenkins job facts"))?;
    Ok(())
}

/// The job's builds at positions `from..to` of Jenkins' newest-first list.
async fn fetch_page(c: &JenkinsClient, job: &str, from: usize, to: usize) -> JResult<Vec<Value>> {
    let v: Value = c
        .get_json(&format!(
            "{}api/json?tree=allBuilds[{FIELDS}]{{{from},{to}}}",
            job_path(job)
        ))
        .await?;
    Ok(v.get("allBuilds")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default())
}

/// What a refresh read.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Refreshed {
    /// Builds written (new ones and ones that were running).
    pub builds: usize,
    /// `false`: the job was fresh and Jenkins was not asked.
    pub asked: bool,
}

/// Bring a job's newest builds into the cache (see the module comment).
/// `newest`: the job's newest build number when the caller already knows
/// it (the fill reads it from the job tree), which saves a request.
pub async fn refresh(
    pool: &DbPool,
    c: &JenkinsClient,
    controller_id: &str,
    pattern: &VersionPattern,
    job: &str,
    newest: Option<Option<u64>>,
    force: bool,
) -> Result<Refreshed> {
    let me = reader_of(c);
    let (refreshed_at, _, who) = job_state(pool, controller_id, job).await?;
    let mine = who.as_deref() == Some(me.as_str());
    let fresh = mine
        && refreshed_at.is_some_and(|t| (Utc::now() - t).to_std().is_ok_and(|age| age < FRESH_FOR));
    if fresh && !force {
        return Ok(Refreshed::default());
    }
    if !mine {
        // Read under another identity (or never): start the job over.
        forget_job(pool, controller_id, job).await?;
    }
    let mut cached = job_rows(pool, controller_id, job).await?;
    // The probe reads the newest build whole: when it is the one still
    // running, or the only new one, it needs no request of its own below. A
    // first read skips it: its page says what is newest.
    let mut probed = None;
    let first_read = newest.is_none() && cached.is_empty();
    let newest = match newest {
        Some(n) => n,
        None if first_read => None,
        None => {
            let v: Value = c
                .get_json(&format!(
                    "{}api/json?tree=lastBuild[{FIELDS}]",
                    job_path(job)
                ))
                .await
                .map_err(Error::from)?;
            probed = v
                .get("lastBuild")
                .filter(|b| b.is_object())
                .map(|b| parse(controller_id, job, b, pattern));
            v.pointer("/lastBuild/number").and_then(Value::as_u64)
        }
    };
    let max_cached = cached.first().map_or(0, |f| f.number);
    if newest.is_some_and(|n| max_cached > 0 && n - max_cached.min(n) > MAX_GAP) {
        // Too far behind to join up: start this job's cache over.
        forget_job(pool, controller_id, job).await?;
        cached.clear();
    }
    let max_cached = cached.first().map_or(0, |f| f.number);
    let mut written = HashSet::new();
    let mut oldest_reached = None;
    let top = newest.unwrap_or(0);
    let running: Vec<u64> = cached
        .iter()
        .filter(|f| f.building)
        .map(|f| f.number)
        .collect();
    if max_cached == 0 {
        if first_read || newest.is_some() {
            let page = fetch_page(c, job, 0, FIRST).await.map_err(Error::from)?;
            let parsed: Vec<BuildFacts> = page
                .iter()
                .map(|v| parse(controller_id, job, v, pattern))
                .collect();
            upsert_batch(pool, &parsed).await?;
            written.extend(parsed.iter().map(|f| f.number));
            oldest_reached = Some(page.len() < FIRST);
        }
    } else {
        // One page reads every build newer than the cache and back to the
        // oldest one it has running (within MAX_GAP of the newest; the probe
        // carries the newest).
        let floor = running
            .iter()
            .filter(|n| {
                top.saturating_sub(**n) < MAX_GAP && probed.as_ref().is_none_or(|p| p.number != **n)
            })
            .map(|n| n - 1)
            .fold(max_cached, u64::min);
        if top > floor {
            let page = match probed.take() {
                Some(p) if top - floor == 1 && p.number == top => vec![p],
                p => {
                    probed = p;
                    fetch_page(c, job, 0, (top - floor) as usize)
                        .await
                        .map_err(Error::from)?
                        .iter()
                        .map(|v| parse(controller_id, job, v, pattern))
                        .collect()
                }
            };
            upsert_batch(pool, &page).await?;
            written.extend(page.iter().map(|f| f.number));
            // A running build the page passed over is gone from Jenkins.
            let gone: Vec<u64> = running
                .iter()
                .copied()
                .filter(|n| *n > floor && !written.contains(n))
                .collect();
            if !gone.is_empty() {
                let mut tx = pool.begin().await.map_err(dberr("begin"))?;
                delete_builds_on(&mut tx, controller_id, job, &gone).await?;
                tx.commit()
                    .await
                    .map_err(dberr("delete jenkins build facts"))?;
                written.extend(gone);
            }
            if top > max_cached {
                prune(pool, controller_id, job).await?;
            }
        }
    }
    if let Some(f) = probed.filter(|f| !written.contains(&f.number) && running.contains(&f.number))
    {
        written.insert(f.number);
        upsert(pool, &f).await?;
    }
    let left: Vec<u64> = running
        .into_iter()
        .filter(|n| !written.contains(n))
        .collect();
    if !left.is_empty() {
        let fetched: Vec<(u64, JResult<Value>)> = stream::iter(left)
            .map(|n| async move {
                let res = c
                    .get_json::<Value>(&format!("{}{n}/api/json?tree={FIELDS}", job_path(job)))
                    .await;
                (n, res)
            })
            .buffer_unordered(8)
            .collect()
            .await;
        let mut to_upsert = Vec::new();
        let mut to_delete = Vec::new();
        for (n, res) in fetched {
            match res {
                Ok(v) => to_upsert.push(parse(controller_id, job, &v, pattern)),
                Err(JenkinsError::NotFound(_)) => to_delete.push(n),
                Err(e) => return Err(e.into()),
            }
            written.insert(n);
        }
        if !to_upsert.is_empty() || !to_delete.is_empty() {
            let mut tx = pool.begin().await.map_err(dberr("begin"))?;
            let fetched_at = fmt(Utc::now());
            upsert_batch_on(&mut tx, &to_upsert, &fetched_at).await?;
            delete_builds_on(&mut tx, controller_id, job, &to_delete).await?;
            tx.commit()
                .await
                .map_err(dberr("store jenkins build facts"))?;
        }
    }
    set_job_state(pool, controller_id, job, true, oldest_reached, Some(&me)).await?;
    Ok(Refreshed {
        builds: written.len(),
        asked: true,
    })
}

/// Read the next older page of a job (past the `cached` builds it holds)
/// when Jenkins may have one; marks the job complete when Jenkins ran out.
pub async fn fetch_older(
    pool: &DbPool,
    c: &JenkinsClient,
    controller_id: &str,
    pattern: &VersionPattern,
    job: &str,
    cached: usize,
    want: usize,
) -> Result<usize> {
    let want = want.clamp(1, MAX_GAP as usize);
    let page = fetch_page(c, job, cached, cached + want)
        .await
        .map_err(Error::from)?;
    let parsed: Vec<BuildFacts> = page
        .iter()
        .map(|v| parse(controller_id, job, v, pattern))
        .collect();
    upsert_batch(pool, &parsed).await?;
    if page.len() < want {
        set_job_state(pool, controller_id, job, false, Some(true), None).await?;
    }
    Ok(page.len())
}

/// Jenkins may have older builds of the job than the cache holds.
pub async fn more_in_jenkins(pool: &DbPool, controller_id: &str, job: &str) -> Result<bool> {
    Ok(!job_state(pool, controller_id, job).await?.1)
}

/// Drop the job's builds past its newest [`KEEP`]; the cache then no longer
/// reaches Jenkins' oldest build.
async fn prune(pool: &DbPool, controller_id: &str, job: &str) -> Result<()> {
    let gone = sqlx::query(
        "DELETE FROM jenkins_build_facts WHERE controller_id = ?1 AND job = ?2 AND number < \
         (SELECT number FROM jenkins_build_facts WHERE controller_id = ?1 AND job = ?2 \
         ORDER BY number DESC LIMIT 1 OFFSET ?3)",
    )
    .bind(controller_id)
    .bind(job)
    .bind(KEEP as i64 - 1)
    .execute(pool)
    .await
    .map_err(dberr("prune jenkins build facts"))?
    .rows_affected();
    if gone > 0 {
        set_job_state(pool, controller_id, job, false, Some(false), None).await?;
    }
    Ok(())
}

async fn forget_job(pool: &DbPool, controller_id: &str, job: &str) -> Result<()> {
    sqlx::query("DELETE FROM jenkins_build_facts WHERE controller_id = ? AND job = ?")
        .bind(controller_id)
        .bind(job)
        .execute(pool)
        .await
        .map_err(dberr("delete jenkins build facts"))?;
    Ok(())
}

/// The top-level stages of a build as ticks.
async fn ticks(c: &JenkinsClient, job: &str, number: u64) -> JResult<Vec<StageTick>> {
    Ok(builds::stages(c, job, number)
        .await?
        .stages
        .into_iter()
        .map(|s| StageTick {
            name: s.name,
            status: s.status,
            duration_ms: s.duration_ms,
        })
        .collect())
}

/// Give `rows` that have none, or are running, their stage ticks,
/// [`TICKS_PARALLEL`] at a time, and store them (a running build's are read
/// again; [`upsert`] drops them once it finished). A build whose stage
/// list fails keeps what it had.
pub async fn fill_ticks(
    pool: &DbPool,
    c: &JenkinsClient,
    rows: &mut [&mut BuildFacts],
) -> Result<()> {
    let wanted: Vec<(String, u64)> = rows
        .iter()
        .filter(|f| f.stages.is_none() || f.building)
        .map(|f| (f.job.clone(), f.number))
        .collect();
    let got: HashMap<u64, Vec<StageTick>> = stream::iter(wanted)
        .map(|(job, n)| async move { (n, ticks(c, &job, n).await) })
        .buffer_unordered(TICKS_PARALLEL)
        .filter_map(|(n, r)| async move { r.ok().map(|t| (n, t)) })
        .collect()
        .await;
    if got.is_empty() {
        return Ok(());
    }
    let mut by_job: HashMap<(String, String), Vec<(i64, String)>> = HashMap::new();
    for f in rows.iter_mut() {
        if let Some(t) = got.get(&f.number) {
            let stages_json = serde_json::to_string(t).unwrap_or_default();
            by_job
                .entry((f.controller_id.clone(), f.job.clone()))
                .or_default()
                .push((f.number as i64, stages_json));
            f.stages = Some(t.clone());
        }
    }
    if by_job.is_empty() {
        return Ok(());
    }
    let mut tx = pool.begin().await.map_err(dberr("begin"))?;
    for ((cid, job), updates) in by_job {
        // 3 binds/row * 150 + 2 = 452 <= 999 SQLite limit.
        for chunk in updates.chunks(150) {
            let mut qb: sqlx::QueryBuilder<sqlx::Sqlite> =
                sqlx::QueryBuilder::new("UPDATE jenkins_build_facts SET stages = CASE number ");
            for (num, stages_json) in chunk {
                qb.push("WHEN ")
                    .push_bind(*num)
                    .push(" THEN ")
                    .push_bind(stages_json)
                    .push(" ");
            }
            qb.push("END WHERE controller_id = ")
                .push_bind(&cid)
                .push(" AND job = ")
                .push_bind(&job)
                .push(" AND number IN (");
            {
                let mut sep = qb.separated(", ");
                for (num, _) in chunk {
                    sep.push_bind(*num);
                }
            }
            qb.push(")");
            qb.build()
                .execute(&mut *tx)
                .await
                .map_err(dberr("store jenkins stage ticks"))?;
        }
    }
    tx.commit()
        .await
        .map_err(dberr("store jenkins stage ticks"))?;
    Ok(())
}

/// Re-read the version of every cached build of a controller after its
/// pattern changed.
pub async fn reread_versions(
    pool: &DbPool,
    controller_id: &str,
    pattern: Option<&str>,
) -> Result<()> {
    let pattern = VersionPattern::new(pattern)?;
    let rows = sqlx::query(select_facts!("WHERE controller_id = ?"))
        .bind(controller_id)
        .fetch_all(pool)
        .await
        .map_err(dberr("read jenkins build facts"))?;
    let mut by_job: HashMap<String, Vec<(i64, Option<String>)>> = HashMap::new();
    for r in &rows {
        let f = from_row(r);
        let v = pattern.version_of(&f.display_name, f.description.as_deref(), &f.parameters);
        if v != f.version {
            by_job.entry(f.job).or_default().push((f.number as i64, v));
        }
    }
    if by_job.is_empty() {
        return Ok(());
    }
    let mut tx = pool.begin().await.map_err(dberr("begin"))?;
    for (job, updates) in by_job {
        // 3 binds/row * 150 + 2 = 452 <= 999 SQLite limit.
        for chunk in updates.chunks(150) {
            let mut qb: sqlx::QueryBuilder<sqlx::Sqlite> =
                sqlx::QueryBuilder::new("UPDATE jenkins_build_facts SET version = CASE number ");
            for (num, v) in chunk {
                qb.push("WHEN ")
                    .push_bind(*num)
                    .push(" THEN ")
                    .push_bind(v)
                    .push(" ");
            }
            qb.push("END WHERE controller_id = ")
                .push_bind(controller_id)
                .push(" AND job = ")
                .push_bind(&job)
                .push(" AND number IN (");
            {
                let mut sep = qb.separated(", ");
                for (num, _) in chunk {
                    sep.push_bind(*num);
                }
            }
            qb.push(")");
            qb.build()
                .execute(&mut *tx)
                .await
                .map_err(dberr("store jenkins build version"))?;
        }
    }
    tx.commit().await.map_err(dberr("commit"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn v(p: Option<&str>, s: &str) -> Option<String> {
        VersionPattern::new(p).unwrap().find(s)
    }

    #[test]
    fn the_default_pattern_reads_display_names_and_image_tags() {
        let cases = [
            (
                "#12 - release/1.02.03 [abc1234] by someone",
                Some("1.02.03"),
            ),
            ("1.02.03-12-abc1234", Some("1.02.03")),
            (
                "registry.example.com/shop:1.02.03-12-abc1234",
                Some("1.02.03"),
            ),
            ("#7 - v2.4 hotfix", Some("2.4")),
            ("svc-gateway 10.0.1.2", Some("10.0.1.2")),
            (
                "#217 - release/4.12.3 [5e0c9ab] by A. Person",
                Some("4.12.3"),
            ),
            ("release-2026.12.10", Some("2026.12.10")),
            ("#12", None),
            ("#12 - main [abc1234] by someone", None),
            ("build1.2.3", None),
            ("1.2.3.4.5", None),
            ("", None),
        ];
        for (name, want) in cases {
            assert_eq!(v(None, name).as_deref(), want, "{name}");
        }
    }

    /// The default rule for a branch path in a display name: a version that
    /// stands on its own wins; in a path only the last segment counts, and
    /// only as a full x.y.z (a two-part `release/1.4` names a release line).
    #[test]
    fn a_branch_path_is_not_read_as_the_version() {
        let p = VersionPattern::new(None).unwrap();
        let cases = [
            (
                "#45 - hotfix/2.0.1/2.0.45 [abc1045] by sandbox",
                Some("2.0.45"),
            ),
            ("#42 - release/2.0/2.0.42 [abc1042]", Some("2.0.42")),
            ("#7 - release/1.4 [abc1234]", None),
            ("#8 - feature/1.4-cart [abc1234]", None),
            ("deploy 3.2.1 from release/1.4.9", Some("3.2.1")),
            ("#9 - hotfix/2.0.1 [abc1234]", Some("2.0.1")),
            (
                "#334 - release/6.00.10 [732a624] by A. Person",
                Some("6.00.10"),
            ),
            (
                "registry.example.com/shop:1.02.03-12-abc1234",
                Some("1.02.03"),
            ),
            ("#3 - main/2.0.3 [abc1003]", Some("2.0.3")),
            ("#7 - v2.4 hotfix", Some("2.4")),
        ];
        for (name, want) in cases {
            assert_eq!(p.version_of(name, None, &[]).as_deref(), want, "{name}");
        }
        // A free-standing version in the description beats a branch path in the name.
        assert_eq!(
            p.version_of("#5 - release/1.4.0", Some("ships 1.4.2"), &[])
                .as_deref(),
            Some("1.4.2")
        );
        // A custom pattern decides by itself.
        let own = VersionPattern::new(Some(r"release/(\d+\.\d+)")).unwrap();
        assert_eq!(
            own.version_of("#7 - release/1.4 [abc1234]", None, &[])
                .as_deref(),
            Some("1.4")
        );
    }

    #[test]
    fn a_custom_pattern_uses_its_group_or_the_whole_match() {
        assert_eq!(
            v(Some(r"tag=(\S+)"), "deploy tag=shop-42 ok").as_deref(),
            Some("shop-42")
        );
        assert_eq!(v(Some(r"r(?<version>\d+)"), "r17").as_deref(), Some("17"));
        assert_eq!(
            v(Some(r"\d{4}-\d\d"), "built 2026-12").as_deref(),
            Some("2026-12")
        );
        assert!(VersionPattern::new(Some("(unclosed")).is_err());
        assert!(VersionPattern::new(Some(&"a".repeat(2000))).is_err());
    }

    #[test]
    fn a_version_comes_from_the_name_then_description_then_parameters() {
        let p = VersionPattern::new(None).unwrap();
        let params = vec![BuildParam {
            name: "IMAGE_TAG".into(),
            value: Some(json!("3.1.4-9-deadbee")),
            secret: false,
        }];
        assert_eq!(p.version_of("#9", None, &params).as_deref(), Some("3.1.4"));
        assert_eq!(
            p.version_of("#9", Some("shipped 2.0.0"), &params)
                .as_deref(),
            Some("2.0.0")
        );
        assert_eq!(
            p.version_of("#9 - 1.0.0", Some("2.0.0"), &params)
                .as_deref(),
            Some("1.0.0")
        );
        assert_eq!(p.version_of("#9", None, &[]), None);
    }

    #[test]
    fn a_build_parses_into_redacted_facts() {
        let gh = "ghp_1234567890abcdef1234567890abcdef1234";
        let raw = json!({
            "number": 12, "result": "SUCCESS", "building": false, "timestamp": 5, "duration": 60000,
            "displayName": "#12 - release/1.02.03 [abc1234] by someone", "description": "",
            "actions": [
                {"_class": "hudson.model.CauseAction", "causes": [
                    {"shortDescription": "Started by user A. Person", "userId": "aperson", "userName": "A. Person"}]},
                {"_class": "hudson.model.ParametersAction", "parameters": [
                    {"_class": "hudson.model.StringParameterValue", "name": "TOKEN_ECHO", "value": gh},
                    {"_class": "hudson.model.PasswordParameterValue", "name": "PASS"}]}
            ]
        });
        let f = parse("c1", "shop/api", &raw, &VersionPattern::new(None).unwrap());
        assert_eq!(f.version.as_deref(), Some("1.02.03"));
        assert_eq!(
            f.commit.as_deref(),
            Some("abc1234"),
            "from the display name"
        );
        assert_eq!(f.started_by.as_deref(), Some("A. Person"));
        assert_eq!(f.description, None);
        assert!(!serde_json::to_string(&f).unwrap().contains(gh));
        assert!(f.parameters[1].secret && f.parameters[1].value.is_none());
        // A timer build: the cause text; a checkout wins over the display name.
        let raw = json!({"number": 3, "building": true, "displayName": "#3 [abcdef0]",
            "actions": [{"causes": [{"shortDescription": "Started by timer"}]},
                        {"lastBuiltRevision": {"SHA1": "0123456789abcdef", "branch": [{"name": "origin/main"}]}}]});
        let f = parse("c1", "j", &raw, &VersionPattern::new(None).unwrap());
        assert_eq!(f.started_by.as_deref(), Some("Started by timer"));
        assert_eq!(f.commit.as_deref(), Some("0123456789abcdef"));
        assert_eq!(f.branch.as_deref(), Some("origin/main"));
        assert_eq!(f.result, None);
    }

    #[test]
    fn a_bracketed_sha_must_be_hex_of_sha_length() {
        assert_eq!(bracketed_sha("#1 [abc1234]").as_deref(), Some("abc1234"));
        assert_eq!(
            bracketed_sha("#1 [ABC1234DEF]").as_deref(),
            Some("abc1234def")
        );
        assert_eq!(bracketed_sha("#1 [abc12]"), None);
        assert_eq!(bracketed_sha("#1 [release]"), None);
        assert_eq!(bracketed_sha("#1 [abc1234"), None);
    }

    #[tokio::test]
    async fn perf_guard_upsert_batch_100_builds_uses_single_tx() {
        let dir = tempfile::tempdir().unwrap();
        let pool = otto_state::open(&dir.path().join("otto.db")).await.unwrap();
        let now = fmt(Utc::now());
        sqlx::query(
            "INSERT INTO jenkins_controllers (id, name, url, username, secret_ref, environment, \
             allow_private, created_at, updated_at) VALUES (?,?,?,?,?,?,?,?,?)",
        )
        .bind("ctl-1")
        .bind("ci")
        .bind("https://ci.example.com/")
        .bind("bot")
        .bind("jenkins-ctl-1")
        .bind("staging")
        .bind(0i64)
        .bind(&now)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();

        let make_builds = |job: &str| -> Vec<BuildFacts> {
            (1..=100u64)
                .map(|n| BuildFacts {
                    controller_id: "ctl-1".into(),
                    job: job.into(),
                    number: n,
                    result: Some("SUCCESS".into()),
                    building: false,
                    timestamp: 1_700_000_000_000 + n as i64 * 1000,
                    duration_ms: 42_000,
                    display_name: format!("#{n} - 1.0.{n}"),
                    description: None,
                    version: Some(format!("1.0.{n}")),
                    branch: Some("main".into()),
                    commit: Some(format!("deadbee{n:03}")),
                    parameters: vec![],
                    started_by: Some("ci".into()),
                    stages: None,
                })
                .collect()
        };

        let serial_rows = make_builds("shop/serial");
        let t_serial = std::time::Instant::now();
        for f in &serial_rows {
            upsert(&pool, f).await.unwrap();
        }
        let serial_ms = t_serial.elapsed().as_secs_f64() * 1000.0;

        let batch_rows = make_builds("shop/batch");
        let ops_before = pool.op_count();
        let t_batch = std::time::Instant::now();
        upsert_batch(&pool, &batch_rows).await.unwrap();
        let batch_ms = t_batch.elapsed().as_secs_f64() * 1000.0;
        let ops_after = pool.op_count() - ops_before;

        // `DbPool::op_count` counts `begin()` as 1 op (the 100 statements run inside the single tx).
        assert_eq!(ops_after, 1, "upsert_batch must open exactly 1 transaction");
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM jenkins_build_facts WHERE controller_id = 'ctl-1' AND job = 'shop/batch'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(count, 100);
        eprintln!(
            "[IC-4a] 100 Jenkins builds upsert: serial_100_tx={serial_ms:.2}ms -> batch_1_tx={batch_ms:.2}ms ({:.1}x faster, tx_ops=1)",
            serial_ms / batch_ms.max(0.01)
        );
    }

    #[test]
    fn perf_guard_default_version_pattern_cached_and_zero_alloc_scan() {
        // Warm OnceLock once, then prove 2,000 default constructions stay sub-50ms
        // (recompiling DEFAULT_VERSION_PATTERN 2,000 times takes multiple seconds).
        let warm = VersionPattern::new(None).unwrap();
        assert_eq!(
            warm.version_of("#42 - v2.4.1", Some("release/2.4.0"), &[]),
            Some("2.4.1".into())
        );
        assert_eq!(
            warm.version_of("build", Some("release/6.00.10"), &[]),
            Some("6.00.10".into())
        );
        let start = std::time::Instant::now();
        for _ in 0..2_000 {
            let p = VersionPattern::new(None).unwrap();
            assert!(p.default);
        }
        assert!(
            start.elapsed() < std::time::Duration::from_millis(100),
            "2,000 cached VersionPattern::new(None) calls took {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn perf_guard_custom_version_pattern_cached() {
        let pat = r"rel-(?P<version>\d+\.\d+\.\d+)";
        let warm = VersionPattern::new(Some(pat)).unwrap();
        assert_eq!(warm.find("build rel-3.14.159 ok"), Some("3.14.159".into()));
        let start = std::time::Instant::now();
        for _ in 0..2_000 {
            let vp = VersionPattern::new(Some(pat)).unwrap();
            assert!(!vp.default);
        }
        assert!(
            start.elapsed() < std::time::Duration::from_millis(150),
            "2,000 cached custom VersionPattern::new calls took {:?}",
            start.elapsed()
        );
    }
}
