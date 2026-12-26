//! What a browser tab can do beyond showing an address: pop-ups that keep
//! their opener, page dialogs, sign-in, certificate errors, find, print,
//! downloads, suspension and local HTML files. native/browser.m holds the
//! WebKit side; this file names the tabs, keeps the rules about local files
//! and carries events to the Otto window that owns the tab.
//!
//! Everything here is reached from Otto's own document through the bridge.
//! A page in a tab has no way to call it.

use crate::browser::{label, PREFIX};
use crate::native::{AppHandle, Document, Url, Webview, Window};
use serde_json::Value;
use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr, CString, OsStr};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};
use tokio::sync::oneshot;

/// The daemon serves local pages to phones and browsers by the same rule.
#[path = "../../../../crates/otto-core/src/page_folder.rs"]
mod page_folder;

/// Payload `[tabId, event]`. Event kinds: docs/contracts/desktop.md.
const PAGE_EVENT: &str = "otto://browser-page";

extern "C" {
    fn otto_browser_install(
        view: *mut c_void,
        label: *const c_char,
        kind: i32,
        tabs: bool,
        private: bool,
        file: *const c_char,
        folder: *const c_char,
    );
    fn otto_browser_detach(view: *mut c_void);
    fn otto_browser_shown(view: *mut c_void);
    fn otto_browser_hidden(view: *mut c_void) -> bool;
    fn otto_browser_fullscreen(view: *mut c_void) -> bool;
    fn otto_browser_act(
        view: *mut c_void,
        action: *const c_char,
        json: *const c_char,
        context: *mut c_void,
    );
    fn otto_browser_restore(view: *mut c_void, label: *const c_char) -> bool;
    fn otto_browser_forget(label: *const c_char);
    fn otto_browser_download_cancel(key: *const c_char) -> bool;
    fn otto_browser_download_reveal(key: *const c_char) -> bool;
    fn otto_browser_clear_files(store: *const u8);
}

fn text(s: &str) -> Result<CString, String> {
    CString::new(s).map_err(|_| "Invalid text".to_owned())
}

/// The window and tab id in a tab's label (see `browser::label`).
pub(crate) fn owner(lbl: &str) -> Option<(&str, &str)> {
    let (len, rest) = lbl.strip_prefix(PREFIX)?.split_once('-')?;
    let len: usize = len.parse().ok()?;
    let window = rest.get(..len)?;
    let id = rest.get(len..)?.strip_prefix('-')?;
    (!id.is_empty()).then_some((window, id))
}

/// How a tab is opened.
#[derive(Clone, Copy, Default)]
pub struct Mode {
    /// The caller handles page events. The older side panel does not.
    pub tabs: bool,
    /// Nothing is kept once the tab closes.
    pub private: bool,
}

/// Take over Wry's delegates for a new tab. Runs inside the same main-queue
/// turn that created the view, before WebKit asks its first question.
pub(crate) fn install(view: &Webview, mode: Mode) -> Result<(), String> {
    let lbl = text(view.label())?;
    view.with_webview(move |pw| unsafe {
        otto_browser_install(
            pw.inner(),
            lbl.as_ptr(),
            0,
            mode.tabs,
            mode.private,
            std::ptr::null(),
            std::ptr::null(),
        )
    })
}

/// Called before the native view goes, also when its window is destroyed.
/// SAFETY: `view` is a live WKWebView and this is the main thread.
pub(crate) unsafe fn detach(view: *mut c_void) {
    otto_browser_detach(view)
}

pub(crate) fn shown(view: &Webview) {
    let _ = view.with_webview(|pw| unsafe { otto_browser_shown(pw.inner()) });
}

/// WebKit moves a full-screen view into its own window. Leave it alone there.
pub(crate) fn is_fullscreen(view: &Webview) -> bool {
    let mut full = false;
    let _ = view.with_webview(|pw| full = unsafe { otto_browser_fullscreen(pw.inner()) });
    full
}

fn is_hidden(view: &Webview) -> bool {
    let mut hidden = false;
    let _ = view.with_webview(|pw| hidden = unsafe { otto_browser_hidden(pw.inner()) });
    hidden
}

