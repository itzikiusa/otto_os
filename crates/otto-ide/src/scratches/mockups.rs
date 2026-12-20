//! A mockup is one ordinary scratch. The archive remains sealed on disk.
//! All member reads and review notes are scoped to the signed-in owner.
mod archive;
mod comments;
mod project;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Query, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Extension, Json, Router};
use otto_core::auth::AuthUser;
use otto_core::{Error, Result};
use serde::{Deserialize, Serialize};

use super::{ScratchFile, MAX_FILE_BYTES, MAX_LIST};
use crate::http::ApiResult;
use crate::IdeCtx;

const MAX_ZIP: usize = 32 * 1024 * 1024;

pub(crate) fn routes() -> Router<Arc<dyn IdeCtx>> {
    Router::new()
        .route("/scratches/mockups", get(index))
        .route("/scratches/mockups/manifest", get(manifest))
        .route("/scratches/mockups/asset", get(asset))
        .route("/scratches/mockups/copy", post(project::copy))
        .route(
            "/scratches/mockups/import",
            post(import).layer(DefaultBodyLimit::max(MAX_ZIP)),
        )
        .route(
            "/scratches/mockups/comments",
            get(comments::list).post(comments::create),
        )
        .route("/scratches/mockups/comments/{id}", put(comments::resolve))
}

#[derive(Serialize)]
struct Index {
    files: Vec<ScratchFile>,
    open: HashMap<String, i64>,
    truncated: bool,
}

#[derive(Deserialize)]
struct Address {
    path: String,
    #[serde(default)]
    entry: String,
    #[serde(default)]
    original: bool,
}

#[derive(Deserialize)]
struct Import {
    name: String,
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| Error::Internal(format!("mockup task: {e}")))?
}

async fn root(ctx: &dyn IdeCtx, id: &str) -> Result<PathBuf> {
    let home = ctx.scratches_home();
    if tokio::fs::symlink_metadata(super::user_root(&home, id))
        .await
        .is_ok_and(|m| m.is_symlink())
    {
        return Err(Error::Forbidden(
            "Scratches must be a personal folder".into(),
        ));
    }
    super::ensure_root(&ctx.pool(), &home, id).await
}

async fn index(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
) -> ApiResult<Json<Index>> {
    let root = root(ctx.as_ref(), &user.id).await?;
    let mut files = blocking(move || {
        Ok(super::walk(
            &root,
            |p| archive::is_mockup(&p.to_string_lossy()),
            MAX_LIST + 1,
        ))
    })
    .await?;
    let truncated = files.len() > MAX_LIST;
    files.truncate(MAX_LIST);
    files.sort_by(|a, b| {
        b.modified_at
            .cmp(&a.modified_at)
            .then_with(|| a.path.cmp(&b.path))
    });
    let mut open = comments::counts(&ctx.pool(), &user.id).await?;
    let visible: std::collections::HashSet<_> = files.iter().map(|f| &f.path).collect();
    open.retain(|path, _| visible.contains(path));
    Ok(Json(Index {
        files,
        open,
        truncated,
    }))
}

async fn manifest(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(q): Query<Address>,
) -> ApiResult<Json<archive::Manifest>> {
    let root = root(ctx.as_ref(), &user.id).await?;
    Ok(Json(
        blocking(move || {
            let file = existing(&root, &q.path)?;
            archive::describe(file, q.path, false)
        })
        .await?,
    ))
}

