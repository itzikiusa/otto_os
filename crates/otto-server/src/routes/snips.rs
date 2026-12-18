//! Snips: one-gesture screenshot → annotate → clipboard.
//!
//! The daemon owns the whole loop so the flow works from the desktop app and a
//! plain browser alike: capture runs `/usr/sbin/screencapture -i` (the native
//! interactive crosshair; space toggles window mode, Esc cancels), storage is
//! file-backed under `data_dir/snips/` (`<id>.png` original,
//! `<id>.annotated.png` flattened annotation export, `<id>.json` metadata
//! sidecar — deliberately no SQLite table: snips are ephemeral media, pruned
//! after `RETENTION_DAYS`), and every create/annotate/copy writes the macOS
//! pasteboard via `osascript` («class PNGf») so the latest state is always
//! paste-ready.
//!
//! Test seams: `OTTO_SNIP_CAPTURE_CMD` replaces the screencapture invocation
//! (`sh -c "$CMD" sh <out>` — the output path arrives as `$1`), and under
//! `OTTO_E2E` the pasteboard write is skipped. Either way the bytes that
//! *would* be on the clipboard are mirrored to `snips/clipboard-last.png`,
//! which doubles as an observability artifact and the E2E assertion target.
//!
//! Uploads are either a raw `image/png` body (the editor's path: no base64
//! inflation, no JSON parse) or the legacy base64 JSON like `product_media`
//! (no multipart dep); PNG-only (magic-byte sniff), 25 MB raw / 40 MB body.
//! Base64 decoding runs on the blocking pool, never an async worker. Ids are daemon-generated ULIDs
//! and every path param is re-validated as plain ASCII alphanumerics before
//! touching the filesystem, so traversal is structurally impossible.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::Duration;

use axum::body::Body;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path as AxPath, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::Response;
use axum::{Json, Router};
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use chrono::Utc;
use otto_core::Error;
use serde::{Deserialize, Serialize};

use crate::error::{ApiError, ApiResult};
use crate::fast_routing::{delete, get, post, FastRouter};
use crate::state::ServerCtx;

/// Storage sub-path under `data_dir`.
const SNIPS_ROOT: &str = "snips";
/// Maximum raw (decoded) PNG size: 25 MB (the routes cap bodies at 40 MB to
/// bound the ~33% base64 inflation, mirroring `product_media`).
const MAX_RAW_BYTES: usize = 25 * 1024 * 1024;
/// How long the interactive capture may sit on screen before we give up.
const CAPTURE_TIMEOUT_SECS: u64 = 120;
/// Snips older than this are pruned opportunistically on each create.
const RETENTION_DAYS: i64 = 14;

/// Serialized single-flight for the interactive capture: two crosshair UIs at
/// once is never what the user meant.
static CAPTURE_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Unix seconds of the last retention sweep: a full directory walk + one
/// sidecar read per snip ran on EVERY create; once an hour is plenty for a
/// 14-day retention (S5).
static LAST_PRUNE: AtomicI64 = AtomicI64::new(0);
const PRUNE_EVERY_SECS: i64 = 3600;

pub fn snips_routes() -> Router<ServerCtx> {
    FastRouter::new()
        .route(
            "/snips",
            post(upload_snip)
                .layer_body_limit(DefaultBodyLimit::max(40 * 1024 * 1024))
                .get(list_snips),
        )
        .route("/snips/capture", post(capture_snip))
        .route("/snips/{id}", delete(delete_snip))
        .route("/snips/{id}/image", get(snip_image))
        .route(
            "/snips/{id}/annotated",
            post(save_annotated)
                .layer_body_limit(DefaultBodyLimit::max(40 * 1024 * 1024))
                .get(snip_annotated),
        )
        .route("/snips/{id}/copy", post(copy_snip))
        .into_router()
}

// ---------------------------------------------------------------------------
// DTOs + sidecar
// ---------------------------------------------------------------------------

