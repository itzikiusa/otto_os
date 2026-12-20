//! Save a design already on the Otto host without a browser download/upload
//! round trip. Reuse IDE target authorization and require an explicit kind so
//! an HTML-file action cannot silently copy a directory that replaced it.
use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::extract::State;
use axum::{Extension, Json};
use otto_core::auth::AuthContext;
use otto_core::{Error, Result};
use serde::Deserialize;
use zip::write::SimpleFileOptions;

use super::{archive, blocking, check_size, limited, publish, root, MAX_ZIP};
use crate::http::ApiResult;
use crate::target::enforce_non_root_path;
use crate::types::{IdeTargetKind, IdeTargetSpec};
use crate::IdeCtx;

#[derive(Deserialize)]
pub(super) struct CopyRequest {
    target: IdeTargetSpec,
    path: String,
    folder: bool,
}

pub(super) async fn copy(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<CopyRequest>,
) -> ApiResult<Json<archive::Manifest>> {
    if !auth.is_human() {
        return Err(Error::Forbidden("Only a signed-in user can copy project files".into()).into());
    }
    if !matches!(req.target.kind, IdeTargetKind::Local) {
        return Err(Error::Invalid("Choose a local IDE project on the Otto host".into()).into());
    }
    let user = &auth.effective_user;
    let manager = &ctx.ide().targets;
    let target = manager.resolve(&ctx, user, &req.target).await?;
    let source = PathBuf::from(manager.resolve_path(&target, &req.path, false).await?);
    let dest = root(ctx.as_ref(), &user.id).await?;
    let home = ctx.scratches_home();
    let (name, bytes) = blocking(move || {
        let home = home.canonicalize().map_err(io("the Scratches folder"))?;
        if source.starts_with(&home) || home.starts_with(&source) {
            return Err(Error::Invalid(
                "Use Preview for files already in Scratches".into(),
            ));
        }
        collect(&source, req.folder)
    })
    .await?;
    publish(&ctx.ide().history, dest, name, bytes.into()).await
}

fn io(what: &str) -> impl FnOnce(std::io::Error) -> Error + '_ {
    move |e| {
        Error::Invalid(format!(
            "Could not read {what} while copying the mockup: {e}"
        ))
    }
}

fn collect(source: &Path, folder: bool) -> Result<(String, Vec<u8>)> {
    enforce_non_root_path(source)?;
    let meta = fs::symlink_metadata(source).map_err(io(&source.display().to_string()))?;
    let name = source
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| Error::Invalid("Choose a named page, ZIP or folder".into()))?;
    if !folder && meta.is_file() && archive::is_mockup(name) {
        check_size(name, meta.len())?;
        return Ok((
            name.into(),
            limited(fs::File::open(source).map_err(io(name))?, MAX_ZIP)?,
        ));
    }
    if !folder || !meta.is_dir() || name.starts_with('.') {
        return Err(Error::Invalid(
            "Select the design folder, an HTML page or a ZIP".into(),
        ));
    }

    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let mut stack = vec![source.to_owned()];
    let mut total = 0;
    let mut scanned = 0;
    let mut members = 0;
    while let Some(dir) = stack.pop() {
        // The entire bounded walk and compression run in spawn_blocking.
        #[allow(clippy::disallowed_methods)]
        for entry in fs::read_dir(&dir).map_err(io(&dir.display().to_string()))? {
            scanned += 1;
            if scanned > 10_000 {
                return Err(Error::PayloadTooLarge(
                    "Select a smaller folder containing only your design".into(),
                ));
            }
            let entry = entry.map_err(io("the directory entry"))?;
            let path = entry.path();
            let Some(relative) = path.strip_prefix(source).ok().and_then(|p| p.to_str()) else {
                continue;
            };
            if archive::hidden(relative)
                || entry.file_name() == "node_modules"
                || !archive::safe_path(relative)
            {
                continue;
            }
            let kind = entry.file_type().map_err(io(relative))?;
            if !(kind.is_file() || kind.is_dir()) {
                continue;
            }
            if path.canonicalize().map_err(io(relative))? != path {
                return Err(Error::Forbidden(
                    "The selected folder changed during import".into(),
                ));
            }
            enforce_non_root_path(&path)?;
            if kind.is_dir() {
                stack.push(path);
                continue;
            }
            let page = archive::is_page(relative);
            if !page && !archive::web_asset(relative) {
                continue;
            }
            members += 1;
            if members > archive::MAX_MEMBERS {
                return Err(Error::PayloadTooLarge(
                    "Choose up to 1,000 web files".into(),
                ));
            }
            let max = archive::budget(page).min(archive::MAX_TOTAL - total);
            let data = limited(fs::File::open(&path).map_err(io(relative))?, max)?;
            total += data.len();
            writer
                .start_file(relative, SimpleFileOptions::default())
                .map_err(|e| Error::Invalid(format!("Could not pack {relative}: {e}")))?;
            writer
                .write_all(&data)
                .map_err(|e| Error::Invalid(format!("Could not pack {relative}: {e}")))?;
        }
    }
    let bytes = writer
        .finish()
        .map_err(|e| Error::Invalid(format!("Could not finish the ZIP: {e}")))?;
    Ok((format!("{name}.zip"), bytes.into_inner()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn packs_a_local_design_without_cloning_the_project() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap().join("Order");
        fs::create_dir_all(dir.join("css")).unwrap();
        fs::create_dir_all(dir.join("node_modules")).unwrap();
        fs::write(dir.join("index.html"), "Review").unwrap();
        fs::write(dir.join("css/main.css"), "body{}").unwrap();
        fs::write(dir.join(".env"), "omitted").unwrap();
        fs::write(dir.join("node_modules/output.js"), "omitted").unwrap();
        fs::write(dir.join("build.sh"), "omitted").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.join("index.html"), dir.join("linked.html")).unwrap();
        let (name, zip) = collect(&dir, true).unwrap();
        let info = archive::describe(Cursor::new(zip), name, true).unwrap();
        assert_eq!(info.path, "Order.zip");
        assert_eq!(info.pages, ["index.html"]);
        assert_eq!(info.assets, ["css/main.css"]);
        assert_eq!(info.skipped, 0);
        assert!(collect(&dir, false).is_err());
        assert!(collect(&dir.join("index.html"), true).is_err());
        assert_eq!(
            collect(&dir.join("index.html"), false).unwrap().1,
            b"Review"
        );
    }
}
