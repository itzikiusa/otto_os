//! `/admin/storage*` — Settings → Storage (root only; policy Settings:Admin).
//! See the module docs of [`crate::storage`].

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::extract::{Path, Query, State};
use axum::Json;
use otto_core::Error;
use otto_state::{NewAuditEntry, SettingsRepo};
use serde::{Deserialize, Serialize};

use super::{category, clean as run_clean, measure, retention, CleanReport, StorageReport};
use crate::auth::{require_human, require_root, CurrentAuthContext, CurrentUser};
use crate::error::ApiResult;
use crate::state::ServerCtx;

/// The last measurement, per data dir. Measuring walks the whole data dir, so
/// it runs only when the page asks and is reused until a refresh or a clean.
static CACHE: tokio::sync::Mutex<Option<(PathBuf, StorageReport)>> =
    tokio::sync::Mutex::const_new(None);
/// One clean-up at a time (manual or automatic).
static CLEANING: AtomicBool = AtomicBool::new(false);

struct Cleaning;
impl Cleaning {
    fn take() -> Option<Self> {
        CLEANING
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
            .then_some(Cleaning)
    }
}
impl Drop for Cleaning {
    fn drop(&mut self) {
        CLEANING.store(false, Ordering::SeqCst);
    }
}

async fn forget_measurement() {
    *CACHE.lock().await = None;
}

#[derive(Deserialize)]
pub struct ReportQuery {
    #[serde(default)]
    pub refresh: bool,
}

/// `GET /admin/storage[?refresh=true]`.
pub async fn report(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Query(q): Query<ReportQuery>,
) -> ApiResult<Json<StorageReport>> {
    require_root(&user)?;
    let mut cache = CACHE.lock().await;
    let mut report = match cache.as_ref() {
        Some((dir, r)) if !q.refresh && *dir == ctx.data_dir => r.clone(),
        _ => {
            let r = measure(&ctx).await?;
            *cache = Some((ctx.data_dir.clone(), r.clone()));
            r
        }
    };
    drop(cache);
    let days = retention(&ctx).await;
    for c in &mut report.categories {
        c.retention_days = days.get(c.id).copied().unwrap_or(0);
    }
    Ok(Json(report))
}

#[derive(Deserialize)]
pub struct CleanReq {
    pub older_than_days: u32,
    /// `true`: the preview — what the clean-up would remove, nothing deleted.
    #[serde(default)]
    pub dry_run: bool,
    /// Required (`true`) unless `dry_run`.
    #[serde(default)]
    pub confirm: bool,
}

/// `POST /admin/storage/{id}/clean` — preview (`dry_run`) or delete.
pub async fn clean(
    State(ctx): State<ServerCtx>,
    auth: CurrentAuthContext,
    CurrentUser(user): CurrentUser,
    Path(id): Path<String>,
    Json(body): Json<CleanReq>,
) -> ApiResult<Json<CleanReport>> {
    require_root(&user)?;
    let cat = category(&id).ok_or_else(|| Error::NotFound(format!("no storage category {id}")))?;
    if body.dry_run {
        return Ok(Json(
            run_clean(&ctx, cat, body.older_than_days, false).await?,
        ));
    }
    require_human(&auth.0)?;
    if !body.confirm {
        return Err(Error::Invalid("cleaning requires an explicit confirm: true".into()).into());
    }
    let _busy =
        Cleaning::take().ok_or_else(|| Error::Conflict("a clean-up is already running".into()))?;
    let report = run_clean(&ctx, cat, body.older_than_days, true).await?;
    forget_measurement().await;
    ctx.audit(NewAuditEntry {
        user_id: Some(user.id.clone()),
        action: "storage.clean".into(),
        target: Some(cat.id.into()),
        detail: Some(serde_json::json!({
            "older_than_days": report.older_than_days,
            "items": report.items.len(),
            "total_bytes": report.total_bytes,
        })),
        ip: None,
    })
    .await;
    Ok(Json(report))
}

#[derive(Deserialize)]
pub struct RetentionReq {
    /// 0 = off.
    pub days: u32,
}

#[derive(Serialize)]
pub struct RetentionResp {
    pub id: String,
    pub days: u32,
}

/// `PUT /admin/storage/{id}/retention` — automatic hourly clean-up of a
/// category, older than `days` (0 = off, the default).
pub async fn set_retention(
    State(ctx): State<ServerCtx>,
    auth: CurrentAuthContext,
    CurrentUser(user): CurrentUser,
    Path(id): Path<String>,
    Json(body): Json<RetentionReq>,
) -> ApiResult<Json<RetentionResp>> {
    require_root(&user)?;
    require_human(&auth.0)?;
    let cat = category(&id).ok_or_else(|| Error::NotFound(format!("no storage category {id}")))?;
    if cat.clean == super::Clean::No {
        return Err(Error::Invalid(format!("{} is shown size-only", cat.label)).into());
    }
    if body.days != 0 && !(super::MIN_DAYS..=super::MAX_DAYS).contains(&body.days) {
        return Err(Error::Invalid(format!(
            "days must be 0 (off) or {}..={}",
            super::MIN_DAYS,
            super::MAX_DAYS
        ))
        .into());
    }
    let mut days = retention(&ctx).await;
    if body.days == 0 {
        days.remove(cat.id);
    } else {
        days.insert(cat.id.to_string(), body.days);
    }
    SettingsRepo::new(ctx.pool.clone())
        .put(super::RETENTION_SETTING, &serde_json::json!(days))
        .await?;
    ctx.audit(NewAuditEntry {
        user_id: Some(user.id.clone()),
        action: "storage.retention".into(),
        target: Some(cat.id.into()),
        detail: Some(serde_json::json!({ "days": body.days })),
        ip: None,
    })
    .await;
    Ok(Json(RetentionResp {
        id: cat.id.into(),
        days: body.days,
    }))
}

/// The automatic retentions the person switched on, run from the hourly
/// data-retention pass. Skips the pass while a manual clean-up runs.
pub async fn run_retention(ctx: &ServerCtx) {
    let days = retention(ctx).await;
    if days.values().all(|d| *d == 0) {
        return;
    }
    let Some(_busy) = Cleaning::take() else {
        return;
    };
    let mut removed = false;
    for (id, d) in days {
        let Some(cat) = category(&id).filter(|c| c.clean != super::Clean::No && d > 0) else {
            continue;
        };
        // The hourly pass never wakes a stopped usage store; a background
        // lease keeps a running one up until the pass is done.
        let _lease = if cat.clean == super::Clean::ChPartitions {
            match ctx
                .usage
                .clickhouse()
                .and_then(|c| c.try_keep_awake_background())
            {
                Some(lease) => Some(lease),
                None => continue,
            }
        } else {
            None
        };
        match run_clean(ctx, cat, d, true).await {
            Ok(r) if !r.items.is_empty() => {
                removed = true;
                tracing::info!(
                    "storage retention: {id} older than {d} days — {} item(s), {} bytes",
                    r.items.len(),
                    r.total_bytes
                );
                ctx.audit(NewAuditEntry {
                    user_id: None,
                    action: "storage.clean".into(),
                    target: Some(cat.id.into()),
                    detail: Some(serde_json::json!({
                        "automatic": true,
                        "older_than_days": d,
                        "items": r.items.len(),
                        "total_bytes": r.total_bytes,
                    })),
                    ip: None,
                })
                .await;
            }
            Ok(_) => {}
            Err(e) => tracing::warn!("storage retention: {id} failed: {e}"),
        }
    }
    if removed {
        forget_measurement().await;
    }
}
