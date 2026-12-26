//! Native in-app browser: one child webview **per tab**, overlaid on the right
//! panel's Browser tab. Unlike an `<iframe>`, a real webview ignores
//! `X-Frame-Options` / CSP `frame-ancestors` and can load `http://localhost`, so
//! it behaves like a normal browser. The SPA owns the tab strip and drives each
//! tab's webview through these commands, keeping the ACTIVE tab's bounds in sync
//! with the panel rect and hiding the rest. The views are Wry children of the workspace.
//!
//! Each tab webview is labelled `otto-browser-<tabId>` where `<tabId>` is an
//! opaque id minted by the SPA.
//!
//! Pop-ups, page dialogs, sign-in, certificate errors, downloads, suspension
//! and local files live in browser_page.rs and native/browser.m, which take over
//! Wry's delegates for every view made here. What stays with Wry:
//!   * creating, placing, showing and closing the views. The address of the
//!     document a tab shows comes from browser.m ([`at`]) and is pushed to the
//!     SPA as `otto://browser-url`. This REPLACES polling `webview.url()`, which panics inside wry when the
//!     page hasn't committed a load yet (`unwrap` on a nil `WKWebView.URL`).
//!     That panic was doubly fatal: these commands run inside WebKit's
//!     `extern "C"` URL-scheme handler (so a panic can't unwind and aborts), AND
//!     `webview_getter!` holds the shared `window_id` mutex across the call, so
//!     the unwind POISONS it — making every later `set_position`/`set_size`
//!     panic too. Never calling `url()` avoids the panic (and the poison) at the
//!     source; `catch_unwind` below is belt-and-suspenders for any other wry
//!     panic so it degrades to a no-op instead of crashing the app.

use crate::native::{LogicalPosition, LogicalSize, WebviewUrl};
use std::collections::HashMap;
use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Mutex, OnceLock};

/// Labels length-prefix the window id so that tab ids can contain hyphens.
pub(crate) const PREFIX: &str = "otto-browser-";

/// Emitted (payload = `[tabId, url]`) with the address of the document a tab
/// shows: on every commit, and again when a navigation came to nothing.
const URL_EVENT: &str = "otto://browser-url";

pub(crate) fn label(window: &str, id: &str) -> String {
    format!("{PREFIX}{}-{window}-{id}", window.len())
}

/// The in-app browser's OWN WebKit data store (cookies, cache, site storage),
/// apart from the default store Otto's own window uses — so "Clear browsing
/// data" can never sign Otto itself out. One store for every tab of every
/// workspace and window. Any 16 bytes name a store; fixed so it persists.
const BROWSER_DATA_STORE: [u8; 16] = *b"otto-browser-v1\0";

/// `WKWebsiteDataStore(forIdentifier:)` needs macOS 14. Below it wry silently
/// falls back to the DEFAULT store (wry `wkwebview/mod.rs`), i.e. Otto's own:
/// tabs then share it as before, and clearing is refused.
fn own_data_store() -> bool {
    static OK: OnceLock<bool> = OnceLock::new();
    *OK.get_or_init(|| {
        std::fs::read_to_string("/System/Library/CoreServices/SystemVersion.plist")
            .ok()
            .and_then(|p| macos_major(&p))
            .is_some_and(|v| v >= 14)
    })
}

/// The major version in a `SystemVersion.plist` body (`ProductVersion`).
fn macos_major(plist: &str) -> Option<u32> {
    let after = plist.split("<key>ProductVersion</key>").nth(1)?;
    let v = after.split("<string>").nth(1)?.split('<').next()?;
    v.trim().split('.').next()?.parse().ok()
}

/// `builder` on the browser's own data store, where macOS has one.
fn with_browser_store(builder: crate::native::WebviewBuilder) -> crate::native::WebviewBuilder {
    if crate::native::probe::MODE.get().is_some() {
        builder.incognito(true)
    } else if own_data_store() {
        builder.profile_identifier(BROWSER_DATA_STORE)
    } else {
        builder
    }
}

/// Browser tabs are for web pages only: `http(s)` plus `about:blank`. Anything
/// else (`file:`, `tauri:`, `asset:`, custom app schemes, `javascript:`…) is
/// refused — a tab must never become a way to read local files or reach an
/// app-internal / OS URL handler.
pub(crate) fn allowed_tab_url(u: &crate::native::Url) -> bool {
    match u.scheme() {
        "http" | "https" => true,
        "about" => u.as_str() == "about:blank",
        _ => false,
    }
}

