//! Downloads and external links for a paired (remote) Otto window. The window
//! has no desktop bridge, so WebKit's own download/new-window events are the
//! only way a file or a browser link can leave it.

use crate::native::Url;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};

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

/// The files running downloads will be saved as. WebKit creates one only after
/// it was told the path, so a second download of the same name would be given
/// the same path, and its failure would remove the first one's file.
fn taken() -> MutexGuard<'static, HashSet<PathBuf>> {
    static ALL: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    ALL.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}
/// The download saved at `path` ended: the name is free unless a file has it.
pub(crate) fn release(path: &Path) {
    taken().remove(path);
}

/// A fresh path under `dir` (`name`, `name (1)`, …), never overwriting a file
/// and never one of `taken`.
fn unique(dir: &Path, name: &str, taken: &HashSet<PathBuf>) -> PathBuf {
    let free = |path: &Path| !path.exists() && !taken.contains(path);
    let first = dir.join(name);
    if free(&first) {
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
        if free(&candidate) {
            return candidate;
        }
    }
    dir.join(format!("{stem}-{}", uuid::Uuid::new_v4()))
}

/// Where to save a download, or `None` to refuse it.
pub(crate) fn destination(origin: &Url, download: &str, suggested: &Path) -> Option<PathBuf> {
    if !from_origin(origin, download) {
        return None;
    }
    let dir = dirs::download_dir()?;
    Some(unique(&dir, &file_name(suggested), &taken()))
}

/// A fresh path in ~/Downloads for a file a browser tab saves. It is held
/// until [`release`].
pub(crate) fn fresh(suggested: &Path) -> Option<PathBuf> {
    Some(reserve(&dirs::download_dir()?, suggested))
}
fn reserve(dir: &Path, suggested: &Path) -> PathBuf {
    let mut taken = taken();
    let path = unique(dir, &file_name(suggested), &taken);
    taken.insert(path.clone());
    path
}

/// Quarantine a file a browser tab saved, as any browser does.
pub(crate) fn mark(path: &Path) {
    if quarantine(path).is_err() {
        crate::lifecycle::durable("A saved download could not be marked as downloaded");
    }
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
    fn downloads_running_at_once_get_names_of_their_own() {
        let dir = std::env::temp_dir().join(format!("otto-reserve-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        // Neither file exists yet when the second one asks.
        let first = reserve(&dir, Path::new("report.pdf"));
        let second = reserve(&dir, Path::new("report.pdf"));
        assert_eq!(first, dir.join("report.pdf"));
        assert_eq!(second, dir.join("report (1).pdf"));
        // One that failed leaves its name to the next.
        release(&first);
        assert_eq!(reserve(&dir, Path::new("report.pdf")), first);
        // One that was saved does not.
        std::fs::write(&first, "x").unwrap();
        release(&first);
        assert_eq!(
            reserve(&dir, Path::new("report.pdf")),
            dir.join("report (2).pdf")
        );
        for path in [&second, &dir.join("report (2).pdf")] {
            release(path);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_names_stay_inside_downloads() {
        assert_eq!(file_name(Path::new("/tmp/../report.csv")), "report.csv");
        assert_eq!(file_name(Path::new(".hidden")), "hidden");
        assert_eq!(file_name(Path::new("")), "download");
    }
}
