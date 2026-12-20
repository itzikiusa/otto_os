//! Append a note or set its resolution independently. Concurrent devices never
//! replace a whole file's worth of feedback with a stale snapshot.
use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::{Extension, Json};
use otto_core::auth::AuthUser;
use otto_core::{Error, Result};
use otto_state::DbPool;
use serde::{Deserialize, Serialize};
use sqlx::Row;

use super::{archive, blocking, existing, root, Address};
use crate::http::ApiResult;
use crate::IdeCtx;

#[derive(Deserialize, Serialize, Debug)]
struct Pin {
    x: f64,
    y: f64,
    label: String,
}

#[derive(Deserialize)]
pub(super) struct Note {
    path: String,
    #[serde(default)]
    entry: String,
    body: String,
    #[serde(default)]
    fragment: String,
    pin: Option<Pin>,
}

#[derive(Serialize)]
pub(super) struct Comment {
    id: String,
    path: String,
    entry: String,
    body: String,
    fragment: String,
    pin: Option<Pin>,
    created_at: String,
    resolved: bool,
}

#[derive(Deserialize)]
pub(super) struct Resolution {
    resolved: bool,
}

fn db(e: sqlx::Error) -> Error {
    Error::Internal(format!("mockup comments: {e}"))
}

fn comment(row: sqlx::sqlite::SqliteRow) -> Result<Comment> {
    let pin: Option<String> = row.try_get("pin_json").map_err(db)?;
    Ok(Comment {
        id: row.try_get("id").map_err(db)?,
        path: row.try_get("path").map_err(db)?,
        entry: row.try_get("entry").map_err(db)?,
        body: row.try_get("body").map_err(db)?,
        fragment: row.try_get("fragment").map_err(db)?,
        pin: pin
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(|e| Error::Internal(format!("read comment position: {e}")))?,
        created_at: row.try_get("created_at").map_err(db)?,
        resolved: row.try_get("resolved").map_err(db)?,
    })
}

pub(super) async fn counts(pool: &DbPool, owner: &str) -> Result<HashMap<String, i64>> {
    let rows: Vec<(String, i64)> = sqlx::query_as(
        "SELECT path, COUNT(*) FROM scratch_mockup_comments WHERE owner_id = ? AND resolved = 0 GROUP BY path",
    ).bind(owner).fetch_all(pool).await.map_err(db)?;
    Ok(rows.into_iter().collect())
}

pub(super) async fn list(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(q): Query<Address>,
) -> ApiResult<Json<Vec<Comment>>> {
    let root = root(ctx.as_ref(), &user.id).await?;
    let path = blocking(move || {
        existing(&root, &q.path)?;
        Ok(q.path)
    })
    .await?;
    let rows = sqlx::query(
        "SELECT id, path, entry, body, fragment, pin_json, created_at, resolved
         FROM scratch_mockup_comments WHERE owner_id = ? AND path = ? ORDER BY created_at, id",
    )
    .bind(user.id)
    .bind(path)
    .fetch_all(&ctx.pool())
    .await
    .map_err(db)?;
    Ok(Json(rows.into_iter().map(comment).collect::<Result<_>>()?))
}

impl Note {
    fn validate(&self) -> Result<()> {
        if self.body.is_empty() || self.body.chars().count() > 4000 || self.body.contains('\0') {
            return Err(Error::Invalid(
                "Enter a comment of 1 to 4,000 characters".into(),
            ));
        }
        if self.fragment.chars().count() > 500 || self.fragment.chars().any(char::is_control) {
            return Err(Error::Invalid("Invalid page anchor".into()));
        }
        if let Some(pin) = &self.pin {
            if !(0.0..=1.0).contains(&pin.x)
                || !(0.0..=1.0).contains(&pin.y)
                || pin.label.chars().count() > 200
            {
                return Err(Error::Invalid("Invalid comment position".into()));
            }
        }
        Ok(())
    }
}

pub(super) async fn create(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(mut req): Json<Note>,
) -> ApiResult<Json<Comment>> {
    req.body = req.body.trim().into();
    req.validate()?;
    let root = root(ctx.as_ref(), &user.id).await?;
    let req = blocking(move || {
        let file = existing(&root, &req.path)?;
        if (!req.entry.is_empty() && !archive::is_page(&req.entry))
            || (req.entry.is_empty() && !archive::is_page(&req.path))
        {
            return Err(Error::Invalid("Choose an HTML page to comment on".into()));
        }
        archive::member(file, &req.path, &req.entry)?;
        Ok(req)
    })
    .await?;
    let pin = req
        .pin
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(|e| Error::Internal(format!("save comment position: {e}")))?;
    let row = sqlx::query(
        "INSERT INTO scratch_mockup_comments (id, owner_id, path, entry, body, fragment, pin_json, created_at)
         SELECT ?, ?, ?, ?, ?, ?, ?, ?
         WHERE (SELECT COUNT(*) FROM scratch_mockup_comments WHERE owner_id = ? AND path = ?) < 500
         RETURNING id, path, entry, body, fragment, pin_json, created_at, resolved",
    ).bind(uuid::Uuid::new_v4().to_string()).bind(&user.id).bind(&req.path)
        .bind(req.entry).bind(req.body).bind(req.fragment).bind(pin)
        .bind(chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, true))
        .bind(&user.id).bind(&req.path).fetch_optional(&ctx.pool()).await.map_err(db)?
        .ok_or_else(|| Error::Conflict("This mockup has reached 500 comments".into()))?;
    Ok(Json(comment(row)?))
}

pub(super) async fn resolve(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<String>,
    Json(req): Json<Resolution>,
) -> ApiResult<Json<Comment>> {
    let row = sqlx::query(
        "UPDATE scratch_mockup_comments SET resolved = ? WHERE owner_id = ? AND id = ?
         RETURNING id, path, entry, body, fragment, pin_json, created_at, resolved",
    )
    .bind(req.resolved)
    .bind(user.id)
    .bind(id)
    .fetch_optional(&ctx.pool())
    .await
    .map_err(db)?
    .ok_or_else(|| Error::NotFound("Comment not found".into()))?;
    Ok(Json(comment(row)?))
}
