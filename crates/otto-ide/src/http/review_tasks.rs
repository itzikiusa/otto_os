//! Optional follow-up on a saved report row. Assigning someone never grants
//! project access or modifies a decision. IDs rotate so a stale link or form
//! cannot act on a replacement assignment.
use super::{security::project_roots, ApiResult};
use crate::IdeCtx;
use axum::{
    extract::{Path, Query, State},
    Extension, Json,
};
use chrono::{DateTime, Utc};
use otto_core::{
    auth::AuthUser,
    domain::{Capability, Feature, NoticeAction, User},
    new_id, Error, Result,
};
use otto_state::{DbPool, GrantsRepo, UsersRepo};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;
use std::sync::Arc;

fn db(error: sqlx::Error) -> Error {
    tracing::error!(%error, "review task storage");
    Error::Internal("Could not access the review task.".into())
}

fn unavailable() -> Error {
    Error::NotFound("Review task or report unavailable".into())
}

#[derive(Deserialize)]
pub(super) struct Occurrence {
    fingerprint: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Update {
    expected_id: Option<String>,
    assignee: Option<String>,
    due_at: Option<DateTime<Utc>>,
    snoozed_until: Option<DateTime<Utc>>,
    #[serde(default)]
    reason: String,
}

struct Key {
    project: String,
    scan: String,
    fp: String,
}

async fn capability(pool: &DbPool, user: &User) -> Result<Capability> {
    if user.disabled {
        return Ok(Capability::None);
    }
    GrantsRepo::new(pool.clone())
        .capability_of(user, Feature::Agents)
        .await
}

impl Key {
    // The IDE requires Agents Edit to open the reminder destination.
    // Check again at delivery because the recipient's role can change.
    async fn can_receive(&self, ctx: &dyn IdeCtx, user: &User) -> Result<bool> {
        Ok(capability(&ctx.pool(), user).await? >= Capability::Edit
            && self.visible(ctx, user).await.is_ok())
    }

    async fn visible(&self, ctx: &dyn IdeCtx, user: &User) -> Result<String> {
        let roots = project_roots(ctx, user, &self.project).await?;
        let rows = sqlx::query_as::<_, (String, String)>(
            "SELECT json_extract(j.value,'$.root'),json_extract(j.value,'$.title')
             FROM ide_security_scans s CROSS JOIN json_each(s.findings) j
             WHERE s.project_id=? AND s.id=? AND s.status='completed'
             AND instr(s.findings, ?) > 0
             AND json_extract(j.value,'$.fingerprint')=?",
        )
        .bind(&self.project)
        .bind(&self.scan)
        .bind(&self.fp)
        .bind(&self.fp)
        .fetch_all(&ctx.pool())
        .await
        .map_err(db)?;
        rows.into_iter()
            .find(|(root, _)| roots.iter().any(|r| r == std::path::Path::new(root)))
            .map(|(_, title)| title)
            .ok_or_else(unavailable)
    }

