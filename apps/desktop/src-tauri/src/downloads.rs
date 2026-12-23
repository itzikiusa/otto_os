//! Downloads and external links for a paired (remote) Otto window. The window
//! has no desktop bridge, so WebKit's own download/new-window events are the
//! only way a file or a browser link can leave it.

use crate::native::Url;
use std::path::{Path, PathBuf};

/// An http(s) URL to hand to the system browser. Never file:, never a custom
/// scheme, never credentials in the URL.
pub(crate) fn external_link(url: &Url) -> Option<&str> {
    (matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none())
    .then(|| url.as_str())
}

/// True when the download is served by the daemon `origin` itself: its own
/// http(s) URLs, a blob: minted by that origin's document, or a data: URL —
/// which carries no origin, so the view's navigation delegate
/// (`otto_remote_downloads`, appkit.m) refuses one a frame inside the page
/// starts; only the daemon's top-level document gets here with it.
fn from_origin(origin: &Url, download: &str) -> bool {
    if download.starts_with("data:") {
        return true;
    }
    let inner = download.strip_prefix("blob:").unwrap_or(download);
    Url::parse(inner).is_ok_and(|u| u.origin() == origin.origin())
}

/// Keep only the file name WebKit suggested; drop separators and dot names.
fn file_name(suggested: &Path) -> String {
    let name = suggested
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .replace(['/', '\\', ':', '\0'], "_");
    let name = name.trim_start_matches('.').trim();
    if name.is_empty() {
        "download".into()
    } else {
        name.into()
    }
}

/// A fresh path under `dir` (`name`, `name (1)`, …), never overwriting a file.
fn unique(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let path = Path::new(name);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or(name);
    let ext = path.extension().and_then(|e| e.to_str());
    for n in 1..1000 {
        let next = match ext {
            Some(ext) => format!("{stem} ({n}).{ext}"),
            None => format!("{stem} ({n})"),
        };
        let candidate = dir.join(next);
        if !candidate.exists() {
            return candidate;
        }
    }
    dir.join(format!("{stem}-{}", std::process::id()))
}

/// Where to save a download, or `None` to refuse it.
pub(crate) fn destination(origin: &Url, download: &str, suggested: &Path) -> Option<PathBuf> {
    if !from_origin(origin, download) {
        return None;
    }
    let dir = dirs::download_dir()?;
    Some(unique(&dir, &file_name(suggested)))
}

/// Mark a saved file as downloaded (`com.apple.quarantine`), as a browser
/// does, so Gatekeeper still checks it when it is opened. The value is the
/// standard `<flags>;<hex seconds>;<agent>;` form.
fn quarantine(path: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let value = format!("0081;{secs:08x};Otto;");
    let file = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    let rc = unsafe {
        libc::setxattr(
            file.as_ptr(),
            c"com.apple.quarantine".as_ptr(),
            value.as_ptr().cast(),
            value.len(),
            0,
            libc::XATTR_NOFOLLOW,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// Completion signal: quarantine the saved file and reveal it in Finder;
/// log a failure.
pub(crate) fn finished(path: Option<PathBuf>, ok: bool) {
    match (ok, path) {
        (true, Some(path)) => {
            if quarantine(&path).is_err() {
                crate::lifecycle::durable("A saved download could not be marked as downloaded");
            }
            let _ = std::process::Command::new("/usr/bin/open")
                .arg("-R")
                .arg(&path)
                .spawn();
        }
        _ => crate::lifecycle::durable("A download from a paired Otto failed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_links_are_http_only() {
        for ok in ["https://example.com/a", "http://example.com"] {
            assert!(external_link(&Url::parse(ok).unwrap()).is_some(), "{ok}");
        }
        for bad in [
            "file:///etc/passwd",
            "otto://open",
            "javascript:alert(1)",
            "https://u:p@example.com",
            "smb://host/share",
        ] {
            assert!(external_link(&Url::parse(bad).unwrap()).is_none(), "{bad}");
        }
    }

    #[test]
    fn downloads_only_from_the_daemon_origin() {
        let origin = Url::parse("https://mac.tail42.ts.net").unwrap();
        assert!(from_origin(&origin, "https://mac.tail42.ts.net/api/x"));
        assert!(from_origin(&origin, "blob:https://mac.tail42.ts.net/1234"));
        assert!(from_origin(&origin, "data:text/plain,hi"));
        assert!(!from_origin(&origin, "https://evil.example/x"));
        assert!(!from_origin(&origin, "blob:https://evil.example/1"));
        assert!(!from_origin(&origin, "file:///etc/passwd"));
    }

    #[test]
    fn a_saved_download_is_quarantined() {
        let dir = std::env::temp_dir().join(format!("otto-quarantine-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("run.command");
        std::fs::write(&file, "echo hi").unwrap();
        quarantine(&file).unwrap();
        let out = std::process::Command::new("/usr/bin/xattr")
            .args(["-p", "com.apple.quarantine"])
            .arg(&file)
            .output()
            .unwrap();
        let value = String::from_utf8_lossy(&out.stdout);
        assert!(
            value.starts_with("0081;") && value.trim_end().ends_with(";Otto;"),
            "{value}"
        );
        assert!(quarantine(&dir.join("missing")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_names_stay_inside_downloads() {
        assert_eq!(file_name(Path::new("/tmp/../report.csv")), "report.csv");
        assert_eq!(file_name(Path::new(".hidden")), "hidden");
        assert_eq!(file_name(Path::new("")), "download");
    }
}
