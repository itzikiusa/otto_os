//! Story attachments + mockup pinned-annotation routes.
//!
//! Attachment storage needs the daemon data dir, which the host provides via
//! [`ProductStudioHost::data_dir`](crate::host::ProductStudioHost::data_dir).
//!
//! Attachment storage root is `data_dir/product/attachments/<story_id>/<id><ext>`;
//! the on-disk name is the daemon-generated attachment id (the original filename
//! is kept only as metadata). Uploads are base64 JSON (no multipart dep),
//! validated against a MIME allow-list **and** a magic-byte sniff of the decoded
//! bytes, capped at 25 MB raw (the upload route also caps the request body at
//! 40 MB to bound the ~33% base64 inflation). The serve handler canonicalizes the
//! resolved path and asserts containment under the attachments root before
//! reading, sets `Content-Type` from the stored mime, and sends
//! `X-Content-Type-Options: nosniff`.
//!
//! Design-arena artifacts ride the same table: `kind:'design'` rows whose mime is
//! one of the four `DesignFormat`s or an uploaded `model/gltf-binary` /
//! `model/gltf+json`. `PUT /product/attachments/{aid}/content` saves an edited
//! artifact from the UI (3D inspector, Excalidraw board, code view) through the
//! upload path's guards without ever changing the row's `mime`/`filename`, and
//! broadcasts `MockupUpdated` (text formats carry the source, binaries `null`).
//!
//! All routes follow the workspace-role pattern: mutations require Editor, reads
//! require Viewer. The workspace is resolved from the owning story (annotation
//! routes resolve the attachment → story → workspace).

use std::sync::Arc;

use std::path::{Component, Path, PathBuf};

use axum::body::Body;
use axum::extract::{Path as AxPath, State};
use axum::http::{header, StatusCode};
use axum::response::Response;
use axum::Json;
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use otto_core::domain::WorkspaceRole;
use otto_core::event::Event;
use otto_core::{Error, Id};
use otto_state::{
    AnnotationPatch, AttachmentPatch, MockupAnnotation, NewAnnotation, NewAttachment,
    ProductAttachment,
};
use serde::Deserialize;

use crate::host::ProductStudioHost;
use crate::http::{ApiError, ApiResult, CurrentUser};

/// Maximum raw (decoded) attachment size: 25 MB.
pub const MAX_RAW_BYTES: usize = 25 * 1024 * 1024;
/// Storage sub-path under `data_dir` for story attachments.
pub const ATTACH_ROOT: &str = "product/attachments";
/// Base64 payloads larger than this are decoded + sniffed/validated on the
/// blocking pool so multi-megabyte uploads/edits never stall a tokio worker.
const DECODE_OFF_RUNTIME_ABOVE: usize = 256 * 1024;

// ---------------------------------------------------------------------------
// Request / response bodies
// ---------------------------------------------------------------------------

/// `POST /product/stories/{sid}/attachments` body (base64 JSON, no multipart).
#[derive(Debug, Deserialize)]
pub struct UploadReq {
    pub filename: String,
    pub mime: String,
    #[serde(default)]
    pub kind: Option<String>,
    pub data_b64: String,
}

/// `PUT /product/attachments/{aid}/content` body — the new bytes, base64.
#[derive(Debug, Deserialize)]
pub struct ContentPutReq {
    pub data_b64: String,
    /// Optimistic concurrency: the `updated_at` the editor loaded (RFC 3339).
    /// When present and it no longer matches the row's `updated_at` (someone —
    /// the agent, another tab — saved in between) the save is a **409** and the
    /// client re-fetches instead of clobbering. Absent = unconditional save.
    #[serde(default)]
    pub base_updated_at: Option<String>,
}

/// `PATCH /product/attachments/{aid}` body.
#[derive(Debug, Default, Deserialize)]
pub struct AttachmentPatchReq {
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub filename: Option<String>,
}

/// `POST /product/attachments/{aid}/annotations` body.
#[derive(Debug, Deserialize)]
pub struct AnnotationCreateReq {
    pub x_pct: f64,
    pub y_pct: f64,
    pub body: String,
}

/// `PATCH /product/annotations/{id}` body.
#[derive(Debug, Default, Deserialize)]
pub struct AnnotationPatchReq {
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub resolved: Option<bool>,
}

// ---------------------------------------------------------------------------
// Pure helpers (unit-tested)
// ---------------------------------------------------------------------------

/// MIME allow-list for uploads. Executables/scripts are rejected by being
/// absent here (combined with the magic-byte sniff for the binary types). No
/// `text/x-python`: a Blender script is a server-side EXPORT of a validated
/// `scene3d` document, never an uploaded or agent-written file.
pub fn allowed_mime(mime: &str) -> bool {
    matches!(
        mime,
        "image/png"
            | "image/jpeg"
            | "image/gif"
            | "image/webp"
            | "image/svg+xml"
            | "application/pdf"
            | "text/html"
            | "text/plain"
            | "text/markdown"
            | "text/vnd.mermaid"
            // Design arena.
            | "application/vnd.excalidraw+json"
            | "application/vnd.otto.scene3d+json"
            | "model/gltf-binary"
            | "model/gltf+json"
    )
}

/// Magic-byte sniff of the decoded bytes against the declared MIME. Binary types
/// (png/jpeg/gif/webp/pdf/glb) are checked by signature; text-ish types
/// (svg/html/plain/markdown/mermaid) are only required to be valid UTF-8; JSON
/// types (excalidraw/scene3d/gltf) must be UTF-8 opening with `{` after optional
/// whitespace (a full parse happens where the schema is known — `scene3d` is
/// validated by `design_scene3d::validate` on save).
pub fn sniff_ok(declared: &str, bytes: &[u8]) -> bool {
    match declared {
        "image/png" => bytes.starts_with(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]),
        "image/jpeg" => bytes.starts_with(&[0xFF, 0xD8, 0xFF]),
        "image/gif" => bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
        // RIFF....WEBP — 4-byte "RIFF", 4-byte size, then "WEBP".
        "image/webp" => bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP",
        "application/pdf" => bytes.starts_with(b"%PDF-"),
        // GLB: magic "glTF", u32 version, u32 length.
        "model/gltf-binary" => bytes.len() >= 12 && &bytes[0..4] == b"glTF",
        // Text-ish formats: accept any valid UTF-8 payload.
        "image/svg+xml" | "text/html" | "text/plain" | "text/markdown" | "text/vnd.mermaid" => {
            std::str::from_utf8(bytes).is_ok()
        }
        // JSON documents: UTF-8 and an object at the top.
        "application/vnd.excalidraw+json"
        | "application/vnd.otto.scene3d+json"
        | "model/gltf+json" => std::str::from_utf8(bytes)
            .map(|s| s.trim_start().starts_with('{'))
            .unwrap_or(false),
        _ => false,
    }
}

/// Storage extension for a MIME (matches `allowed_mime`).
pub fn ext_for_mime(mime: &str) -> &'static str {
    match mime {
        "image/png" => ".png",
        "image/jpeg" => ".jpg",
        "image/gif" => ".gif",
        "image/webp" => ".webp",
        "image/svg+xml" => ".svg",
        "application/pdf" => ".pdf",
        "text/html" => ".html",
        "text/markdown" => ".md",
        "text/vnd.mermaid" => ".mmd",
        "application/vnd.excalidraw+json" => ".excalidraw",
        "application/vnd.otto.scene3d+json" => ".json",
        "model/gltf-binary" => ".glb",
        "model/gltf+json" => ".gltf",
        _ => ".bin",
    }
}

