//! Native pop-out windows + "Open in Otto".
//!
//! `open_popout(route, title)` opens ONE route (a DB explorer tab, a terminal
//! session, a diff, a Design Hall artifact…) in a real macOS window beside the
//! main one (layout.md §6 — never an in-app window). The window matches the
//! app windows (overlay title bar, sidebar vibrancy) and loads
//! `index.html?popout=1#/<route>`: the SPA reads `?popout=1` (ui/src/lib/
//! desktop.ts `isPopout`) and drops the sidebar + status bar, drawing a slim
//! unified title strip instead. Its title reaches the page as
//! `window.__OTTO_POPOUT__ = {title}`.
//!
//! Pop-outs are per-route singletons (asking again focuses the open one) and
//! remember their frame PER ROUTE in `~/Library/Application Support/Otto/
//! popouts.json` (physical px, like windows.json). They are not part of the
//! windows.rs registry and aren't reopened on launch — they're views, not
//! workspaces.
//!
//! `open_in_otto(route?)` surfaces the main window (activating Otto, unlike
//! the panels) and navigates it: the assistant bar's "Open in Otto" and the
//! tray popover rows use it.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use crate::native::{AppHandle, WebviewUrl, WebviewWindowBuilder};
use serde::{Deserialize, Serialize};

use crate::windows::{
    live_frame,
    placement::{place, Displays},
    WinFrame,
};

pub const PREFIX: &str = "popout-";
const DEFAULT_W: u32 = 1100;
const DEFAULT_H: u32 = 760;
const MIN_W: f64 = 480.0;
const MIN_H: f64 = 360.0;
/// Remembered frames kept (oldest routes are dropped past this).
const MAX_REMEMBERED: usize = 200;

/// label → route of every open pop-out.
static OPEN: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);
/// Serializes and caches `popouts.json` across debounced async `schedule_save`
/// tasks and main-thread reads/close requests.
static STORE_LOCK: Mutex<Option<(PathBuf, Store)>> = Mutex::new(None);
static NEXT_ID: AtomicU32 = AtomicU32::new(1);
static SAVE_GEN: AtomicU64 = AtomicU64::new(0);

fn with_open<R>(f: impl FnOnce(&mut HashMap<String, String>) -> R) -> R {
    let mut g = OPEN.lock().unwrap_or_else(|p| p.into_inner());
    f(g.get_or_insert_with(HashMap::new))
}

/// A route is embedded in a URL fragment and in `eval`'d JS (`open_in_otto`),
/// so only a conservative URL-safe alphabet passes — no quotes, backslashes,
/// whitespace, `<`/`>` or `#` can reach either. Share views (`s/…`, one-time
/// guest links) and the panel routes never pop out.
pub fn route_ok(route: &str) -> bool {
    const EXTRA: &[u8] = b"/_-.~%:=&?+,@";
    !route.is_empty()
        && route.len() <= 512
        && route
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || EXTRA.contains(&b))
        && !route.starts_with('/')
        && !route.contains("..")
        && route != "s"
        && !route.starts_with("s/")
        && !matches!(route.split(['/', '?']).next(), Some("bar" | "tray"))
}

/// Accept `#/x`, `/x` or `x`; return the bare `x`.
pub fn normalize_route(route: &str) -> String {
    route
        .trim()
        .trim_start_matches('#')
        .trim_start_matches('/')
        .to_string()
}

/// Window titles are user-visible only; strip control characters and cap the
/// length. JSON-encoded before it reaches the init script.
fn clean_title(title: Option<&str>) -> String {
    let t: String = title
        .unwrap_or("")
        .chars()
        .filter(|c| !c.is_control())
        .take(120)
        .collect();
    let t = t.trim();
    if t.is_empty() {
        "Otto".to_string()
    } else {
        t.to_string()
    }
}

// ---- remembered frames ---------------------------------------------------

#[derive(Serialize, Deserialize, Default)]
struct Store {
    /// route → last frame (label field unused).
    #[serde(default)]
    frames: BTreeMap<String, WinFrame>,
    /// Recency order for the cap (most recent last).
    #[serde(default)]
    order: Vec<String>,
}

fn store_path() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("Library/Application Support/Otto/popouts.json")
}

