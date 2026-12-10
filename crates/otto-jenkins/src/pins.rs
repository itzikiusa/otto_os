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
async fn pins_of(pool: &DbPool, user: &Id, controller: Option<&Id>) -> Result<Vec<Pin>> {
    let rows = sqlx::query(
        "SELECT p.controller_id, c.name, p.job, p.created_at FROM jenkins_pins p \
         JOIN jenkins_controllers c ON c.id = p.controller_id \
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
        let (controller_id, job): (Id, String) = (r.get("controller_id"), r.get("job"));
        out.push(Pin {
            last_build: facts::newest(pool, &controller_id, &job).await?,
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
    let mut open: HashMap<
        Id,
        std::result::Result<(JenkinsController, crate::JenkinsClient, VersionPattern), String>,
    > = HashMap::new();
    for p in pins {
        if !open.contains_key(&p.controller_id) {
            let opened = async {
                let ctl = controllers::get(&pool, &p.controller_id).await?;
                let c = controllers::client_for(ctx, &ctl)
                    .await
                    .map_err(Error::from)?;
                let pattern = VersionPattern::new(ctl.version_pattern.as_deref())?;
                Ok::<_, Error>((ctl, c, pattern))
            }
            .await
            .map_err(|e| e.to_string());
            open.insert(p.controller_id.clone(), opened);
        }
    }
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
