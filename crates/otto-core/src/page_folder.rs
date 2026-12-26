//! Which files a local HTML page may read: the one rule for the Mac app, where
//! WebKit reads them, and for the daemon, which serves the page to a phone or a
//! browser. The desktop shell is a workspace of its own without this crate, so
//! it compiles this very file (`apps/desktop/src-tauri/src/browser_page.rs`);
//! it uses `std` only.
//!
//! A page has the network, so what it can read it can send away.

use std::path::{Path, PathBuf};

/// Why a page gets only itself and not the files next to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Alone {
    /// The home folder, one above it, a disk or Otto's own data. Final.
    Wide,
    /// It came from the internet. The person can allow the folder.
    Downloaded,
    /// Desktop, Documents or Downloads: unrelated private files. Same.
    Shared,
}

impl Alone {
    /// As the interface reads it.
    pub fn name(self) -> &'static str {
        match self {
            Alone::Wide => "wide",
            Alone::Downloaded => "downloaded",
            Alone::Shared => "shared",
        }
    }
}

/// The folder `page` (canonical) may read, or why there is none. `data` is
/// Otto's own state. `allowed`: the person said yes to this page's folder,
/// which counts for all but [`Alone::Wide`]. Reads the disk.
pub fn folder_for(
    page: &Path,
    home: Option<&Path>,
    data: &[PathBuf],
    allowed: bool,
) -> Result<PathBuf, Alone> {
    match folder_of(page, home, data, is_downloaded(page)) {
        Err(why) if allowed && why != Alone::Wide => {
            page.parent().map(Path::to_path_buf).ok_or(why)
        }
        other => other,
    }
}

fn folder_of(
    page: &Path,
    home: Option<&Path>,
    data: &[PathBuf],
    downloaded: bool,
) -> Result<PathBuf, Alone> {
    let dir = page.parent().ok_or(Alone::Wide)?;
    if dir.parent().is_none()
        || home.is_some_and(|h| h.starts_with(dir))
        || dir.parent() == Some(Path::new("/Volumes"))
        || data
            .iter()
            .any(|d| dir.starts_with(d) || d.starts_with(dir))
    {
        return Err(Alone::Wide);
    }
    if downloaded {
        return Err(Alone::Downloaded);
    }
    if home.is_some_and(|h| {
        ["Desktop", "Documents", "Downloads"]
            .iter()
            .any(|n| dir == h.join(n))
    }) {
        return Err(Alone::Shared);
    }
    Ok(dir.to_path_buf())
}

/// Whether macOS marked this file as coming from the internet. When it cannot
/// tell, it did.
#[cfg(target_os = "macos")]
pub fn is_downloaded(path: &Path) -> bool {
    use std::ffi::{c_char, c_int, c_void, CString};
    use std::os::unix::ffi::OsStrExt;
    extern "C" {
        fn getxattr(
            path: *const c_char,
            name: *const c_char,
            value: *mut c_void,
            size: usize,
            position: u32,
            options: c_int,
        ) -> isize;
    }
    /// The file has no such mark, or its disk keeps none.
    const ENOATTR: i32 = 93;
    const ENOTSUP: i32 = 45;
    let Ok(path) = CString::new(path.as_os_str().as_bytes()) else {
        return true;
    };
    // SAFETY: two NUL-terminated strings and a size query with no buffer.
    let size = unsafe {
        getxattr(
            path.as_ptr(),
            c"com.apple.quarantine".as_ptr(),
            std::ptr::null_mut(),
            0,
            0,
            0,
        )
    };
    size >= 0
        || !matches!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(ENOATTR | ENOTSUP)
        )
}
#[cfg(not(target_os = "macos"))]
pub fn is_downloaded(_path: &Path) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_local_page_reads_its_folder_and_no_more() {
        let home = Path::new("/Users/sam");
        let data = [PathBuf::from("/Users/sam/Library/Application Support/Otto")];
        let of = |p: &str, downloaded| folder_of(Path::new(p), Some(home), &data, downloaded);
        assert_eq!(
            of("/Users/sam/site/index.html", false),
            Ok(PathBuf::from("/Users/sam/site"))
        );
        for wide in [
            "/index.html",
            "/Users/index.html",
            "/Users/sam/index.html",
            "/Volumes/USB/index.html",
            "/Users/sam/Library/Application Support/x.html",
            "/Users/sam/Library/Application Support/Otto/x.html",
            "/Users/sam/Library/Application Support/Otto/exports/x.html",
        ] {
            assert_eq!(of(wide, false), Err(Alone::Wide), "{wide}");
            assert_eq!(of(wide, true), Err(Alone::Wide), "{wide}");
        }
        for shared in ["Desktop", "Documents", "Downloads"] {
            let page = format!("/Users/sam/{shared}/a.html");
            assert_eq!(of(&page, false), Err(Alone::Shared), "{page}");
        }
        assert_eq!(
            of("/Users/sam/site/index.html", true),
            Err(Alone::Downloaded)
        );
        // A folder inside Downloads belongs to the page.
        assert_eq!(
            of("/Users/sam/Downloads/report/a.html", false),
            Ok(PathBuf::from("/Users/sam/Downloads/report"))
        );
    }

    #[test]
    fn a_person_can_allow_a_shared_folder_and_never_a_wide_one() {
        let home = Path::new("/nowhere/sam");
        let ask = |p: &str, allowed| folder_for(Path::new(p), Some(home), &[], allowed);
        let shared = "/nowhere/sam/Downloads/a.html";
        assert!(ask(shared, false).is_err());
        assert_eq!(
            ask(shared, true),
            Ok(PathBuf::from("/nowhere/sam/Downloads"))
        );
        assert_eq!(ask("/nowhere/sam/a.html", true), Err(Alone::Wide));
    }
}
