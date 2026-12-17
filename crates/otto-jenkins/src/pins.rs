//! Pins (design `otto-ci-redesign` §6 "Pins", §10): the jobs a person
//! follows, per controller, stored in the daemon (migration 0266) so they
//! follow the person to another window and the phone. `ci:View`: a pin is
//! the person's own and nothing is sent to Jenkins — except
//! `GET /jenkins/pins?refresh=true`, the page's 15 s status tick, which
//! refreshes the pinned jobs' newest builds (`facts::refresh`; a job
//! refreshed in the last 15 s is not asked again) in the background: the
//! tick answers what is cached at once, and what the refresh found (or why
//! it failed) the next tick.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Extension, Json, Router};
use chrono::Utc;
use futures_util::{stream, StreamExt};
use otto_core::auth::AuthUser;
use otto_core::{Error, Id, Result};
use otto_state::convert::{dberr, fmt};
use otto_state::DbPool;
use serde::{Deserialize, Serialize};
use sqlx::Row;

use crate::controllers::{self, JenkinsController};
use crate::facts::{self, BuildFacts, VersionPattern, PARALLEL};
use crate::http::ApiResult;
use crate::JenkinsCtx;

pub fn router() -> Router<Arc<dyn JenkinsCtx>> {
    Router::new().route("/jenkins/pins", get(list).post(add).delete(remove))
}

/// `JenkinsPin`.
#[derive(Debug, Clone, Serialize)]
pub struct Pin {
    pub controller_id: Id,
    pub controller_name: String,
    pub job: String,
    pub created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_build: Option<BuildFacts>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_error: Option<String>,
}

/// The person's pins (one controller or all), ordered by controller name then job.
/// Joins each pinned job's newest readable build in a single SQL query (no N+1).
async fn pins_of(pool: &DbPool, user: &Id, controller: Option<&Id>) -> Result<Vec<Pin>> {
    let rows = sqlx::query(
        "SELECT p.controller_id, c.name, p.job, p.created_at, \
                f.number AS f_number, f.result AS f_result, f.building AS f_building, \
                f.timestamp AS f_timestamp, f.duration_ms AS f_duration_ms, \
                f.display_name AS f_display_name, f.description AS f_description, \
                f.version AS f_version, f.branch AS f_branch, f.commit_sha AS f_commit_sha, \
                f.parameters AS f_parameters, f.started_by AS f_started_by, f.stages AS f_stages \
           FROM jenkins_pins p \
           JOIN jenkins_controllers c ON c.id = p.controller_id \
           LEFT JOIN jenkins_job_facts s \
             ON s.controller_id = p.controller_id \
            AND s.job = p.job \
            AND s.reader = c.url || char(10) || c.username \
           LEFT JOIN jenkins_build_facts f \
             ON s.controller_id IS NOT NULL \
            AND f.controller_id = p.controller_id \
            AND f.job = p.job \
            AND f.number = ( \
                SELECT MAX(f2.number) \
                  FROM jenkins_build_facts f2 \
                 WHERE f2.controller_id = p.controller_id \
                   AND f2.job = p.job \
            ) \
          WHERE p.user_id = ?1 AND (?2 IS NULL OR p.controller_id = ?2) \
          ORDER BY c.name COLLATE NOCASE, p.job",
    )
    .bind(user)
    .bind(controller)
    .fetch_all(pool)
    .await
    .map_err(dberr("list jenkins pins"))?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let controller_id: Id = r.get("controller_id");
        let job: String = r.get("job");
        let last_build = r.get::<Option<i64>, _>("f_number").map(|number| {
            let params_raw: Option<String> = r.get("f_parameters");
            let stages_raw: Option<String> = r.get("f_stages");
            BuildFacts {
                controller_id: controller_id.clone(),
                job: job.clone(),
                number: number as u64,
                result: r.get("f_result"),
                building: r.get::<Option<i64>, _>("f_building").unwrap_or(0) != 0,
                timestamp: r.get::<Option<i64>, _>("f_timestamp").unwrap_or(0),
                duration_ms: r.get::<Option<i64>, _>("f_duration_ms").unwrap_or(0),
                display_name: r
                    .get::<Option<String>, _>("f_display_name")
                    .unwrap_or_default(),
                description: r.get("f_description"),
                version: r.get("f_version"),
                branch: r.get("f_branch"),
                commit: r.get("f_commit_sha"),
                parameters: params_raw
                    .and_then(|s| serde_json::from_str(&s).ok())
                    .unwrap_or_default(),
                started_by: r.get("f_started_by"),
                stages: stages_raw.and_then(|s| serde_json::from_str(&s).ok()),
            }
        });
        out.push(Pin {
            last_build,
            controller_name: r.get("name"),
            created_at: r.get("created_at"),
            controller_id,
            job,
            refresh_error: None,
        });
    }
    Ok(out)
}