// ---- events -------------------------------------------------------------

/// What the calling tab's events may ask the shell to do itself.
fn route(lbl: &str, event: Value) {
    let app = crate::native::app();
    let Some((window, id)) = owner(lbl) else {
        return;
    };
    // The page has the keyboard. Give it back to Otto for the two chords
    // that go on to type in one of its fields.
    if event["kind"] == "chord" && matches!(event["chord"].as_str(), Some("find" | "address")) {
        if let Some(host) = app.get_webview(window) {
            let _ = host.set_focus();
        }
    }
    let _ = app.emit_to(window, PAGE_EVENT, (id, event));
}

#[no_mangle]
extern "C" fn otto_browser_event(lbl: *const c_char, json: *const c_char) {
    // SAFETY: browser.m passes two strings that live for this call.
    let (lbl, json) = unsafe { (CStr::from_ptr(lbl), CStr::from_ptr(json)) };
    crate::panic_guard::guard("browser event", || {
        if let (Ok(lbl), Ok(event)) = (lbl.to_str(), serde_json::from_slice(json.to_bytes())) {
            route(lbl, event);
        }
    });
}

type Answer = Result<Value, String>;

#[no_mangle]
extern "C" fn otto_browser_reply(context: *mut c_void, json: *const c_char, error: *const c_char) {
    // SAFETY: browser.m answers each context once, and the strings live for
    // this call.
    let sender = unsafe { Box::from_raw(context.cast::<oneshot::Sender<Answer>>()) };
    let answer = if json.is_null() {
        Err(if error.is_null() {
            "The browser did not answer.".to_owned()
        } else {
            unsafe { CStr::from_ptr(error) }
                .to_string_lossy()
                .into_owned()
        })
    } else {
        serde_json::from_slice(unsafe { CStr::from_ptr(json) }.to_bytes())
            .map_err(|e| e.to_string())
    };
    let _ = sender.send(answer);
}

/// The address of the document tab `lbl` shows, each time it changes and when
/// a navigation came to nothing. Never one that is only asked for.
#[no_mangle]
extern "C" fn otto_browser_address(lbl: *const c_char, url: *const c_char) {
    // SAFETY: as in otto_browser_event.
    let (lbl, url) = unsafe { (CStr::from_ptr(lbl), CStr::from_ptr(url)) };
    crate::panic_guard::guard("browser address", || {
        if let (Ok(lbl), Ok(url)) = (lbl.to_str(), url.to_str()) {
            crate::browser::at(lbl, url);
        }
    });
}

/// A page opened a window without a size: give it a tab of its own that
/// still has `window.opener`. WebKit needs the new view before this returns.
/// `from` is who asked. The address they asked for is not passed on: until it
/// has loaded, the opener itself decides what the new tab shows.
#[no_mangle]
extern "C" fn otto_browser_adopt(
    lbl: *const c_char,
    configuration: *mut c_void,
    from: *const c_char,
) -> *mut c_void {
    // SAFETY: as in otto_browser_event.
    let (lbl, from) = unsafe { (CStr::from_ptr(lbl), CStr::from_ptr(from)) };
    crate::panic_guard::guard("browser window", || {
        adopt(lbl.to_str().ok()?, from.to_str().ok()?, configuration)
    })
    .flatten()
    .unwrap_or(std::ptr::null_mut())
}

fn adopt(opener: &str, from: &str, configuration: *mut c_void) -> Option<*mut c_void> {
    let app = crate::native::app();
    let (window, opener_id) = owner(opener)?;
    let parent = app.get_webview(opener)?.window();
    let id = format!("popup-{}", uuid::Uuid::new_v4());
    let lbl = label(window, &id);
    // SAFETY: WebKit's configuration for the window it is asking for.
    let view = unsafe { crate::browser::adopted_view(&parent, &lbl, configuration) }.ok()?;
    let mode = Mode {
        tabs: true,
        private: is_private(opener),
    };
    set_private(&lbl, mode.private);
    // An address, not a pointer: the closure has to be Send.
    let mut raw = 0usize;
    if install(&view, mode).is_err() || view.with_webview(|pw| raw = pw.inner() as usize).is_err() {
        let _ = view.close();
        return None;
    }
    crate::browser::at_blank(&lbl);
    let _ = app.emit_to(
        window,
        PAGE_EVENT,
        (
            opener_id,
            serde_json::json!({
                "kind": "adopted",
                "tab": id,
                "url": "about:blank",
                "from": from,
                "private": mode.private,
            }),
        ),
    );
    Some(raw as *mut c_void)
}