fn load_store_at(path: &std::path::Path) -> Store {
    fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save_store_at(path: &std::path::Path, s: &Store) {
    if let Err(e) = crate::fs_atomic::write_atomic_json_pretty(path, s, None) {
        eprintln!("popout: save failed: {e}");
    }
}

fn remember_at(path: &std::path::Path, route: &str, frame: WinFrame) {
    let mut guard = STORE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    if guard.as_ref().is_none_or(|(p, _)| p != path) {
        *guard = Some((path.to_path_buf(), load_store_at(path)));
    }
    let (_, s) = guard.get_or_insert_with(|| (path.to_path_buf(), load_store_at(path)));
    s.frames.insert(route.to_string(), frame);
    s.order.retain(|r| r != route);
    s.order.push(route.to_string());
    while s.order.len() > MAX_REMEMBERED {
        let old = s.order.remove(0);
        s.frames.remove(&old);
    }
    save_store_at(path, s);
}

fn remember(route: &str, frame: WinFrame) {
    remember_at(&store_path(), route, frame);
}

fn remembered(route: &str) -> Option<WinFrame> {
    let path = store_path();
    let mut guard = STORE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    if guard.as_ref().is_none_or(|(p, _)| p != &path) {
        let loaded = load_store_at(&path);
        *guard = Some((path, loaded));
    }
    guard
        .as_ref()
        .and_then(|(_, s)| s.frames.get(route).cloned())
}

/// Capture the live frame even on a close request. The editor may still
/// cancel, so the same window must remain available to focus and resize.
pub fn save_frame(app: &AppHandle, label: &str) {
    save_frame_with(
        label,
        || app.get_window(label).as_ref().and_then(live_frame),
        remember,
    );
}

fn save_frame_with(
    label: &str,
    capture: impl FnOnce() -> Option<WinFrame>,
    save: impl FnOnce(&str, WinFrame),
) {
    let Some(route) = with_open(|o| o.get(label).cloned()) else {
        return;
    };
    if let Some(frame) = capture() {
        if !frame.fullscreen {
            save(&route, frame);
        }
    }
}

/// Debounced save for the Moved/Resized storm (main.rs routes pop-out events
/// here instead of the windows.rs registry snapshot).
pub fn schedule_save(app: &AppHandle, label: &str) {
    let gen = SAVE_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let app = app.clone();
    let label = label.to_string();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(400)).await;
        if SAVE_GEN.load(Ordering::SeqCst) == gen {
            let route = with_open(|o| o.get(&label).cloned());
            let frame = app.get_window(&label).as_ref().and_then(live_frame);
            if let (Some(route), Some(frame)) = (route, frame) {
                if !frame.fullscreen {
                    let _ = tokio::task::spawn_blocking(move || {
                        remember(&route, frame);
                    })
                    .await;
                }
            }
        }
    });
}

/// Only a confirmed close releases the route. The native frame is gone now.
pub fn on_destroyed(label: &str) {
    with_open(|o| o.remove(label));
}

// ---- windows -------------------------------------------------------------

fn initial_frame(app: &AppHandle, saved: Option<WinFrame>) -> WinFrame {
    let displays = Displays::current(app);
    let mut frame = saved.map(|f| displays.points(f)).unwrap_or_else(|| {
        // Cascade from the focused app window (else main), at a pop-out size.
        let base = app
            .windows()
            .values()
            .find(|w| crate::windows::is_app_window(w.label()) && w.is_focused().unwrap_or(false))
            .and_then(live_frame)
            .or_else(|| app.get_window("main").as_ref().and_then(live_frame));
        match base.map(|f| displays.points(f)) {
            Some(b) => WinFrame {
                label: String::new(),
                x: b.x + 48,
                y: b.y + 48,
                w: DEFAULT_W.min(b.w),
                h: DEFAULT_H.min(b.h),
                fullscreen: false,
                scale: Some(1.),
            },
            None => WinFrame {
                label: String::new(),
                x: 160,
                y: 120,
                w: DEFAULT_W,
                h: DEFAULT_H,
                fullscreen: false,
                scale: Some(1.),
            },
        }
    });
    frame.fullscreen = false;
    displays.fit(&mut frame);
    frame
}