/// The URL each tab webview was last sent to (`browser_open` /
/// `browser_navigate`) or that the page on it really has ([`at`]), by label. Tracked here because `webview.url()` panics before a first load
/// commits (see the module docs).
fn shown_urls() -> std::sync::MutexGuard<'static, HashMap<String, String>> {
    static SHOWN: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    SHOWN
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// Record (`Some`) or forget (`None`) what webview `lbl` shows.
fn set_shown(lbl: &str, url: Option<&crate::native::Url>) {
    match url {
        Some(u) => shown_urls().insert(lbl.to_string(), u.to_string()),
        None => shown_urls().remove(lbl),
    };
}

/// A tab can also disappear when the owning window is destroyed without
/// receiving a browser_close command from the SPA.
pub(crate) fn closed_view(lbl: &str) {
    if lbl.starts_with(PREFIX) {
        set_shown(lbl, None);
        crate::browser_page::closed(lbl);
    }
}

pub(crate) fn has_tab(lbl: &str) -> bool {
    shown_urls().contains_key(lbl)
}

/// Whether `browser_open` must navigate webview `lbl` to `url` — not when it
/// already shows it (both sides are parsed, so `https://a.example` and
/// `https://a.example/` are the same page). A re-mounted Browser view
/// re-opening its tab must not reload the page and lose its scroll, form and
/// app state; an explicit reload is `browser_reload`.
fn needs_navigation(lbl: &str, url: &crate::native::Url) -> bool {
    shown_urls().get(lbl).map(String::as_str) != Some(url.as_str())
}

fn parse_url(url: &str) -> Result<crate::native::Url, String> {
    // The address is left out of the message: it can hold a password.
    let u: crate::native::Url = url.parse().map_err(|e| format!("bad url: {e}"))?;
    if !allowed_tab_url(&u) {
        return Err(format!(
            "unsupported url scheme '{}:' (http/https only)",
            u.scheme()
        ));
    }
    Ok(u)
}

/// Safari's name in the user agent. A bare web view leaves it out, and large
/// sign-in pages refuse a browser without a name they know. The engine is the
/// installed Safari's own, so its version is the true one.
fn user_agent() -> &'static str {
    static AGENT: OnceLock<String> = OnceLock::new();
    AGENT.get_or_init(|| {
        let version = std::fs::read_to_string("/Applications/Safari.app/Contents/Info.plist")
            .ok()
            .and_then(|p| safari_version(&p))
            .unwrap_or_else(|| "17.6".into());
        format!(
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 \
             (KHTML, like Gecko) Version/{version} Safari/605.1.15"
        )
    })
}

fn safari_version(plist: &str) -> Option<String> {
    let after = plist
        .split("<key>CFBundleShortVersionString</key>")
        .nth(1)?;
    let v = after.split("<string>").nth(1)?.split('<').next()?.trim();
    (!v.is_empty() && v.bytes().all(|b| b.is_ascii_digit() || b == b'.')).then(|| v.to_owned())
}

/// Tab `lbl` shows the document at `url`. Wry's own load events are no source
/// for this: they carry `WKWebView.URL`, which a page can move to an address
/// that never loads. It comes without `user:password@`.
pub(crate) fn at(lbl: &str, url: &str) {
    let Ok(url) = url.parse::<crate::native::Url>() else {
        return;
    };
    if !allowed_tab_url(&url) {
        return;
    }
    set_shown(lbl, Some(&url));
    if let Some((window, id)) = crate::browser_page::owner(lbl) {
        let _ = crate::native::app().emit_to(window, URL_EVENT, (id, url.to_string()));
    }
}
/// A tab a page opened starts empty, whatever address was asked for.
pub(crate) fn at_blank(lbl: &str) {
    shown_urls().insert(lbl.to_owned(), "about:blank".to_owned());
}

/// What every web tab has in common.
fn dressed(builder: crate::native::WebviewBuilder) -> crate::native::WebviewBuilder {
    builder
        .transparent(false)
        .user_agent(user_agent())
        // browser.m decides first, with the frame and the click in hand.
        // This is the same rule again for anything that reaches Wry.
        .on_navigation(allowed_tab_url)
}

