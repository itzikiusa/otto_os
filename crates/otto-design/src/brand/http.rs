//! Brand Kit routes (merged into `crate::http::router`; `/design/*` RBAC —
//! GET = design View, POST = design Edit — comes from the server's policy
//! table, the workspace role from the kit's row):
//!
//!   POST /design/artifacts/{id}/brand/impact  (ws viewer) → BrandImpactResp
//!   GET  /design/artifacts/{id}/brand/export  (ws viewer) → css | tailwind | dtcg text
//!
//! Saving a kit is the ordinary `PUT …/content` (validated by
//! `brand::validate` via `format::validate`); approving a version is the
//! ordinary `POST …/approve`, whose `design_link_updated {reason:
//! "target_approved"}` fan-out tells every `follow_approved` consumer.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Extension, Json, Router};
use chrono::Utc;
use otto_core::api::Problem;
use otto_core::auth::AuthUser;
use otto_core::domain::{User, WorkspaceRole};
use otto_core::{Error, Id};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{contrast, doc, export, impact};
use crate::format::{self, Encoding};
use crate::http::DesignCtx;
use crate::service::{bound_json, merge_meta, Author, DesignService, SaveOpts, MAX_META_BYTES};
use crate::store::NewSignal;
use crate::types::DesignArtifact;

/// Consumers whose head is read to find token references (the rest are
/// listed as whole-kit — never under-reported).
const MAX_SCANNED: usize = 300;
/// Larger consumer heads are not scanned.
const MAX_SCAN_BYTES: usize = 4 * 1024 * 1024;

struct BrandErr(Error);

impl From<Error> for BrandErr {
    fn from(e: Error) -> Self {
        BrandErr(e)
    }
}

impl IntoResponse for BrandErr {
    fn into_response(self) -> Response {
        let status = match &self.0 {
            Error::NotFound(_) => StatusCode::NOT_FOUND,
            Error::Unauthorized => StatusCode::UNAUTHORIZED,
            Error::Forbidden(_) => StatusCode::FORBIDDEN,
            Error::Conflict(_) => StatusCode::CONFLICT,
            Error::Invalid(_) => StatusCode::BAD_REQUEST,
            Error::PayloadTooLarge(_) => StatusCode::PAYLOAD_TOO_LARGE,
            Error::UnsupportedMedia(_) => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Error::Upstream(_) => StatusCode::BAD_GATEWAY,
            Error::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        let problem = Problem {
            code: self.0.code().to_string(),
            message: self.0.public_message(),
        };
        (status, Json(problem)).into_response()
    }
}

type BrandResult<T> = std::result::Result<T, BrandErr>;

#[derive(Deserialize)]
struct IdPath {
    id: Id,
}

#[derive(Deserialize)]
struct ExceptionPath {
    id: Id,
    artifact_id: Id,
}

#[derive(Deserialize, Default)]
struct ExportQuery {
    /// `css` (default) | `tailwind` | `dtcg`.
    #[serde(default)]
    format: Option<String>,
    /// A version id / `v12` / `12` / `approved`; default the head.
    #[serde(default)]
    version: Option<String>,
}

/// The brand routes, relative to the `/api/v1` mount point.
pub fn routes() -> Router<Arc<dyn DesignCtx>> {
    Router::new()
        .route("/design/artifacts/{id}/brand/impact", post(impact_route))
        .route("/design/artifacts/{id}/brand/export", get(export_route))
        .route(
            "/design/artifacts/{id}/brand/exceptions",
            get(list_exceptions_route),
        )
        .route(
            "/design/artifacts/{id}/brand/exceptions/{artifact_id}",
            put(set_exception_route).delete(delete_exception_route),
        )
        .route(
            "/design/artifacts/{id}/brand/propagate",
            post(propagate_route),
        )
}

/// The kit (an `otto-brand` artifact) the caller may access at `role`.
async fn load_kit_with_role(
    ctx: &Arc<dyn DesignCtx>,
    svc: &DesignService,
    user: &User,
    id: &str,
    role: WorkspaceRole,
) -> BrandResult<DesignArtifact> {
    let a = svc.store().require_artifact(id).await?;
    ctx.roles().check(user, &a.workspace_id, role).await?;
    if a.format != "otto-brand" {
        return Err(BrandErr(Error::Invalid(format!(
            "design artifact {} is a {} document, not a brand kit (otto-brand)",
            a.id, a.format
        ))));
    }
    Ok(a)
}

/// The kit (an `otto-brand` artifact) the caller may view.
async fn load_kit(
    ctx: &Arc<dyn DesignCtx>,
    svc: &DesignService,
    user: &User,
    id: &str,
) -> BrandResult<DesignArtifact> {
    load_kit_with_role(ctx, svc, user, id, WorkspaceRole::Viewer).await
}

/// Concurrency cap for scanning consumer blobs off-runtime.
const BLOB_SCAN_CONCURRENCY: usize = 8;

async fn compute_impact(
    ctx: &Arc<dyn DesignCtx>,
    svc: &DesignService,
    user: &User,
    kit: &DesignArtifact,
    content: Option<Value>,
    explicit_base_version_id: Option<&str>,
) -> BrandResult<impact::BrandImpactResp> {
    // Baseline: an explicit pre-save version if supplied (e.g. Save & propagate
    // on an unapproved kit after saving advanced head), else what consumers
    // follow — the approved version, else the head.
    let (base_version, explicit_base) = match explicit_base_version_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(sel) => (Some(svc.resolve_version(kit, sel).await?), true),
        None => {
            let v = match (&kit.approved_version_id, &kit.head_version_id) {
                (Some(v), _) | (None, Some(v)) => svc.store().get_version(v).await?,
                (None, None) => None,
            };
            (v, false)
        }
    };
    let base = match (&base_version, &kit.approved_version_id, explicit_base) {
        (None, _, _) => "none",
        (Some(v), Some(app), _) if v.id == *app => "approved",
        (Some(_), _, true) => "baseline",
        (Some(_), None, false) => "head",
        (Some(_), Some(_), false) => "approved",
    };
    let base_model = match &base_version {
        Some(v) => doc::BrandModel::from_bytes(&svc.version_bytes(v).await?),
        None => doc::BrandModel::default(),
    };

