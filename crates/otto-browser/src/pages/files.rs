//! Which file a page's address stands for, and which files beside it.

use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use otto_core::fs_work::{file_version, filesystem_error, filesystem_work};
use otto_core::page_folder::{folder_for, Alone};
use otto_core::paths::expand_home_strict;
use otto_core::served_files::page_file_refusal;
use otto_core::{Error, Result};
use otto_sandbox::AGENT_DATA_SUBDIRS;

use super::tickets::FileTicket;

/// What a page and the files beside it may be, by extension. Anything else is
/// not served: a folder with a page in it can also hold a database or a key.
pub(super) fn page_mime(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "xhtml" => "application/xhtml+xml",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" | "cjs" => "text/javascript; charset=utf-8",
        "json" | "map" | "webmanifest" => "application/json",
        "xml" => "application/xml",
        "csv" => "text/csv; charset=utf-8",
        "tsv" => "text/tab-separated-values; charset=utf-8",
        "txt" | "md" | "log" => "text/plain; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "wasm" => "application/wasm",
        "pdf" => "application/pdf",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "m4a" => "audio/mp4",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "vtt" => "text/vtt; charset=utf-8",
        _ => return None,
    })
}

pub(super) fn is_page(path: &Path) -> bool {
    page_mime(path).is_some_and(|m| m.starts_with("text/html") || m.contains("xhtml"))
}

/// Files a page draws itself with. Anyone who may see a pinned page gets these
/// from beside it; the rest (other pages, data, documents) takes the access a
/// file reader needs.
fn is_part(path: &Path) -> bool {
    page_mime(path).is_some_and(|m| {
        [
            "text/css",
            "text/javascript",
            "text/vtt",
            "application/wasm",
        ]
        .iter()
        .any(|p| m.starts_with(p))
            || ["image/", "font/", "audio/", "video/"]
                .iter()
                .any(|p| m.starts_with(p))
    })
}

/// What the disk says about a page, before it gets a ticket.
pub(super) struct PageFacts {
    pub(super) page: PathBuf,
    pub(super) size: u64,
    pub(super) version: Option<String>,
    pub(super) folder: std::result::Result<PathBuf, Alone>,
    /// It loads scripts as modules from beside it ([`loads_modules`]).
    pub(super) modules: bool,
}

/// Blocking. `allowed`: the person said yes to the page's folder.
#[allow(clippy::disallowed_methods)] // sync helper: runs on the blocking pool
pub(super) fn page_facts(
    raw: &str,
    restricted: bool,
    data_dir: &Path,
    allowed: bool,
) -> Result<PageFacts> {
    use std::io::Read;
    let (page, metadata) = resolve_page_file(raw, restricted, data_dir)?;
    let home = otto_core::secret_paths::home_dir();
    // This daemon's state, and the installed app's when that is another one.
    let data: Vec<PathBuf> = [
        Some(data_dir.to_path_buf()),
        home.as_ref()
            .map(|h| h.join("Library/Application Support/Otto")),
    ]
    .into_iter()
    .flatten()
    .map(|d| d.canonicalize().unwrap_or(d))
    .collect();
    let mut head = Vec::new();
    if is_page(&page) {
        // The scripts of a page stand near its start; a miss costs a hint.
        let _ = std::fs::File::open(&page).map(|f| f.take(512 * 1024).read_to_end(&mut head));
    }
    Ok(PageFacts {
        folder: folder_for(&page, home.as_deref(), &data, allowed),
        size: metadata.len(),
        version: file_version(&metadata),
        modules: loads_modules(&String::from_utf8_lossy(&head)),
        page,
    })
}

/// Does this page load a module script from beside it, as a Vite build does? A
/// browser fetches modules with CORS, and a page without an origin has none to
/// show, so here such a page stays blank.
fn loads_modules(html: &str) -> bool {
    let html = html.to_ascii_lowercase();
    let beside = |address: &str| {
        !["http:", "https:", "//", "data:", "blob:"]
            .iter()
            .any(|p| address.starts_with(p))
    };
    html.split("<script").skip(1).any(|rest| {
        let Some((tag, body)) = rest.split_once('>') else {
            return false;
        };
        let bare: String = tag
            .chars()
            .filter(|c| !matches!(c, '"' | '\''))
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .replace(" =", "=")
            .replace("= ", "=");
        let value = |name: &str| {
            bare.split(' ')
                .find_map(|a| a.strip_prefix(name)?.strip_prefix('='))
        };
        if value("type") != Some("module") {
            return false;
        }
        match value("src") {
            Some(src) => beside(src),
            None => {
                let code = body.split("</script").next().unwrap_or("");
                code.contains("import")
                    && ["\"./", "'./", "\"../", "'../", "\"/", "'/"]
                        .iter()
                        .any(|p| code.contains(p))
            }
        }
    })
}

