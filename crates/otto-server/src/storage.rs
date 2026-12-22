//! `/admin/storage*` — Settings → Storage (root only; policy Settings:Admin).
//! The domain is the otto-storage crate.

use axum::extract::{Path, Query, State};
use axum::response::{IntoResponse, Response};
use axum::Json;
use otto_core::Error;
use otto_storage::{category, CleanReport};
use serde::{Deserialize, Serialize};

use crate::auth::{require_human, require_root, CurrentAuthContext, CurrentUser};
use crate::error::ApiResult;
use crate::state::ServerCtx;

#[derive(Deserialize)]
pub struct ReportQuery {
    #[serde(default)]
    pub refresh: bool,
    /// The settings and the last measurement as it is (`CachedReport`): an open
    /// page following a change must not start a new one.
    #[serde(default)]
    pub cached: bool,
}

/// `GET /admin/storage[?refresh=true|?cached=true]`.
pub async fn report(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Query(q): Query<ReportQuery>,
) -> ApiResult<Response> {
    require_root(&user)?;
    Ok(if q.cached {
        Json(otto_storage::cached_report(&ctx).await).into_response()
    } else {
        Json(otto_storage::report(&ctx, q.refresh).await?).into_response()
    })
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
            otto_storage::clean(&ctx, cat, body.older_than_days, false).await?,
        ));
    }
    require_human(&auth.0)?;
    if !body.confirm {
        return Err(Error::Invalid("cleaning requires an explicit confirm: true".into()).into());
    }
    let report =
        otto_storage::clean_confirmed(&ctx, cat, body.older_than_days, user.id.clone()).await?;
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
    otto_storage::set_retention(&ctx, cat, body.days, user.id.clone()).await?;
    Ok(Json(RetentionResp {
        id: cat.id.into(),
        days: body.days,
    }))
}