    // The proposal; omitted = the head (a plain "who uses this kit" listing).
    let proposed_value: Value = match content {
        Some(Value::String(s)) => {
            let v: Value = serde_json::from_str(&s)
                .map_err(|e| Error::Invalid(format!("content is not valid JSON: {e}")))?;
            doc::validate(&v)?;
            v
        }
        Some(v) => {
            doc::validate(&v)?;
            v
        }
        None => match &kit.head_version_id {
            Some(_) => {
                let (_, bytes) = svc.head_content(kit).await?;
                serde_json::from_slice(&bytes).unwrap_or_else(|_| Value::Object(Default::default()))
            }
            None => Value::Object(Default::default()),
        },
    };
    let proposed = doc::BrandModel::from_value(&proposed_value);
    let changes = impact::diff(&base_model, &proposed);
    let changed: BTreeSet<String> = changes.iter().map(|c| c.token.clone()).collect();
    let css = impact::css_index(&[&base_model, &proposed]);
    let exceptions = impact::parse_exceptions(&kit.meta);

    // Consumers: one row per artifact with a `uses_tokens` link into the kit
    // (the first link's policy wins when a document links twice). O(1) dedup.
    let mut edge_by_src: HashMap<Id, (String, Option<Id>)> = HashMap::new();
    let mut ids: Vec<String> = Vec::new();
    for l in svc.store().links_in(&kit.id).await? {
        if l.rel != "uses_tokens" || l.src_artifact_id == kit.id {
            continue;
        }
        if let std::collections::hash_map::Entry::Vacant(e) =
            edge_by_src.entry(l.src_artifact_id.clone())
        {
            ids.push(l.src_artifact_id);
            e.insert((l.policy, l.pinned_version_id));
        }
    }
    let mut can_view: HashMap<Id, bool> = HashMap::new();
    let mut hidden = 0i64;
    let mut visible: Vec<(DesignArtifact, String, Option<Id>)> = Vec::new();
    for a in svc.store().artifacts_by_ids(&ids).await? {
        if a.status == "archived" {
            continue;
        }
        let ok = match can_view.get(&a.workspace_id) {
            Some(ok) => *ok,
            None => {
                let ok = ctx
                    .roles()
                    .check(user, &a.workspace_id, WorkspaceRole::Viewer)
                    .await
                    .is_ok();
                can_view.insert(a.workspace_id.clone(), ok);
                ok
            }
        };
        if !ok {
            hidden += 1;
            continue;
        }
        let (policy, pinned) = edge_by_src
            .get(&a.id)
            .cloned()
            .unwrap_or_else(|| ("follow_approved".to_string(), None));
        visible.push((a, policy, pinned));
    }