/// The view for a window a page opened itself, on the configuration WebKit
/// made for it. Hidden until the SPA attaches it to a tab.
///
/// # Safety
/// `configuration` is the live `WKWebViewConfiguration` of that request.
pub(crate) unsafe fn adopted_view(
    window: &crate::native::Window,
    lbl: &str,
    configuration: *mut c_void,
) -> Result<crate::native::Webview, String> {
    let builder = crate::native::WebviewBuilder::new(lbl, WebviewUrl::Blank);
    let view = window.add_child(
        dressed(builder).configuration(configuration),
        LogicalPosition::new(0.0, 0.0),
        LogicalSize::new(800.0, 600.0),
    )?;
    let _ = view.hide();
    Ok(view)
}

/// An empty view for a local page. browser.m loads the file into it.
pub(crate) fn file_view(
    window: &crate::native::Window,
    lbl: &str,
    store: [u8; 16],
    (x, y): (f64, f64),
    (width, height): (f64, f64),
) -> Result<crate::native::Webview, String> {
    let builder = crate::native::WebviewBuilder::new(lbl, WebviewUrl::Blank).transparent(false);
    // Before macOS 14 there are no named stores, and Otto's own is no place
    // for a page's data: nothing is kept.
    let builder = if own_data_store() && crate::native::probe::MODE.get().is_none() {
        builder.profile_identifier(store)
    } else {
        builder.incognito(true)
    };
    window.add_child(
        builder,
        LogicalPosition::new(x, y),
        LogicalSize::new(width.max(1.0), height.max(1.0)),
    )
}

/// Open (or reposition + show, navigating only when it shows another URL —
/// see [`needs_navigation`]) the webview for tab `id` at the given panel rect. Coordinates are logical (CSS) pixels relative to the
/// window's top-left, matching `getBoundingClientRect()` in the SPA. A tab
/// suspended on this URL comes back with its history and scroll.
#[allow(clippy::too_many_arguments)] // native command: flat invoke args (id + url + rect)
pub fn browser_open(
    app: crate::native::AppHandle,
    window: crate::native::Window,
    id: String,
    url: String,
    mode: crate::browser_page::Mode,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) -> Result<(), String> {
    let parsed = parse_url(&url)?;
    let lbl = label(window.label(), &id);
    // Existing tab → reposition, navigate, show. Guard against any wry panic so a
    // transient failure degrades to a no-op rather than aborting the whole app.
    if let Some(wv) = app.get_webview(&lbl) {
        let navigate = needs_navigation(&lbl, &parsed);
        return catch_unwind(AssertUnwindSafe(move || -> Result<(), String> {
            let _ = wv.set_position(LogicalPosition::new(x, y));
            let _ = wv.set_size(LogicalSize::new(width.max(1.0), height.max(1.0)));
            if navigate {
                wv.navigate(parsed.clone()).map_err(|e| e.to_string())?;
                set_shown(&lbl, Some(&parsed));
            }
            let _ = wv.show();
            crate::browser_page::shown(&wv);
            Ok(())
        }))
        .unwrap_or_else(|_| Err("browser webview panicked while navigating".into()));
    }
    // Anchor the tab to the window the SPA invoked us from (multi-window: each
    // window's Browser panel owns its own child webviews). Its events go to
    // THAT window only — a broadcast would open the tab / move the address bar
    // in every window's Browser panel at once.
    let restore = !mode.private && crate::browser_page::can_restore(&lbl, &parsed);
    set_shown(&lbl, Some(&parsed));
    let start = if restore {
        WebviewUrl::Blank
    } else {
        WebviewUrl::External(parsed.clone())
    };
    let builder = crate::native::WebviewBuilder::new(&lbl, start);
    let builder = if mode.private {
        builder.incognito(true)
    } else {
        with_browser_store(builder)
    };
    let opened = window.add_child(
        dressed(builder),
        LogicalPosition::new(x, y),
        LogicalSize::new(width.max(1.0), height.max(1.0)),
    );
    let view = opened.inspect_err(|_| set_shown(&lbl, None))?;
    crate::browser_page::set_private(&lbl, mode.private);
    crate::browser_page::install(&view, mode)?;
    if restore && !crate::browser_page::restore(&view) {
        view.navigate(parsed)?;
    }
    Ok(())
}

/// Reposition/resize tab `id`'s webview to track the panel.
pub fn browser_bounds(
    app: crate::native::AppHandle,
    window: crate::native::Window,
    id: String,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) {
    if let Some(wv) = app.get_webview(&label(window.label(), &id)) {
        if crate::browser_page::is_fullscreen(&wv) {
            return;
        }
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let _ = wv.set_position(LogicalPosition::new(x, y));
            let _ = wv.set_size(LogicalSize::new(width.max(1.0), height.max(1.0)));
        }));
    }
}