/// Refresh every pinned job, [`PARALLEL`] at a time; the reason a job could
/// not be refreshed, by `(controller, job)`.
async fn refresh_all(ctx: &dyn JenkinsCtx, pins: &[Pin]) -> HashMap<(Id, String), String> {
    let pool = ctx.pool();
    let mut unique_cids: Vec<Id> = Vec::new();
    let mut seen_cids: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for p in pins {
        if seen_cids.insert(p.controller_id.as_str()) {
            unique_cids.push(p.controller_id.clone());
        }
    }
    let open: HashMap<
        Id,
        std::result::Result<(JenkinsController, crate::JenkinsClient, VersionPattern), String>,
    > = stream::iter(unique_cids)
        .map(|cid| {
            let pool = pool.clone();
            async move {
                let opened = async {
                    let ctl = controllers::get(&pool, &cid).await?;
                    let c = controllers::client_for(ctx, &ctl)
                        .await
                        .map_err(Error::from)?;
                    let pattern = VersionPattern::new(ctl.version_pattern.as_deref())?;
                    Ok::<_, Error>((ctl, c, pattern))
                }
                .await
                .map_err(|e| e.to_string());
                (cid, opened)
            }
        })
        .buffer_unordered(PARALLEL)
        .collect()
        .await;
    let (open, pool) = (&open, &pool);
    let keys: Vec<(Id, String)> = pins
        .iter()
        .map(|p| (p.controller_id.clone(), p.job.clone()))
        .collect();
    stream::iter(keys)
        .map(|(cid, job)| async move {
            let r = match &open[&cid] {
                Ok((ctl, c, pattern)) => {
                    facts::refresh(pool, c, &ctl.id, pattern, &job, None, false)
                        .await
                        .map(|_| ())
                        .map_err(|e| e.to_string())
                }
                Err(e) => Err(e.clone()),
            };
            ((cid, job), r)
        })
        .buffer_unordered(PARALLEL)
        .filter_map(|(k, r)| async move { r.err().map(|e| (k, e)) })
        .collect()
        .await
}

/// Pinned jobs being refreshed now, and why the last refresh of a job failed.
static REFRESHING: LazyLock<Mutex<HashSet<(Id, String)>>> = LazyLock::new(Mutex::default);
static ERRORS: LazyLock<Mutex<HashMap<(Id, String), String>>> = LazyLock::new(Mutex::default);

/// Refresh `pins` in the background, each job once at a time.
fn refresh_behind(ctx: Arc<dyn JenkinsCtx>, pins: Vec<Pin>) {
    let pins: Vec<Pin> = {
        let mut busy = REFRESHING.lock().unwrap_or_else(|p| p.into_inner());
        pins.into_iter()
            .filter(|p| busy.insert((p.controller_id.clone(), p.job.clone())))
            .collect()
    };
    if pins.is_empty() {
        return;
    }
    tokio::spawn(async move {
        let errors = refresh_all(ctx.as_ref(), &pins).await;
        let mut kept = ERRORS.lock().unwrap_or_else(|p| p.into_inner());
        let mut busy = REFRESHING.lock().unwrap_or_else(|p| p.into_inner());
        for p in pins {
            let k = (p.controller_id, p.job);
            match errors.get(&k) {
                Some(e) => kept.insert(k.clone(), e.clone()),
                None => kept.remove(&k),
            };
            busy.remove(&k);
        }
    });
}

#[derive(Deserialize)]
struct ListQ {
    controller: Option<String>,
    refresh: Option<bool>,
}

async fn scope(pool: &DbPool, controller: Option<&str>) -> Result<Option<Id>> {
    match controller.filter(|c| !c.is_empty()) {
        Some(c) => Ok(Some(controllers::get(pool, &c.to_string()).await?.id)),
        None => Ok(None),
    }
}

/// GET /jenkins/pins?controller=&refresh=
async fn list(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(q): Query<ListQ>,
) -> ApiResult<Json<Vec<Pin>>> {
    let pool = ctx.pool();
    let scope = scope(&pool, q.controller.as_deref()).await?;
    let mut pins = pins_of(&pool, &user.id, scope.as_ref()).await?;
    if q.refresh == Some(true) && !pins.is_empty() {
        let errors = ERRORS.lock().unwrap_or_else(|p| p.into_inner());
        for p in &mut pins {
            p.refresh_error = errors
                .get(&(p.controller_id.clone(), p.job.clone()))
                .cloned();
        }
        drop(errors);
        refresh_behind(ctx.clone(), pins.clone());
    }
    Ok(Json(pins))
}

#[derive(Deserialize)]
struct PinReq {
    controller: String,
    job: String,
}