fn build(
    app: &AppHandle,
    label: &str,
    route: &str,
    title: &str,
    frame: &WinFrame,
) -> crate::native::Result<crate::native::WebviewWindow> {
    // `title` is JSON-encoded, which is a valid JS string literal (escapes
    // quotes, backslashes and U+2028/9) — no injection through the init script.
    let title_js = serde_json::to_string(title).unwrap_or_else(|_| "\"Otto\"".into());
    let url = format!("index.html?popout=1#/{route}");
    let win = WebviewWindowBuilder::new(app, label, WebviewUrl::App(url.into()))
        .title(title)
        .min_inner_size(MIN_W, MIN_H)
        .overlay()
        .transparent(true)
        .accept_first_mouse(true)
        .background_throttling(crate::NO_THROTTLE)
        .initialization_script(format!(
            "window.__OTTO_WIN__='{label}';window.__OTTO_POPOUT__={{title:{title_js}}};"
        ))
        .build()?;
    place(&win, frame);
    #[cfg(target_os = "macos")]
    {
        use window_vibrancy::NSVisualEffectMaterial;
        win.vibrancy(NSVisualEffectMaterial::Sidebar, None);
    }
    Ok(win)
}

fn open_label(route: &str) -> Option<String> {
    with_open(|o| {
        o.iter()
            .find(|(_, r)| r.as_str() == route)
            .map(|(l, _)| l.clone())
    })
}

/// Focus an existing pop-out for `route`, if one is open.
fn focus_existing(app: &AppHandle, route: &str) -> Option<String> {
    let label = open_label(route)?;
    match app.get_webview_window(&label) {
        Some(win) => {
            let _ = win.unminimize();
            let _ = win.show();
            let _ = win.set_focus();
            Some(label)
        }
        None => {
            with_open(|o| o.remove(&label));
            None
        }
    }
}

/// Open (or focus) a native window showing one route. Returns its label.
pub fn open_popout(app: AppHandle, route: String, title: Option<String>) -> Result<String, String> {
    let route = normalize_route(&route);
    if !route_ok(&route) {
        return Err(format!("route {route:?} can't open in its own window"));
    }
    let saved = if crate::native::probe::MODE.get().is_none() {
        remembered(&route)
    } else {
        None
    };
    // Requests can arrive on different webviews' workers. Focus, registration
    // and creation must execute as one main-queue operation. Otherwise another
    // worker can discard the pending label before its window exists.
    crate::native::on_main(move || open_on_main(app, route, title, saved))
}

fn open_on_main(
    app: AppHandle,
    route: String,
    title: Option<String>,
    saved: Option<WinFrame>,
) -> Result<String, String> {
    if let Some(label) = focus_existing(&app, &route) {
        return Ok(label);
    }
    let title = clean_title(title.as_deref());
    let mut frame = initial_frame(&app, saved);
    let label = format!("{PREFIX}{}", NEXT_ID.fetch_add(1, Ordering::SeqCst));
    frame.label = label.clone();
    // Registered BEFORE build so the first Moved/Resized events already map
    // the label to its route.
    with_open(|o| o.insert(label.clone(), route.clone()));
    match build(&app, &label, &route, &title, &frame) {
        Ok(win) => {
            let _ = win.set_focus();
            Ok(label)
        }
        Err(e) => {
            with_open(|o| o.remove(&label));
            Err(format!("could not open window: {e}"))
        }
    }
}

/// Bring Otto's main window forward (activating the app) and optionally
/// navigate it to `route`. Hides the assistant bar + tray popover: the work
/// continues in the full window.
pub fn open_in_otto(app: AppHandle, route: Option<String>) -> Result<(), String> {
    let route = match route.as_deref().map(normalize_route) {
        Some(r) if r.is_empty() => None,
        Some(r) if route_ok(&r) => Some(r),
        Some(r) => return Err(format!("route {r:?} is not navigable")),
        None => None,
    };
    crate::native::on_main(move || foreground(app, route))
}

fn foreground(app: AppHandle, route: Option<String>) -> Result<(), String> {
    crate::bar::hide(&app);
    crate::tray::hide_popover(&app);
    // Hosted rooms and pop-outs may be the last window. An explicit app
    // open must leave them intact and create a regular workspace.
    let existing = crate::windows::workspace_window(&app);
    let win = if let Some(win) = existing {
        if let Some(r) = route {
            app.get_webview(win.label())
                .ok_or("Workspace view is closed")?
                .eval(format!("location.hash='#/{r}'"))?;
        }
        win
    } else {
        crate::windows::create_workspace(&app, route.as_deref())?
    };
    win.unminimize()?;
    win.show()?;
    win.set_focus()
}

/// Top-level Otto app routes admissible via external `otto://` deep links.
const DEEP_LINK_MODULES: &[&str] = &[
    "home",
    "agents",
    "threads",
    "rooms",
    "loops",
    "workflows",
    "scheduled-tasks",
    "personal-agents",
    "ide",
    "git",
    "product",
    "design",
    "canvas",
    "vault",
    "skills-eval",
    "skills-lab",
    "connections",
    "database",
    "brokers",
    "aws",
    "kubernetes",
    "containers",
    "api",
    "browser",
    "mcp",
    "insights",
    "usage",
    "settings",
    "plugins",
    "help",
    "walkthroughs",
    "snip",
];