/// Labels of private tabs, so a window one opens stays private as well.
fn private_tabs() -> MutexGuard<'static, std::collections::HashSet<String>> {
    static ALL: OnceLock<Mutex<std::collections::HashSet<String>>> = OnceLock::new();
    ALL.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}
pub(crate) fn is_private(lbl: &str) -> bool {
    private_tabs().contains(lbl)
}
pub(crate) fn set_private(lbl: &str, on: bool) {
    if on {
        private_tabs().insert(lbl.to_owned());
    } else {
        private_tabs().remove(lbl);
    }
}

// ---- suspension ---------------------------------------------------------

/// The address of each tab whose page was unloaded, by label. browser.m keeps
/// the matching WebKit state (history, scroll, forms) in memory.
fn suspended() -> MutexGuard<'static, HashMap<String, String>> {
    static ALL: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    ALL.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// Whether tab `lbl` was suspended on `url`. Another address starts afresh.
pub(crate) fn can_restore(lbl: &str, url: &Url) -> bool {
    match suspended().remove(lbl) {
        Some(kept) if Url::parse(&kept).is_ok_and(|kept| &kept == url) => true,
        Some(_) => {
            forget_state(lbl);
            false
        }
        None => false,
    }
}
pub(crate) fn restore(view: &Webview) -> bool {
    let Ok(lbl) = text(view.label()) else {
        return false;
    };
    let mut done = false;
    let _ =
        view.with_webview(|pw| done = unsafe { otto_browser_restore(pw.inner(), lbl.as_ptr()) });
    done
}
fn forget_state(lbl: &str) {
    if let Ok(lbl) = text(lbl) {
        crate::native::on_main(|| unsafe { otto_browser_forget(lbl.as_ptr()) });
    }
}
/// The person closed the tab, or cleared their browsing data.
pub(crate) fn forget(lbl: &str) {
    if suspended().remove(lbl).is_some() {
        forget_state(lbl);
    }
    set_private(lbl, false);
}
pub(crate) fn forget_all() {
    let all: Vec<String> = suspended().keys().cloned().collect();
    for lbl in all {
        if suspended().remove(&lbl).is_some() {
            forget_state(&lbl);
        }
    }
}

// ---- commands -----------------------------------------------------------

/// Run one page action in tab `id` and return its answer: `find`, `zoom`,
/// `print`, `pdf`, `back`, `forward`, `stop`, `reload`, `reload-fresh`, `proceed`,
/// `focus`, `report`, `snapshot` and `suspend`.
pub async fn browser_action(
    app: AppHandle,
    caller: &Document,
    id: String,
    action: String,
    value: Value,
) -> Result<Value, String> {
    let name = text(&action)?;
    let json = text(&value.to_string())?;
    let (tx, rx) = oneshot::channel::<Answer>();
    let (lbl, view) = caller.with_window(|window| {
        let lbl = label(window.label(), &id);
        let view = app
            .get_webview(&lbl)
            .ok_or_else(|| "This tab is not loaded.".to_owned())?;
        view.with_webview(move |pw| unsafe {
            otto_browser_act(
                pw.inner(),
                name.as_ptr(),
                json.as_ptr(),
                Box::into_raw(Box::new(tx)).cast(),
            )
        })?;
        Ok((lbl, view))
    })?;
    let answer = rx.await.map_err(|_| "The tab closed.".to_owned())??;
    if action != "suspend" || answer["suspended"] != true {
        return Ok(answer);
    }
    // The person may have come back to the tab while WebKit answered.
    caller.with_window(|_| {
        if !is_hidden(&view) {
            forget_state(&lbl);
            return Ok(serde_json::json!({ "suspended": false, "reason": "visible" }));
        }
        let url = answer["url"].as_str().unwrap_or_default().to_owned();
        suspended().insert(lbl.clone(), url);
        view.close()?;
        Ok(answer)
    })
}