/// Wire + sidecar shape. `has_annotated` and `path` are computed from the
/// filesystem at read time (never trusted from the sidecar) so neither can
/// drift from reality — the data dir can move between runs.
#[derive(Serialize, Deserialize, Clone)]
pub struct Snip {
    pub id: String,
    pub created_at: String,
    pub width: u32,
    pub height: u32,
    /// `"capture"` or `"upload"`.
    pub source: String,
    #[serde(default)]
    pub has_annotated: bool,
    /// Absolute path of the stored PNG **on the daemon's machine**. This is what
    /// an agent CLI needs to open the image: the CLI runs next to the daemon, so
    /// a browser-side path would be meaningless whenever Otto is driven from
    /// another machine. Recomputed on every read; `default` keeps sidecars
    /// written before this field loadable.
    #[serde(default)]
    pub path: String,
}

#[derive(Deserialize)]
pub struct UploadSnipReq {
    pub data_b64: String,
    /// Original filename, metadata only (the on-disk name is the snip id).
    #[serde(default)]
    pub filename: Option<String>,
}

#[derive(Deserialize)]
pub struct AnnotatedReq {
    pub data_b64: String,
}

#[derive(Serialize)]
pub struct SnipCopyResp {
    pub copied: bool,
}

#[derive(Serialize)]
pub struct CaptureSnipResp {
    pub cancelled: bool,
    pub snip: Option<Snip>,
}

// ---------------------------------------------------------------------------
// Filesystem helpers
// ---------------------------------------------------------------------------

fn snips_dir(ctx: &ServerCtx) -> PathBuf {
    ctx.data_dir.join(SNIPS_ROOT)
}