    async fn view(&self, pool: &DbPool, can_edit: bool) -> Result<Json<Value>> {
        let row = sqlx::query(
            "SELECT t.id,u.username,t.due_ms,t.snoozed_ms,t.reason
             FROM ide_security_review_tasks t JOIN users u ON u.id=t.assignee_id
             WHERE t.project_id=? AND t.scan_id=? AND t.fingerprint=?",
        )
        .bind(&self.project)
        .bind(&self.scan)
        .bind(&self.fp)
        .fetch_optional(pool)
        .await
        .map_err(db)?;
        let task=row.map(|r|{
            let instant=|name:&str|r.get::<Option<i64>,_>(name).and_then(DateTime::<Utc>::from_timestamp_millis);
            json!({"id":r.get::<String,_>("id"),"assignee":r.get::<String,_>("username"),
              "due_at":instant("due_ms"),"snoozed_until":instant("snoozed_ms"),"reason":r.get::<String,_>("reason")})
        });
        Ok(Json(json!({"task":task,"can_edit":can_edit})))
    }
}

pub(super) async fn read(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((project, scan)): Path<(String, String)>,
    Query(row): Query<Occurrence>,
) -> ApiResult<Json<Value>> {
    let role = capability(&ctx.pool(), &user).await?;
    if role < Capability::View {
        return Err(unavailable().into());
    }
    let key = Key {
        project,
        scan,
        fp: row.fingerprint,
    };
    key.visible(&*ctx, &user).await?;
    Ok(key.view(&ctx.pool(), role >= Capability::Edit).await?)
}

pub(super) async fn target(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let pool = ctx.pool();
    if capability(&pool, &user).await? < Capability::View {
        return Err(unavailable().into());
    }
    let (project,scan,fp)=sqlx::query_as::<_,(String,String,String)>(
        "SELECT project_id,scan_id,fingerprint FROM ide_security_review_tasks WHERE id=? AND assignee_id=?"
    ).bind(&id).bind(&user.id).fetch_optional(&pool).await.map_err(db)?.ok_or_else(unavailable)?;
    let key = Key { project, scan, fp };
    let title = key.visible(&*ctx, &user).await?;
    Ok(Json(
        json!({"project_id":key.project,"scan_id":key.scan,"fingerprint":key.fp,"title":title}),
    ))
}

async fn recipient(ctx: &dyn IdeCtx, key: &Key, name: &str) -> Result<User> {
    let invalid = || {
        Error::Invalid(
            "Choose an active Otto user with Agents Edit who can open this report.".into(),
        )
    };
    let pool = ctx.pool();
    let id: String = sqlx::query_scalar("SELECT id FROM users WHERE username=? AND disabled=0")
        .bind(name.trim())
        .fetch_optional(&pool)
        .await
        .map_err(db)?
        .ok_or_else(invalid)?;
    let user = UsersRepo::new(pool.clone()).get(&id).await?;
    if !key.can_receive(ctx, &user).await? {
        return Err(invalid());
    }
    Ok(user)
}

pub(super) async fn update(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((project, scan)): Path<(String, String)>,
    Query(row): Query<Occurrence>,
    Json(update): Json<Update>,
) -> ApiResult<Json<Value>> {
    let pool = ctx.pool();
    if capability(&pool, &user).await? < Capability::Edit {
        return Err(
            Error::Forbidden("Editing review tasks requires Agents edit access.".into()).into(),
        );
    }
    let key = Key {
        project,
        scan,
        fp: row.fingerprint,
    };
    key.visible(&*ctx, &user).await?;
    let reason = update.reason.trim();
    let due = update.due_at.map(|d| d.timestamp_millis());
    let snooze = update.snoozed_until.map(|d| d.timestamp_millis());
    if reason.len() > 800 || (update.assignee.is_none() && (due.is_some() || !reason.is_empty())) {
        return Err(Error::Invalid(
            "Provide an assignee and a reason of at most 800 bytes.".into(),
        )
        .into());
    }
    if snooze.is_some_and(|s| s <= Utc::now().timestamp_millis() || due.is_none_or(|d| s <= d)) {
        return Err(Error::Invalid("Snooze until a future time after the due date.".into()).into());
    }
    let assignee = match update.assignee {
        Some(name) => Some(recipient(&*ctx, &key, &name).await?),
        None => None,
    };
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await.map_err(db)?;
    let old=sqlx::query_as::<_,(String,String)>(
        "SELECT id,assignee_id FROM ide_security_review_tasks WHERE project_id=? AND scan_id=? AND fingerprint=?"
    ).bind(&key.project).bind(&key.scan).bind(&key.fp).fetch_optional(&mut *tx).await.map_err(db)?;
    if old.as_ref().map(|p| &p.0) != update.expected_id.as_ref() {
        return Err(
            Error::Conflict("This review task changed. Reload it before saving.".into()).into(),
        );
    }
    if let Some((id, _)) = &old {
        sqlx::query("DELETE FROM ide_security_review_tasks WHERE id=?")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
    }
    let id = new_id();
    if let Some(next) = &assignee {
        sqlx::query(
            "INSERT INTO ide_security_review_tasks
         (id,project_id,scan_id,fingerprint,assignee_id,assigned_by,due_ms,snoozed_ms,reason)
         VALUES (?,?,?,?,?,?,?,?,?)",
        )
        .bind(&id)
        .bind(&key.project)
        .bind(&key.scan)
        .bind(&key.fp)
        .bind(&next.id)
        .bind(&user.id)
        .bind(due)
        .bind(snooze)
        .bind(reason)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    }
    tx.commit().await.map_err(db)?;
    if let Some((_, owner)) = old {
        changed(&*ctx, owner);
    }
    if let Some(next) = assignee {
        if let Err(error) = deliver(&*ctx, &mut RemindCache::default(), &id, &next.id).await {
            tracing::warn!(%error,"review reminder deferred to background tick");
        }
    }
    Ok(key.view(&pool, true).await?)
}

fn changed(ctx: &dyn IdeCtx, user_id: String) {
    if let Some(events) = ctx.events() {
        let _ = events.send(otto_core::event::Event::NotificationsChanged { user_id });
    }
}

#[derive(Default)]
struct RemindCache {
    users: std::collections::HashMap<String, Option<User>>,
    can_edit: std::collections::HashMap<String, bool>,
    roots: std::collections::HashMap<(String, String), Vec<std::path::PathBuf>>,
    scans:
        std::collections::HashMap<(String, String), std::collections::HashMap<String, Vec<String>>>,
}

impl RemindCache {
    async fn can_receive(
        &mut self,
        ctx: &dyn IdeCtx,
        owner: &str,
        key: &Key,
    ) -> Result<Option<String>> {
        let user = if let Some(u) = self.users.get(owner) {
            u.clone()
        } else {
            let u = UsersRepo::new(ctx.pool()).get(&owner.to_owned()).await.ok();
            self.users.insert(owner.to_owned(), u.clone());
            u
        };
        let Some(user) = user else {
            return Ok(None);
        };
        let editable = if let Some(&v) = self.can_edit.get(owner) {
            v
        } else {
            let v = capability(&ctx.pool(), &user).await? >= Capability::Edit;
            self.can_edit.insert(owner.to_owned(), v);
            v
        };
        if !editable {
            return Ok(None);
        }
        let root_key = (owner.to_owned(), key.project.clone());
        let roots = if let Some(r) = self.roots.get(&root_key) {
            r.clone()
        } else {
            let r = project_roots(ctx, &user, &key.project)
                .await
                .unwrap_or_default();
            self.roots.insert(root_key, r.clone());
            r
        };
        if roots.is_empty() {
            return Ok(None);
        }
        let scan_key = (key.project.clone(), key.scan.clone());
        let scan_map = match self.scans.entry(scan_key) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => {
                let mut map: std::collections::HashMap<String, Vec<String>> =
                    std::collections::HashMap::new();
                if let Some((findings_json,)) = sqlx::query_as::<_, (String,)>(
                    "SELECT findings FROM ide_security_scans WHERE project_id=? AND id=? AND status='completed'",
                )
                .bind(&key.project)
                .bind(&key.scan)
                .fetch_optional(&ctx.pool())
                .await
                .map_err(db)?
                {
                    if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(&findings_json) {
                        for item in arr {
                            if let (Some(fp), Some(root)) = (
                                item.get("fingerprint").and_then(Value::as_str),
                                item.get("root").and_then(Value::as_str),
                            ) {
                                if let Some(list) = map.get_mut(fp) {
                                    list.push(root.to_owned());
                                } else {
                                    map.insert(fp.to_owned(), vec![root.to_owned()]);
                                }
                            }
                        }
                    }
                }
                e.insert(map)
            }
        };
        let visible = scan_map.get(&key.fp).is_some_and(|finding_roots| {
            finding_roots
                .iter()
                .any(|fr| roots.iter().any(|r| r == std::path::Path::new(fr)))
        });
        Ok(visible.then_some(user.id))
    }
}