/// Show the tab a page opened for itself (event `adopted`). Never loads an
/// address: that would cut the page from its opener.
#[allow(clippy::too_many_arguments)] // native command: flat invoke args
pub fn browser_attach(
    app: AppHandle,
    window: Window,
    id: String,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) -> Result<(), String> {
    let view = app
        .get_webview(&label(window.label(), &id))
        .ok_or("This window has closed.")?;
    crate::browser::browser_bounds(app, window, id, x, y, width, height);
    view.show()?;
    shown(&view);
    Ok(())
}

/// Stop a download, or show a finished one in Finder. The path stays native.
pub fn browser_download(download: String, action: String) -> Result<(), String> {
    let key = text(&download)?;
    let ok = match action.as_str() {
        "cancel" => {
            crate::native::on_main(|| unsafe { otto_browser_download_cancel(key.as_ptr()) })
        }
        "reveal" => {
            crate::native::on_main(|| unsafe { otto_browser_download_reveal(key.as_ptr()) })
        }
        _ => return Err("Unknown download action.".into()),
    };
    if ok {
        Ok(())
    } else if action == "reveal" {
        Err("The file is no longer where it was saved.".into())
    } else {
        Err("This download has already ended.".into())
    }
}

/// Where a download is saved: a fresh name in ~/Downloads. Freed by browser.m.
#[no_mangle]
extern "C" fn otto_browser_download_path(suggested: *const c_char) -> *mut c_char {
    let suggested = if suggested.is_null() {
        String::new()
    } else {
        // SAFETY: borrowed for this call.
        unsafe { CStr::from_ptr(suggested) }
            .to_string_lossy()
            .into_owned()
    };
    crate::panic_guard::guard("browser download", || {
        let path = crate::downloads::fresh(Path::new(&suggested))?;
        let path = CString::new(path.as_os_str().as_bytes()).ok()?;
        // SAFETY: a NUL-terminated string. strdup pairs with free().
        Some(unsafe { libc::strdup(path.as_ptr()) })
    })
    .flatten()
    .unwrap_or(std::ptr::null_mut())
}
/// The download saved at this path ended, well or not.
#[no_mangle]
extern "C" fn otto_browser_download_ended(path: *const c_char) {
    if path.is_null() {
        return;
    }
    // SAFETY: borrowed for this call.
    let path = Path::new(OsStr::from_bytes(
        unsafe { CStr::from_ptr(path) }.to_bytes(),
    ));
    crate::panic_guard::guard("browser download", || crate::downloads::release(path));
}
#[no_mangle]
extern "C" fn otto_browser_downloaded(path: *const c_char) {
    if path.is_null() {
        return;
    }
    // SAFETY: borrowed for this call.
    let path = PathBuf::from(OsStr::from_bytes(
        unsafe { CStr::from_ptr(path) }.to_bytes(),
    ));
    crate::panic_guard::guard("browser download", || crate::downloads::mark(&path));
}

// ---- local HTML files ---------------------------------------------------

/// The store of local pages: apart from web tabs and from Otto itself.
const FILE_STORE: [u8; 16] = *b"otto-localpage1\0";

pub(crate) fn clear_files() {
    crate::native::on_main(|| unsafe { otto_browser_clear_files(FILE_STORE.as_ptr()) });
}

fn is_page(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| ["html", "htm", "xhtml"].contains(&e.to_ascii_lowercase().as_str()))
}