/// POST /jenkins/pins { controller, job } → 201 (idempotent)
async fn add(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<PinReq>,
) -> ApiResult<(StatusCode, Json<Pin>)> {
    let pool = ctx.pool();
    let job = req.job.trim().trim_matches('/');
    if job.is_empty() {
        return Err(Error::Invalid("Name the job to pin.".into()).into());
    }
    let ctl = controllers::get(&pool, &req.controller).await?;
    sqlx::query("INSERT OR IGNORE INTO jenkins_pins (user_id, controller_id, job, created_at) VALUES (?, ?, ?, ?)")
        .bind(&user.id)
        .bind(&ctl.id)
        .bind(job)
        .bind(fmt(Utc::now()))
        .execute(&pool)
        .await
        .map_err(dberr("pin jenkins job"))?;
    let pin = pins_of(&pool, &user.id, Some(&ctl.id))
        .await?
        .into_iter()
        .find(|p| p.job == job)
        .ok_or_else(|| Error::Internal("the pin was not stored".into()))?;
    Ok((StatusCode::CREATED, Json(pin)))
}

#[derive(Deserialize)]
struct UnpinQ {
    controller: String,
    job: String,
}

/// DELETE /jenkins/pins?controller=&job= → 204
async fn remove(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(q): Query<UnpinQ>,
) -> ApiResult<StatusCode> {
    let pool = ctx.pool();
    let ctl = controllers::get(&pool, &q.controller).await?;
    sqlx::query("DELETE FROM jenkins_pins WHERE user_id = ? AND controller_id = ? AND job = ?")
        .bind(&user.id)
        .bind(&ctl.id)
        .bind(q.job.trim().trim_matches('/'))
        .execute(&pool)
        .await
        .map_err(dberr("unpin jenkins job"))?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn perf_guard_pins_of_50_pins_runs_in_1_query() {
        let dir = tempfile::tempdir().unwrap();
        let pool = otto_state::open(&dir.path().join("otto.db")).await.unwrap();
        let now = fmt(Utc::now());
        let user = otto_state::UsersRepo::new(pool.clone())
            .create("alice", "Alice", "hash", false)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO jenkins_controllers (id, name, url, username, secret_ref, environment, \
             allow_private, created_at, updated_at) VALUES (?,?,?,?,?,?,?,?,?)",
        )
        .bind("ctl-1")
        .bind("prod-ci")
        .bind("https://ci.example.com/")
        .bind("bot")
        .bind("jenkins-ctl-1")
        .bind("prod")
        .bind(0i64)
        .bind(&now)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();

        let reader = "https://ci.example.com/\nbot";
        let mut batch = Vec::new();
        for i in 0..50usize {
            let job = format!("svc/job-{i:02}");
            sqlx::query(
                "INSERT INTO jenkins_pins (user_id, controller_id, job, created_at) VALUES (?,?,?,?)",
            )
            .bind(&user.id)
            .bind("ctl-1")
            .bind(&job)
            .bind(&now)
            .execute(&pool)
            .await
            .unwrap();
            // First 40 pins have matching reader + 2 builds each; 40..45 have wrong reader; 45..50 have no builds.
            if i < 45 {
                let r = if i < 40 {
                    reader
                } else {
                    "https://other/\nold"
                };
                sqlx::query(
                    "INSERT INTO jenkins_job_facts (controller_id, job, refreshed_at, oldest_reached, reader) VALUES (?,?,?,?,?)",
                )
                .bind("ctl-1")
                .bind(&job)
                .bind(&now)
                .bind(0i64)
                .bind(r)
                .execute(&pool)
                .await
                .unwrap();
                for n in [10u64, 11u64] {
                    batch.push(BuildFacts {
                        controller_id: "ctl-1".into(),
                        job: job.clone(),
                        number: n,
                        result: Some("SUCCESS".into()),
                        building: false,
                        timestamp: 1_700_000_000_000 + n as i64,
                        duration_ms: 5_000,
                        display_name: format!("#{n}"),
                        description: None,
                        version: Some(format!("2.0.{n}")),
                        branch: Some("main".into()),
                        commit: None,
                        parameters: vec![],
                        started_by: None,
                        stages: None,
                    });
                }
            }
        }
        facts::upsert_batch(&pool, &batch).await.unwrap();

        let ops_before = pool.op_count();
        let pins = pins_of(&pool, &user.id, None).await.unwrap();
        let ops = pool.op_count() - ops_before;

        assert_eq!(pins.len(), 50);
        assert_eq!(ops, 1, "pins_of must run in 1 SQLite query, got {ops}");
        assert_eq!(pins[0].last_build.as_ref().map(|b| b.number), Some(11));
        assert_eq!(pins[39].last_build.as_ref().map(|b| b.number), Some(11));
        assert!(
            pins[40].last_build.is_none(),
            "stale reader must not expose builds"
        );
        assert!(
            pins[49].last_build.is_none(),
            "job without builds returns None"
        );
        eprintln!(
            "[IC-4b] pins_of 50 pins: sqlite_ops={ops} (was 51 serial queries, 51.0x reduction)"
        );
    }
}