/// Is this a text artifact whose source rides on `MockupUpdated.content`
/// (vs. a binary the client re-fetches)? Payloads above `MAX_EVENT_CONTENT`
/// are sent as `null` too so a giant board doesn't flood every WS client.
pub fn event_content(mime: &str, bytes: &[u8]) -> Option<String> {
    if bytes.len() > MAX_EVENT_CONTENT {
        return None;
    }
    let text = crate::design_format::DesignFormat::from_mime(mime).is_some()
        || matches!(
            mime,
            "text/plain" | "text/markdown" | "image/svg+xml" | "model/gltf+json"
        );
    if text {
        std::str::from_utf8(bytes).ok().map(str::to_owned)
    } else {
        None
    }
}

/// Above this the WS event carries `content: null` and clients re-fetch.
const MAX_EVENT_CONTENT: usize = 4 * 1024 * 1024;

/// Canonicalized-containment check: is `candidate` inside `root`?
///
/// Canonicalizes whatever prefix of each path exists on disk, then resolves any
/// `..`/`.` components lexically so the check still rejects traversal even when
/// the candidate (or some leading component) does not yet exist. Returns false if
/// `root` itself cannot be canonicalized.
pub(crate) fn path_within(root: &Path, candidate: &Path) -> bool {
    let root = match canonicalize_lexical(root) {
        Some(p) => p,
        None => return false,
    };
    match canonicalize_lexical(candidate) {
        Some(c) => c.starts_with(&root),
        None => false,
    }
}

/// Resolve a path as far as the filesystem allows (canonicalizing the existing
/// prefix to follow symlinks), then fold the remaining components lexically —
/// collapsing `.`/`..` — so traversal is normalized away even for not-yet-created
/// paths.
fn canonicalize_lexical(p: &Path) -> Option<PathBuf> {
    // Fast path: a fully-existing path canonicalizes directly.
    if let Ok(c) = p.canonicalize() {
        return Some(c);
    }
    // Otherwise canonicalize the longest existing ancestor, then append the rest
    // with `.`/`..` folded in. `tail` holds owned segments (innermost first):
    // `None` marks a `..` (pop), `Some(name)` marks a normal component (push).
    let mut existing = p.to_path_buf();
    let mut tail: Vec<Option<std::ffi::OsString>> = Vec::new();
    loop {
        if let Ok(c) = existing.canonicalize() {
            let mut out = c;
            for seg in tail.iter().rev() {
                match seg {
                    None => {
                        out.pop();
                    }
                    Some(name) => out.push(name),
                }
            }
            return Some(out);
        }
        // Pop the last component into `tail` (as an owned segment) and retry on
        // the parent. `.`-components are dropped; `..` becomes a pop marker.
        let seg = match existing.components().next_back()? {
            Component::ParentDir => Some(None),
            Component::CurDir => None,
            other => Some(Some(other.as_os_str().to_os_string())),
        };
        if let Some(seg) = seg {
            tail.push(seg);
        }
        if !existing.pop() {
            return None;
        }
    }
}

// ---------------------------------------------------------------------------
// Attachment handlers
// ---------------------------------------------------------------------------

/// `POST /product/stories/{sid}/attachments` — Editor. Base64 JSON upload.
pub async fn upload_attachment(
    AxPath(sid): AxPath<Id>,
    State(ctx): State<Arc<dyn ProductStudioHost>>,
    CurrentUser(user): CurrentUser,
    Json(req): Json<UploadReq>,
) -> ApiResult<Json<ProductAttachment>> {
    let story = ctx.product_repo().get_story(&sid).await.map_err(ApiError)?;
    ctx.roles()
        .check(&user, &story.workspace_id, WorkspaceRole::Editor)
        .await?;

    // Validate the declared MIME, decode base64, and magic-byte sniff (off the
    // tokio runtime for large payloads).
    let bytes = decode_upload_async(req.mime.clone(), req.data_b64)
        .await
        .map_err(ApiError)?;

    // Daemon-generated on-disk name (the attachment id); original name is metadata.
    let id = otto_core::new_id();
    let ext = ext_for_mime(&req.mime);
    let rel = format!("{ATTACH_ROOT}/{sid}/{id}{ext}");
    // `sid` is a route param — confine both joins under the attachments root so
    // a hostile id can't steer the writes (rust/path-injection).
    let _dir = otto_core::paths::confine_join(&ctx.data_dir().join(ATTACH_ROOT), &sid)
        .ok_or_else(|| ApiError(Error::Invalid(format!("unsafe story id {sid}"))))?;
    let full = otto_core::paths::confine_join(ctx.data_dir(), &rel)
        .ok_or_else(|| ApiError(Error::Invalid(format!("unsafe story id {sid}"))))?;
    otto_core::fs_atomic::write_atomic_async(&full, &bytes)
        .await
        .map_err(|e| ApiError(Error::Internal(format!("write attachment: {e}"))))?;

    let size_bytes = bytes.len() as i64;
    let sha = otto_core::text::bytes_sha256(&bytes);
    let kind = req
        .kind
        .filter(|k| !k.trim().is_empty())
        .unwrap_or_else(|| default_kind_for_mime(&req.mime));
    let clean_name = sanitize_filename(&req.filename);
    let initial_meta = if kind == "mockup" || kind == "design" {
        let elements = std::str::from_utf8(&bytes)
            .ok()
            .map(|t| crate::delivery_intel::extract_mockup_elements(&req.mime, t))
            .unwrap_or_default();
        let snap = crate::delivery_intel::MockupRevisionSnapshot {
            name: clean_name.clone(),
            revision: "v1".into(),
            sha256: sha.clone(),
            elements: elements.clone(),
            notes: clean_name.clone(),
        };
        serde_json::to_string(&serde_json::json!({
            "version": "v1",
            "elements": elements,
            "revision_history": [snap],
        }))
        .ok()
    } else {
        None
    };
    let att = ctx
        .attachments()
        .create(NewAttachment {
            story_id: story.id.clone(),
            workspace_id: story.workspace_id.clone(),
            filename: clean_name,
            mime: req.mime.clone(),
            size_bytes,
            sha256: Some(sha),
            storage_path: rel,
            kind,
            source: "user".into(),
            meta_json: initial_meta,
            created_by: user.id.clone(),
        })
        .await
        .map_err(ApiError)?;
    design_source_changed(&ctx, &att.workspace_id, &att.id);
    Ok(Json(att))
}

/// Tell Design Hall a story attachment was added, renamed or removed, so its
/// mirror follows now instead of at the next daemon start (a content save
/// already broadcasts `MockupUpdated`). Best-effort: nobody listening is fine.
fn design_source_changed(ctx: &dyn ProductStudioHost, workspace_id: &Id, id: &Id) {
    let _ = ctx.events().send(Event::DesignSourceChanged {
        workspace_id: workspace_id.clone(),
        kind: "product_attachment".into(),
        id: id.clone(),
    });
}