/// Reserved sub-route prefixes under `design/` that must not be rewritten to
/// `design/a/<id>`.
const DESIGN_SUBROUTES: &[&str] = &[
    "a", "artifact", "p", "studio", "story", "brand", "learned", "spatial",
];

/// Read-only query keys permitted on external `otto://` deep links.
/// All mutating or action-triggering query params (e.g. `ide?collab=`,
/// `ide?root=`, `ide?scratches=`, `browser?url=`, `browser?device=`) are
/// rejected because external links arrive without user confirmation.
fn deep_link_query_allowed(module: &str, key: &str) -> bool {
    matches!((module, key), ("design", "version" | "from" | "tab"))
}

fn contains_blocked_percent_encoding(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    lower.contains("%2e") || lower.contains("%2f") || lower.contains("%5c") || lower.contains("%25")
}

/// Normalize canonical `otto://story/<id>` and `otto://design/<id>[@sel]`
/// reference paths into Otto's internal UI hash routes.
fn canonicalize_deep_link_path(path: &str) -> Result<String, &'static str> {
    if let Some(rest) = path.strip_prefix("story/") {
        if rest.is_empty() || rest.contains('/') || rest.contains("..") {
            return Err("invalid story deep link");
        }
        return Ok(format!("product/{rest}"));
    }
    if path == "story" {
        return Err("story deep link requires an id");
    }
    if let Some(rest) = path.strip_prefix("design/") {
        if !rest.is_empty() && !rest.contains('/') && !DESIGN_SUBROUTES.contains(&rest) {
            let id = rest.split('@').next().unwrap_or("");
            if id.is_empty() || id.contains("..") {
                return Err("invalid design deep link");
            }
            return Ok(format!("design/a/{id}"));
        }
    }
    Ok(path.to_string())
}

/// Parse and strictly validate a macOS `otto://` deep-link URL into an
/// internal hash route (or `None` to simply bring Otto's window forward).
///
/// Admitted forms:
///   * `otto://open/<route>[?<read-only-query>]` → `Some("<route>[?<query>]")`
///   * `otto://<module>[/<rest>][?<read-only-query>]` → `Some("<module>[/<rest>][?<query>]")`
///   * `otto://story/<id>` → `Some("product/<id>")`
///   * `otto://design/<id>[@<selector>]` → `Some("design/a/<id>")`
///   * `otto://open`, `otto://open/`, `otto://` → `None` (focus only)
///
/// Every non-empty route is gated by `DEEP_LINK_MODULES`, a strict read-only
/// query allowlist, and `route_ok`: foreign schemes, unknown modules,
/// credentials, ports, fragments, traversal (`..` or encoded `%2e`/`%2f`/`%5c`/`%25`),
/// mutating query params, control characters, quotes/backslashes, share views
/// (`s/...`), and panel routes (`bar`/`tray`) are all rejected.
pub fn parse_deep_link_url(url: &crate::native::Url) -> Result<Option<String>, &'static str> {
    if !url.scheme().eq_ignore_ascii_case("otto") {
        return Err("unsupported scheme");
    }
    if url.as_str().chars().any(|c| c.is_control()) {
        return Err("control character in url");
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("credentials not permitted");
    }
    if url.port().is_some() {
        return Err("port not permitted");
    }
    if url.fragment().is_some() {
        return Err("fragment not permitted");
    }

    let path = url.path().trim_start_matches('/');
    let raw_path = match url.host_str() {
        Some(host) if host.eq_ignore_ascii_case("open") => path.to_string(),
        Some(host) if !host.is_empty() => {
            if path.is_empty() {
                host.to_string()
            } else {
                format!("{host}/{path}")
            }
        }
        _ => path.to_string(),
    };

    if raw_path.is_empty() {
        if url.query().is_some() {
            return Err("query without route");
        }
        return Ok(None);
    }

    if contains_blocked_percent_encoding(&raw_path) {
        return Err("encoded traversal or separator rejected");
    }

    let normalized_path = normalize_route(&raw_path);
    let mut route = canonicalize_deep_link_path(&normalized_path)?;
    let raw_head = route.split('/').next().unwrap_or("");
    let head = *DEEP_LINK_MODULES
        .iter()
        .find(|&&m| m == raw_head)
        .ok_or("unknown module route")?;

    if let Some(q) = url.query() {
        if !q.is_empty() {
            if contains_blocked_percent_encoding(q) {
                return Err("encoded traversal or separator rejected");
            }
            for pair in q.split('&') {
                let (key, val) = pair
                    .split_once('=')
                    .ok_or("query parameter not permitted")?;
                if key.is_empty() || val.is_empty() || !deep_link_query_allowed(head, key) {
                    return Err("query parameter not permitted");
                }
            }
            route.push('?');
            route.push_str(q);
        }
    }

    if !route_ok(&route) {
        return Err("route rejected by validator");
    }
    Ok(Some(route))
}

