//! Site Studio routes (merged into `crate::http::router`; `/design/*` RBAC —
//! GET = design View, POST = design Edit — comes from the server's policy
//! table, the workspace role from the site's row):
//!
//!   POST /design/artifacts/{id}/export            (ws editor) {target:"zip"|"local", version?}
//!        zip   → the static site (application/zip download) + a `zip` publish row
//!        local → a `local` publish row + the loopback preview URL (JSON)
//!   GET  /design/artifacts/{id}/preview[/{page}]  (ws viewer) ?version=|?publish=
//!        → one page as a self-contained HTML document (sandbox CSP)
//!   GET  /design/artifacts/{id}/publishes         (ws viewer) → DesignPublish[]
//!
//! Every publish pins: the site version, the brand kit version and the exact
//! version of every 3D embed / library image it rendered go into the row's
//! `pinned_set_json` (and `otto-publish.json` in the zip), and `?publish=`
//! re-renders exactly that set — a later change to a linked artifact never
//! alters what was shipped. Nothing here uploads anywhere; outward publish
//! targets (claude.ai artifact, git hosting) are not built.

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use otto_core::api::Problem;
use otto_core::auth::AuthUser;
use otto_core::domain::{User, WorkspaceRole};
use otto_core::{Error, Id};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::export::{self, pinned_role, PinnedRef, Resolved};
use super::render::{page_file_name, EmbedInfo};
use super::schema::SiteDoc;
use super::theme::Theme;
use crate::http::DesignCtx;
use crate::service::DesignService;
use crate::store::NewPublish;
use crate::types::{DesignArtifact, DesignPublish, DesignVersion};
use crate::uri::{DesignUri, VersionSel, PREFIX};

/// One asset in an export (the format's own content cap).
const MAX_ASSET_BYTES: usize = 25 * 1024 * 1024;
/// The whole archive.
const MAX_EXPORT_BYTES: usize = 150 * 1024 * 1024;
/// Data-URI budget of one preview page.
const MAX_PREVIEW_INLINE: usize = 12 * 1024 * 1024;
/// References resolved per render (embeds + images).
const MAX_REFS: usize = 60;
/// The loopback preview never runs script or submits anywhere.
const PREVIEW_CSP: &str = "sandbox; default-src 'none'; style-src 'unsafe-inline'; img-src data: https:; media-src https:; font-src https: data:; base-uri 'none'; form-action 'none'";

struct SiteErr(Error);

impl From<Error> for SiteErr {
    fn from(e: Error) -> Self {
        SiteErr(e)
    }
}