/// Ids are daemon-generated ULIDs; anything else (traversal, spaces, too
/// short/long) is treated as "no such snip". This is the only line between a
/// path param and the filesystem, so it stays deliberately strict.
fn valid_id(id: &str) -> bool {
    (8..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Build `<snips_dir>/<id>.<ext>`, re-validating the id and confining the
/// join under the snips dir (`otto_core::paths::confine_join`). Every path a
/// route param can reach the filesystem through goes via here, so a hostile id
/// fails closed as "no such snip" before any fs op sees it.
fn snip_file(ctx: &ServerCtx, id: &str, ext: &str) -> Result<PathBuf, Error> {
    if !valid_id(id) {
        return Err(Error::NotFound(format!("snip {id}")));
    }
    otto_core::paths::confine_join(&snips_dir(ctx), &format!("{id}.{ext}"))
        .ok_or_else(|| Error::NotFound(format!("snip {id}")))
}

fn png_path(ctx: &ServerCtx, id: &str) -> Result<PathBuf, Error> {
    snip_file(ctx, id, "png")
}

fn annotated_path(ctx: &ServerCtx, id: &str) -> Result<PathBuf, Error> {
    snip_file(ctx, id, "annotated.png")
}

fn sidecar_path(ctx: &ServerCtx, id: &str) -> Result<PathBuf, Error> {
    snip_file(ctx, id, "json")
}

/// Parse PNG dimensions straight from the IHDR chunk (signature + first chunk
/// header + 8 bytes) — no image-crate dependency for two u32 reads.
fn png_dims(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 24 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
    let h = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
    (w > 0 && h > 0).then_some((w, h))
}

/// Decode + validate a base64 PNG payload (shared by upload + annotated save).
fn decode_png(data_b64: &str) -> Result<Vec<u8>, Error> {
    let bytes = B64
        .decode(data_b64.trim())
        .map_err(|e| Error::Invalid(format!("invalid base64: {e}")))?;
    validate_png(bytes)
}

/// Cap + magic-byte check only (header sniff — the image is never decoded).
fn validate_png(bytes: Vec<u8>) -> Result<Vec<u8>, Error> {
    if bytes.len() > MAX_RAW_BYTES {
        return Err(Error::Invalid(format!(
            "image exceeds {} MB cap",
            MAX_RAW_BYTES / (1024 * 1024)
        )));
    }
    if png_dims(&bytes).is_none() {
        return Err(Error::Invalid("payload is not a PNG image".into()));
    }
    Ok(bytes)
}

/// The PNG bytes of an upload body: a raw `image/png` body is used as is; any
/// other content type is the legacy JSON `{data_b64}` envelope, parsed and
/// base64-decoded on the blocking pool.
async fn body_png(headers: &HeaderMap, body: Bytes) -> Result<Vec<u8>, Error> {
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if ct.starts_with("image/png") || ct.starts_with("application/octet-stream") {
        return validate_png(body.to_vec());
    }
    tokio::task::spawn_blocking(move || {
        #[derive(Deserialize)]
        struct Envelope {
            data_b64: String,
        }
        let env: Envelope = serde_json::from_slice(&body)
            .map_err(|e| Error::Invalid(format!("expected image/png or {{data_b64}} JSON: {e}")))?;
        decode_png(&env.data_b64)
    })
    .await
    .map_err(|e| Error::Internal(format!("decode join: {e}")))?
}

async fn load_snip(ctx: &ServerCtx, id: &str) -> Result<Snip, Error> {
    let raw = tokio::fs::read(sidecar_path(ctx, id)?)
        .await
        .map_err(|_| Error::NotFound(format!("snip {id}")))?;
    let mut snip: Snip =
        serde_json::from_slice(&raw).map_err(|e| Error::Internal(format!("snip sidecar: {e}")))?;
    snip.has_annotated = tokio::fs::try_exists(annotated_path(ctx, id)?)
        .await
        .unwrap_or(false);
    snip.path = png_path(ctx, id)?.to_string_lossy().into_owned();
    Ok(snip)
}

pub(crate) async fn store_snip(ctx: &ServerCtx, bytes: &[u8], source: &str) -> Result<Snip, Error> {
    let (width, height) =
        png_dims(bytes).ok_or_else(|| Error::Invalid("payload is not a PNG image".into()))?;
    let id = otto_core::new_id();
    let png = png_path(ctx, &id)?;
    let sidecar = sidecar_path(ctx, &id)?;
    let snip = Snip {
        id: id.clone(),
        created_at: Utc::now().to_rfc3339(),
        width,
        height,
        source: source.into(),
        has_annotated: false,
        path: png.to_string_lossy().into_owned(),
    };
    let png_bytes = bytes.to_vec();
    let snip_for_write = snip.clone();
    tokio::task::spawn_blocking(move || -> Result<(), Error> {
        otto_core::fs_atomic::write_atomic(&png, &png_bytes)
            .map_err(|e| Error::Internal(format!("write snip: {e}")))?;
        otto_core::fs_atomic::write_atomic_json(&sidecar, &snip_for_write, None)
            .map_err(|e| Error::Internal(format!("write snip sidecar: {e}")))?;
        Ok(())
    })
    .await
    .map_err(|e| Error::Internal(format!("write snip join: {e}")))??;
    prune_old(ctx).await;
    Ok(snip)
}

/// Best-effort retention sweep: drop snip file sets older than `RETENTION_DAYS`.
/// A snip whose ANNOTATED file was touched recently survives even past the
/// cutoff — an old snip re-opened in an editor is being actively worked on, and
/// deleting it mid-session would 404 its next auto-copy. Also reaps orphaned
/// `capture-*.pending.png` scratch files (a daemon killed mid-capture leaks
/// one; they're keyed off no sidecar, so nothing else ever removes them).
async fn prune_old(ctx: &ServerCtx) {
    let now_s = Utc::now().timestamp();
    let last = LAST_PRUNE.load(Ordering::Relaxed);
    if now_s.saturating_sub(last) < PRUNE_EVERY_SECS
        || LAST_PRUNE
            .compare_exchange(last, now_s, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
    {
        return;
    }
    let cutoff = Utc::now() - chrono::Duration::days(RETENTION_DAYS);
    let now_sys = std::time::SystemTime::now();
    let cutoff_sys = now_sys
        .checked_sub(Duration::from_secs(60 * 60 * 24 * RETENTION_DAYS as u64))
        .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
    let pending_cutoff = now_sys
        .checked_sub(Duration::from_secs(60 * 60))
        .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
    let Ok(mut entries) = tokio::fs::read_dir(snips_dir(ctx)).await else {
        return;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if name.ends_with(".pending.png") || name.ends_with(".tmp") {
            let stale = tokio::fs::metadata(entry.path())
                .await
                .and_then(|m| m.modified())
                .map(|m| m < pending_cutoff)
                .unwrap_or(false);
            if stale {
                let _ = tokio::fs::remove_file(entry.path()).await;
            }
            continue;
        }
        let Some(id) = name.strip_suffix(".json") else {
            continue;
        };
        let id = id.to_string();
        let Ok(raw) = tokio::fs::read(entry.path()).await else {
            continue;
        };
        let Ok(snip) = serde_json::from_slice::<Snip>(&raw) else {
            continue;
        };
        let Ok(created) = chrono::DateTime::parse_from_rfc3339(&snip.created_at) else {
            continue;
        };
        if created.with_timezone(&Utc) >= cutoff {
            continue;
        }
        // Directory listings can hold names we didn't write (e.g. a stray
        // `clipboard-last.json` would fail `valid_id`) — skip anything the
        // confining builders reject rather than guessing at siblings.
        let (Ok(png), Ok(annotated), Ok(sidecar)) = (
            png_path(ctx, &id),
            annotated_path(ctx, &id),
            sidecar_path(ctx, &id),
        ) else {
            continue;
        };
        let recently_edited = tokio::fs::metadata(&annotated)
            .await
            .and_then(|m| m.modified())
            .map(|m| m >= cutoff_sys)
            .unwrap_or(false);
        if recently_edited {
            continue;
        }
        let _ = tokio::fs::remove_file(png).await;
        let _ = tokio::fs::remove_file(annotated).await;
        let _ = tokio::fs::remove_file(sidecar).await;
    }
}

// ---------------------------------------------------------------------------
// Clipboard
// ---------------------------------------------------------------------------

/// Put a PNG on the macOS pasteboard. The bytes are always mirrored to
/// `snips/clipboard-last.png` (observability + the E2E assertion target); the
/// real `osascript` write is skipped under `OTTO_E2E`. Returns whether the
/// clipboard now (logically) holds the image — callers treat `false` as a
/// degraded success, never a request failure: the snip itself is saved.
async fn copy_png_to_clipboard(ctx: &ServerCtx, png: &Path) -> bool {
    // Atomic sink write (temp + rename): uploads/annotated-saves/copies aren't
    // single-flighted, and the E2E suite reads this file byte-exactly — a
    // plain truncate-and-copy could be observed half-written.
    let sink = snips_dir(ctx).join("clipboard-last.png");
    let tmp = snips_dir(ctx).join(format!("clipboard-last.{}.tmp", otto_core::new_id()));
    match tokio::fs::copy(png, &tmp).await {
        Ok(_) => {
            if let Err(e) = tokio::fs::rename(&tmp, &sink).await {
                tracing::warn!("snips: clipboard sink rename failed: {e}");
                let _ = tokio::fs::remove_file(&tmp).await;
            }
        }
        Err(e) => tracing::warn!("snips: clipboard sink write failed: {e}"),
    }
    if otto_core::e2e::isolated() {
        return true;
    }
    // The path is passed OUT-OF-BAND as an argv item (`on run argv`) rather
    // than interpolated into the AppleScript source — no escaping to get
    // wrong, structurally injection-free even though the path is
    // daemon-controlled anyway.
    let script = "on run argv\nset the clipboard to (read (POSIX file (item 1 of argv)) as \u{ab}class PNGf\u{bb})\nend run";
    let run = tokio::process::Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(script)
        .arg(png)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    match tokio::time::timeout(Duration::from_secs(10), run).await {
        Ok(Ok(out)) if out.status.success() => true,
        Ok(Ok(out)) => {
            tracing::warn!(
                "snips: pasteboard write failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
            false
        }
        Ok(Err(e)) => {
            tracing::warn!("snips: osascript spawn failed: {e}");
            false
        }
        Err(_) => {
            tracing::warn!("snips: pasteboard write timed out");
            false
        }
    }
}

// ---------------------------------------------------------------------------
// Capture
// ---------------------------------------------------------------------------

/// RAII reset for the single-flight flag (capture can exit via `?`).
struct CaptureGuard;
impl Drop for CaptureGuard {
    fn drop(&mut self) {
        CAPTURE_ACTIVE.store(false, Ordering::SeqCst);
    }
}

enum CaptureOutcome {
    Captured(Vec<u8>),
    Cancelled,
}

/// Run the interactive capture into `out`. Esc (or any silent non-zero exit
/// with no file) is a clean cancel; a TCC/permission complaint on stderr is
/// surfaced as an actionable error.
async fn run_capture(out: &Path) -> Result<CaptureOutcome, Error> {
    let mut cmd = match std::env::var("OTTO_SNIP_CAPTURE_CMD") {
        // Test seam: `sh -c "$CMD" sh <out>` — the script sees the target as $1.
        Ok(script) => {
            let mut c = tokio::process::Command::new("/bin/sh");
            c.arg("-c")
                .arg(script)
                .arg("sh")
                .arg(out)
                .stdin(std::process::Stdio::null())
                .kill_on_drop(true);
            c
        }
        Err(_) => {
            let mut c = tokio::process::Command::new("/usr/sbin/screencapture");
            c.arg("-i")
                .arg("-t")
                .arg("png")
                .arg(out)
                .stdin(std::process::Stdio::null())
                .kill_on_drop(true);
            c
        }
    };
    let output =
        match tokio::time::timeout(Duration::from_secs(CAPTURE_TIMEOUT_SECS), cmd.output()).await {
            Ok(Ok(o)) => o,
            Ok(Err(e)) => {
                let _ = tokio::fs::remove_file(out).await;
                return Err(Error::Internal(format!("launch screen capture: {e}")));
            }
            Err(_) => {
                let _ = tokio::fs::remove_file(out).await;
                return Err(Error::Internal("screen capture timed out".into()));
            }
        };

    let bytes = tokio::fs::read(out).await.unwrap_or_default();
    let _ = tokio::fs::remove_file(out).await;
    if !bytes.is_empty() && png_dims(&bytes).is_some() {
        return Ok(CaptureOutcome::Captured(bytes));
    }
    let stderr = String::from_utf8_lossy(&output.stderr).to_lowercase();
    if stderr.contains("authoriz") || stderr.contains("permission") || stderr.contains("declined") {
        return Err(Error::Internal(
            "screen capture was blocked by macOS. Grant Screen Recording to \"ottod\" in \
             System Settings → Privacy & Security → Screen Recording, then retry."
                .into(),
        ));
    }
    Ok(CaptureOutcome::Cancelled)
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// `POST /snips/capture` — interactive region/window capture. Long-polls while
/// the crosshair is on screen; Esc → `{cancelled:true}`. On success the
/// original is already on the clipboard when the response lands (R2).
pub async fn capture_snip(State(ctx): State<ServerCtx>) -> ApiResult<Json<CaptureSnipResp>> {
    if CAPTURE_ACTIVE
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Err(ApiError(Error::Conflict(
            "a screen capture is already in progress".into(),
        )));
    }
    let _guard = CaptureGuard;

    let dir = snips_dir(&ctx);
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|e| ApiError(Error::Internal(format!("create snips dir: {e}"))))?;
    let out = dir.join(format!("capture-{}.pending.png", otto_core::new_id()));
    match run_capture(&out).await.map_err(ApiError)? {
        CaptureOutcome::Cancelled => Ok(Json(CaptureSnipResp {
            cancelled: true,
            snip: None,
        })),
        CaptureOutcome::Captured(bytes) => {
            let snip = store_snip(&ctx, &bytes, "capture")
                .await
                .map_err(ApiError)?;
            copy_png_to_clipboard(&ctx, &png_path(&ctx, &snip.id).map_err(ApiError)?).await;
            Ok(Json(CaptureSnipResp {
                cancelled: false,
                snip: Some(snip),
            }))
        }
    }
}

/// `POST /snips` — PNG upload, raw `image/png` or base64 JSON ("annotate an
/// existing image", and the E2E seed path). Auto-copies like a capture.
pub async fn upload_snip(
    State(ctx): State<ServerCtx>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<Snip>> {
    // `filename` (JSON form) is metadata-only today; the on-disk name is the id.
    let bytes = body_png(&headers, body).await.map_err(ApiError)?;
    let snip = store_snip(&ctx, &bytes, "upload").await.map_err(ApiError)?;
    copy_png_to_clipboard(&ctx, &png_path(&ctx, &snip.id).map_err(ApiError)?).await;
    Ok(Json(snip))
}

/// `GET /snips` — newest first, capped at 100.
pub async fn list_snips(State(ctx): State<ServerCtx>) -> ApiResult<Json<Vec<Snip>>> {
    let dir = snips_dir(&ctx);
    let snips = tokio::task::spawn_blocking(move || {
        #[allow(clippy::disallowed_methods)] // inside spawn_blocking
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return Vec::new();
        };
        let mut annotated_ids = std::collections::HashSet::new();
        let mut ids = Vec::new();
        for entry in entries.flatten() {
            if let Some(name) = entry.file_name().to_str() {
                if let Some(id) = name.strip_suffix(".json").filter(|id| valid_id(id)) {
                    ids.push(id.to_owned());
                } else if let Some(id) = name.strip_suffix(".annotated.png") {
                    annotated_ids.insert(id.to_owned());
                }
            }
        }
        ids.sort_unstable_by(|a, b| b.cmp(a));
        ids.truncate(100);
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            let Ok(raw) = std::fs::read(dir.join(format!("{id}.json"))) else {
                continue;
            };
            let Ok(mut snip) = serde_json::from_slice::<Snip>(&raw) else {
                continue;
            };
            snip.has_annotated = annotated_ids.contains(id.as_str());
            snip.path = dir.join(format!("{id}.png")).to_string_lossy().into_owned();
            out.push(snip);
        }
        out.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        out
    })
    .await
    .map_err(|e| ApiError(Error::Internal(format!("list snips join: {e}"))))?;
    Ok(Json(snips))
}

use otto_sessions::host_util::{etag_matches, file_etag};

/// Serve a stored PNG with caching: the original never changes after create
/// (`immutable`); the annotated export is revalidated (`no-cache` + ETag →
/// 304 without reading the file).
async fn serve_cached_png(
    path: &Path,
    headers: &HeaderMap,
    name: &str,
    immutable: bool,
    missing: impl Fn() -> Error,
) -> ApiResult<Response> {
    let meta = tokio::fs::metadata(path)
        .await
        .map_err(|_| ApiError(missing()))?;
    let tag = file_etag(&meta);
    let cache = if immutable {
        "private, max-age=31536000, immutable"
    } else {
        "private, no-cache"
    };
    if etag_matches(headers, &tag) {
        return Response::builder()
            .status(StatusCode::NOT_MODIFIED)
            .header(header::ETAG, &tag)
            .header(header::CACHE_CONTROL, cache)
            .body(Body::empty())
            .map_err(|e| ApiError(Error::Internal(format!("build response: {e}"))));
    }
    let bytes = tokio::fs::read(path)
        .await
        .map_err(|_| ApiError(missing()))?;
    let mut resp = serve_png(bytes, name)?;
    let h = resp.headers_mut();
    if let Ok(v) = tag.parse() {
        h.insert(header::ETAG, v);
    }
    if let Ok(v) = cache.parse() {
        h.insert(header::CACHE_CONTROL, v);
    }
    Ok(resp)
}

fn serve_png(bytes: Vec<u8>, name: &str) -> ApiResult<Response> {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "image/png")
        .header(
            header::CONTENT_DISPOSITION,
            format!("inline; filename=\"{name}\""),
        )
        .header("x-content-type-options", "nosniff")
        .body(Body::from(bytes))
        .map_err(|e| ApiError(Error::Internal(format!("build response: {e}"))))
}

/// `GET /snips/{id}/image` — the original capture.
pub async fn snip_image(
    AxPath(id): AxPath<String>,
    State(ctx): State<ServerCtx>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let snip = load_snip(&ctx, &id).await.map_err(ApiError)?;
    let path = png_path(&ctx, &snip.id).map_err(ApiError)?;
    serve_cached_png(&path, &headers, &format!("{id}.png"), true, || {
        Error::NotFound(format!("snip {id}"))
    })
    .await
}

/// `GET /snips/{id}/annotated` — the flattened annotated export (404 until the
/// first annotated save).
pub async fn snip_annotated(
    AxPath(id): AxPath<String>,
    State(ctx): State<ServerCtx>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let snip = load_snip(&ctx, &id).await.map_err(ApiError)?;
    let path = annotated_path(&ctx, &snip.id).map_err(ApiError)?;
    serve_cached_png(
        &path,
        &headers,
        &format!("{id}.annotated.png"),
        false,
        || Error::NotFound(format!("snip {id} has no annotated image")),
    )
    .await
}

/// `POST /snips/{id}/annotated` — save the flattened annotation export and put
/// it on the clipboard (the editor's debounced auto-copy target, R4).
pub async fn save_annotated(
    AxPath(id): AxPath<String>,
    State(ctx): State<ServerCtx>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<SnipCopyResp>> {
    let snip = load_snip(&ctx, &id).await.map_err(ApiError)?;
    let bytes = body_png(&headers, body).await.map_err(ApiError)?;
    let path = annotated_path(&ctx, &snip.id).map_err(ApiError)?;
    otto_core::fs_atomic::write_atomic_async(&path, &bytes)
        .await
        .map_err(|e| ApiError(Error::Internal(format!("write annotated snip: {e}"))))?;
    let copied = copy_png_to_clipboard(&ctx, &path).await;
    Ok(Json(SnipCopyResp { copied }))
}

/// `POST /snips/{id}/copy` — re-copy without editing: annotated if present,
/// else the original.
pub async fn copy_snip(
    AxPath(id): AxPath<String>,
    State(ctx): State<ServerCtx>,
) -> ApiResult<Json<SnipCopyResp>> {
    let snip = load_snip(&ctx, &id).await.map_err(ApiError)?;
    let path = if snip.has_annotated {
        annotated_path(&ctx, &snip.id)
    } else {
        png_path(&ctx, &snip.id)
    }
    .map_err(ApiError)?;
    let copied = copy_png_to_clipboard(&ctx, &path).await;
    Ok(Json(SnipCopyResp { copied }))
}

/// `DELETE /snips/{id}` — remove the snip's file set.
pub async fn delete_snip(
    AxPath(id): AxPath<String>,
    State(ctx): State<ServerCtx>,
) -> ApiResult<StatusCode> {
    let snip = load_snip(&ctx, &id).await.map_err(ApiError)?;
    let _ = tokio::fs::remove_file(png_path(&ctx, &snip.id).map_err(ApiError)?).await;
    let _ = tokio::fs::remove_file(annotated_path(&ctx, &snip.id).map_err(ApiError)?).await;
    tokio::fs::remove_file(sidecar_path(&ctx, &snip.id).map_err(ApiError)?)
        .await
        .map_err(|e| ApiError(Error::Internal(format!("delete snip: {e}"))))?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_dims_parses_ihdr() {
        // 8-byte signature + IHDR length/type + 60x40.
        let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
        bytes.extend_from_slice(&13u32.to_be_bytes());
        bytes.extend_from_slice(b"IHDR");
        bytes.extend_from_slice(&60u32.to_be_bytes());
        bytes.extend_from_slice(&40u32.to_be_bytes());
        assert_eq!(png_dims(&bytes), Some((60, 40)));
        assert_eq!(png_dims(b"\xFF\xD8\xFF\xE0 not a png"), None);
        assert_eq!(png_dims(b""), None);
    }

    #[test]
    fn valid_id_rejects_traversal_shapes() {
        assert!(valid_id("01J8ZX0N7Q2R4T6V8X0Z2B4D6F"));
        assert!(valid_id("0123456789abcdef"));
        assert!(!valid_id("../../etc/passwd"));
        assert!(!valid_id("..%2F..%2Fetc"));
        assert!(!valid_id("a b"));
        assert!(!valid_id("short"));
        assert!(!valid_id(&"x".repeat(65)));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn capture_command_with_kill_on_drop_terminates_when_timed_out() {
        let mut cmd = tokio::process::Command::new("/bin/sh");
        cmd.arg("-c").arg("sleep 30").kill_on_drop(true);
        let mut child = cmd.spawn().unwrap();
        let pid = child.id().unwrap().to_string();
        let timed_out = tokio::time::timeout(Duration::from_millis(30), child.wait())
            .await
            .is_err();
        assert!(timed_out);
        drop(child);
        let mut gone = false;
        for _ in 0..40 {
            let alive = tokio::process::Command::new("/bin/kill")
                .args(["-0", &pid])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .await
                .is_ok_and(|s| s.success());
            if !alive {
                gone = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(gone, "timed-out child (pid {pid}) must be killed on drop");
    }
}
