//! Preserve the installed WebKit origin. Changing the scheme would silently
//! strand localStorage, IndexedDB, workspace preferences and session cookies.
use super::*;
use http::{Request, Response};
use percent_encoding::percent_decode_str;
use std::{
    borrow::Cow,
    path::{Component, Path, PathBuf},
};

pub const SCHEME: &str = "tauri";
pub fn document(url: &Url) -> bool {
    url.scheme() == SCHEME
        && url.host_str() == Some("localhost")
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(url.path(), "/" | "/index.html" | "")
}
pub fn local_url(path: &Path) -> Result<Url> {
    let url = Url::parse(&format!(
        "{SCHEME}://localhost/{}",
        path.to_str().ok_or("Invalid desktop route")?
    ))
    .map_err(err)?;
    if !document(&url) {
        return Err("Invalid desktop route".into());
    }
    Ok(url)
}
pub(super) fn ready() -> bool {
    root().is_some_and(|root| {
        file(&root, "/index.html")
            .and_then(|path| path.metadata().ok())
            .is_some_and(|entry| entry.len() > 0)
    })
}
fn root() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    if dir.ends_with("Contents/MacOS") {
        return dir.parent()?.join("Resources/ui").canonicalize().ok();
    }
    #[cfg(debug_assertions)]
    return Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../ui/dist")
        .canonicalize()
        .ok();
    #[cfg(not(debug_assertions))]
    None
}
fn file(root: &Path, path: &str) -> Option<PathBuf> {
    let path = percent_decode_str(path.strip_prefix('/')?)
        .decode_utf8()
        .ok()?;
    let path = Path::new(if path.is_empty() { "index.html" } else { &path });
    if !path.components().all(|c| matches!(c, Component::Normal(_))) {
        return None;
    }
    let file = root.join(path).canonicalize().ok()?;
    (file.starts_with(root) && file.is_file()).then_some(file)
}
pub fn serve(_: wry::WebViewId, request: Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
    let uri = request.uri();
    let found = matches!(request.method().as_str(), "GET" | "HEAD")
        && uri.authority().is_some_and(|a| a.as_str() == "localhost");
    if found {
        let fixture = match probe::MODE.get() {
            Some(probe::Fixture::Document(text)) => Some(("text/html", text.as_bytes())),
            Some(probe::Fixture::Rooms { .. }) if uri.path().ends_with("room-recap-worklet.js") => {
                Some((
                    "text/javascript",
                    &include_bytes!("../../../../../ui/public/room-recap-worklet.js")[..],
                ))
            }
            Some(probe::Fixture::Rooms { .. }) => Some((
                "text/html",
                &b"<!doctype html><title>Otto room fixture</title>"[..],
            )),
            _ => None,
        };
        if let Some((mime, body)) = fixture {
            return Response::builder()
                .header("Content-Type", mime)
                .body(Cow::Borrowed(body))
                .unwrap();
        }
    }
    let asset = found
        .then(root)
        .flatten()
        .and_then(|root| file(&root, uri.path()))
        .and_then(|path| std::fs::read(&path).ok().map(|bytes| (path, bytes)));
    let Some((path, mut bytes)) = asset else {
        return Response::builder()
            .status(404)
            .body(Cow::Borrowed(&[][..]))
            .unwrap();
    };
    let mime = match path.extension().and_then(|v| v.to_str()) {
        Some("js" | "mjs") => "text/javascript",
        Some("wasm") => "application/wasm",
        _ => mime_guess::from_path(&path)
            .first_raw()
            .unwrap_or("application/octet-stream"),
    };
    if request.method() == "HEAD" {
        bytes.clear();
    }
    let policy = if let Some(probe::Fixture::Spa { base, .. }) = probe::MODE.get() {
        CONFIG
            .app
            .security
            .csp
            .replace("http://127.0.0.1:7700", base)
            .replace("ws://127.0.0.1:7700", &base.replacen("http", "ws", 1))
    } else {
        CONFIG.app.security.csp.clone()
    };
    Response::builder()
        .header("Content-Type", mime)
        .header("Content-Security-Policy", policy.as_str())
        .header("X-Content-Type-Options", "nosniff")
        .header("Cache-Control", "no-store")
        .body(Cow::Owned(bytes))
        .unwrap()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn documents_are_limited_to_the_installed_origin() {
        for path in ["index.html", "index.html#/tray", "index.html?embed=1#/git"] {
            assert!(local_url(Path::new(path)).is_ok())
        }
        for url in [
            "https://localhost/",
            "tauri://localhost:123/",
            "tauri://user@localhost/",
            "tauri://localhost/file-preview.html",
            "tauri://other/index.html",
        ] {
            assert!(!document(&Url::parse(url).unwrap()), "{url}");
        }
    }
    #[test]
    fn asset_paths_stay_inside_the_bundle() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        assert!(file(&dir, "/main.rs").is_some());
        for path in [
            "/../Cargo.toml",
            "/%2e%2e/Cargo.toml",
            "/%2Fetc/passwd",
            "//etc/passwd",
            "/native",
        ] {
            assert!(file(&dir, path).is_none(), "{path}");
        }
    }
}