async fn asset(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(q): Query<Address>,
) -> ApiResult<Response> {
    let root = root(ctx.as_ref(), &user.id).await?;
    let bytes = blocking(move || {
        let file = existing(&root, &q.path)?;
        if q.original {
            return limited(file, MAX_ZIP);
        }
        archive::member(file, &q.path, &q.entry)
    })
    .await?;
    // Never serve user-controlled documents or SVG with Otto's origin.
    Ok((
        [
            (header::CONTENT_TYPE, "application/octet-stream"),
            (header::CONTENT_DISPOSITION, "attachment"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (
                header::CONTENT_SECURITY_POLICY,
                "sandbox; default-src 'none'",
            ),
            (header::CACHE_CONTROL, "private, no-store"),
        ],
        bytes,
    )
        .into_response())
}

async fn import(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(q): Query<Import>,
    bytes: Bytes,
) -> ApiResult<Json<archive::Manifest>> {
    let root = root(ctx.as_ref(), &user.id).await?;
    publish(&ctx.ide().history, root, q.name, bytes).await
}

async fn publish(
    history: &crate::local_history::LocalHistoryStore,
    root: PathBuf,
    name: String,
    bytes: Bytes,
) -> ApiResult<Json<archive::Manifest>> {
    let history = history.clone();
    Ok(Json(
        blocking(move || {
            let item = save(&root, &name, &bytes)?;
            crate::target::invalidate_dir_listing_cache_for(&root.join("Mockups"));
            if archive::is_page(&item.path) {
                let _ = history.record_bytes_sync(
                    &root,
                    &root.join(&item.path),
                    &bytes,
                    "saved",
                    "Import mockup",
                    true,
                );
            }
            Ok(item)
        })
        .await?,
    ))
}

// The relative path identifies a physical scratch, never an archive member.
fn existing(root: &Path, path: &str) -> Result<fs::File> {
    if !archive::is_mockup(path) || !archive::safe_path(path) || archive::hidden(path) {
        return Err(Error::Invalid(
            "Choose an HTML or ZIP file in Scratches".into(),
        ));
    }
    let full = super::resolve(root, path)?;
    if full != root.join(path) {
        return Err(Error::Forbidden("Mockups cannot follow links".into()));
    }
    let meta = fs::symlink_metadata(&full)
        .map_err(|_| Error::NotFound("This mockup is no longer in Scratches".into()))?;
    if !meta.is_file() {
        return Err(Error::Invalid("Choose a regular file".into()));
    }
    check_size(path, meta.len())?;
    fs::File::open(full).map_err(|e| Error::Internal(format!("read mockup: {e}")))
}

fn check_size(path: &str, size: u64) -> Result<()> {
    let max = if archive::is_page(path) {
        MAX_FILE_BYTES
    } else {
        MAX_ZIP
    };
    if size > max as u64 {
        return Err(Error::PayloadTooLarge(format!(
            "Maximum file size is {} MiB",
            max / 1024 / 1024
        )));
    }
    Ok(())
}

fn save(root: &Path, name: &str, bytes: &[u8]) -> Result<archive::Manifest> {
    if !archive::safe_path(name)
        || name.contains('/')
        || name.starts_with('.')
        || !archive::is_mockup(name)
        || name.len() > 220
    {
        return Err(Error::Invalid(
            "Use a file name ending in .html, .htm or .zip".into(),
        ));
    }
    check_size(name, bytes.len() as u64)?;
    let mut manifest = archive::describe(std::io::Cursor::new(bytes), name.into(), true)?;
    let folder = root.join("Mockups");
    if let Err(e) = fs::create_dir(&folder) {
        if e.kind() != std::io::ErrorKind::AlreadyExists {
            return Err(Error::Internal(format!("create Mockups: {e}")));
        }
    }
    if !fs::symlink_metadata(&folder).is_ok_and(|m| m.is_dir()) {
        return Err(Error::Forbidden(
            "Mockups must be a folder, not a file or link".into(),
        ));
    }
    let mut temp = tempfile::NamedTempFile::new_in(&folder)
        .map_err(|e| Error::Internal(format!("stage mockup: {e}")))?;
    temp.write_all(bytes)
        .map_err(|e| Error::Internal(format!("write mockup: {e}")))?;
    let (stem, ext) = name.rsplit_once('.').expect("validated extension");
    for i in 1..=10_000 {
        let leaf = if i == 1 {
            name.to_owned()
        } else {
            format!("{stem} ({i}).{ext}")
        };
        // Atomic create-if-absent, including case-insensitive collisions on macOS.
        match temp.persist_noclobber(folder.join(&leaf)) {
            Ok(_) => {
                manifest.path = format!("Mockups/{leaf}");
                return Ok(manifest);
            }
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => temp = e.file,
            Err(e) => return Err(Error::Internal(format!("save mockup: {e}"))),
        }
    }
    Err(Error::Conflict("Choose a different mockup name".into()))
}

fn limited(reader: impl Read, max: usize) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    reader
        .take(max as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|_| Error::Invalid("Couldn't read the file. Check the ZIP for damage.".into()))?;
    if data.len() > max {
        return Err(Error::PayloadTooLarge(
            "Mockup exceeds the uncompressed size limit".into(),
        ));
    }
    Ok(data)
}