    // Batch-fetch head versions for up to `MAX_SCANNED` text/JSON consumers
    // and skip blobs whose `size_bytes > MAX_SCAN_BYTES` BEFORE reading disk.
    let scan_limit = visible.len().min(MAX_SCANNED);
    let mut ver_ids: Vec<String> = Vec::with_capacity(scan_limit);
    let mut scan_targets: Vec<(usize, String)> = Vec::with_capacity(scan_limit);
    for (idx, (a, _, _)) in visible.iter().take(scan_limit).enumerate() {
        let is_text = format::spec(&a.format).is_some_and(|s| s.encoding != Encoding::Binary);
        if is_text {
            if let Some(vid) = &a.head_version_id {
                ver_ids.push(vid.clone());
                scan_targets.push((idx, vid.clone()));
            }
        }
    }
    let versions = svc.store().versions_by_ids(&ver_ids).await?;
    let eligible: Vec<(usize, String)> = scan_targets
        .into_iter()
        .filter_map(|(idx, vid)| {
            let v = versions.get(&vid)?;
            if v.size_bytes < 0 || (v.size_bytes as usize) > MAX_SCAN_BYTES {
                return None;
            }
            if !crate::blobs::is_sha(&v.blob_sha256) {
                return None;
            }
            Some((idx, v.blob_sha256.clone()))
        })
        .collect();

    // Read eligible blobs concurrently off-runtime (bounded at 8 in flight).
    let mut texts: Vec<Option<String>> = vec![None; visible.len()];
    if !eligible.is_empty() {
        let blob_root = svc.blobs().root().to_path_buf();
        let mut pending = eligible.into_iter();
        let mut inflight: tokio::task::JoinSet<(usize, Option<String>)> =
            tokio::task::JoinSet::new();
        let spawn_next =
            |pending: &mut std::vec::IntoIter<(usize, String)>,
             inflight: &mut tokio::task::JoinSet<(usize, Option<String>)>| {
                while inflight.len() < BLOB_SCAN_CONCURRENCY {
                    let Some((idx, sha)) = pending.next() else {
                        break;
                    };
                    let path = blob_root.join(&sha);
                    inflight.spawn_blocking(move || {
                        let within_cap = std::fs::metadata(&path)
                            .ok()
                            .is_some_and(|m| m.len() <= MAX_SCAN_BYTES as u64);
                        let text = if within_cap {
                            std::fs::read(&path)
                                .ok()
                                .filter(|b| b.len() <= MAX_SCAN_BYTES)
                                .and_then(|b| String::from_utf8(b).ok())
                        } else {
                            None
                        };
                        (idx, text)
                    });
                }
            };
        spawn_next(&mut pending, &mut inflight);
        while let Some(res) = inflight.join_next().await {
            spawn_next(&mut pending, &mut inflight);
            if let Ok((idx, text)) = res {
                texts[idx] = text;
            }
        }
    }

    let consumers: Vec<_> = visible
        .into_iter()
        .zip(texts)
        .map(|((a, policy, pinned), text)| {
            let exc = exceptions.get(&a.id).cloned();
            impact::consumer_with_exception(a, policy, pinned, text.as_deref(), &css, &changed, exc)
        })
        .collect();

    let report = contrast::report(&proposed);
    let warnings = contrast::warnings(&report);
    Ok(impact::summarize(
        kit.id.clone(),
        base,
        base_version.as_ref().map(|v| (v.id.clone(), v.seq)),
        changes,
        consumers,
        hidden,
        report,
        warnings,
    ))
}

async fn impact_route(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
    Json(req): Json<impact::BrandImpactReq>,
) -> BrandResult<Response> {
    let svc = ctx.design();
    let kit = load_kit(&ctx, &svc, &user, &id).await?;
    let resp = compute_impact(&ctx, &svc, &user, &kit, req.content, None).await?;
    Ok(Json(resp).into_response())
}

async fn list_exceptions_route(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
) -> BrandResult<Response> {
    let svc = ctx.design();
    let kit = load_kit(&ctx, &svc, &user, &id).await?;
    let list: Vec<impact::ApprovedException> =
        impact::parse_exceptions(&kit.meta).into_values().collect();
    Ok(Json(list).into_response())
}

async fn set_exception_route(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(ExceptionPath { id, artifact_id }): Path<ExceptionPath>,
    Json(req): Json<impact::SetBrandExceptionReq>,
) -> BrandResult<Response> {
    let svc = ctx.design();
    let mut kit = load_kit_with_role(&ctx, &svc, &user, &id, WorkspaceRole::Editor).await?;
    let target = svc.store().require_artifact(&artifact_id).await?;
    ctx.roles()
        .check(&user, &target.workspace_id, WorkspaceRole::Editor)
        .await?;
    let reason = req.reason.trim().to_string();
    if reason.is_empty() {
        return Err(BrandErr(Error::Invalid(
            "exception reason must not be empty".into(),
        )));
    }
    let exc = impact::ApprovedException {
        artifact_id: target.id.clone(),
        tokens: req.tokens,
        override_values: req.override_values,
        reason,
        status: impact::APPROVED_EXCEPTION_STATUS.into(),
        approved_by: user.id.clone(),
        approved_at: Utc::now(),
        kit_version_id: kit
            .approved_version_id
            .clone()
            .or_else(|| kit.head_version_id.clone()),
    };
    let mut map = impact::parse_exceptions(&kit.meta);
    map.insert(target.id.clone(), exc.clone());
    merge_meta(&mut kit.meta, impact::exceptions_meta_patch(&map))?;
    kit.meta = bound_json(kit.meta, MAX_META_BYTES, "meta")?;
    svc.store().write_artifact_meta(&kit).await?;

    let _ = svc
        .store()
        .insert_signal(NewSignal {
            workspace_id: kit.workspace_id.clone(),
            artifact_id: target.id.clone(),
            version_id: target.head_version_id.clone(),
            kind: "brand_correction".into(),
            actor_kind: "user".into(),
            actor_id: user.id.clone(),
            session_id: None,
            payload: json!({
                "kit_id": kit.id,
                "status": impact::APPROVED_EXCEPTION_STATUS,
                "tokens": exc.tokens,
                "reason": exc.reason,
            }),
        })
        .await;

    Ok(Json(exc).into_response())
}