/// Run `js` in tab `id`'s webview and resolve with its stringified result
/// (JSON-encoded, matching wry's `eval_with_callback` contract). Used by the
/// overlay-injection bridge (marks/notes over a live page) — the promise
/// resolves once WebKit's `evaluateJavaScript` completion handler fires, so a
/// caller can `await` a value straight out of the page.
pub async fn browser_eval(
    app: crate::native::AppHandle,
    caller: &crate::native::Document,
    id: String,
    js: String,
) -> Result<String, String> {
    let wv = caller.with_window(|window| {
        app.get_webview(&label(window.label(), &id))
            .ok_or_else(|| format!("no live webview for tab {id}"))
    })?;
    // A new tab can receive its first overlay request before WebKit has
    // committed a document. Do not lose the callback or replay the script.
    let deadline = tokio::time::Instant::now() + EVAL_TIMEOUT;
    tokio::time::timeout_at(deadline, wv.first_commit())
        .await
        .map_err(|_| "The browser tab has not loaded yet.".to_owned())??;
    let (tx, rx) = tokio::sync::oneshot::channel::<String>();
    let tx = std::sync::Mutex::new(Some(tx));
    let dispatch = catch_unwind(AssertUnwindSafe(|| {
        caller.with_window(|_| {
            wv.eval_with_callback(js, move |result: String| {
                if let Some(tx) = tx.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    let _ = tx.send(result);
                }
            })
        })
    }));
    match dispatch {
        Ok(Ok(())) => {}
        Ok(Err(e)) => return Err(e.to_string()),
        Err(_) => return Err("browser webview panicked while evaluating".into()),
    }
    await_eval_result(
        rx,
        deadline.saturating_duration_since(tokio::time::Instant::now()),
    )
    .await
}

/// How long an eval may take before the call gives up. WebKit only fires the
/// completion handler when the page's JS turn finishes — a hung or busy page
/// (or a discarded web process) never fires it, and the SPA's overlay/login
/// polls would otherwise stack one never-resolving IPC call per tick.
const EVAL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

async fn await_eval_result(
    rx: tokio::sync::oneshot::Receiver<String>,
    limit: std::time::Duration,
) -> Result<String, String> {
    match tokio::time::timeout(limit, rx).await {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(_)) => Err("eval callback never fired".to_string()),
        Err(_) => Err(format!("eval timed out after {} ms", limit.as_millis())),
    }
}

/// Navigate tab `id`'s webview to a new URL.
pub fn browser_navigate(
    app: crate::native::AppHandle,
    window: crate::native::Window,
    id: String,
    url: String,
) -> Result<(), String> {
    let lbl = label(window.label(), &id);
    if let Some(wv) = app.get_webview(&lbl) {
        let parsed = parse_url(&url)?;
        catch_unwind(AssertUnwindSafe(|| wv.navigate(parsed.clone())))
            .map_err(|_| "browser webview panicked while navigating".to_string())?
            .map_err(|e| e.to_string())?;
        set_shown(&lbl, Some(&parsed));
    }
    Ok(())
}

/// Reload tab `id`'s current page.
pub fn browser_reload(app: crate::native::AppHandle, window: crate::native::Window, id: String) {
    if let Some(wv) = app.get_webview(&label(window.label(), &id)) {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let _ = wv.eval("location.reload()");
        }));
    }
}

pub fn browser_show(app: crate::native::AppHandle, window: crate::native::Window, id: String) {
    if let Some(wv) = app.get_webview(&label(window.label(), &id)) {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let _ = wv.show();
            crate::browser_page::shown(&wv);
        }));
    }
}

pub fn browser_hide(app: crate::native::AppHandle, window: crate::native::Window, id: String) {
    if let Some(wv) = app.get_webview(&label(window.label(), &id)) {
        if crate::browser_page::is_fullscreen(&wv) {
            return;
        }
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let _ = wv.hide();
        }));
    }
}

/// Hide every browser-tab webview OF THE INVOKING WINDOW — used when an SPA
/// overlay (palette, modal, context menu) opens over the panel, or when the
/// Browser tab isn't visible. Scoped per window so window A's palette doesn't
/// blank window B's browser.
pub fn browser_hide_all(app: crate::native::AppHandle, window: crate::native::Window) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        for (lbl, wv) in app.webviews() {
            if lbl.starts_with(PREFIX)
                && wv.window() == window
                && !crate::browser_page::is_fullscreen(&wv)
            {
                let _ = wv.hide();
            }
        }
    }));
}