/// The canonical file behind `raw`, checked for `restricted` (a non-root
/// person). Blocking.
#[allow(clippy::disallowed_methods)] // sync helper: runs on the blocking pool
pub(super) fn resolve_page_file(
    raw: &str,
    restricted: bool,
    data_dir: &Path,
) -> Result<(PathBuf, std::fs::Metadata)> {
    let raw = raw.trim();
    if !(raw.starts_with('/') || raw == "~" || raw.starts_with("~/")) {
        return Err(Error::Invalid(
            "path must be absolute or start with ~/".into(),
        ));
    }
    let target = expand_home_strict(raw).map_err(Error::Invalid)?;
    let canonical = target
        .canonicalize()
        .map_err(|e| filesystem_error("resolve file", &target, e))?;
    page_file_refusal(&canonical, restricted, data_dir, AGENT_DATA_SUBDIRS)?;
    let metadata = std::fs::metadata(&canonical)
        .map_err(|e| filesystem_error("inspect file", &canonical, e))?;
    if !metadata.is_file() {
        return Err(Error::Invalid(format!(
            "not a regular file: {}",
            canonical.display()
        )));
    }
    if page_mime(&canonical).is_none() {
        return Err(Error::UnsupportedMedia(format!(
            "{} is not a page or a file a page shows",
            canonical.display()
        )));
    }
    Ok((canonical, metadata))
}

/// Blocking file work with this module's own small admission.
pub(super) async fn page_file_work<T, F>(work: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T> + Send + 'static,
{
    static ADMISSION: LazyLock<Arc<tokio::sync::Semaphore>> =
        LazyLock::new(|| Arc::new(tokio::sync::Semaphore::new(32)));
    filesystem_work(ADMISSION.clone(), Duration::from_secs(10), move |_| work()).await
}

/// `rel` (already percent-decoded) inside `folder`; `None` for anything but
/// plain names — no `..`, no root, no hidden file or folder.
fn neighbour_path(folder: &Path, rel: &str) -> Option<PathBuf> {
    let rel = Path::new(rel);
    let mut out = folder.to_path_buf();
    for part in rel.components() {
        match part {
            Component::Normal(name) if !name.to_string_lossy().starts_with('.') => out.push(name),
            _ => return None,
        }
    }
    Some(out)
}

/// The file a request names: the page itself, or one beside it. Blocking; every
/// miss is the same 404, so a page cannot learn what lies around it.
#[allow(clippy::disallowed_methods)] // sync helper: runs on the blocking pool
pub(super) fn resolve_request(
    ticket: &FileTicket,
    rel: &str,
    reader: bool,
    restricted: bool,
    data_dir: &Path,
) -> Result<PathBuf> {
    let missing = || Error::NotFound("no such file beside this page".into());
    let is_the_page = ticket
        .page
        .file_name()
        .is_some_and(|n| n.to_string_lossy() == rel);
    let canonical = if is_the_page {
        // Written again as a link to another file: that is another page.
        let now = ticket.page.canonicalize().map_err(|_| missing())?;
        if now != ticket.page {
            return Err(missing());
        }
        now
    } else {
        let folder = ticket.folder.as_deref().ok_or_else(missing)?;
        let asked = neighbour_path(folder, rel).ok_or_else(missing)?;
        let canonical = asked.canonicalize().map_err(|_| missing())?;
        // A link that leads out of the folder, or to a hidden file, is refused.
        let inside = canonical.strip_prefix(folder).map_err(|_| missing())?;
        neighbour_path(folder, &inside.to_string_lossy()).ok_or_else(missing)?;
        if !reader && !is_part(&canonical) {
            return Err(missing());
        }
        canonical
    };
    page_file_refusal(&canonical, restricted, data_dir, AGENT_DATA_SUBDIRS)
        .map_err(|_| missing())?;
    page_mime(&canonical).ok_or_else(missing)?;
    Ok(canonical)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_built_from_modules_is_known() {
        for yes in [
            r#"<script type="module" crossorigin src="/assets/index-1.js"></script>"#,
            r#"<SCRIPT src=./main.js type = module></SCRIPT>"#,
            r#"<script type="module">import { a } from './a.js'; a()</script>"#,
        ] {
            assert!(loads_modules(yes), "{yes}");
        }
        for no in [
            r#"<script src="app.js"></script><p>type="module"</p>"#,
            r#"<script type="module">document.title = 'x'</script>"#,
            r#"<script type="module" src="https://cdn.example/x.js"></script>"#,
            r#"<script nomodule src="old.js"></script>"#,
            "<h1>no scripts",
        ] {
            assert!(!loads_modules(no), "{no}");
        }
    }
}