/// `GET /product/stories/{sid}/attachments` — Viewer.
pub async fn list_attachments(
    AxPath(sid): AxPath<Id>,
    State(ctx): State<Arc<dyn ProductStudioHost>>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<Vec<ProductAttachment>>> {
    let story = ctx.product_repo().get_story(&sid).await.map_err(ApiError)?;
    ctx.roles()
        .check(&user, &story.workspace_id, WorkspaceRole::Viewer)
        .await?;
    let atts = ctx
        .attachments()
        .list_for_story(&story.id)
        .await
        .map_err(ApiError)?;
    Ok(Json(atts))
}

/// `GET /product/attachments/{aid}` — Viewer. Serves the bytes with the stored
/// content-type, `Content-Disposition: inline`, `ETag` + `Cache-Control`, and
/// `X-Content-Type-Options: nosniff`. Canonicalizes the resolved path and
/// asserts containment under the attachments root before reading (defense in
/// depth — paths are daemon-managed).
pub async fn serve_attachment(
    AxPath(aid): AxPath<Id>,
    State(ctx): State<Arc<dyn ProductStudioHost>>,
    CurrentUser(user): CurrentUser,
    headers: axum::http::HeaderMap,
) -> ApiResult<Response> {
    let att = load_attachment(&ctx, &aid).await?;
    ctx.roles()
        .check(&user, &att.workspace_id, WorkspaceRole::Viewer)
        .await?;

    let etag = match att.sha256.as_deref().filter(|s| !s.is_empty()) {
        Some(sha) => format!("\"{sha}\""),
        None => format!(
            "\"att-{}-{}-{}\"",
            att.id,
            att.updated_at.timestamp_micros(),
            att.size_bytes
        ),
    };
    if headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(',').any(|t| {
                let s = t.trim().strip_prefix("W/").unwrap_or(t.trim());
                s == "*" || s == etag
            })
        })
    {
        let resp = Response::builder()
            .status(StatusCode::NOT_MODIFIED)
            .header(header::ETAG, &etag)
            .header(header::CACHE_CONTROL, "private, no-cache")
            .body(Body::empty())
            .map_err(|e| ApiError(Error::Internal(format!("build 304 response: {e}"))))?;
        return Ok(resp);
    }

    let root = ctx.data_dir().join(ATTACH_ROOT);
    // Confine the stored path's join under the data dir (rust/path-injection)…
    let full =
        otto_core::paths::confine_join(ctx.data_dir(), &att.storage_path).ok_or_else(|| {
            ApiError(Error::Forbidden(
                "attachment path escapes the data dir".into(),
            ))
        })?;
    // …then path-sandbox: the resolved file MUST live under the attachments root.
    if !path_within(&root, &full) {
        return Err(ApiError(Error::Forbidden(
            "attachment path escapes the attachments root".into(),
        )));
    }
    let sym = tokio::fs::symlink_metadata(&full)
        .await
        .map_err(|_| ApiError(Error::NotFound(format!("attachment file {aid}"))))?;
    if sym.file_type().is_symlink() || !sym.is_file() {
        return Err(ApiError(Error::Forbidden(
            "attachment file must be a regular file".into(),
        )));
    }
    let file = tokio::fs::File::open(&full)
        .await
        .map_err(|_| ApiError(Error::NotFound(format!("attachment file {aid}"))))?;
    let opened_meta = file
        .metadata()
        .await
        .map_err(|_| ApiError(Error::NotFound(format!("attachment file {aid}"))))?;
    if !opened_meta.is_file() {
        return Err(ApiError(Error::Forbidden(
            "attachment file must be a regular file".into(),
        )));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (sym.dev(), sym.ino()) != (opened_meta.dev(), opened_meta.ino()) {
            return Err(ApiError(Error::Forbidden(
                "attachment file changed during open".into(),
            )));
        }
    }
    let len = opened_meta.len();
    let chunk_cap = usize::try_from(len)
        .unwrap_or(64 * 1024)
        .clamp(4096, 64 * 1024);
    let stream = futures_util::stream::try_unfold(file, move |mut f| async move {
        use tokio::io::AsyncReadExt;
        let mut buf = bytes::BytesMut::with_capacity(chunk_cap);
        let n = f.read_buf(&mut buf).await?;
        if n == 0 {
            Ok::<Option<(bytes::Bytes, tokio::fs::File)>, std::io::Error>(None)
        } else {
            Ok(Some((buf.freeze(), f)))
        }
    });

    let disposition = inline_content_disposition(&att.filename);
    let mut resp = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, att.mime.as_str())
        .header(header::CONTENT_LENGTH, len.to_string())
        .header(header::CONTENT_DISPOSITION, disposition)
        .header(header::ETAG, &etag)
        .header(header::CACHE_CONTROL, "private, no-cache")
        .header("x-content-type-options", "nosniff");
    // An uploaded HTML/SVG (or any active type) rendered inline from the
    // daemon origin could script the API with the viewer's cookie (S4-22):
    // serve it in an opaque sandboxed origin with no fetches.
    if needs_csp_sandbox(&att.mime) {
        resp = resp.header(header::CONTENT_SECURITY_POLICY, ATTACHMENT_CSP);
    }
    let resp = resp
        .body(Body::from_stream(stream))
        .map_err(|e| ApiError(Error::Internal(format!("build response: {e}"))))?;
    Ok(resp)
}