pub fn browser_close(app: crate::native::AppHandle, window: crate::native::Window, id: String) {
    let lbl = label(window.label(), &id);
    crate::browser_page::forget(&lbl);
    if let Some(wv) = app.get_webview(&lbl) {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let _ = wv.close();
        }));
    }
}

/// Toggle the web inspector (DevTools — console, network, elements, …) for tab
/// `id`, opened **DETACHED** (its own window). Wry’s `open_devtools()` shows it
/// docked, which resizes the in-panel child webview to make room — that fought
/// our bounds-sync (constant flicker) and made the webview spread over the
/// session. Detaching pops the inspector into a separate window, so the panel
/// webview is never touched. Enabled in release via the Wry `devtools` feature.
pub fn browser_devtools(app: crate::native::AppHandle, window: crate::native::Window, id: String) {
    let Some(wv) = app.get_webview(&label(window.label(), &id)) else {
        return;
    };
    let close = wv.is_devtools_open();
    let _ = wv.with_webview(move |pw| {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            #[cfg(target_os = "macos")]
            unsafe {
                use objc2::runtime::AnyObject;
                let raw = pw.inner();
                if raw.is_null() {
                    return;
                }
                // WKWebView → private `_inspector` (the WKInspector). Same access
                // wry uses for open/close; `detach` is its sibling selector.
                let wk: *mut AnyObject = raw.cast();
                let inspector: *mut AnyObject = objc2::msg_send![wk, _inspector];
                if inspector.is_null() {
                    return;
                }
                if close {
                    let _: () = objc2::msg_send![inspector, close];
                } else {
                    let _: () = objc2::msg_send![inspector, show];
                    let _: () = objc2::msg_send![inspector, detach];
                }
            }
            #[cfg(not(target_os = "macos"))]
            let _ = pw;
        }));
    });
}

/// Close (destroy) the invoking window's browser-tab webviews — used when the
/// panel unmounts (per-window, same scoping rationale as `browser_hide_all`).
pub fn browser_close_all(app: crate::native::AppHandle, window: crate::native::Window) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        for (lbl, wv) in app.webviews() {
            if lbl.starts_with(PREFIX) && wv.window() == window {
                let _ = wv.close();
            }
        }
    }));
}

/// Clear the in-app browser's cookies, cache and site storage — every tab of
/// every workspace (one shared store), signing the person out of the sites
/// they opened in it. Otto's own window is a different store and is never
/// touched; on macOS before 14 (no separate store) this is refused instead.
/// WebKit clears asynchronously; a page already loaded keeps its in-memory
/// state until it reloads.
pub fn browser_clear_data(
    app: crate::native::AppHandle,
    window: crate::native::Window,
) -> Result<(), String> {
    if !own_data_store() {
        return Err(
            "Clearing browsing data needs macOS 14 or later — before it the browser \
                    shares its storage with Otto itself."
                .into(),
        );
    }
    crate::browser_page::forget_all();
    crate::browser_page::clear_files();
    // Every web tab (and a helper still closing) shares the store: any one
    // clears it all. Private tabs and local pages have stores of their own.
    if let Some((_, wv)) = app
        .webviews()
        .into_iter()
        .find(|(l, _)| (l.starts_with(PREFIX) && shares_store(l)) || l == CLEAR_LABEL)
    {
        return catch_unwind(AssertUnwindSafe(|| wv.clear_all_browsing_data()))
            .map_err(|_| "browser webview panicked while clearing".to_string())?
            .map_err(|e| e.to_string());
    }
    // No tab open: a hidden blank webview on the same store does it, then goes.
    let blank = crate::native::Url::parse("about:blank").map_err(|e| e.to_string())?;
    let builder = with_browser_store(crate::native::WebviewBuilder::new(
        CLEAR_LABEL,
        WebviewUrl::External(blank),
    ));
    let wv = window
        .add_child(
            builder,
            LogicalPosition::new(0.0, 0.0),
            LogicalSize::new(1.0, 1.0),
        )
        .map_err(|e| e.to_string())?;
    let _ = wv.hide();
    let cleared = wv.clear_all_browsing_data().map_err(|e| e.to_string());
    // Let WebKit's removal start before the webview goes.
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        let _ = wv.close();
    });
    cleared
}