// Load only due, undelivered assignments. Delivery and the receipt commit
// together. An earlier owner, an old timer, or a second daemon wake cannot
// resurrect a notice after a handoff, snooze or dismissal.
async fn deliver(ctx: &dyn IdeCtx, cache: &mut RemindCache, id: &str, owner: &str) -> Result<()> {
    let pool = ctx.pool();
    let now = Utc::now();
    let Some((project, scan, fp)) = sqlx::query_as::<_, (String, String, String)>(
        "SELECT project_id,scan_id,fingerprint FROM ide_security_review_tasks
         WHERE id=? AND assignee_id=? AND notice_id IS NULL AND due_ms IS NOT NULL
           AND coalesce(snoozed_ms,due_ms)<=?",
    )
    .bind(id)
    .bind(owner)
    .bind(now.timestamp_millis())
    .fetch_optional(&pool)
    .await
    .map_err(db)?
    else {
        return Ok(());
    };
    let key = Key { project, scan, fp };
    let Some(user_id) = cache.can_receive(ctx, owner, &key).await? else {
        return Ok(());
    };
    let action = NoticeAction::OpenRoute {
        route: format!("ide/security/review/{id}"),
        workspace_id: None,
    };
    let action = serde_json::to_string(&action).map_err(|e| Error::Internal(e.to_string()))?;
    let notice = new_id();
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await.map_err(db)?;
    let claimed = sqlx::query(
        "UPDATE ide_security_review_tasks SET notice_id=?
          WHERE id=? AND assignee_id=? AND notice_id IS NULL AND due_ms IS NOT NULL
          AND coalesce(snoozed_ms,due_ms)<=?",
    )
    .bind(&notice)
    .bind(id)
    .bind(owner)
    .bind(now.timestamp_millis())
    .execute(&mut *tx)
    .await
    .map_err(db)?
    .rows_affected();
    if claimed == 0 {
        return Ok(());
    }
    sqlx::query("INSERT INTO notifications
        (id,created_at,read,kind,severity,title,body,source_key,action_json,user_id)
        VALUES(?,?,0,'system','info','Review task due','Open the saved report to review your assignment.',?,?,?)")
        .bind(notice).bind(now.to_rfc3339()).bind(format!("review-task:{id}"))
        .bind(action).bind(owner).execute(&mut *tx).await.map_err(db)?;
    tx.commit().await.map_err(db)?;
    changed(ctx, user_id);
    Ok(())
}

pub async fn remind_due(ctx: &dyn IdeCtx) -> Result<()> {
    let pending = sqlx::query_as::<_, (String, String)>(
        "SELECT id,assignee_id FROM ide_security_review_tasks WHERE notice_id IS NULL
           AND due_ms IS NOT NULL AND coalesce(snoozed_ms,due_ms)<=?",
    )
    .bind(Utc::now().timestamp_millis())
    .fetch_all(&ctx.pool())
    .await
    .map_err(db)?;
    let mut cache = RemindCache::default();
    for (id, owner) in pending {
        if let Err(error) = deliver(ctx, &mut cache, &id, &owner).await {
            tracing::warn!(%error,"could not deliver review task reminder");
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "review_tasks/tests.rs"]
mod tests;