/// Build a valid RFC 5987 Content-Disposition header value (`inline` or
/// `attachment`) so non-ASCII filenames (including macOS screenshots with
/// U+202F) never fail `HeaderValue::try_from`.
pub fn content_disposition(kind: &str, filename: &str) -> String {
    let cleaned: String = filename
        .chars()
        .filter(|ch| !ch.is_control())
        .map(|ch| if matches!(ch, '/' | '\\') { '_' } else { ch })
        .collect();
    let ascii: String = cleaned
        .chars()
        .map(|ch| {
            if ch.is_ascii()
                && (0x20..=0x7e).contains(&(ch as u8))
                && !matches!(ch, '"' | '\\' | ';' | '/')
            {
                ch
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_ascii() {
        format!("{kind}; filename=\"{ascii}\"")
    } else {
        let mut encoded = String::with_capacity(cleaned.len() * 3);
        for b in cleaned.as_bytes() {
            if b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'!' | b'#'
                        | b'$'
                        | b'&'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
            {
                encoded.push(*b as char);
            } else {
                use std::fmt::Write;
                let _ = write!(&mut encoded, "%{b:02X}");
            }
        }
        format!("{kind}; filename=\"{ascii}\"; filename*=UTF-8''{encoded}")
    }
}

fn inline_content_disposition(filename: &str) -> String {
    content_disposition("inline", filename)
}

/// CSP for an attachment that could run script when rendered inline.
pub const ATTACHMENT_CSP: &str =
    "sandbox; default-src 'none'; img-src data:; style-src 'unsafe-inline'";

/// Passive media types (raster images, PDF, audio/video) render fine without a
/// CSP — a sandboxed frame would even block the PDF viewer. Everything else
/// (HTML, SVG, XML, unknown) gets [`ATTACHMENT_CSP`].
pub fn needs_csp_sandbox(mime: &str) -> bool {
    let m = mime
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let passive = matches!(
        m.as_str(),
        "image/png"
            | "image/jpeg"
            | "image/jpg"
            | "image/gif"
            | "image/webp"
            | "image/avif"
            | "application/pdf"
    ) || m.starts_with("audio/")
        || m.starts_with("video/");
    !passive
}

#[cfg(test)]
mod csp_tests {
    use super::*;

    #[test]
    fn active_attachment_types_are_sandboxed() {
        for m in [
            "text/html",
            "image/svg+xml",
            "text/html; charset=utf-8",
            "application/xml",
            "text/plain",
            "",
        ] {
            assert!(needs_csp_sandbox(m), "{m}");
        }
        for m in [
            "image/png",
            "IMAGE/JPEG",
            "application/pdf",
            "video/mp4",
            "audio/mpeg",
        ] {
            assert!(!needs_csp_sandbox(m), "{m}");
        }
        assert!(ATTACHMENT_CSP.starts_with("sandbox"));
    }
}

/// `PATCH /product/attachments/{aid}` — Editor. Update `kind`/`filename`.
pub async fn patch_attachment(
    AxPath(aid): AxPath<Id>,
    State(ctx): State<Arc<dyn ProductStudioHost>>,
    CurrentUser(user): CurrentUser,
    Json(req): Json<AttachmentPatchReq>,
) -> ApiResult<Json<ProductAttachment>> {
    let att = load_attachment(&ctx, &aid).await?;
    ctx.roles()
        .check(&user, &att.workspace_id, WorkspaceRole::Editor)
        .await?;
    let updated = ctx
        .attachments()
        .update(
            &aid,
            AttachmentPatch {
                kind: req.kind.filter(|k| !k.trim().is_empty()),
                filename: req.filename.map(|f| sanitize_filename(&f)),
            },
        )
        .await
        .map_err(ApiError)?;
    design_source_changed(&ctx, &updated.workspace_id, &updated.id);
    Ok(Json(updated))
}

/// `PUT /product/attachments/{aid}/content` — Editor. Replace an artifact's bytes
/// from the UI editor (3D inspector / Excalidraw board / code view). Reuses the
/// upload guards (allow-list, sniff, raw cap, confined path); the row's `mime`
/// and `filename` never change here, so extension and served content-type stay
/// consistent. A `scene3d` payload is additionally schema-validated (400 on a
/// bad document). Persists via an immutable-file CAS (size + `updated_at`, meta
/// untouched) and broadcasts `MockupUpdated` — `content` is the source for text
/// formats and `null` for binaries / oversized payloads.
pub async fn put_attachment_content(
    AxPath(aid): AxPath<Id>,
    State(ctx): State<Arc<dyn ProductStudioHost>>,
    CurrentUser(user): CurrentUser,
    Json(req): Json<ContentPutReq>,
) -> ApiResult<Json<ProductAttachment>> {
    let att = load_attachment(&ctx, &aid).await?;
    ctx.roles()
        .check(&user, &att.workspace_id, WorkspaceRole::Editor)
        .await?;
    check_base_updated_at(req.base_updated_at.as_deref(), &att.updated_at).map_err(ApiError)?;
    let bytes = decode_content_async(att.mime.clone(), req.data_b64)
        .await
        .map_err(ApiError)?;

    let conditional = req
        .base_updated_at
        .as_deref()
        .is_some_and(|b| !b.trim().is_empty());
    let updated = publish_content(
        ctx.attachments(),
        ctx.data_dir(),
        &att,
        &bytes,
        conditional,
        att.meta_json.clone(),
    )
    .await
    .map_err(ApiError)?;

    let _ = ctx.events().send(Event::MockupUpdated {
        workspace_id: att.workspace_id.clone(),
        story_id: att.story_id.clone(),
        attachment_id: aid,
        format: crate::design_format::DesignFormat::from_mime(&att.mime)
            .map(|f| f.as_str().to_string())
            .unwrap_or_else(|| att.mime.clone()),
        content: event_content(&att.mime, &bytes),
    });
    Ok(Json(updated))
}

/// Stage an immutable revision, then publish its path and metadata in one SQL
/// CAS. Readers that already loaded the old path keep reading complete bytes
/// (Unix unlink preserves open fds), while the superseded revision file is
/// unlinked best-effort once the CAS commits so edits do not accumulate dead
/// files on disk.
pub async fn publish_content(
    repo: &otto_state::ProductAttachmentRepo,
    data_dir: &Path,
    previous: &ProductAttachment,
    bytes: &[u8],
    conditional: bool,
    meta_json: Option<String>,
) -> otto_core::Result<ProductAttachment> {
    let relative = format!(
        "{ATTACH_ROOT}/{}/{}-{}{}",
        previous.story_id,
        previous.id,
        otto_core::new_id(),
        ext_for_mime(&previous.mime)
    );
    let full = otto_core::paths::confine_join(data_dir, &relative)
        .ok_or_else(|| Error::Forbidden("attachment path escapes the data dir".into()))?;
    if !path_within(&data_dir.join(ATTACH_ROOT), &full) {
        return Err(Error::Forbidden(
            "attachment path escapes the attachments root".into(),
        ));
    }
    let parent = full
        .parent()
        .ok_or_else(|| Error::Invalid("attachment has no parent".into()))?;
    tokio::fs::create_dir_all(parent)
        .await
        .map_err(|e| Error::Internal(format!("create attachment dir: {e}")))?;
    // No database reader can reference this fresh path until write completes.
    if let Err(e) = tokio::fs::write(&full, bytes).await {
        let _ = tokio::fs::remove_file(&full).await;
        return Err(Error::Internal(format!("stage attachment: {e}")));
    }
    let sha = if bytes.len() > DECODE_OFF_RUNTIME_ABOVE {
        let owned = bytes.to_vec();
        tokio::task::spawn_blocking(move || otto_core::text::bytes_sha256(&owned))
            .await
            .map_err(|e| Error::Internal(format!("attachment sha256 worker: {e}")))?
    } else {
        otto_core::text::bytes_sha256(bytes)
    };

    // Retain before/after revision snapshots for in-place mockup/design
    // refinements (OT-32.13) BEFORE unlinking `previous.storage_path`.
    let prev_bytes =
        read_confined_attachment_capped(data_dir, &previous.storage_path, 256 * 1024).await;
    let enriched_meta =
        build_revision_meta_json(previous, prev_bytes.as_deref(), bytes, &sha, meta_json);

    let result = repo
        .publish_content(
            previous,
            &relative,
            bytes.len() as i64,
            &sha,
            conditional,
            enriched_meta,
        )
        .await;
    match &result {
        Ok(updated) => {
            if previous.storage_path != updated.storage_path {
                unlink_confined_attachment(data_dir, &previous.storage_path).await;
            }
        }
        Err(_) => {
            let _ = tokio::fs::remove_file(&full).await;
        }
    }
    result
}

/// Read up to `cap` bytes from a confined attachment path for revision diffing.
async fn read_confined_attachment_capped(
    data_dir: &Path,
    storage_path: &str,
    cap: usize,
) -> Option<Vec<u8>> {
    let root = data_dir.join(ATTACH_ROOT);
    let full = otto_core::paths::confine_join(data_dir, storage_path)?;
    if !path_within(&root, &full) {
        return None;
    }
    let meta = tokio::fs::symlink_metadata(&full).await.ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() as usize > cap {
        return None;
    }
    tokio::fs::read(&full).await.ok()
}

/// Merge revision snapshot history into `meta_json` whenever an attachment's
/// content is refined in place (OT-32.13), preserving all existing metadata
/// keys (`assist_session_id`, `format`, `group`, `approved`, `status`, etc.).
fn build_revision_meta_json(
    previous: &ProductAttachment,
    prev_bytes: Option<&[u8]>,
    new_bytes: &[u8],
    new_sha: &str,
    incoming_meta: Option<String>,
) -> Option<String> {
    let mut merged = serde_json::Map::new();
    if let Some(prev_raw) = previous.meta_json.as_deref() {
        if let Ok(serde_json::Value::Object(obj)) = serde_json::from_str(prev_raw) {
            for (k, v) in obj {
                merged.insert(k, v);
            }
        }
    }
    if let Some(inc_raw) = incoming_meta.as_deref() {
        if let Ok(serde_json::Value::Object(obj)) = serde_json::from_str(inc_raw) {
            for (k, v) in obj {
                merged.insert(k, v);
            }
        }
    }

    let mut history: Vec<crate::delivery_intel::MockupRevisionSnapshot> = merged
        .get("revision_history")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();

    if history.is_empty() {
        let prev_elements = prev_bytes
            .and_then(|b| std::str::from_utf8(b).ok())
            .map(|t| crate::delivery_intel::extract_mockup_elements(&previous.mime, t))
            .unwrap_or_default();
        let prev_sha = previous
            .sha256
            .clone()
            .or_else(|| prev_bytes.map(otto_core::text::bytes_sha256))
            .unwrap_or_else(|| previous.id.clone());
        history.push(crate::delivery_intel::MockupRevisionSnapshot {
            name: previous.filename.clone(),
            revision: "v1".into(),
            sha256: prev_sha,
            elements: prev_elements,
            notes: previous.filename.clone(),
        });
    }

    let new_elements = std::str::from_utf8(new_bytes)
        .ok()
        .map(|t| crate::delivery_intel::extract_mockup_elements(&previous.mime, t))
        .unwrap_or_default();

    let is_duplicate = history
        .last()
        .is_some_and(|last| last.sha256 == new_sha && last.elements == new_elements);
    if !is_duplicate {
        let next_rev = format!("v{}", history.len() + 1);
        history.push(crate::delivery_intel::MockupRevisionSnapshot {
            name: previous.filename.clone(),
            revision: next_rev.clone(),
            sha256: new_sha.to_string(),
            elements: new_elements.clone(),
            notes: previous.filename.clone(),
        });
        if history.len() > 10 {
            let drop_n = history.len() - 10;
            history.drain(0..drop_n);
        }
        merged.insert("version".into(), serde_json::Value::String(next_rev));
    }
    merged.insert("elements".into(), serde_json::json!(new_elements));
    merged.insert("revision_history".into(), serde_json::json!(history));
    serde_json::to_string(&serde_json::Value::Object(merged)).ok()
}

/// Best-effort remove one confined attachment file under `ATTACH_ROOT`.
async fn unlink_confined_attachment(data_dir: &Path, storage_path: &str) {
    let root = data_dir.join(ATTACH_ROOT);
    if let Some(full) = otto_core::paths::confine_join(data_dir, storage_path) {
        if path_within(&root, &full) {
            let _ = tokio::fs::remove_file(&full).await;
        }
    }
}

/// Best-effort remove the attachment's current file plus any superseded
/// immutable revisions (`<aid>-*` or `<aid>.*`) left under its story folder.
async fn unlink_attachment_revisions(
    data_dir: &Path,
    story_id: &str,
    attachment_id: &str,
    current_storage_path: &str,
) {
    unlink_confined_attachment(data_dir, current_storage_path).await;
    let attach_root = data_dir.join(ATTACH_ROOT);
    let Some(story_dir) = otto_core::paths::confine_join(&attach_root, story_id) else {
        return;
    };
    if !path_within(&attach_root, &story_dir) {
        return;
    }
    let Ok(mut rd) = tokio::fs::read_dir(&story_dir).await else {
        return;
    };
    let rev_prefix = format!("{attachment_id}-");
    let base_prefix = format!("{attachment_id}.");
    while let Ok(Some(entry)) = rd.next_entry().await {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with(&rev_prefix) && !name.starts_with(&base_prefix) {
            continue;
        }
        let path = entry.path();
        if let Ok(meta) = tokio::fs::symlink_metadata(&path).await {
            if meta.is_file() && path_within(&attach_root, &path) {
                let _ = tokio::fs::remove_file(&path).await;
            }
        }
    }
}

fn decode_upload(mime: &str, data_b64: &str) -> Result<Vec<u8>, Error> {
    if !allowed_mime(mime) {
        return Err(Error::Invalid(format!("disallowed content type: {mime}")));
    }
    let bytes = B64
        .decode(data_b64.trim())
        .map_err(|e| Error::Invalid(format!("invalid base64: {e}")))?;
    if bytes.is_empty() {
        return Err(Error::Invalid("empty attachment".into()));
    }
    if bytes.len() > MAX_RAW_BYTES {
        return Err(Error::Invalid(format!(
            "attachment exceeds {} MB cap",
            MAX_RAW_BYTES / (1024 * 1024)
        )));
    }
    if !sniff_ok(mime, &bytes) {
        return Err(Error::Invalid(
            "file contents do not match the declared type".into(),
        ));
    }
    Ok(bytes)
}

async fn decode_upload_async(mime: String, data_b64: String) -> Result<Vec<u8>, Error> {
    if data_b64.len() > DECODE_OFF_RUNTIME_ABOVE {
        tokio::task::spawn_blocking(move || decode_upload(&mime, &data_b64))
            .await
            .map_err(|e| Error::Internal(format!("attachment decode worker: {e}")))?
    } else {
        decode_upload(&mime, &data_b64)
    }
}

async fn decode_content_async(mime: String, data_b64: String) -> Result<Vec<u8>, Error> {
    if data_b64.len() > DECODE_OFF_RUNTIME_ABOVE {
        tokio::task::spawn_blocking(move || decode_content(&mime, &data_b64))
            .await
            .map_err(|e| Error::Internal(format!("attachment decode worker: {e}")))?
    } else {
        decode_content(&mime, &data_b64)
    }
}

/// Optimistic-concurrency check for the content PUT: an unparseable
/// `base_updated_at` is a 400; a parseable one that differs from the row's
/// `updated_at` (compared as instants, so formatting differences don't matter)
/// is a 409.
pub fn check_base_updated_at(
    base: Option<&str>,
    current: &chrono::DateTime<chrono::Utc>,
) -> Result<(), Error> {
    let Some(base) = base.map(str::trim).filter(|b| !b.is_empty()) else {
        return Ok(());
    };
    let base = chrono::DateTime::parse_from_rfc3339(base)
        .map_err(|e| Error::Invalid(format!("base_updated_at is not RFC 3339: {e}")))?
        .with_timezone(&chrono::Utc);
    if base != *current {
        return Err(Error::Conflict(format!(
            "attachment changed since {} (now {}); reload before saving",
            base.to_rfc3339(),
            current.to_rfc3339()
        )));
    }
    Ok(())
}

/// The content PUT's guards, pure so they unit-test without a daemon: the row's
/// mime must be allowed, the base64 must decode to a non-empty payload under the
/// raw cap that sniffs as the declared type, and a `scene3d` document must
/// validate against its schema.
pub fn decode_content(mime: &str, data_b64: &str) -> Result<Vec<u8>, Error> {
    if !allowed_mime(mime) {
        return Err(Error::Invalid(format!(
            "attachment type {mime} is not editable"
        )));
    }
    let bytes = B64
        .decode(data_b64.trim())
        .map_err(|e| Error::Invalid(format!("invalid base64: {e}")))?;
    if bytes.is_empty() {
        return Err(Error::Invalid("empty content".into()));
    }
    if bytes.len() > MAX_RAW_BYTES {
        return Err(Error::Invalid(format!(
            "content exceeds {} MB cap",
            MAX_RAW_BYTES / (1024 * 1024)
        )));
    }
    if !sniff_ok(mime, &bytes) {
        return Err(Error::Invalid(
            "content does not match the attachment's type".into(),
        ));
    }
    if mime == crate::design_format::DesignFormat::Scene3d.mime() {
        crate::design_scene3d::validate_bytes(&bytes)?;
    }
    Ok(bytes)
}

/// `DELETE /product/attachments/{aid}` — Editor. Removes the DB row + the file
/// (best effort).
pub async fn delete_attachment(
    AxPath(aid): AxPath<Id>,
    State(ctx): State<Arc<dyn ProductStudioHost>>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<StatusCode> {
    let att = load_attachment(&ctx, &aid).await?;
    ctx.roles()
        .check(&user, &att.workspace_id, WorkspaceRole::Editor)
        .await?;
    ctx.attachments().delete(&aid).await.map_err(ApiError)?;
    // Best-effort removal of current file + any superseded revision files
    // under the attachments root (DB row is the source of truth).
    unlink_attachment_revisions(ctx.data_dir(), &att.story_id, &att.id, &att.storage_path).await;
    design_source_changed(&ctx, &att.workspace_id, &aid);
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------------------
// Annotation handlers
// ---------------------------------------------------------------------------

/// `GET /product/attachments/{aid}/annotations` — Viewer.
pub async fn list_annotations(
    AxPath(aid): AxPath<Id>,
    State(ctx): State<Arc<dyn ProductStudioHost>>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<Vec<MockupAnnotation>>> {
    let att = load_attachment(&ctx, &aid).await?;
    ctx.roles()
        .check(&user, &att.workspace_id, WorkspaceRole::Viewer)
        .await?;
    let list = ctx
        .mockup_repo()
        .list_for_attachment(&aid)
        .await
        .map_err(ApiError)?;
    Ok(Json(list))
}

/// Maximum bytes allowed for a single mockup annotation body (16 KiB).
const MAX_ANNOTATION_BODY_BYTES: usize = 16 * 1024;

fn validate_annotation_body(body: &str) -> Result<(), Error> {
    if body.len() > MAX_ANNOTATION_BODY_BYTES {
        return Err(Error::Invalid(format!(
            "annotation body exceeds {MAX_ANNOTATION_BODY_BYTES} byte limit"
        )));
    }
    Ok(())
}

fn validate_annotation_coords(x_pct: f64, y_pct: f64) -> Result<(), Error> {
    if !x_pct.is_finite() || !(0.0..=100.0).contains(&x_pct) {
        return Err(Error::Invalid(
            "annotation x_pct must be a finite number in 0..=100".into(),
        ));
    }
    if !y_pct.is_finite() || !(0.0..=100.0).contains(&y_pct) {
        return Err(Error::Invalid(
            "annotation y_pct must be a finite number in 0..=100".into(),
        ));
    }
    Ok(())
}

/// `POST /product/attachments/{aid}/annotations` — Editor. Resolves the
/// attachment → story/workspace for the new row.
pub async fn create_annotation(
    AxPath(aid): AxPath<Id>,
    State(ctx): State<Arc<dyn ProductStudioHost>>,
    CurrentUser(user): CurrentUser,
    Json(req): Json<AnnotationCreateReq>,
) -> ApiResult<Json<MockupAnnotation>> {
    validate_annotation_coords(req.x_pct, req.y_pct).map_err(ApiError)?;
    validate_annotation_body(&req.body).map_err(ApiError)?;
    let att = load_attachment(&ctx, &aid).await?;
    ctx.roles()
        .check(&user, &att.workspace_id, WorkspaceRole::Editor)
        .await?;
    let ann = ctx
        .mockup_repo()
        .create(NewAnnotation {
            attachment_id: aid,
            story_id: att.story_id.clone(),
            workspace_id: att.workspace_id.clone(),
            x_pct: req.x_pct,
            y_pct: req.y_pct,
            body: req.body,
            author_id: user.id.clone(),
        })
        .await
        .map_err(ApiError)?;
    Ok(Json(ann))
}

/// `PATCH /product/annotations/{id}` — Editor.
pub async fn patch_annotation(
    AxPath(id): AxPath<Id>,
    State(ctx): State<Arc<dyn ProductStudioHost>>,
    CurrentUser(user): CurrentUser,
    Json(req): Json<AnnotationPatchReq>,
) -> ApiResult<Json<MockupAnnotation>> {
    if let Some(ref body) = req.body {
        validate_annotation_body(body).map_err(ApiError)?;
    }
    let ann = ctx.mockup_repo().get(&id).await.map_err(ApiError)?;
    let ann = ann.ok_or_else(|| ApiError(Error::NotFound(format!("annotation {id}"))))?;
    ctx.roles()
        .check(&user, &ann.workspace_id, WorkspaceRole::Editor)
        .await?;
    let updated = ctx
        .mockup_repo()
        .update(
            &id,
            AnnotationPatch {
                body: req.body,
                resolved: req.resolved,
            },
        )
        .await
        .map_err(ApiError)?;
    Ok(Json(updated))
}

/// `DELETE /product/annotations/{id}` — Editor.
pub async fn delete_annotation(
    AxPath(id): AxPath<Id>,
    State(ctx): State<Arc<dyn ProductStudioHost>>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<StatusCode> {
    let ann = ctx.mockup_repo().get(&id).await.map_err(ApiError)?;
    let ann = ann.ok_or_else(|| ApiError(Error::NotFound(format!("annotation {id}"))))?;
    ctx.roles()
        .check(&user, &ann.workspace_id, WorkspaceRole::Editor)
        .await?;
    ctx.mockup_repo().delete(&id).await.map_err(ApiError)?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

/// Load an attachment by id, mapping absence to a 404.
async fn load_attachment(ctx: &dyn ProductStudioHost, aid: &Id) -> ApiResult<ProductAttachment> {
    ctx.attachments()
        .get(aid)
        .await
        .map_err(ApiError)?
        .ok_or_else(|| ApiError(Error::NotFound(format!("attachment {aid}"))))
}

/// Default `kind` for a freshly-uploaded attachment from its MIME: images get
/// `image`, the Design-arena formats (Excalidraw / scene3d / glTF) get `design`
/// so the arena lists them, everything else gets `file`. ("mockup" is set
/// explicitly via PATCH.)
pub fn default_kind_for_mime(mime: &str) -> String {
    if mime.starts_with("image/") {
        "image".into()
    } else if matches!(
        mime,
        "application/vnd.excalidraw+json"
            | "application/vnd.otto.scene3d+json"
            | "model/gltf-binary"
            | "model/gltf+json"
    ) {
        "design".into()
    } else {
        "file".into()
    }
}

/// Strip any directory components from a user-supplied filename, keeping only the
/// final path segment for display (the on-disk name is the attachment id).
pub fn sanitize_filename(name: &str) -> String {
    let trimmed = name.trim();
    let base = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed).trim();
    if base.is_empty() || base == "." || base == ".." {
        "attachment".into()
    } else {
        base.to_string()
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_disallowed_mime() {
        assert!(!allowed_mime("application/x-sh"));
        assert!(!allowed_mime("application/octet-stream"));
        assert!(allowed_mime("image/png"));
        assert!(allowed_mime("application/pdf"));
        assert!(allowed_mime("text/markdown"));
    }

    #[test]
    fn sniff_detects_png_mismatch() {
        let png = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
        assert!(sniff_ok("image/png", &png));
        assert!(!sniff_ok("image/png", b"not a png"));
    }

    #[test]
    fn sniff_binary_and_text_types() {
        assert!(sniff_ok("image/jpeg", &[0xFF, 0xD8, 0xFF, 0xE0]));
        assert!(sniff_ok("image/gif", b"GIF89a...."));
        assert!(sniff_ok("application/pdf", b"%PDF-1.7\n..."));
        let mut webp = b"RIFF".to_vec();
        webp.extend_from_slice(&[0, 0, 0, 0]);
        webp.extend_from_slice(b"WEBP");
        assert!(sniff_ok("image/webp", &webp));
        // Text-ish: any valid UTF-8 passes.
        assert!(sniff_ok("text/html", b"<html></html>"));
        assert!(sniff_ok("image/svg+xml", b"<svg/>"));
        // Invalid UTF-8 fails the text check.
        assert!(!sniff_ok("text/plain", &[0xFF, 0xFE, 0x00]));
    }

    #[test]
    fn ext_matches_mime() {
        assert_eq!(ext_for_mime("image/png"), ".png");
        assert_eq!(ext_for_mime("application/pdf"), ".pdf");
        assert_eq!(ext_for_mime("text/html"), ".html");
        assert_eq!(ext_for_mime("text/markdown"), ".md");
        assert_eq!(
            ext_for_mime("application/vnd.excalidraw+json"),
            ".excalidraw"
        );
        assert_eq!(ext_for_mime("application/vnd.otto.scene3d+json"), ".json");
        assert_eq!(ext_for_mime("model/gltf-binary"), ".glb");
        assert_eq!(ext_for_mime("model/gltf+json"), ".gltf");
        assert_eq!(ext_for_mime("application/x-unknown"), ".bin");
    }

    #[test]
    fn design_mimes_are_allowed_sniffed_and_kind_design() {
        for m in [
            "application/vnd.excalidraw+json",
            "application/vnd.otto.scene3d+json",
            "model/gltf-binary",
            "model/gltf+json",
        ] {
            assert!(allowed_mime(m), "{m}");
            assert_eq!(default_kind_for_mime(m), "design", "{m}");
        }
        // Never Python: the Blender script is a server-side export.
        assert!(!allowed_mime("text/x-python"));
        assert_eq!(default_kind_for_mime("image/png"), "image");
        assert_eq!(default_kind_for_mime("application/pdf"), "file");

        // glTF magic header.
        let mut glb = b"glTF".to_vec();
        glb.extend_from_slice(&[2, 0, 0, 0, 12, 0, 0, 0]);
        assert!(sniff_ok("model/gltf-binary", &glb));
        assert!(!sniff_ok("model/gltf-binary", b"{\"not\": \"glb\"}"));
        // JSON case: `{` after whitespace.
        assert!(sniff_ok(
            "application/vnd.excalidraw+json",
            b"  \n{\"type\":\"excalidraw\"}"
        ));
        assert!(sniff_ok("model/gltf+json", b"{\"asset\":{}}"));
        assert!(!sniff_ok("application/vnd.otto.scene3d+json", b"[1,2]"));
        assert!(!sniff_ok("application/vnd.otto.scene3d+json", b"<html>"));
    }

    #[test]
    fn content_put_guards() {
        let b64 = |b: &[u8]| B64.encode(b);
        // Happy path: html source.
        assert_eq!(
            decode_content("text/html", &b64(b"<p>x</p>")).unwrap(),
            b"<p>x</p>"
        );
        // Disallowed row type (an executable somehow) → Invalid.
        assert!(decode_content("application/x-sh", &b64(b"echo")).is_err());
        // Bad base64 / empty payload.
        assert!(decode_content("text/html", "!!not-b64!!").is_err());
        assert!(decode_content("text/html", "").is_err());
        // Sniff mismatch: a PNG row fed HTML.
        assert!(decode_content("image/png", &b64(b"<html>")).is_err());
        // scene3d must validate: wrong type key → 400; a good doc passes.
        let bad = b64(br#"{"type":"nope","version":1}"#);
        assert!(decode_content("application/vnd.otto.scene3d+json", &bad).is_err());
        let good = crate::design_scene3d::empty_scene_json("T");
        assert!(decode_content("application/vnd.otto.scene3d+json", &b64(good.as_bytes())).is_ok());
        // Over the raw cap.
        let huge = vec![b'a'; MAX_RAW_BYTES + 1];
        assert!(decode_content("text/plain", &b64(&huge)).is_err());
    }

    #[test]
    fn base_updated_at_guard() {
        use chrono::{TimeZone, Utc};
        let now = Utc.with_ymd_and_hms(2026, 9, 5, 12, 0, 0).unwrap();
        // Absent / blank → unconditional.
        assert!(check_base_updated_at(None, &now).is_ok());
        assert!(check_base_updated_at(Some("  "), &now).is_ok());
        // Same instant, any RFC 3339 spelling → ok.
        assert!(check_base_updated_at(Some("2026-09-05T12:00:00Z"), &now).is_ok());
        assert!(check_base_updated_at(Some("2026-09-05T14:00:00+02:00"), &now).is_ok());
        // Stale → Conflict; garbage → Invalid.
        assert!(matches!(
            check_base_updated_at(Some("2026-09-05T11:59:59Z"), &now),
            Err(Error::Conflict(_))
        ));
        assert!(matches!(
            check_base_updated_at(Some("yesterday"), &now),
            Err(Error::Invalid(_))
        ));
    }

    #[test]
    fn event_content_is_source_for_text_and_null_for_binaries() {
        assert_eq!(event_content("text/html", b"<p>").as_deref(), Some("<p>"));
        assert_eq!(
            event_content("application/vnd.otto.scene3d+json", b"{}").as_deref(),
            Some("{}")
        );
        assert_eq!(event_content("model/gltf-binary", b"glTF...."), None);
        assert_eq!(event_content("image/png", b"\x89PNG"), None);
        let big = vec![b'x'; MAX_EVENT_CONTENT + 1];
        assert_eq!(event_content("text/html", &big), None);
    }

    #[test]
    fn path_within_blocks_escape() {
        let root = std::env::temp_dir();
        assert!(!path_within(&root, &root.join("../etc/passwd")));
    }

    #[test]
    fn path_within_allows_contained() {
        let root = std::env::temp_dir();
        assert!(path_within(
            &root,
            &root.join("product/attachments/s1/a1.png")
        ));
    }

    #[test]
    fn sanitize_strips_path_components() {
        assert_eq!(sanitize_filename("../../etc/passwd"), "passwd");
        assert_eq!(sanitize_filename("C:\\Windows\\evil.exe"), "evil.exe");
        assert_eq!(sanitize_filename("  plain.png  "), "plain.png");
        assert_eq!(sanitize_filename(".."), "attachment");
    }

    #[tokio::test]
    async fn unlink_attachment_revisions_removes_current_and_superseded_only() {
        let td = tempfile::tempdir().unwrap();
        let story_dir = td.path().join(ATTACH_ROOT).join("story-1");
        tokio::fs::create_dir_all(&story_dir).await.unwrap();

        let initial = story_dir.join("att-1.html");
        let rev1 = story_dir.join("att-1-rev1.html");
        let rev2 = story_dir.join("att-1-rev2.html");
        let sibling = story_dir.join("att-2-rev1.html");
        for p in [&initial, &rev1, &rev2, &sibling] {
            tokio::fs::write(p, b"<p>x</p>").await.unwrap();
        }

        // Unlinking one superseded revision removes only that file.
        unlink_confined_attachment(td.path(), &format!("{ATTACH_ROOT}/story-1/att-1-rev1.html"))
            .await;
        assert!(!rev1.exists());
        assert!(initial.exists() && rev2.exists() && sibling.exists());

        // Deleting the attachment removes current + all leftover revisions of att-1,
        // without touching att-2.
        unlink_attachment_revisions(
            td.path(),
            "story-1",
            "att-1",
            &format!("{ATTACH_ROOT}/story-1/att-1-rev2.html"),
        )
        .await;
        assert!(!initial.exists());
        assert!(!rev2.exists());
        assert!(sibling.exists(), "sibling attachment must remain intact");
    }

    #[tokio::test]
    async fn decode_content_async_offloads_large_payload() {
        let large = vec![b'a'; DECODE_OFF_RUNTIME_ABOVE + 1024];
        let b64_large = B64.encode(&large);
        let decoded = decode_content_async("text/plain".into(), b64_large)
            .await
            .unwrap();
        assert_eq!(decoded.len(), large.len());
    }

    #[test]
    fn annotation_validation_rejects_out_of_range_non_finite_and_oversized_body() {
        assert!(validate_annotation_coords(0.0, 100.0).is_ok());
        assert!(validate_annotation_coords(50.5, 42.25).is_ok());
        for (x, y) in [
            (-0.1, 50.0),
            (100.1, 50.0),
            (50.0, -1.0),
            (50.0, 101.0),
            (f64::NAN, 50.0),
            (50.0, f64::INFINITY),
            (f64::NEG_INFINITY, 10.0),
        ] {
            assert!(
                matches!(validate_annotation_coords(x, y), Err(Error::Invalid(_))),
                "expected invalid for ({x}, {y})"
            );
        }
        assert!(validate_annotation_body(&"a".repeat(MAX_ANNOTATION_BODY_BYTES)).is_ok());
        assert!(matches!(
            validate_annotation_body(&"a".repeat(MAX_ANNOTATION_BODY_BYTES + 1)),
            Err(Error::Invalid(_))
        ));
    }

    #[test]
    fn inline_content_disposition_handles_non_ascii_and_macos_screenshots() {
        for name in [
            "Screenshot 2026-12-18 at 10.00.00\u{202f}AM.png",
            "עברית.pdf",
        ] {
            let hdr = inline_content_disposition(name);
            let resp = Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_DISPOSITION, &hdr)
                .body(Body::empty())
                .expect("non-ASCII filename must produce valid HTTP 200 response");
            assert_eq!(resp.status(), StatusCode::OK);
            assert!(hdr.contains("filename*=UTF-8''"), "{hdr}");
        }
    }

    #[test]
    fn content_disposition_strips_path_separators_and_handles_nfd_unicode() {
        let hdr = inline_content_disposition("../../dir\\cafe\u{0301}.png");
        assert!(!hdr.contains('/'), "{hdr}");
        assert!(!hdr.contains('\\'), "{hdr}");
        assert!(hdr.contains("filename*=UTF-8''"), "{hdr}");
        let resp = Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_DISPOSITION, &hdr)
            .body(Body::empty())
            .expect("sanitized NFD filename must produce valid HTTP header");
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[test]
    fn ot32_13_in_place_refinement_retains_before_after_snapshots_and_ignores_unrelated_mockups() {
        let now = chrono::Utc::now();
        let before_html = b"<h1>Checkout</h1><button>Pay Now</button>";
        let after_html =
            b"<h1>Checkout</h1><label>Promo code</label><input placeholder=\"Promo code\" /><button>Pay Now</button>";

        let before_att = ProductAttachment {
            id: "att-checkout".into(),
            story_id: "s1".into(),
            workspace_id: "ws1".into(),
            filename: "checkout.html".into(),
            mime: "text/html".into(),
            size_bytes: before_html.len() as i64,
            sha256: Some(otto_core::text::bytes_sha256(before_html)),
            storage_path: "product/attachments/s1/att-checkout.html".into(),
            kind: "mockup".into(),
            source: "agent".into(),
            meta_json: Some(r#"{"assist_session_id":"sess-1","format":"html"}"#.into()),
            created_by: "u1".into(),
            created_at: now,
            updated_at: now,
        };

        let after_sha = otto_core::text::bytes_sha256(after_html);
        let new_meta = build_revision_meta_json(
            &before_att,
            Some(before_html),
            after_html,
            &after_sha,
            Some(r#"{"assist_session_id":"sess-1","format":"html","group":"web"}"#.into()),
        );
        let updated_att = ProductAttachment {
            size_bytes: after_html.len() as i64,
            sha256: Some(after_sha),
            meta_json: new_meta,
            ..before_att.clone()
        };

        // In-place refinement on ONE attachment row produces a real before/after pair!
        let (base, latest) =
            crate::delivery_intel::select_mockup_revision_pair(std::slice::from_ref(&updated_att))
                .expect("in-place refined mockup must produce a before/after pair");
        assert_eq!(base.revision, "v1");
        assert_eq!(latest.revision, "v2");
        let cmp = crate::delivery_intel::compare_mockup_revisions_with_criteria(
            "## Acceptance Criteria\n- AC-1: Shopper can enter a promo code at checkout.\n- AC-2: Profile avatar renders in header.",
            &base,
            &latest,
        );
        assert!(cmp.changed);
        assert!(
            cmp.added_elements
                .iter()
                .any(|e| e.to_ascii_lowercase().contains("promo code")),
            "expected Promo code in added_elements, got {:?}",
            cmp.added_elements
        );
        assert!(
            cmp.affected_criteria
                .iter()
                .any(|c| c.criterion_id == "AC-1"),
            "expected AC-1 to be linked to promo code delta"
        );
        assert!(
            !cmp.affected_criteria
                .iter()
                .any(|c| c.criterion_id == "AC-2"),
            "unrelated criterion must stay unaffected"
        );

        // Two unrelated images must NEVER qualify as revisions of the same mockup.
        let img1 = ProductAttachment {
            id: "att-login".into(),
            filename: "login-screen.png".into(),
            mime: "image/png".into(),
            meta_json: None,
            ..before_att.clone()
        };
        let img2 = ProductAttachment {
            id: "att-settings".into(),
            filename: "settings-screen.png".into(),
            mime: "image/png".into(),
            meta_json: None,
            ..before_att
        };
        assert!(
            crate::delivery_intel::select_mockup_revision_pair(&[img1, img2]).is_none(),
            "two unrelated images must not pair as mockup revisions"
        );
    }
}
