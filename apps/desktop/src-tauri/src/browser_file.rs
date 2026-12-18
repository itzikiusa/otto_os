//! Text previews requested explicitly in the desktop address bar. These never
//! create a daemon tab, live child webview, history entry or agent attachment.
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use tauri::Url;

// Bound the UTF-8 buffer and its IPC copy. Refuse the entire file rather
// than passing a truncated document to an HTML or JSON renderer.
const LIMIT: u64 = 16 * 1024 * 1024;
const INVALID: &str = "Enter an absolute path or a local file URL.";
const TOO_BIG: &str = "This file exceeds the 16 MiB preview limit.";
const UNREADABLE: &str = "Cannot read this file. Check its location and access permissions.";
const TEXT_ONLY: &str = "Choose a UTF-8 text file for preview.";

fn local_path(address: &str) -> Result<PathBuf, &'static str> {
    if address.contains(['\0', '\r', '\n']) || address.starts_with("//") {
        return Err(INVALID);
    }
    if address.starts_with('/') {
        return Ok(PathBuf::from(address));
    }
    let url = Url::parse(address).map_err(|_| INVALID)?;
    if url.scheme() != "file" || url.host().is_some() || url.query().is_some() {
        return Err(INVALID);
    }
    let path = url.to_file_path().map_err(|_| INVALID)?;
    if !path.is_absolute() || path.as_os_str().as_encoded_bytes().starts_with(b"//") {
        return Err(INVALID);
    }
    Ok(path)
}

fn read_text(address: &str) -> Result<String, &'static str> {
    let path = local_path(address)?;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path)
        .map_err(|_| UNREADABLE)?;
    let meta = file.metadata().map_err(|_| UNREADABLE)?;
    if !meta.is_file() {
        return Err("Choose a regular file.");
    }
    if meta.len() > LIMIT {
        return Err(TOO_BIG);
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| UNREADABLE)?;
    if bytes.len() as u64 > LIMIT {
        return Err(TOO_BIG);
    }
    if bytes.contains(&0) {
        return Err(TEXT_ONLY);
    }
    String::from_utf8(bytes).map_err(|_| TEXT_ONLY)
}

#[tauri::command]
pub async fn browser_read_local_file(
    webview: tauri::Webview,
    address: String,
) -> Result<String, String> {
    let caller = webview.url().map_err(|_| UNREADABLE)?;
    if !crate::windows::is_app_window(webview.label())
        || !matches!(
            (caller.scheme(), caller.host_str()),
            ("tauri", Some("localhost")) | ("https", Some("tauri.localhost"))
        )
    {
        return Err("Open the file in the local Otto desktop app.".into());
    }
    tauri::async_runtime::spawn_blocking(move || read_text(&address))
        .await
        .map_err(|_| UNREADABLE)?
        .map_err(String::from)
}

// Packaged HTML inherits Tauri's app-wide script policy. Only this fixed
// bootstrap has a separate origin and script policy. No URL maps to disk.
pub fn preview(uri: &tauri::http::Uri) -> tauri::http::Response<&'static [u8]> {
    use tauri::http::Response;
    if uri.authority().map(|a| a.as_str()) != Some("localhost")
        || uri.path() != "/file-preview.html"
        || uri.query().is_some()
    {
        return Response::builder()
            .status(404)
            .body(&[][..])
            .unwrap_or_else(|_| Response::new(&[][..]));
    }
    Response::builder()
        .header("Content-Type", "text/html; charset=utf-8")
        .header("Cache-Control", "no-store")
        .header(
            "Content-Security-Policy",
            "sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline'; \
             style-src 'unsafe-inline'; img-src data:; font-src data:; \
             base-uri 'none'; form-action 'none'; frame-ancestors tauri://localhost",
        )
        .body(&include_bytes!("../../../../ui/public/file-preview.html")[..])
        .unwrap_or_else(|_| Response::new(&[][..]))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preview_has_one_opaque_bootstrap_and_no_file_access() {
        let get = |url: &str| preview(&url.parse().unwrap());
        let page = get("otto-preview://localhost/file-preview.html");
        assert_eq!(page.status(), 200);
        let csp = page.headers()["content-security-policy"].to_str().unwrap();
        assert!(csp.starts_with("sandbox allow-scripts; default-src 'none'"));
        assert!(!csp.contains("allow-same-origin"));
        for path in [
            "other/file-preview.html",
            "localhost/file-preview.html?x",
            "localhost/etc/passwd",
        ] {
            assert_eq!(get(&format!("otto-preview://{path}")).status(), 404);
        }
    }

    #[test]
    fn file_addresses_preserve_literal_names_and_decode_urls_once() {
        let literal = "/tmp/שלום #20%25.json";
        let mut url = Url::from_file_path(literal).unwrap();
        url.set_fragment(Some("heading"));
        assert_eq!(local_path(url.as_str()).unwrap(), PathBuf::from(literal));
        assert_eq!(local_path(literal).unwrap(), PathBuf::from(literal));
        for value in [
            "relative",
            "//other/share",
            "file://remote/share",
            "https://example.org/",
            "file:///path?q=1",
            "/a\nb",
        ] {
            assert!(local_path(value).is_err(), "{value}");
        }
    }
    #[test]
    fn previews_reopen_and_never_render_partial_or_binary_files() {
        let dir = std::env::temp_dir().join(format!("otto-file-preview-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("Doc #1.md");
        let url = Url::from_file_path(&path).unwrap();
        assert!(read_text(dir.to_str().unwrap()).is_err());
        assert_eq!(read_text(url.as_str()), Err(UNREADABLE));
        for text in ["# First", "# Updated ✓", ""] {
            std::fs::write(&path, text).unwrap();
            assert_eq!(read_text(url.as_str()).unwrap(), text);
        }
        for bytes in [b"a\0b".as_slice(), &[0xff]] {
            std::fs::write(&path, bytes).unwrap();
            assert_eq!(read_text(url.as_str()), Err(TEXT_ONLY));
        }
        std::fs::File::create(&path)
            .unwrap()
            .set_len(LIMIT + 1)
            .unwrap();
        assert_eq!(read_text(url.as_str()), Err(TOO_BIG));
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}