async fn delete_exception_route(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(ExceptionPath { id, artifact_id }): Path<ExceptionPath>,
) -> BrandResult<Response> {
    let svc = ctx.design();
    let mut kit = load_kit_with_role(&ctx, &svc, &user, &id, WorkspaceRole::Editor).await?;
    let mut map = impact::parse_exceptions(&kit.meta);
    if map.remove(&artifact_id).is_none() {
        return Err(BrandErr(Error::NotFound(format!(
            "brand exception for artifact {artifact_id}"
        ))));
    }
    merge_meta(&mut kit.meta, impact::exceptions_meta_patch(&map))?;
    kit.meta = bound_json(kit.meta, MAX_META_BYTES, "meta")?;
    svc.store().write_artifact_meta(&kit).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn propagate_route(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
    Json(req): Json<impact::BrandPropagateReq>,
) -> BrandResult<Response> {
    let svc = ctx.design();
    let role = if req.apply {
        WorkspaceRole::Editor
    } else {
        WorkspaceRole::Viewer
    };
    let kit = load_kit_with_role(&ctx, &svc, &user, &id, role).await?;
    let impact_resp = compute_impact(
        &ctx,
        &svc,
        &user,
        &kit,
        req.content,
        req.base_version_id.as_deref(),
    )
    .await?;
    let plan = impact_resp.propagation_plan.clone();

    let mut updated_artifacts = Vec::new();
    let mut preserved_exceptions = Vec::new();
    let mut skipped_pinned = Vec::new();

    for item in &plan.items {
        if let Some(ref only) = req.artifact_ids {
            if !only.contains(&item.artifact_id) {
                continue;
            }
        }
        match item.action.as_str() {
            "preserve_exception" => preserved_exceptions.push(item.artifact_id.clone()),
            "pinned_skip" => skipped_pinned.push(item.artifact_id.clone()),
            "propagate_requires_approval" | "propagate_on_save" if req.apply => {
                let mut target = svc.store().require_artifact(&item.artifact_id).await?;
                ctx.roles()
                    .check(&user, &target.workspace_id, WorkspaceRole::Editor)
                    .await?;
                let (_, bytes) = svc.head_content(&target).await?;
                let next_bytes = impact::apply_propagation_to_bytes(
                    &target.format,
                    &bytes,
                    &kit.id,
                    &plan.changes,
                    &item.propagated_tokens,
                    &item.preserved_overrides,
                    item.approved_exception.as_ref(),
                );
                let msg = req.commit_message.clone().unwrap_or_else(|| {
                    format!(
                        "Brand propagation from {}: {}",
                        kit.title,
                        item.propagated_tokens.join(", ")
                    )
                });
                let save_res = svc
                    .commit_bytes(
                        &target,
                        next_bytes,
                        SaveOpts {
                            base: target.head_version_id.clone(),
                            kind: "named".into(),
                            author: Author::user(&user.id),
                            message: msg,
                            provenance: json!({
                                "brand_propagation": {
                                    "kit_id": kit.id,
                                    "propagated_tokens": item.propagated_tokens,
                                    "preserved_overrides": item.preserved_overrides,
                                    "requires_approval": true,
                                }
                            }),
                            force: true,
                            validate: false,
                            change: "content",
                        },
                    )
                    .await?;
                // Changed version explicitly requires approval: move to `review`
                // while leaving `approved_version_id` pointing at the prior approved version.
                target = save_res.artifact;
                if target.status != "review" {
                    target.status = "review".into();
                    target = svc.store().write_artifact_meta(&target).await?;
                }
                updated_artifacts.push(impact::PropagatedArtifact {
                    artifact_id: target.id,
                    version_id: save_res.version.id,
                    version_seq: save_res.version.seq,
                    status: target.status,
                    requires_approval: true,
                    propagated_tokens: item.propagated_tokens.clone(),
                    preserved_overrides: item.preserved_overrides.clone(),
                });
            }
            _ => {}
        }
    }

    Ok(Json(impact::BrandPropagateResp {
        applied: req.apply,
        kit_id: kit.id,
        plan,
        updated_artifacts,
        preserved_exceptions,
        skipped_pinned,
    })
    .into_response())
}

async fn export_route(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
    Query(q): Query<ExportQuery>,
) -> BrandResult<Response> {
    let svc = ctx.design();
    let kit = load_kit(&ctx, &svc, &user, &id).await?;
    let fmt_name = q.format.unwrap_or_else(|| "css".to_string());
    let fmt = export::ExportFormat::parse(&fmt_name).ok_or_else(|| {
        Error::Invalid(format!(
            "format must be css | tailwind | dtcg, not {fmt_name:?}"
        ))
    })?;
    let sel = q
        .version
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let (v, bytes) = match sel.as_deref() {
        Some("approved") => {
            let vid = kit.approved_version_id.clone().ok_or_else(|| {
                Error::NotFound(format!("brand kit {} has no approved version", kit.id))
            })?;
            let v = svc
                .store()
                .get_version(&vid)
                .await?
                .ok_or_else(|| Error::NotFound(format!("design version {vid}")))?;
            let b = svc.version_bytes(&v).await?;
            (v, b)
        }
        Some(s) => {
            let v = svc.resolve_version(&kit, s).await?;
            let b = svc.version_bytes(&v).await?;
            (v, b)
        }
        None => svc.head_content(&kit).await?,
    };
    let model = doc::BrandModel::from_bytes(&bytes);
    let body = export::export(&model, fmt);
    let name = if model.name.trim().is_empty() {
        kit.title.as_str()
    } else {
        model.name.as_str()
    };
    let file = fmt.file_name(&export::slug(name));
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, fmt.mime())
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{file}\""),
        )
        .header(header::CACHE_CONTROL, "no-store")
        .header("x-content-type-options", "nosniff")
        .header("x-design-version", v.id.as_str())
        .header("x-design-seq", v.seq.to_string())
        .body(Body::from(body))
        .map_err(|e| BrandErr(Error::Internal(format!("build response: {e}"))))
}