fn shares_store(lbl: &str) -> bool {
    !crate::browser_page::is_private(lbl) && !crate::browser_page::is_file(lbl)
}

/// The hidden helper webview of [`browser_clear_data`] (not a tab: no `PREFIX`).
const CLEAR_LABEL: &str = "otto-clear-browser-data";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_browser_store_is_its_own_and_needs_macos_14() {
        assert_eq!(BROWSER_DATA_STORE.len(), 16);
        assert!(!CLEAR_LABEL.starts_with(PREFIX));
        let plist = |v: &str| {
            format!("<dict>\n\t<key>ProductName</key>\n\t<string>macOS</string>\n\t<key>ProductVersion</key>\n\t<string>{v}</string>\n</dict>")
        };
        assert_eq!(macos_major(&plist("14.5")), Some(14));
        assert_eq!(macos_major(&plist("26.1")), Some(26));
        assert_eq!(macos_major(&plist("13.6.7")), Some(13));
        assert_eq!(macos_major("<dict></dict>"), None);
    }

    #[test]
    fn the_user_agent_names_the_installed_safari() {
        let plist = |v: &str| {
            format!("<dict><key>CFBundleShortVersionString</key>\n\t<string>{v}</string></dict>")
        };
        assert_eq!(safari_version(&plist("27.3")).as_deref(), Some("27.3"));
        // Nothing but a version may reach the header.
        assert_eq!(safari_version(&plist("27.3\r\nX: y")), None);
        assert_eq!(safari_version("<dict></dict>"), None);
        assert!(user_agent().contains(" Safari/"));
    }

    #[test]
    fn tabs_accept_only_web_urls() {
        for ok in [
            "https://example.com/",
            "http://127.0.0.1:3000/x",
            "about:blank",
        ] {
            assert!(parse_url(ok).is_ok(), "{ok}");
        }
        for bad in [
            "file:///etc/passwd",
            "tauri://localhost/",
            "asset://localhost/x",
            "javascript:alert(1)",
            "data:text/html,<b>x</b>",
            "about:srcdoc",
            "otto://browser-new-tab",
            "vscode://file/x",
        ] {
            assert!(parse_url(bad).is_err(), "{bad}");
        }
        // The message ends up on screen and in the log.
        let refused = parse_url("https://sam:hunter2@a b/").unwrap_err();
        assert!(!refused.contains("hunter2"), "{refused}");
    }

    #[test]
    fn open_navigates_only_to_a_url_the_webview_does_not_show() {
        let lbl = label("main", "test-needs-navigation");
        let url = |u: &str| parse_url(u).unwrap();
        assert!(needs_navigation(&lbl, &url("https://a.example")));
        set_shown(&lbl, Some(&url("https://a.example")));
        // Normalised: the same page with and without the root slash.
        assert!(!needs_navigation(&lbl, &url("https://a.example/")));
        assert!(needs_navigation(&lbl, &url("https://a.example/next")));
        // The page navigated itself (`at` records it).
        set_shown(&lbl, Some(&url("https://a.example/next")));
        assert!(!needs_navigation(&lbl, &url("https://a.example/next")));
        // Closed: the next open creates and loads it again.
        set_shown(&lbl, None);
        assert!(needs_navigation(&lbl, &url("https://a.example/next")));
    }

    #[tokio::test]
    async fn eval_resolves_with_the_page_result() {
        let (tx, rx) = tokio::sync::oneshot::channel::<String>();
        tx.send("\"ok\"".into()).unwrap();
        assert_eq!(
            await_eval_result(rx, EVAL_TIMEOUT).await.as_deref(),
            Ok("\"ok\"")
        );
    }

    #[tokio::test]
    async fn a_stalled_eval_times_out_instead_of_hanging() {
        let (_tx, rx) = tokio::sync::oneshot::channel::<String>();
        let err = await_eval_result(rx, std::time::Duration::from_millis(30))
            .await
            .unwrap_err();
        assert!(err.contains("timed out"), "{err}");
        assert_eq!(EVAL_TIMEOUT.as_secs(), 5);
    }

    #[tokio::test]
    async fn a_dropped_callback_is_an_error() {
        let (tx, rx) = tokio::sync::oneshot::channel::<String>();
        drop(tx);
        assert!(await_eval_result(rx, EVAL_TIMEOUT).await.is_err());
    }
}