impl IntoResponse for SiteErr {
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

type SiteResult<T> = std::result::Result<T, SiteErr>;

#[derive(Deserialize)]
struct IdPath {
    id: Id,
}

#[derive(Deserialize)]
struct PagePath {
    id: Id,
    page: String,
}

/// `POST /design/artifacts/{id}/export`.
#[derive(Debug, Deserialize)]
pub struct SiteExportReq {
    /// `zip` | `local`.
    pub target: String,
    /// Version id / `v12` / `12`; default the head.
    #[serde(default)]
    pub version: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct PreviewQuery {
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    publish: Option<Id>,
}

#[derive(Debug, Serialize)]
pub struct SitePage {
    pub id: String,
    pub title: String,
    pub slug: String,
    pub file: String,
    pub url: String,
}

/// `POST …/export {target:"local"}`.
#[derive(Debug, Serialize)]
pub struct SiteLocalResp {
    pub publish: DesignPublish,
    pub url: String,
    pub pages: Vec<SitePage>,
    pub pinned: Vec<PinnedRef>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct SitePreflightResp {
    pub version_id: Id,
    pub seq: i64,
    pub pinned: Vec<PinnedRef>,
    pub warnings: Vec<String>,
    pub missing_count: usize,
    pub preflight: crate::design_checks::OfflinePreviewPreflight,
}

/// The Site Studio routes, relative to the `/api/v1` mount point.
pub fn routes() -> Router<Arc<dyn DesignCtx>> {
    Router::new()
        .route("/design/artifacts/{id}/export", post(export_route))
        .route(
            "/design/artifacts/{id}/export/preflight",
            get(preflight_route),
        )
        .route("/design/artifacts/{id}/preview", get(preview_home))
        .route("/design/artifacts/{id}/preview/{page}", get(preview_page))
        .route("/design/artifacts/{id}/publishes", get(publishes_route))
}

// ---------------------------------------------------------------------------
// Loading
// ---------------------------------------------------------------------------

async fn load_site(
    ctx: &Arc<dyn DesignCtx>,
    svc: &DesignService,
    user: &User,
    id: &str,
    role: WorkspaceRole,
) -> SiteResult<DesignArtifact> {
    let a = svc.store().require_artifact(id).await?;
    ctx.roles().check(user, &a.workspace_id, role).await?;
    if a.format != "otto-site" {
        return Err(SiteErr(Error::Invalid(format!(
            "design artifact {} is a {} document, not a site (otto-site)",
            a.id, a.format
        ))));
    }
    Ok(a)
}

/// `sel` (a version id / `v12` / `12`), else the head.
async fn site_version(
    svc: &DesignService,
    a: &DesignArtifact,
    sel: Option<&str>,
) -> SiteResult<DesignVersion> {
    if let Some(s) = sel.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(svc.resolve_version(a, s).await?);
    }
    let hid = a
        .head_version_id
        .as_deref()
        .ok_or_else(|| Error::NotFound(format!("site {} has no saved version yet", a.id)))?;
    let v = svc
        .store()
        .get_version(hid)
        .await?
        .ok_or_else(|| Error::NotFound(format!("design version {hid}")))?;
    Ok(v)
}

/// A referenced artifact the caller may view (else `None`: rendered as missing).
async fn viewable(
    ctx: &Arc<dyn DesignCtx>,
    svc: &DesignService,
    user: &User,
    id: &str,
) -> Option<DesignArtifact> {
    let a = svc.store().get_artifact(id).await.ok().flatten()?;
    ctx.roles()
        .check(user, &a.workspace_id, WorkspaceRole::Viewer)
        .await
        .ok()?;
    Some(a)
}

/// The version a reference renders: the pinned one (a publish re-render),
/// else what its selector / policy asks for (approved, else head).
async fn version_for(
    svc: &DesignService,
    a: &DesignArtifact,
    sel: &VersionSel,
    pinned: Option<&str>,
) -> Option<DesignVersion> {
    if let Some(vid) = pinned {
        return svc
            .store()
            .get_version(vid)
            .await
            .ok()
            .flatten()
            .filter(|v| v.artifact_id == a.id);
    }
    let vid = match sel {
        VersionSel::Seq(n) => {
            return svc
                .store()
                .get_version_by_seq(&a.id, *n)
                .await
                .ok()
                .flatten()
        }
        VersionSel::Latest => a.head_version_id.clone()?,
        VersionSel::Approved | VersionSel::Default => a
            .approved_version_id
            .clone()
            .or_else(|| a.head_version_id.clone())?,
    };
    svc.store().get_version(&vid).await.ok().flatten()
}

/// `(extension, mime)` of an image by its magic bytes.
fn sniff_image(b: &[u8]) -> Option<(&'static str, &'static str)> {
    if b.starts_with(&[0x89, 0x50, 0x4E, 0x47]) {
        Some(("png", "image/png"))
    } else if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(("jpg", "image/jpeg"))
    } else if b.starts_with(b"GIF8") {
        Some(("gif", "image/gif"))
    } else if b.len() >= 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Some(("webp", "image/webp"))
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Resolution (brand kit + every rendered reference → one version each)
// ---------------------------------------------------------------------------

/// Where resolved images go.
enum AssetMode {
    /// Pins only (a local publish records; the preview GET renders later).
    Pins,
    /// Files under `assets/` (the zip).
    Files,
    /// Data URIs, within a byte budget (the preview page).
    Inline(usize),
}

/// Shared by all assets in one export. Reserve from metadata before reading.
struct ExportBudget {
    cap: usize,
    used: usize,
    names: std::collections::HashSet<String>,
}
impl ExportBudget {
    fn new(cap: usize) -> Self {
        Self {
            cap,
            used: 0,
            names: Default::default(),
        }
    }
    fn reserve(&mut self, key: &str, size: usize) -> Result<(), Error> {
        if self.names.contains(key) {
            return Ok(());
        }
        let next = self
            .used
            .checked_add(size)
            .filter(|n| *n <= self.cap)
            .ok_or_else(|| {
                Error::PayloadTooLarge("site assets exceed the export byte budget".into())
            })?;
        self.used = next;
        self.names.insert(key.to_string());
        Ok(())
    }
}

/// Bounded concurrency for resolving site artifact references and assets.
const MAX_REF_CONCURRENCY: usize = 8;
/// Soft byte cap for a single concurrent blob-read batch (a single asset up to
/// `MAX_ASSET_BYTES` still runs alone in its own batch).
const MAX_ASSET_BATCH_BYTES: usize = 16 * 1024 * 1024;

#[cfg(test)]
async fn read_asset_shared(
    svc: &DesignService,
    sha: &str,
    key: &str,
    files_mode: bool,
    budget: &std::sync::Mutex<ExportBudget>,
) -> Result<Vec<u8>, Error> {
    let size = svc.blobs().size(sha).await?;
    if size > MAX_ASSET_BYTES as u64 {
        return Err(Error::PayloadTooLarge(
            "site asset exceeds the per-file limit".into(),
        ));
    }
    if files_mode {
        budget
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .reserve(key, size as usize)?;
    }
    svc.blobs().get_limited(sha, size as usize).await
}

/// Put one asset where the mode wants it; the URL the page uses, if any.
fn place(
    mode: &mut AssetMode,
    files: &mut Vec<(String, Vec<u8>)>,
    name: String,
    mime: &str,
    bytes: Vec<u8>,
    warnings: &mut Vec<String>,
) -> Option<String> {
    match mode {
        AssetMode::Pins => None,
        AssetMode::Files => {
            if bytes.len() > MAX_ASSET_BYTES {
                warnings.push(format!("{name} is too large to export"));
                return None;
            }
            if !files.iter().any(|(n, _)| *n == name) {
                files.push((name.clone(), bytes));
            }
            Some(name)
        }
        AssetMode::Inline(budget) => {
            if bytes.len() > *budget {
                warnings.push(format!("{name} is too large to inline in the preview"));
                return None;
            }
            *budget -= bytes.len();
            Some(format!("data:{mime};base64,{}", STANDARD.encode(&bytes)))
        }
    }
}

/// The brand kit that themes the site: the project's kit, else the
/// document's `brand` reference, else a `uses_tokens` link — at its approved
/// version (else head); a publish re-render uses the pinned version.
async fn resolve_brand(
    ctx: &Arc<dyn DesignCtx>,
    svc: &DesignService,
    user: &User,
    site: &DesignArtifact,
    doc: &SiteDoc,
    pinned: Option<&[PinnedRef]>,
    warnings: &mut Vec<String>,
) -> SiteResult<(Option<Value>, Option<PinnedRef>)> {
    let (uri, pinned_vid): (Option<String>, Option<String>) = match pinned {
        Some(p) => match pinned_role(p, "brand") {
            Some(b) => (Some(b.uri.clone()), b.version_id.clone()),
            None => (None, None),
        },
        None => {
            let mut uri: Option<String> = None;
            if let Some(pid) = &site.project_id {
                if let Some(p) = svc.store().get_project(pid).await? {
                    uri = p.brand_kit_id.map(|k| format!("{PREFIX}{k}"));
                }
            }
            if uri.is_none() {
                uri = doc.brand.clone().filter(|b| !b.trim().is_empty());
            }
            if uri.is_none() {
                uri = svc
                    .store()
                    .links_out(&site.id)
                    .await?
                    .into_iter()
                    .find(|l| l.rel == "uses_tokens" && l.dst_kind == "artifact" && !l.broken)
                    .map(|l| format!("{PREFIX}{}", l.dst_id));
            }
            (uri, None)
        }
    };
    let Some(uri) = uri else {
        return Ok((None, None));
    };
    let Some(u) = DesignUri::parse(&uri) else {
        warnings.push(format!(
            "the brand reference {uri} is malformed — using the default palette"
        ));
        return Ok((None, None));
    };
    let art = viewable(ctx, svc, user, &u.artifact_id)
        .await
        .filter(|a| a.format == "otto-brand");
    let version = match &art {
        Some(_) if pinned.is_some() && pinned_vid.is_none() => None,
        Some(a) => version_for(svc, a, &u.version, pinned_vid.as_deref()).await,
        None => None,
    };
    let value = match &version {
        Some(v) => svc
            .version_bytes(v)
            .await
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok()),
        None => None,
    };
    let missing = value.is_none();
    if missing {
        warnings.push(format!(
            "the brand kit {} couldn't be read — using the default palette",
            u.artifact_id
        ));
    }
    let r = PinnedRef {
        role: "brand".into(),
        uri: uri.clone(),
        artifact_id: u.artifact_id.clone(),
        version_id: version.as_ref().map(|v| v.id.clone()),
        seq: version.as_ref().map(|v| v.seq),
        title: art.as_ref().map(|a| a.title.clone()).unwrap_or_default(),
        policy: u.policy_for("uses_tokens").into(),
        missing,
        poster_pinned: false,
        poster_blob: None,
    };
    Ok((value, Some(r)))
}

struct RefMeta {
    idx: usize,
    uri: String,
    role: &'static str,
    invalid_uri: bool,
    artifact_id: String,
    version: Option<DesignVersion>,
    title: String,
    policy: String,
    missing: bool,
    poster_blob: Option<String>,
    poster_warn: Option<String>,
    blob_sha: Option<String>,
    blob_size: Option<Result<u64, Error>>,
}

enum RefAsset {
    None,
    Bytes(Result<Vec<u8>, Error>),
    SkippedTooLarge,
}

#[allow(clippy::too_many_arguments)]
async fn resolve_ref_meta(
    ctx: Arc<dyn DesignCtx>,
    user: User,
    sem: Arc<tokio::sync::Semaphore>,
    idx: usize,
    uri: String,
    role: &'static str,
    old_pin: Option<PinnedRef>,
    has_pinned: bool,
) -> RefMeta {
    let Some(u) = DesignUri::parse(&uri) else {
        return RefMeta {
            idx,
            uri,
            role,
            invalid_uri: true,
            artifact_id: String::new(),
            version: None,
            title: String::new(),
            policy: String::new(),
            missing: true,
            poster_blob: None,
            poster_warn: None,
            blob_sha: None,
            blob_size: None,
        };
    };
    let _permit = sem.acquire().await.ok();
    let svc = ctx.design();
    let pinned_vid = old_pin.as_ref().and_then(|p| p.version_id.clone());
    let art = viewable(&ctx, &svc, &user, &u.artifact_id).await;
    let version = match &art {
        Some(_)
            if has_pinned
                && old_pin
                    .as_ref()
                    .is_none_or(|p| p.version_id.is_none() || p.missing) =>
        {
            None
        }
        Some(a) => version_for(&svc, a, &u.version, pinned_vid.as_deref()).await,
        None => None,
    };
    let title = old_pin
        .as_ref()
        .map(|p| p.title.clone())
        .unwrap_or_else(|| art.as_ref().map(|a| a.title.clone()).unwrap_or_default());
    let policy = u.policy_for("embeds").to_string();
    let missing = art.is_none() || version.is_none();
    let mut poster_warn = None;
    let poster_blob = if role == "embed" && !missing {
        match old_pin.as_ref() {
            Some(p) if p.poster_pinned => p.poster_blob.clone(),
            Some(_) => {
                // Old publications never retained their poster. Do not
                // silently substitute a newer, unrelated thumbnail.
                poster_warn = Some(format!(
                    "the original poster for {uri} was not captured; a stand-in is shown"
                ));
                None
            }
            None if !has_pinned => art.as_ref().and_then(|a| a.thumb_blob.clone()),
            None => None,
        }
    } else {
        None
    };
    let blob_sha = match role {
        "embed" => poster_blob.clone(),
        _ => version.as_ref().map(|v| v.blob_sha256.clone()),
    };
    let blob_size = match &blob_sha {
        Some(sha) => Some(svc.blobs().size(sha).await),
        None => None,
    };
    RefMeta {
        idx,
        uri,
        role,
        invalid_uri: false,
        artifact_id: u.artifact_id,
        version,
        title,
        policy,
        missing,
        poster_blob,
        poster_warn,
        blob_sha,
        blob_size,
    }
}

/// Resolve the brand kit + every rendered reference of `doc` (a site
/// version) into a [`Resolved`], placing images per `mode`.
#[allow(clippy::too_many_arguments)]
async fn resolve(
    ctx: &Arc<dyn DesignCtx>,
    svc: &DesignService,
    user: &User,
    site: &DesignArtifact,
    version: &DesignVersion,
    doc: &SiteDoc,
    raw_doc: Option<&Value>,
    pinned: Option<&[PinnedRef]>,
    mut mode: AssetMode,
) -> SiteResult<Resolved> {
    let mut warnings: Vec<String> = Vec::new();
    let (kit, brand_ref) = resolve_brand(ctx, svc, user, site, doc, pinned, &mut warnings).await?;
    let theme = Theme::from_kit_with_propagation(kit.as_ref(), raw_doc);
    let mut embeds: HashMap<String, EmbedInfo> = HashMap::new();
    let mut assets: HashMap<String, String> = HashMap::new();
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    // The pinned set: the site version first, then its kit, then each reference.
    let mut refs: Vec<PinnedRef> = vec![PinnedRef {
        role: "site".into(),
        uri: format!("{PREFIX}{}@v{}", site.id, version.seq),
        artifact_id: site.id.clone(),
        version_id: Some(version.id.clone()),
        seq: Some(version.seq),
        title: site.title.clone(),
        policy: "pinned".into(),
        missing: false,
        poster_pinned: false,
        poster_blob: None,
    }];
    refs.extend(brand_ref);
    let all = doc.rendered_refs();
    if all.len() > MAX_REFS {
        warnings.push(format!(
            "only the first {MAX_REFS} of {} linked artifacts are resolved",
            all.len()
        ));
    }

    // Phase 1: resolve reference metadata and blob sizes in parallel without
    // loading blob payloads into RAM.
    let sem = Arc::new(tokio::sync::Semaphore::new(MAX_REF_CONCURRENCY));
    let has_pinned = pinned.is_some();
    let items: Vec<(String, &'static str)> = all.into_iter().take(MAX_REFS).collect();
    let count = items.len();
    let mut meta_set = tokio::task::JoinSet::new();
    for (idx, (uri, role)) in items.into_iter().enumerate() {
        let old_pin = pinned
            .and_then(|pins| pins.iter().find(|p| p.uri == uri && p.role == role))
            .cloned();
        meta_set.spawn(resolve_ref_meta(
            Arc::clone(ctx),
            user.clone(),
            Arc::clone(&sem),
            idx,
            uri,
            role,
            old_pin,
            has_pinned,
        ));
    }
    let mut ordered: Vec<Option<RefMeta>> = (0..count).map(|_| None).collect();
    while let Some(res) = meta_set.join_next().await {
        let meta = res.map_err(|e| Error::Internal(format!("resolve site reference: {e}")))?;
        let idx = meta.idx;
        ordered[idx] = Some(meta);
    }

    // Phase 2: check budgets BEFORE reading blobs and consume asset bytes in
    // bounded batches so 60 large references can never buffer >1 GiB in RAM.
    let mut metas: Vec<RefMeta> = ordered.into_iter().flatten().collect();
    let mut export_budget = ExportBudget::new(MAX_EXPORT_BYTES);
    let mut cursor = 0usize;
    while cursor < metas.len() {
        let mut batch_reads: Vec<(usize, String, usize)> = Vec::new();
        let mut batch_skipped: Vec<(usize, RefAsset)> = Vec::new();
        let mut batch_bytes = 0usize;
        let mut batch_end = cursor;

        while batch_end < metas.len() {
            let meta = &metas[batch_end];
            if meta.invalid_uri {
                batch_end += 1;
                continue;
            }
            let Some(sha) = &meta.blob_sha else {
                batch_end += 1;
                continue;
            };
            let size = match &meta.blob_size {
                Some(Ok(sz)) => *sz,
                Some(Err(_)) | None => {
                    batch_skipped.push((
                        batch_end,
                        RefAsset::Bytes(Err(Error::NotFound("site asset blob missing".into()))),
                    ));
                    batch_end += 1;
                    continue;
                }
            };
            if size > MAX_ASSET_BYTES as u64 {
                return Err(
                    Error::PayloadTooLarge("site asset exceeds the per-file limit".into()).into(),
                );
            }
            let size = size as usize;
            let need_read = match mode {
                // Local publish pins never inline embed posters; only images
                // need sniffing to flag non-image references.
                AssetMode::Pins => meta.role != "embed",
                AssetMode::Files => true,
                AssetMode::Inline(remaining) => {
                    if size > remaining {
                        batch_skipped.push((batch_end, RefAsset::SkippedTooLarge));
                        batch_end += 1;
                        continue;
                    }
                    if !batch_reads.is_empty() && batch_bytes + size > remaining {
                        break;
                    }
                    true
                }
            };
            if !need_read {
                batch_end += 1;
                continue;
            }
            if batch_reads.len() >= MAX_REF_CONCURRENCY
                || (!batch_reads.is_empty() && batch_bytes + size > MAX_ASSET_BATCH_BYTES)
            {
                break;
            }
            if matches!(mode, AssetMode::Files) {
                let seq = meta.version.as_ref().map(|v| v.seq);
                let key = match meta.role {
                    "embed" => format!("{}:{seq:?}:poster", meta.artifact_id),
                    _ => format!(
                        "{}:{}",
                        meta.artifact_id,
                        meta.version.as_ref().map(|v| v.id.as_str()).unwrap_or("")
                    ),
                };
                export_budget.reserve(&key, size)?;
            }
            batch_reads.push((batch_end, sha.clone(), size));
            batch_bytes += size;
            batch_end += 1;
        }

        let mut loaded: HashMap<usize, RefAsset> = batch_skipped.into_iter().collect();
        if !batch_reads.is_empty() {
            let mut read_set = tokio::task::JoinSet::new();
            for (idx, sha, size) in batch_reads {
                let ctx_c = Arc::clone(ctx);
                read_set.spawn(async move {
                    let svc_c = ctx_c.design();
                    (idx, svc_c.blobs().get_limited(&sha, size).await)
                });
            }
            while let Some(res) = read_set.join_next().await {
                let (idx, bytes_res) =
                    res.map_err(|e| Error::Internal(format!("read site asset: {e}")))?;
                if let Err(Error::PayloadTooLarge(message)) = &bytes_res {
                    let msg = message.clone();
                    read_set.abort_all();
                    return Err(Error::PayloadTooLarge(msg).into());
                }
                loaded.insert(idx, RefAsset::Bytes(bytes_res));
            }
        }

        for (idx, slot) in metas.iter_mut().enumerate().take(batch_end).skip(cursor) {
            let meta = std::mem::replace(
                slot,
                RefMeta {
                    idx,
                    uri: String::new(),
                    role: "",
                    invalid_uri: true,
                    artifact_id: String::new(),
                    version: None,
                    title: String::new(),
                    policy: String::new(),
                    missing: true,
                    poster_blob: None,
                    poster_warn: None,
                    blob_sha: None,
                    blob_size: None,
                },
            );
            if meta.invalid_uri {
                warnings.push(format!("{} is not a valid design reference", meta.uri));
                continue;
            }
            let asset = loaded.remove(&idx).unwrap_or(RefAsset::None);
            let RefMeta {
                uri,
                role,
                artifact_id,
                version,
                title,
                policy,
                mut missing,
                poster_blob,
                poster_warn,
                ..
            } = meta;
            let seq = version.as_ref().map(|v| v.seq);
            if let Some(warn) = poster_warn {
                warnings.push(warn);
            }
            match role {
                "embed" => {
                    let mut poster: Option<String> = None;
                    match asset {
                        RefAsset::Bytes(Ok(bytes)) => {
                            if let Some((ext, mime)) = sniff_image(&bytes) {
                                let name = format!(
                                    "assets/{}-v{}-poster.{ext}",
                                    artifact_id,
                                    seq.unwrap_or(0)
                                );
                                poster =
                                    place(&mut mode, &mut files, name, mime, bytes, &mut warnings);
                            }
                        }
                        RefAsset::SkippedTooLarge => {
                            warnings.push(format!(
                                "assets/{}-v{}-poster is too large to inline in the preview",
                                artifact_id,
                                seq.unwrap_or(0)
                            ));
                        }
                        RefAsset::Bytes(Err(_)) | RefAsset::None => {}
                    }
                    if missing {
                        warnings.push(format!(
                            "the 3D embed {uri} is missing — a stand-in card is shown"
                        ));
                    }
                    embeds.insert(
                        uri.clone(),
                        EmbedInfo {
                            title: title.clone(),
                            seq,
                            policy: policy.clone(),
                            poster,
                            broken: missing,
                        },
                    );
                }
                _ => {
                    if let Some(v) = &version {
                        match asset {
                            RefAsset::Bytes(Ok(bytes)) => match sniff_image(&bytes) {
                                Some((ext, mime)) => {
                                    let name = format!("assets/{}-v{}.{ext}", artifact_id, v.seq);
                                    if let Some(url) = place(
                                        &mut mode,
                                        &mut files,
                                        name,
                                        mime,
                                        bytes,
                                        &mut warnings,
                                    ) {
                                        assets.insert(uri.clone(), url);
                                    }
                                }
                                None => {
                                    missing = true;
                                    warnings.push(format!(
                                        "{uri} is not a PNG, JPEG, GIF or WebP image"
                                    ));
                                }
                            },
                            RefAsset::SkippedTooLarge => {
                                warnings.push(format!(
                                    "assets/{}-v{} is too large to inline in the preview",
                                    artifact_id, v.seq
                                ));
                            }
                            RefAsset::Bytes(Err(_)) | RefAsset::None => missing = true,
                        }
                    }
                    if missing && !matches!(mode, AssetMode::Pins) {
                        warnings.push(format!(
                            "the image {uri} is missing — a placeholder is shown"
                        ));
                    }
                }
            }
            refs.push(PinnedRef {
                role: role.to_string(),
                uri,
                artifact_id,
                version_id: version.map(|v| v.id),
                seq,
                title,
                policy,
                missing,
                poster_pinned: role == "embed",
                poster_blob,
            });
        }
        cursor = batch_end;
    }
    Ok(Resolved {
        theme,
        embeds,
        assets,
        files,
        pinned: refs,
        warnings,
    })
}

/// Query values echoed into URLs are ids / `v12` — keep only those characters.
fn q_safe(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(80)
        .collect()
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

async fn export_route(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
    Json(req): Json<SiteExportReq>,
) -> SiteResult<Response> {
    let target = req.target.trim().to_ascii_lowercase();
    if target != "zip" && target != "local" {
        return Err(SiteErr(Error::Invalid(format!(
            "target must be zip or local, not {:?} (publishing outside this Mac is not built)",
            req.target
        ))));
    }
    let svc = ctx.design();
    let a = load_site(&ctx, &svc, &user, &id, WorkspaceRole::Editor).await?;
    let v = site_version(&svc, &a, req.version.as_deref()).await?;
    let raw_bytes = svc.version_bytes(&v).await?;
    let raw_doc: Option<Value> = serde_json::from_slice(&raw_bytes).ok();
    let doc = SiteDoc::parse(&raw_bytes)?;
    if doc.pages.is_empty() {
        return Err(SiteErr(Error::Invalid(
            "this site has no pages yet — pick a template or add a page first".into(),
        )));
    }
    let mode = if target == "zip" {
        AssetMode::Files
    } else {
        AssetMode::Pins
    };
    // A thumbnail replaced during resolution must remain alive until the
    // publish row adopts it as a durable GC root.
    let _blob_refs = svc.blobs().reference_guard().await?;
    super::validate::validate(&serde_json::to_value(&doc).map_err(Error::from)?)
        .map_err(|e| Error::Invalid(format!("invalid site: {e:?}")))?;
    let r = resolve(
        &ctx,
        &svc,
        &user,
        &a,
        &v,
        &doc,
        raw_doc.as_ref(),
        None,
        mode,
    )
    .await?;
    let pinned_value =
        serde_json::to_value(&r.pinned).map_err(|e| Error::Internal(format!("pinned set: {e}")))?;

    if target == "zip" {
        let files = export::static_files(&doc, r, MAX_EXPORT_BYTES)?;
        let total: usize = files.iter().map(|(_, b)| b.len()).sum();
        if total > MAX_EXPORT_BYTES {
            return Err(SiteErr(Error::PayloadTooLarge(format!(
                "the export would be {} MB (cap {} MB)",
                total / (1024 * 1024),
                MAX_EXPORT_BYTES / (1024 * 1024)
            ))));
        }
        let dos_dt = super::zip::dos_datetime(v.created_at);
        let zip = tokio::task::spawn_blocking(move || super::zip::write(&files, dos_dt))
            .await
            .map_err(|e| SiteErr(Error::Internal(format!("zip export worker: {e}"))))?;
        let publish = svc
            .store()
            .insert_publish(NewPublish {
                artifact_id: a.id.clone(),
                version_id: v.id.clone(),
                target: "zip".into(),
                url: None,
                pinned_set: pinned_value,
                created_by: user.id.clone(),
            })
            .await?;
        let name = export::zip_name(&a.title, v.seq);
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/zip")
            .header(
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{name}\""),
            )
            .header(header::CACHE_CONTROL, "no-store")
            .header("x-content-type-options", "nosniff")
            .header("x-design-version", v.id.as_str())
            .header("x-design-seq", v.seq.to_string())
            .header("x-design-publish", publish.id.as_str())
            .body(Body::from(zip))
            .map_err(|e| SiteErr(Error::Internal(format!("build response: {e}"))));
    }

    let base = format!("/api/v1/design/artifacts/{}/preview", a.id);
    let publish = svc
        .store()
        .insert_publish(NewPublish {
            artifact_id: a.id.clone(),
            version_id: v.id.clone(),
            target: "local".into(),
            url: Some(format!("{base}?version={}", q_safe(&v.id))),
            pinned_set: pinned_value,
            created_by: user.id.clone(),
        })
        .await?;
    let query = format!("?publish={}", q_safe(&publish.id));
    let pages = doc
        .pages
        .iter()
        .enumerate()
        .map(|(i, p)| SitePage {
            id: p.id.clone(),
            title: p.title.clone(),
            slug: p.slug.clone(),
            file: page_file_name(&doc, i),
            url: match export::preview_segment(&doc, i) {
                Some(seg) => format!("{base}/{seg}{query}"),
                None => format!("{base}{query}"),
            },
        })
        .collect();
    Ok(Json(SiteLocalResp {
        publish,
        url: format!("{base}{query}"),
        pages,
        pinned: r.pinned,
        warnings: r.warnings,
    })
    .into_response())
}

async fn preview_home(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
    Query(q): Query<PreviewQuery>,
) -> SiteResult<Response> {
    preview(&ctx, &user, &id, None, q).await
}

async fn preview_page(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(PagePath { id, page }): Path<PagePath>,
    Query(q): Query<PreviewQuery>,
) -> SiteResult<Response> {
    preview(&ctx, &user, &id, Some(page), q).await
}

async fn preview(
    ctx: &Arc<dyn DesignCtx>,
    user: &User,
    id: &str,
    page: Option<String>,
    q: PreviewQuery,
) -> SiteResult<Response> {
    let svc = ctx.design();
    let a = load_site(ctx, &svc, user, id, WorkspaceRole::Viewer).await?;
    let publish_id = q
        .publish
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let (v, pinned): (DesignVersion, Option<Vec<PinnedRef>>) = match &publish_id {
        Some(pid) => {
            let p = svc
                .store()
                .list_publishes(&a.id)
                .await?
                .into_iter()
                .find(|p| p.id == *pid)
                .ok_or_else(|| Error::NotFound(format!("publish {pid} of site {}", a.id)))?;
            let v = svc
                .store()
                .get_version(&p.version_id)
                .await?
                .ok_or_else(|| Error::NotFound(format!("design version {}", p.version_id)))?;
            (v, serde_json::from_value(p.pinned_set).ok())
        }
        None => (site_version(&svc, &a, q.version.as_deref()).await?, None),
    };
    let raw_bytes = svc.version_bytes(&v).await?;
    let raw_doc: Option<Value> = serde_json::from_slice(&raw_bytes).ok();
    let doc = SiteDoc::parse(&raw_bytes)?;
    super::validate::validate(&serde_json::to_value(&doc).map_err(Error::from)?)
        .map_err(|e| Error::Invalid(format!("invalid site: {e:?}")))?;
    let idx = export::page_index(&doc, page.as_deref()).ok_or_else(|| {
        Error::NotFound(format!(
            "page {:?} of site {}",
            page.clone().unwrap_or_default(),
            a.id
        ))
    })?;
    let r = resolve(
        ctx,
        &svc,
        user,
        &a,
        &v,
        &doc,
        raw_doc.as_ref(),
        pinned.as_deref(),
        AssetMode::Inline(MAX_PREVIEW_INLINE),
    )
    .await?;
    let base = format!("/api/v1/design/artifacts/{}/preview", a.id);
    let query = match (
        &publish_id,
        q.version
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
    ) {
        (Some(p), _) => format!("?publish={}", q_safe(p)),
        (None, Some(sel)) => format!("?version={}", q_safe(sel)),
        (None, None) => String::new(),
    };
    let html = export::preview_html(&doc, idx, &r, &base, &query);
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .header(header::CONTENT_SECURITY_POLICY, PREVIEW_CSP)
        .header("x-content-type-options", "nosniff")
        .header(header::CACHE_CONTROL, "no-store")
        .header("x-design-version", v.id.as_str())
        .header("x-design-seq", v.seq.to_string())
        .body(Body::from(html))
        .map_err(|e| SiteErr(Error::Internal(format!("build response: {e}"))))
}

async fn preflight_route(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
    Query(q): Query<PreviewQuery>,
) -> SiteResult<Response> {
    let svc = ctx.design();
    let a = load_site(&ctx, &svc, &user, &id, WorkspaceRole::Viewer).await?;
    let v = site_version(&svc, &a, q.version.as_deref()).await?;
    let raw_bytes = svc.version_bytes(&v).await?;
    let raw_doc: Option<Value> = serde_json::from_slice(&raw_bytes).ok();
    let doc = SiteDoc::parse(&raw_bytes)?;
    super::validate::validate(&serde_json::to_value(&doc).map_err(Error::from)?)
        .map_err(|e| Error::Invalid(format!("invalid site: {e:?}")))?;
    let r = resolve(
        &ctx,
        &svc,
        &user,
        &a,
        &v,
        &doc,
        raw_doc.as_ref(),
        None,
        AssetMode::Pins,
    )
    .await?;
    let preflight = crate::design_checks::preflight_offline_preview(Some(v.seq), &r.pinned);
    let missing_count = preflight.missing_assets.len();
    Ok(Json(SitePreflightResp {
        version_id: v.id,
        seq: v.seq,
        pinned: r.pinned,
        warnings: r.warnings,
        missing_count,
        preflight,
    })
    .into_response())
}

async fn publishes_route(
    State(ctx): State<Arc<dyn DesignCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(IdPath { id }): Path<IdPath>,
) -> SiteResult<Response> {
    let svc = ctx.design();
    let a = svc.store().require_artifact(&id).await?;
    ctx.roles()
        .check(&user, &a.workspace_id, WorkspaceRole::Viewer)
        .await?;
    Ok(Json(svc.store().list_publishes(&a.id).await?).into_response())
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

    async fn create(
        app: &Router,
        format: &str,
        studio: &str,
        title: &str,
        content: String,
    ) -> (String, String) {
        let (st, b, _) = call(
            app,
            Method::POST,
            "/design/artifacts",
            Some(json!({ "workspace_id": "w1", "format": format, "studio": studio, "title": title, "content": content })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{}", String::from_utf8_lossy(&b));
        let v = j(&b);
        (
            v["artifact"]["id"].as_str().unwrap().to_string(),
            v["version"]["id"].as_str().unwrap().to_string(),
        )
    }

    fn site_doc(kit: &str, card: &str) -> Value {
        json!({
            "type": "otto-site", "version": 1, "title": "Rewards+",
            "brand": format!("otto://design/{kit}"),
            "pages": [
                { "id": "home", "title": "Home", "slug": "", "sections": [
                    { "id": "nav", "block": "nav/bar", "props": { "logo": "acme Rewards+" },
                      "blocks": [{ "id": "l1", "block": "item/link", "props": { "label": "Tiers", "href": "page:tiers" } }] },
                    { "id": "hero", "block": "hero/split",
                      "props": { "headline": "Every purchase moves you up.", "primary_label": "Join free", "primary_href": "#join" },
                      "style": { "background": "token:color.surface-alt", "motion": "fade-up" },
                      "blocks": [{ "id": "card", "block": "embed/3d", "props": { "src": format!("otto://design/{card}@approved"), "alt": "The card" } }] }
                ]},
                { "id": "tiers", "title": "Tiers", "slug": "tiers", "sections": [
                    { "id": "t", "block": "pricing/tiers", "props": { "heading": "Climb faster." },
                      "blocks": [{ "id": "gold", "block": "item/tier", "props": { "name": "Gold", "price": "2,500", "features": ["Free delivery"] } }] }
                ]}
            ]
        })
    }

    async fn fixture(app: &Router) -> (String, String, String) {
        let kit = json!({ "$schema": "otto-brand/1", "name": "Acme",
            "color": { "primary": { "$value": "#5B3DF5" }, "surface-alt": { "$value": "#F6F4FF" } } });
        let (kit_id, _) = create(
            app,
            "otto-brand",
            "brand",
            "Acme Brand Kit",
            kit.to_string(),
        )
        .await;
        let (card_id, card_v1) = create(
            app,
            "scene3d",
            "3d",
            "Rewards Card 3D",
            json!({ "type": "otto-scene3d", "version": 1, "objects": [] }).to_string(),
        )
        .await;
        let (st, _, _) = call(
            app,
            Method::POST,
            &format!("/design/artifacts/{card_id}/approve"),
            Some(json!({})),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let (site_id, _) = create(
            app,
            "otto-site",
            "site",
            "Rewards+ landing page",
            site_doc(&kit_id, &card_id).to_string(),
        )
        .await;
        (site_id, card_id, card_v1)
    }

    #[tokio::test]
    async fn invalid_site_documents_are_refused_on_save() {
        let app = app().await;
        let (st, b, _) = call(
            &app,
            Method::POST,
            "/design/artifacts",
            Some(json!({ "workspace_id": "w1", "format": "otto-site", "title": "Bad",
                "content": json!({ "type": "otto-site", "version": 1,
                    "pages": [{ "id": "home", "sections": [{ "id": "x", "block": "hero/fancy" }] }] }).to_string() })),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        assert!(String::from_utf8_lossy(&b).contains("unknown section block"));
    }

    #[tokio::test]
    async fn zip_export_ships_pages_one_stylesheet_with_tokens_and_records_a_pinned_publish() {
        let app = app().await;
        let (site, card, card_v1) = fixture(&app).await;
        let (st, body, h) = call(
            &app,
            Method::POST,
            &format!("/design/artifacts/{site}/export"),
            Some(json!({ "target": "zip" })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        assert_eq!(h.get("content-type").unwrap(), "application/zip");
        assert!(h
            .get("content-disposition")
            .unwrap()
            .to_str()
            .unwrap()
            .contains("rewards-landing-page-v1.zip"));
        let files = super::super::zip::read(&body).expect("a readable zip");
        let names: Vec<&str> = files.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(
            names,
            vec!["index.html", "tiers.html", "site.css", "otto-publish.json"]
        );
        let text = |n: &str| {
            String::from_utf8(files.iter().find(|(x, _)| x == n).unwrap().1.clone()).unwrap()
        };
        let index = text("index.html");
        assert!(index.contains("Every purchase moves you up."));
        assert!(index.contains("href=\"tiers.html\""));
        assert!(
            index.contains("os-card3d__name\">Rewards Card 3D<"),
            "the embed names its artifact"
        );
        assert!(!index.to_ascii_lowercase().contains("<script"));
        let css = text("site.css");
        assert!(css.contains("--brand-color-primary: #5B3DF5;"));
        assert!(css.contains("--brand-color-surface-alt: #F6F4FF;"));
        assert!(css.contains("--os-surface-alt: var(--brand-color-surface-alt);"));

        // The publish row pins the site, the kit and the embed's approved version.
        let publish_id = h
            .get("x-design-publish")
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        let (st, b, _) = call(
            &app,
            Method::GET,
            &format!("/design/artifacts/{site}/publishes"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let rows = j(&b);
        assert_eq!(rows[0]["id"], publish_id.as_str());
        assert_eq!(rows[0]["target"], "zip");
        // An array of {role, artifact_id, version_id, …} — the shape the
        // retention prune reads, so no pinned version is ever pruned.
        let pinned = &rows[0]["pinned_set"];
        assert_eq!(pinned[0]["role"], "site");
        assert_eq!(pinned[0]["artifact_id"], site.as_str());
        assert_eq!(pinned[0]["seq"], 1);
        assert_eq!(pinned[1]["role"], "brand");
        assert_eq!(pinned[1]["missing"], false);
        assert_eq!(pinned[2]["role"], "embed");
        assert_eq!(pinned[2]["artifact_id"], card.as_str());
        assert_eq!(pinned[2]["version_id"], card_v1.as_str());
        assert_eq!(pinned[2]["policy"], "follow_approved");
        let manifest: Value = serde_json::from_str(&text("otto-publish.json")).unwrap();
        assert_eq!(&manifest, pinned);
    }

    #[tokio::test]
    async fn local_publish_and_preview_render_pages_inside_the_route() {
        let app = app().await;
        let (site, _, _) = fixture(&app).await;
        let (st, b, _) = call(
            &app,
            Method::POST,
            &format!("/design/artifacts/{site}/export"),
            Some(json!({ "target": "local" })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
        let resp = j(&b);
        let url = resp["url"].as_str().unwrap().to_string();
        assert!(url.starts_with(&format!("/api/v1/design/artifacts/{site}/preview?publish=")));
        assert_eq!(resp["pages"][1]["file"], "tiers.html");
        let publish = resp["publish"]["id"].as_str().unwrap().to_string();

        let (st, html, h) = call(
            &app,
            Method::GET,
            &format!("/design/artifacts/{site}/preview?publish={publish}"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert!(h
            .get("content-security-policy")
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("sandbox"));
        let html = String::from_utf8(html).unwrap();
        assert!(html.contains("<style>"), "the stylesheet is inlined");
        assert!(html.contains(&format!(
            "href=\"/api/v1/design/artifacts/{site}/preview/tiers?publish={publish}\""
        )));
        let (st, tiers, _) = call(
            &app,
            Method::GET,
            &format!("/design/artifacts/{site}/preview/tiers"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert!(String::from_utf8(tiers).unwrap().contains("Climb faster."));
        let (st, _, _) = call(
            &app,
            Method::GET,
            &format!("/design/artifacts/{site}/preview/nope"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::NOT_FOUND);

        // Only zip / local; never an outward target.
        let (st, _, _) = call(
            &app,
            Method::POST,
            &format!("/design/artifacts/{site}/export"),
            Some(json!({ "target": "claude_artifact" })),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    #[test]
    fn images_are_sniffed_and_query_values_sanitized() {
        assert_eq!(
            sniff_image(&[0x89, 0x50, 0x4E, 0x47, 0x0D]),
            Some(("png", "image/png"))
        );
        assert_eq!(
            sniff_image(b"RIFF\0\0\0\0WEBPVP8 "),
            Some(("webp", "image/webp"))
        );
        assert_eq!(sniff_image(b"<svg"), None);
        assert_eq!(q_safe("v12\"><script>"), "v12script");
    }
    #[tokio::test]
    async fn published_poster_survives_thumbnail_replacement() {
        let app = app().await;
        let (site, card, _) = fixture(&app).await;
        let p1 = STANDARD.encode(b"\x89PNG\r\n\x1a\npublished");
        let p2 = STANDARD.encode(b"\x89PNG\r\n\x1a\nnew-thumb");
        let (st, body, _) = call(
            &app,
            Method::POST,
            &format!("/design/artifacts/{site}/export"),
            Some(json!({"target":"local"})),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let absent = j(&body)["publish"]["id"].as_str().unwrap().to_string();
        let mut captured = String::new();
        for (data, publish) in [(&p1, true), (&p2, false)] {
            let (st, _, _) = call(
                &app,
                Method::PATCH,
                &format!("/design/artifacts/{card}"),
                Some(json!({"thumb_b64":data})),
            )
            .await;
            assert_eq!(st, StatusCode::OK);
            if publish {
                let (st, body, _) = call(
                    &app,
                    Method::POST,
                    &format!("/design/artifacts/{site}/export"),
                    Some(json!({"target":"local"})),
                )
                .await;
                assert_eq!(st, StatusCode::OK);
                captured = j(&body)["publish"]["id"].as_str().unwrap().to_string();
            }
        }
        let publish = captured;
        let (st, body, _) = call(
            &app,
            Method::GET,
            &format!("/design/artifacts/{site}/preview?publish={publish}"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let html = String::from_utf8(body).unwrap();
        assert!(html.contains(&p1), "published poster must survive GC");
        assert!(!html.contains(&p2));
        let (st, body, _) = call(
            &app,
            Method::GET,
            &format!("/design/artifacts/{site}/preview?publish={absent}"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let html = String::from_utf8(body).unwrap();
        assert!(
            !html.contains(&p1) && !html.contains(&p2),
            "a publish with no poster must not acquire a later thumbnail"
        );
    }

    #[test]
    fn export_budget_rejects_next_asset_before_read() {
        let mut budget = ExportBudget::new(12);
        budget.reserve("first", 8).unwrap();
        budget.reserve("first", 8).unwrap(); // deduped, no additional bytes
        assert!(budget.reserve("next", 5).is_err());
        assert_eq!(budget.used, 8);
        budget.reserve("last", 4).unwrap();
        assert_eq!(budget.used, 12);
    }
    #[tokio::test]
    async fn asset_reader_enforces_aggregate_budget_before_loading_next_blob() {
        let dir = tempfile::tempdir().unwrap();
        let svc = DesignService::new(otto_state::db::test_pool().await, dir.path(), None);
        let sha = svc.blobs().put(b"12345678").await.unwrap();
        let next = svc.blobs().put(b"12345").await.unwrap();
        let budget = std::sync::Mutex::new(ExportBudget::new(12));
        assert_eq!(
            read_asset_shared(&svc, &sha, "first", true, &budget)
                .await
                .unwrap(),
            b"12345678"
        );
        assert!(matches!(
            read_asset_shared(&svc, &next, "next", true, &budget).await,
            Err(Error::PayloadTooLarge(_))
        ));
        assert_eq!(budget.lock().unwrap().used, 8);
    }

    #[tokio::test]
    async fn inline_preview_checks_budget_before_reading_excess_blobs() {
        let dir = Arc::new(tempfile::tempdir().unwrap());
        let ctx: Arc<dyn DesignCtx> = Arc::new(TestCtx {
            pool: otto_state::db::test_pool().await,
            dir: Arc::clone(&dir),
            roles: Arc::new(Roles),
        });
        let svc = ctx.design();
        let _ = svc.store().ensure_fts().await;
        let user = User {
            id: "u1".into(),
            username: "u1".into(),
            display_name: "U1".into(),
            is_root: false,
            disabled: false,
            created_at: chrono::Utc::now(),
        };
        let mk_input = |format: &str, studio: &str, title: &str, content: Vec<u8>| {
            crate::service::CreateInput {
                workspace_id: "w1".into(),
                project_id: None,
                studio: Some(studio.into()),
                format: format.into(),
                title: title.into(),
                tags: Vec::new(),
                meta: json!({}),
                content: Some(content),
                story_id: None,
                derived_from: None,
                created_by: user.id.clone(),
                author: crate::service::Author::user(&user.id),
                message: None,
                source: None,
                created_at: None,
                version_kind: None,
                validate: false,
                provenance: None,
            }
        };
        // First image (64 bytes PNG) fits in the 100-byte preview budget.
        let mut png1 = b"\x89PNG\r\n\x1a\n".to_vec();
        png1.resize(64, b'a');
        let img1 = svc
            .create_artifact(mk_input("png", "graphics", "Img 1", png1))
            .await
            .unwrap()
            .artifact;
        // Second blob is 200 bytes of non-PNG bytes: if resolve read it before
        // checking the remaining 36-byte preview budget, sniff_image would emit
        // "is not a PNG, JPEG, GIF or WebP image". Checking budget first skips
        // the read entirely and emits the "too large to inline" warning instead.
        let img2 = svc
            .create_artifact(mk_input("png", "graphics", "Img 2", vec![b'X'; 200]))
            .await
            .unwrap()
            .artifact;
        let doc_val = json!({
            "type": "otto-site",
            "version": 1,
            "title": "Budget Test",
            "pages": [{
                "id": "home",
                "title": "Home",
                "slug": "",
                "sections": [{
                    "id": "hero",
                    "block": "hero/split",
                    "props": { "headline": "Hi" },
                    "blocks": [
                        { "id": "b1", "block": "embed/image", "props": { "src": format!("otto://design/{}", img1.id), "alt": "1" } },
                        { "id": "b2", "block": "embed/image", "props": { "src": format!("otto://design/{}", img2.id), "alt": "2" } }
                    ]
                }]
            }]
        });
        let saved_site = svc
            .create_artifact(mk_input(
                "otto-site",
                "site",
                "Budget Test",
                doc_val.to_string().into_bytes(),
            ))
            .await
            .unwrap();
        let (site, site_v) = (saved_site.artifact, saved_site.version);
        let doc = SiteDoc::parse(doc_val.to_string().as_bytes()).unwrap();
        let resolved = resolve(
            &ctx,
            &svc,
            &user,
            &site,
            &site_v,
            &doc,
            Some(&doc_val),
            None,
            AssetMode::Inline(100),
        )
        .await
        .map_err(|e| e.0)
        .unwrap();
        assert!(resolved
            .assets
            .contains_key(&format!("otto://design/{}", img1.id)));
        assert!(!resolved
            .assets
            .contains_key(&format!("otto://design/{}", img2.id)));
        assert!(
            resolved
                .warnings
                .iter()
                .any(|w| w.contains("too large to inline in the preview")),
            "expected budget warning, got {:?}",
            resolved.warnings
        );
        assert!(
            !resolved
                .warnings
                .iter()
                .any(|w| w.contains("is not a PNG, JPEG, GIF or WebP image")),
            "blob exceeding preview budget must not be read or sniffed: {:?}",
            resolved.warnings
        );
    }
}