#[cfg(test)]
mod tests {
    use axum::http::{Method, Request};
    use http_body_util::BodyExt;
    use otto_core::auth::{BoxFuture, RoleChecker};
    use serde_json::json;
    use tower::ServiceExt;

    use super::*;

    /// Allows every workspace except `w-denied`.
    struct Roles;

    impl RoleChecker for Roles {
        fn check<'a>(
            &'a self,
            _user: &'a User,
            workspace_id: &'a Id,
            _min: WorkspaceRole,
        ) -> BoxFuture<'a, otto_core::Result<()>> {
            let denied = workspace_id == "w-denied";
            Box::pin(async move {
                if denied {
                    Err(Error::Forbidden("not a member".into()))
                } else {
                    Ok(())
                }
            })
        }
    }

    #[derive(Clone)]
    struct TestCtx {
        pool: otto_state::DbPool,
        dir: Arc<tempfile::TempDir>,
        roles: Arc<dyn RoleChecker>,
    }

    impl DesignCtx for TestCtx {
        fn design(&self) -> DesignService {
            DesignService::new(self.pool.clone(), self.dir.path(), None)
        }
        fn roles(&self) -> &Arc<dyn RoleChecker> {
            &self.roles
        }
    }

    async fn app() -> Router {
        let ctx = TestCtx {
            pool: otto_state::db::test_pool().await,
            dir: Arc::new(tempfile::tempdir().unwrap()),
            roles: Arc::new(Roles),
        };
        let _ = ctx.design().store().ensure_fts().await;
        let user = User {
            id: "u1".into(),
            username: "u1".into(),
            display_name: "U1".into(),
            is_root: false,
            disabled: false,
            created_at: chrono::Utc::now(),
        };
        crate::http::router(Arc::new(ctx)).layer(Extension(AuthUser(user)))
    }

    async fn call(
        app: &Router,
        method: Method,
        uri: &str,
        body: Option<Value>,
    ) -> (StatusCode, Vec<u8>, axum::http::HeaderMap) {
        let mut b = Request::builder().method(method).uri(uri);
        let body = match body {
            Some(v) => {
                b = b.header("content-type", "application/json");
                Body::from(v.to_string())
            }
            None => Body::empty(),
        };
        let resp = app.clone().oneshot(b.body(body).unwrap()).await.unwrap();
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec();
        (status, bytes, headers)
    }

    fn j(b: &[u8]) -> Value {
        serde_json::from_slice(b).unwrap_or(Value::Null)
    }

    fn kit_doc(primary: &str) -> Value {
        json!({
            "$schema": "otto-brand/1",
            "name": "Acme Brand Kit",
            "color": { "primary": { "$value": primary }, "ink": { "$value": "#14122B" } },
            "radius": { "card": { "$value": 14 } }
        })
    }

    async fn create(
        app: &Router,
        ws: &str,
        format: &str,
        studio: &str,
        title: &str,
        content: String,
    ) -> String {
        let (st, b, _) = call(
            app,
            Method::POST,
            "/design/artifacts",
            Some(json!({ "workspace_id": ws, "format": format, "studio": studio, "title": title, "content": content })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{}", String::from_utf8_lossy(&b));
        j(&b)["artifact"]["id"].as_str().unwrap().to_string()
    }

    #[tokio::test]
    async fn impact_lists_consumers_and_what_a_change_reaches() {
        let app = app().await;
        let kit = create(
            &app,
            "w1",
            "otto-brand",
            "brand",
            "Acme",
            kit_doc("#5B3DF5").to_string(),
        )
        .await;

        // A site that names two tokens (the `brand` key → a `uses_tokens` link).
        let site = json!({
            "type": "otto-site", "brand": format!("otto://design/{kit}"),
            "pages": [{ "id": "home", "sections": [{ "id": "hero", "props": { "bg": "token:color.primary", "r": "token:radius.card" } }] }]
        });
        let site_id = create(&app, "w1", "otto-site", "site", "Landing", site.to_string()).await;
        // An HTML frame linked explicitly, using only the radius var.
        let frame = create(
            &app,
            "w1",
            "html",
            "frames",
            "Card",
            "<div style=\"border-radius:var(--brand-radius-card)\"></div>".into(),
        )
        .await;
        let (st, b, _) = call(
            &app,
            Method::POST,
            &format!("/design/artifacts/{frame}/links"),
            Some(json!({ "rel": "uses_tokens", "dst_kind": "artifact", "dst_id": kit })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{}", String::from_utf8_lossy(&b));

        // No content → the plain listing: no changes, both consumers.
        let (st, b, _) = call(
            &app,
            Method::POST,
            &format!("/design/artifacts/{kit}/brand/impact"),
            Some(json!({})),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
        let r = j(&b);
        assert_eq!(r["base"], "head");
        assert_eq!(r["artifact_count"], 2);
        assert_eq!(r["studio_count"], 2);
        assert_eq!(r["affected_count"], 0);
        assert!(r["changes"].as_array().unwrap().is_empty());

        // Change the primary: only the site references it.
        let (st, b, _) = call(
            &app,
            Method::POST,
            &format!("/design/artifacts/{kit}/brand/impact"),
            Some(json!({ "content": kit_doc("#0F9D8A") })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
        let r = j(&b);
        assert_eq!(r["changes"][0]["token"], "color.primary");
        assert_eq!(r["changes"][0]["after"], "#0F9D8A");
        assert_eq!(r["affected_count"], 1);
        assert_eq!(r["affected_by_studio"][0]["studio"], "site");
        let first = &r["consumers"][0];
        assert_eq!(first["artifact"]["id"], site_id.as_str());
        assert_eq!(first["affected"], json!(["color.primary"]));
        assert_eq!(first["tokens"], json!(["color.primary", "radius.card"]));
        assert_eq!(first["policy"], "follow_approved");
        assert!(r["contrast"]["colors"].as_array().unwrap().len() == 2);

        // Content as text works too; an invalid kit is a 400.
        let (st, _, _) = call(
            &app,
            Method::POST,
            &format!("/design/artifacts/{kit}/brand/impact"),
            Some(json!({ "content": kit_doc("#123456").to_string() })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let (st, b, _) = call(
            &app,
            Method::POST,
            &format!("/design/artifacts/{kit}/brand/impact"),
            Some(json!({ "content": { "color": { "primary": { "$value": "blue" } } } })),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        assert!(String::from_utf8_lossy(&b).contains("color.primary.$value"));

        // Not a kit → 400.
        let (st, _, _) = call(
            &app,
            Method::POST,
            &format!("/design/artifacts/{frame}/brand/impact"),
            Some(json!({})),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn saves_are_validated_and_exports_render() {
        let app = app().await;
        // format::validate runs the brand validator on create and save.
        let (st, b, _) = call(
            &app,
            Method::POST,
            "/design/artifacts",
            Some(json!({ "workspace_id": "w1", "format": "otto-brand", "title": "Bad", "content": "{\"color\":{\"x\":{\"$value\":\"nope\"}}}" })),
        )
        .await;
        assert_eq!(
            st,
            StatusCode::BAD_REQUEST,
            "{}",
            String::from_utf8_lossy(&b)
        );
        // No content → the default kit (valid).
        let (st, b, _) = call(
            &app,
            Method::POST,
            "/design/artifacts",
            Some(json!({ "workspace_id": "w1", "format": "otto-brand", "title": "Blank" })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{}", String::from_utf8_lossy(&b));

        let kit = create(
            &app,
            "w1",
            "otto-brand",
            "brand",
            "Acme",
            kit_doc("#5B3DF5").to_string(),
        )
        .await;
        let (st, b, h) = call(
            &app,
            Method::GET,
            &format!("/design/artifacts/{kit}/brand/export"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let css = String::from_utf8_lossy(&b);
        assert!(css.contains("--brand-color-primary: #5B3DF5;"), "{css}");
        assert!(h[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/css"));
        assert!(h[header::CONTENT_DISPOSITION]
            .to_str()
            .unwrap()
            .contains("acme-brand-kit.tokens.css"));
        assert_eq!(h["x-design-seq"], "1");

        let (st, b, _) = call(
            &app,
            Method::GET,
            &format!("/design/artifacts/{kit}/brand/export?format=tailwind"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert!(String::from_utf8_lossy(&b).contains("--color-primary: #5B3DF5;"));

        let (st, b, _) = call(
            &app,
            Method::GET,
            &format!("/design/artifacts/{kit}/brand/export?format=dtcg&version=v1"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(j(&b)["color"]["primary"]["$value"], "#5B3DF5");

        let (st, _, _) = call(
            &app,
            Method::GET,
            &format!("/design/artifacts/{kit}/brand/export?format=scss"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let (st, _, _) = call(
            &app,
            Method::GET,
            &format!("/design/artifacts/{kit}/brand/export?version=approved"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::NOT_FOUND, "nothing approved yet");
    }

    #[tokio::test]
    async fn brand_propagation_preserves_exceptions_and_requires_approval() {
        let app = app().await;
        let kit = create(
            &app,
            "w1",
            "otto-brand",
            "brand",
            "Acme",
            kit_doc("#5B3DF5").to_string(),
        )
        .await;

        // Dependent screen A: ordinary screen (gets approved v1 first).
        let screen_a = create(
            &app,
            "w1",
            "html",
            "frames",
            "Checkout",
            "<button style=\"background:var(--brand-color-primary)\">Pay</button>".into(),
        )
        .await;
        let (st, _, _) = call(
            &app,
            Method::POST,
            &format!("/design/artifacts/{screen_a}/links"),
            Some(json!({ "rel": "uses_tokens", "dst_kind": "artifact", "dst_id": kit })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
        let (st, b, _) = call(
            &app,
            Method::POST,
            &format!("/design/artifacts/{screen_a}/approve"),
            Some(json!({})),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
        let orig_approved_vid = j(&b)["approved_version_id"].as_str().unwrap().to_string();

        // Dependent screen B: will receive an explicit approved_exception.
        let screen_b = create(
            &app,
            "w1",
            "html",
            "frames",
            "Dark Launch Hero",
            "<section style=\"background:var(--brand-color-primary)\">Hero</section>".into(),
        )
        .await;
        let (st, _, _) = call(
            &app,
            Method::POST,
            &format!("/design/artifacts/{screen_b}/links"),
            Some(json!({ "rel": "uses_tokens", "dst_kind": "artifact", "dst_id": kit })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);

        // Persist explicit approved_exception for screen B.
        let (st, b, _) = call(
            &app,
            Method::PUT,
            &format!("/design/artifacts/{kit}/brand/exceptions/{screen_b}"),
            Some(json!({
                "tokens": ["color.primary"],
                "override_values": { "color.primary": "#1E1E2E" },
                "reason": "Dark launch hero keeps obsidian primary override"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
        assert_eq!(j(&b)["status"], "approved_exception");

        // Preview impact for changing one color token (`color.primary`).
        let (st, b, _) = call(
            &app,
            Method::POST,
            &format!("/design/artifacts/{kit}/brand/impact"),
            Some(json!({ "content": kit_doc("#0F9D8A") })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
        let imp = j(&b);
        assert_eq!(imp["propagation_plan"]["to_propagate_count"], 1);
        assert_eq!(imp["propagation_plan"]["preserved_exception_count"], 1);
        assert_eq!(imp["propagation_plan"]["requires_approval_count"], 1);

        // Apply propagation: screen A gets a new version in `review` status
        // requiring approval (prior approved_version_id stays intact);
        // screen B's override is preserved with zero mutation.
        let (st, b, _) = call(
            &app,
            Method::POST,
            &format!("/design/artifacts/{kit}/brand/propagate"),
            Some(json!({ "content": kit_doc("#0F9D8A"), "apply": true })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
        let prop = j(&b);
        assert_eq!(prop["applied"], true);
        assert_eq!(prop["updated_artifacts"].as_array().unwrap().len(), 1);
        assert_eq!(prop["updated_artifacts"][0]["artifact_id"], screen_a);
        assert_eq!(prop["updated_artifacts"][0]["status"], "review");
        assert_eq!(prop["updated_artifacts"][0]["requires_approval"], true);
        assert_eq!(prop["updated_artifacts"][0]["version_seq"], 2);
        assert_eq!(prop["preserved_exceptions"], json!([screen_b]));

        // Confirm screen A still points approved_version_id at v1 until approved,
        // and screen B remained at v1 untouched.
        let (st, b, _) = call(
            &app,
            Method::GET,
            &format!("/design/artifacts/{screen_a}"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(j(&b)["artifact"]["status"], "review");
        assert_eq!(j(&b)["artifact"]["approved_version_id"], orig_approved_vid);
        assert_eq!(j(&b)["artifact"]["head_seq"], 2);

        let (st, b, _) = call(
            &app,
            Method::GET,
            &format!("/design/artifacts/{screen_b}"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(j(&b)["artifact"]["head_seq"], 1);

        // Removing exception works.
        let (st, _, _) = call(
            &app,
            Method::DELETE,
            &format!("/design/artifacts/{kit}/brand/exceptions/{screen_b}"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::NO_CONTENT);
    }

    #[tokio::test]
    async fn propagate_after_save_on_unapproved_kit_uses_reviewed_baseline_and_updates_dependent() {
        let app = app().await;
        // Brand kit with NO approved version (only head v1).
        let (st, b, _) = call(
            &app,
            Method::POST,
            "/design/artifacts",
            Some(json!({
                "workspace_id": "w1",
                "format": "otto-brand",
                "studio": "brand",
                "title": "Unapproved Kit",
                "content": kit_doc("#5B3DF5").to_string()
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
        let kit_created = j(&b);
        let kit = kit_created["artifact"]["id"].as_str().unwrap().to_string();
        let kit_v1_id = kit_created["version"]["id"].as_str().unwrap().to_string();
        assert!(kit_created["artifact"]["approved_version_id"].is_null());

        let (st, b, _) = call(
            &app,
            Method::POST,
            "/design/artifacts",
            Some(json!({
                "workspace_id": "w1",
                "format": "html",
                "studio": "frames",
                "title": "Dependent Screen",
                "content": "<button style='background:var(--brand-color-primary, #5B3DF5)'>Go</button>"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
        let screen = j(&b)["artifact"]["id"].as_str().unwrap().to_string();

        let (st, _, _) = call(
            &app,
            Method::POST,
            &format!("/design/artifacts/{screen}/links"),
            Some(json!({ "dst_kind": "artifact", "dst_id": kit, "rel": "uses_tokens" })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);

        // 1. Preview impact before save: baseline is head v1.
        let proposed = kit_doc("#0F9D8A");
        let (st, b, _) = call(
            &app,
            Method::POST,
            &format!("/design/artifacts/{kit}/brand/impact"),
            Some(json!({ "content": proposed })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
        let preview = j(&b);
        assert_eq!(preview["base"], "head");
        assert_eq!(preview["base_version_id"], kit_v1_id);
        assert_eq!(preview["propagation_plan"]["to_propagate_count"], 1);

        // 2. Save kit first (advancing head to v2 while still unapproved), mirroring UI Save & propagate.
        let (st, b, _) = call(
            &app,
            Method::POST,
            &format!("/design/artifacts/{kit}/versions"),
            Some(json!({
                "content": proposed.to_string(),
                "base_version": kit_v1_id,
                "message": "Update primary"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{}", String::from_utf8_lossy(&b));

        // 3. Apply propagation against the reviewed pre-save baseline (v1).
        let (st, b, _) = call(
            &app,
            Method::POST,
            &format!("/design/artifacts/{kit}/brand/propagate"),
            Some(json!({
                "content": proposed,
                "base_version_id": kit_v1_id,
                "apply": true,
                "commit_message": "Update primary"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
        let prop = j(&b);
        assert_eq!(prop["applied"], true);
        assert_eq!(prop["updated_artifacts"].as_array().unwrap().len(), 1);
        assert_eq!(prop["updated_artifacts"][0]["artifact_id"], screen);
        assert_eq!(prop["updated_artifacts"][0]["status"], "review");
        assert_eq!(prop["updated_artifacts"][0]["version_seq"], 2);

        // 4. Verify dependent's new review version carries the propagated color.
        let (st, b, _) = call(
            &app,
            Method::GET,
            &format!("/design/artifacts/{screen}/content"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let html = String::from_utf8_lossy(&b);
        assert!(
            html.contains("#0F9D8A"),
            "dependent review version must contain updated color #0F9D8A, got: {html}"
        );
    }
}