/// Handle macOS `RunEvent::Opened` URLs routed to Otto via `CFBundleURLTypes`.
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub fn handle_open_urls(app: &AppHandle, urls: &[crate::native::Url]) {
    for url in urls {
        match parse_deep_link_url(url) {
            Ok(route) => {
                if let Err(e) = open_in_otto(app.clone(), route) {
                    crate::lifecycle::event(&format!("deep link failed: {e}"));
                }
                break;
            }
            Err(why) => {
                crate::lifecycle::event(&format!(
                    "deep link rejected (scheme={}): {why}",
                    url.scheme()
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canceled_close_keeps_the_route_for_focus_and_later_frame_saves() {
        let (label, route) = ("popout-501", "snip/example");
        assert!(route_ok(route));
        with_open(|o| o.insert(label.into(), route.into()));
        // Cancel the first close, move the window, then close it again.
        let mut saved = Vec::new();
        for x in [30, 150] {
            save_frame_with(
                label,
                || {
                    Some(WinFrame {
                        label: label.into(),
                        x,
                        y: 30,
                        w: 900,
                        h: 700,
                        fullscreen: false,
                        scale: Some(1.),
                    })
                },
                |key, frame| saved.push((key.to_owned(), frame.x)),
            );
            assert_eq!(open_label(route).as_deref(), Some(label));
        }
        on_destroyed(label);
        assert_eq!(open_label(route), None);
        // A delayed resize timer for a destroyed label must be a no-op.
        save_frame_with(
            label,
            || panic!("already gone"),
            |_, _| panic!("extra write"),
        );
        assert_eq!(saved, [(route.to_string(), 30), (route.to_string(), 150)]);
    }

    #[test]
    fn repeated_destroy_does_not_forget_a_reopened_route() {
        let (first, next, route) = ("popout-502", "popout-503", "database/example");
        with_open(|o| o.insert(first.into(), route.into()));
        on_destroyed(first);
        with_open(|o| o.insert(next.into(), route.into()));
        on_destroyed(first);
        assert_eq!(open_label(route).as_deref(), Some(next));
        on_destroyed(next);
    }

    #[test]
    fn route_guard_admits_app_routes() {
        for r in [
            "agents/01J8ZX0N7Q2R4T6V8X0Z2B4D6F",
            "database/01H/tab/3",
            "git/01H/pr/42",
            "design/artifact/01J?version=3",
            "vault/notes/My%20Note.md",
            "settings/appearance",
            "mcp/activity",
        ] {
            assert!(route_ok(r), "{r} should be allowed");
        }
    }

    #[test]
    fn route_guard_rejects_injection_and_special_routes() {
        for r in [
            "",
            "agents/x'; alert(1);//",
            "agents/x\"",
            "a\\b",
            "a b",
            "a\nb",
            "a<script>",
            "a#b",
            "/etc/passwd",
            "../x",
            "s",
            "s/01J/token",
            "bar",
            "tray",
            "tray?x=1",
        ] {
            assert!(!route_ok(r), "{r:?} must be rejected");
        }
        assert!(!route_ok(&"a".repeat(513)));
        // A module merely starting with those letters is fine.
        assert!(route_ok("settings"));
        assert!(route_ok("barista"));
    }

    #[test]
    fn normalize_strips_hash_and_slashes() {
        assert_eq!(normalize_route("#/git/1"), "git/1");
        assert_eq!(normalize_route("/git/1"), "git/1");
        assert_eq!(normalize_route("  git/1 "), "git/1");
    }

    #[test]
    fn titles_are_cleaned() {
        assert_eq!(clean_title(None), "Otto");
        assert_eq!(clean_title(Some("  ")), "Otto");
        assert_eq!(clean_title(Some("DB\n— orders")), "DB— orders");
        assert_eq!(clean_title(Some(&"x".repeat(500))).chars().count(), 120);
        // JSON encoding is what reaches the init script: one double-quoted
        // literal with inner quotes escaped.
        let js = serde_json::to_string("a'b\"c").unwrap();
        assert_eq!(js, r#""a'b\"c""#);
    }

    #[test]
    fn concurrent_remember_writes_do_not_lose_routes_or_leave_temp_files() {
        let dir = std::env::temp_dir().join(format!("otto-popout-store-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("popouts.json");

        assert_ne!(
            crate::fs_atomic::sibling_tmp_path(&path).unwrap(),
            crate::fs_atomic::sibling_tmp_path(&path).unwrap()
        );

        std::thread::scope(|s| {
            for i in 0..8_u32 {
                let p = path.clone();
                s.spawn(move || {
                    remember_at(
                        &p,
                        &format!("git/{i}"),
                        WinFrame {
                            label: format!("popout-{i}"),
                            x: i as i32 * 10,
                            y: 20,
                            w: 900,
                            h: 700,
                            fullscreen: false,
                            scale: Some(1.),
                        },
                    );
                });
            }
        });

        let loaded = load_store_at(&path);
        assert_eq!(loaded.frames.len(), 8);
        for i in 0..8_u32 {
            assert!(loaded.frames.contains_key(&format!("git/{i}")));
        }
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(
            leftovers.is_empty(),
            "temp files left behind: {leftovers:?}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn deep_link_accepts_otto_open_and_module_urls() {
        let cases = [
            ("otto://open/git/01H/pr/42", Some("git/01H/pr/42")),
            ("otto://git/01H/pr/42", Some("git/01H/pr/42")),
            (
                "otto://open/design/artifact/01J?version=3",
                Some("design/artifact/01J?version=3"),
            ),
            ("otto://story/STORY-42", Some("product/STORY-42")),
            ("otto://open/story/STORY-42", Some("product/STORY-42")),
            ("otto://design/01J", Some("design/a/01J")),
            ("otto://design/01J@v3", Some("design/a/01J")),
            ("otto://design/01J@approved", Some("design/a/01J")),
            (
                "otto://open/design/01J?version=3",
                Some("design/a/01J?version=3"),
            ),
            ("otto://design", Some("design")),
            ("otto://design/brand", Some("design/brand")),
            ("otto://design/learned", Some("design/learned")),
            ("otto://design/a/01J", Some("design/a/01J")),
            ("otto://mcp/activity", Some("mcp/activity")),
            ("otto://settings/appearance", Some("settings/appearance")),
            ("otto://home", Some("home")),
            ("otto://open", None),
            ("otto://open/", None),
            ("otto://", None),
        ];
        for (raw, expected) in cases {
            let u = crate::native::Url::parse(raw).expect("valid url");
            assert_eq!(
                parse_deep_link_url(&u),
                Ok(expected.map(str::to_string)),
                "url {raw}"
            );
        }
    }

    #[test]
    fn deep_link_rejects_unsafe_schemes_traversal_injection_and_special_routes() {
        for raw in [
            "https://evil.example/git/1",
            "http://127.0.0.1:7700/home",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "otto://open/../etc/passwd",
            "otto://open/git/..%2fsecret",
            "otto://open/git/.%2e/secret",
            "otto://open/git/%2e./secret",
            "otto://open/git/%252e%252e/secret",
            "otto://open/git/a%2fb",
            "otto://open/git/a%5cb",
            "otto://open/design/artifact/01J?version=%252e",
            "otto://ide?collab=room1&token=abc",
            "otto://ide?root=/Users/victim/.ssh&file=id_rsa",
            "otto://ide?scratches=new",
            "otto://browser?url=https://evil.example&mode=live&device=simulator:ios:1",
            "otto://open/browser?url=http://localhost:3000",
            "otto://open/design/artifact/01J?evil=1",
            "otto://story",
            "otto://design/@bad",
            "otto://open/bar",
            "otto://open/tray",
            "otto://bar",
            "otto://tray/status",
            "otto://open/s/guest-token",
            "otto://s/guest-token",
            "otto://user:pass@open/home",
            "otto://open:8080/home",
            "otto://open/git/x';alert(1)//",
            "otto://open/home#smuggled",
            "otto://open?only=query",
        ] {
            let u = crate::native::Url::parse(raw).expect("parseable url");
            assert!(
                parse_deep_link_url(&u).is_err(),
                "expected {raw:?} to be rejected"
            );
        }
    }
}