/// Show a local HTML file as a normal page: scripts and network on, its own
/// folder readable, no Otto bridge, its own data store, reload on change.
/// `neighbours`: the person allowed the folder of a page that starts alone.
/// Returns `{path, folder, alone}`.
#[allow(clippy::too_many_arguments)] // native command: flat invoke args
pub fn browser_open_file(
    app: AppHandle,
    window: Window,
    id: String,
    address: String,
    neighbours: bool,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) -> Result<Value, String> {
    if !crate::windows::is_app_window(window.label()) {
        return Err("Open the file in the Otto desktop app.".into());
    }
    let path = crate::browser_file::local_path(&address)?
        .canonicalize()
        .map_err(|_| "Cannot read this file. Check its location and access permissions.")?;
    if !path.is_file() || !is_page(&path) {
        return Err("Choose an HTML file.".into());
    }
    let home = dirs::home_dir().and_then(|h| h.canonicalize().ok());
    let data = dirs::data_dir().and_then(|d| d.join("Otto").canonicalize().ok());
    let own: Vec<PathBuf> = data.into_iter().collect();
    let (folder, alone) = match page_folder::folder_for(&path, home.as_deref(), &own, neighbours) {
        Ok(dir) => (Some(dir), None),
        Err(why) => (None, Some(why.name())),
    };
    let answer = serde_json::json!({
        "path": path.to_string_lossy(),
        "folder": folder.as_ref().map(|f| f.to_string_lossy()),
        "alone": alone,
    });
    let lbl = label(window.label(), &id);
    // What the view shows and may read. Another grant needs a new view.
    let key = format!("{}\n{}", path.display(), folder.is_some());
    if let Some(view) = app.get_webview(&lbl) {
        if files().get(&lbl) == Some(&key) {
            crate::browser::browser_bounds(app, window, id, x, y, width, height);
            view.show()?;
            shown(&view);
            return Ok(answer);
        }
        view.close()?;
    }
    let view = crate::browser::file_view(&window, &lbl, FILE_STORE, (x, y), (width, height))?;
    let bytes = |p: &Path| CString::new(p.as_os_str().as_bytes()).map_err(|_| "Invalid path");
    let (file, dir) = (bytes(&path)?, folder.as_deref().map(bytes).transpose()?);
    let name = text(&lbl)?;
    view.with_webview(move |pw| unsafe {
        otto_browser_install(
            pw.inner(),
            name.as_ptr(),
            1,
            true,
            false,
            file.as_ptr(),
            dir.as_ref().map_or(std::ptr::null(), |d| d.as_ptr()),
        )
    })?;
    files().insert(lbl, key);
    Ok(answer)
}

fn files() -> MutexGuard<'static, HashMap<String, String>> {
    static ALL: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    ALL.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}
pub(crate) fn is_file(lbl: &str) -> bool {
    files().contains_key(lbl)
}
/// The view behind `lbl` is gone.
pub(crate) fn closed(lbl: &str) {
    files().remove(lbl);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_label_names_its_window_and_tab() {
        for (window, id) in [("main", "abc"), ("w2", "popup-1-2"), ("otto-1", "file-a-b")] {
            assert_eq!(owner(&label(window, id)), Some((window, id)));
        }
        for bad in [
            "main",
            "otto-browser-",
            "otto-browser-9-main-x",
            "otto-browser-4-main-",
        ] {
            assert_eq!(owner(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_downloaded_page_is_recognised() {
        let dir = std::env::temp_dir().join(format!("otto-page-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.html");
        std::fs::write(&file, "x").unwrap();
        assert!(!page_folder::is_downloaded(&file));
        crate::downloads::mark(&file);
        assert!(page_folder::is_downloaded(&file));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_html_opens_as_a_page() {
        assert!(is_page(Path::new("/a/b.HTML")) && is_page(Path::new("/a/b.htm")));
        for no in ["/a/b.txt", "/a/html", "/a/b.sh", "/a/b.svg"] {
            assert!(!is_page(Path::new(no)), "{no}");
        }
    }

    #[test]
    fn a_suspended_tab_returns_only_to_its_own_address() {
        let url = |u: &str| Url::parse(u).unwrap();
        let lbl = label("main", "test-suspend");
        suspended().insert(lbl.clone(), "https://a.example/x".into());
        assert!(can_restore(&lbl, &url("https://a.example/x")));
        // Used once.
        assert!(!can_restore(&lbl, &url("https://a.example/x")));
    }

    #[test]
    fn a_window_from_a_private_tab_is_private() {
        let lbl = label("main", "test-private");
        assert!(!is_private(&lbl));
        set_private(&lbl, true);
        assert!(is_private(&lbl));
        set_private(&lbl, false);
        assert!(!is_private(&lbl));
    }
}
