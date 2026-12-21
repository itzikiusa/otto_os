//! Multi-window lifecycle: a persisted *window registry* (labels + frames) that
//! recreates the previous window set on launch, so relaunching Otto reopens the
//! same windows in the same places. The SPA side keys its per-window layout
//! state off `window.__OTTO_WIN__` (injected below); sessions stay daemon-owned,
//! so a window only ever restores *references* (tabs/routes), never processes.
//!
//! Semantics (macOS-conventional):
//!   * closing a NON-last window forgets it (removed from the registry);
//!   * quitting (Cmd+Q) — or closing the LAST window, which exits the app —
//!     snapshots the whole set, restored on next launch.
//!
//! The registry lives beside the supervisor's data dir
//! (`~/Library/Application Support/Otto/windows.json`) and is written atomically
//! (temp file + rename) so a crash mid-write can't corrupt it; a missing or
//! corrupt file degrades to "just the main window", never a startup failure.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use crate::native::{WebviewUrl, WebviewWindowBuilder};

pub(crate) mod placement;
use placement::{place, Displays};
use serde::{Deserialize, Serialize};

/// One window's persisted placement (physical pixels, as reported by the native host).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct WinFrame {
    pub label: String,
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    #[serde(default)]
    pub fullscreen: bool,
    /// Scale at capture time. Absent for layouts written by older hosts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f64>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Registry {
    /// Monotonic id for secondary labels (`w2`, `w3`, …) — never reused, so a
    /// closed window's namespaced SPA state can be GC'd without aliasing.
    pub next_id: u32,
    pub windows: Vec<WinFrame>,
}

/// In-memory registry (single writer: the main thread's window events).
static REGISTRY: Mutex<Option<Registry>> = Mutex::new(None);
/// Set on the quit path so per-window Destroyed bookkeeping doesn't
/// "forget" windows that are only closing because the app is exiting.
static QUITTING: AtomicBool = AtomicBool::new(false);
/// Generation counter for debounced frame saves (drag emits Moved storms).
static SAVE_GEN: AtomicU64 = AtomicU64::new(0);
/// Monotonic generation assigned under `REGISTRY` for every disk persist so
/// out-of-order async writes can never overwrite a newer state or a quit save.
static PERSIST_GEN: AtomicU64 = AtomicU64::new(0);
/// Serializes disk writes and tracks the newest generation already persisted.
static PERSIST_LOCK: Mutex<u64> = Mutex::new(0);

pub fn registry_path() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("Library/Application Support/Otto/windows.json")
}

/// Load a registry; missing/corrupt → `Default` (never an error).
pub fn load(path: &Path) -> Registry {
    fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Validate a persisted `windows.json` file for post-upgrade state restoration
/// checks (OT-38.02). A missing file is valid (fresh install = 0 saved frames);
/// an unreadable or corrupt JSON file, or one with degenerate frames, fails.
pub fn verify_registry_file(path: &Path) -> Result<usize, String> {
    if !path.exists() {
        return Ok(0);
    }
    let bytes = fs::read(path).map_err(|e| format!("could not read {}: {e}", path.display()))?;
    let reg: Registry = serde_json::from_slice(&bytes)
        .map_err(|e| format!("corrupt window registry {}: {e}", path.display()))?;
    for w in &reg.windows {
        if w.label.trim().is_empty() || w.w == 0 || w.h == 0 {
            return Err(format!(
                "invalid restored window frame in {} (label={:?}, {}x{})",
                path.display(),
                w.label,
                w.w,
                w.h
            ));
        }
        if let Some(s) = w.scale {
            if !s.is_finite() || !(0.5..=8.0).contains(&s) {
                return Err(format!(
                    "invalid scale {s} in window registry for {}",
                    w.label
                ));
            }
        }
    }
    Ok(reg.windows.len())
}

/// Atomic save: stream pretty JSON into a `create_new` sibling temp file,
/// `sync_all`, then rename over the target.
pub fn save(path: &Path, reg: &Registry) -> std::io::Result<()> {
    crate::fs_atomic::write_atomic_json_pretty(path, reg, None)
}

/// Clamp a frame onto the available monitors in the same coordinate system. A frame whose title-bar region intersects no monitor (unplugged screen)
/// is recentred on the first monitor; sizes are left alone (the OS clips).
pub fn clamp_frame(frame: &mut WinFrame, monitors: &[(i32, i32, u32, u32)]) {
    if monitors.is_empty() {
        return;
    }
    let visible = monitors.iter().any(|&(mx, my, mw, mh)| {
        // "Grabbable": the frame's top strip overlaps this monitor's rect.
        let (mx2, my2) = (mx + mw as i32, my + mh as i32);
        frame.x + (frame.w as i32) > mx + 40
            && frame.x < mx2 - 40
            && frame.y >= my - 20
            && frame.y < my2 - 40
    });
    if !visible {
        let (mx, my, mw, mh) = monitors[0];
        frame.x = mx + (mw.saturating_sub(frame.w) / 2) as i32;
        frame.y = my + (mh.saturating_sub(frame.h) / 2) as i32;
    }
}

/// Fit a frame fully onto the monitor it mostly lives on: shrink to the
/// monitor if oversized, then pull x/y back so the right/bottom edges stay
/// on-screen. Used for the new-window cascade — a +24 offset from a
/// monitor-filling base window otherwise pushes the bottom-right resize
/// corner off-screen (and with it the only obvious resize affordance).
pub fn fit_frame(frame: &mut WinFrame, monitors: &[(i32, i32, u32, u32)]) {
    fn overlap(a: i32, alen: u32, b: i32, blen: u32) -> i64 {
        let lo = (a as i64).max(b as i64);
        let hi = (a as i64 + alen as i64).min(b as i64 + blen as i64);
        (hi - lo).max(0)
    }
    let Some(&(mx, my, mw, mh)) = monitors.iter().max_by_key(|&&(bx, by, bw, bh)| {
        overlap(frame.x, frame.w, bx, bw) * overlap(frame.y, frame.h, by, bh)
    }) else {
        return;
    };
    frame.w = frame.w.min(mw);
    frame.h = frame.h.min(mh);
    frame.x = frame.x.min(mx + mw as i32 - frame.w as i32).max(mx);
    frame.y = frame.y.min(my + mh as i32 - frame.h as i32).max(my);
}

fn with_registry<R>(f: impl FnOnce(&mut Registry) -> R) -> R {
    let mut guard = REGISTRY.lock().unwrap_or_else(|p| p.into_inner());
    let reg = guard.get_or_insert_with(|| {
        if crate::native::probe::MODE.get().is_some() {
            Registry::default()
        } else {
            load(&registry_path())
        }
    });
    f(reg)
}

fn persist_snapshot(gen: u64, snapshot: &Registry, coalesce: bool) {
    if crate::native::probe::MODE.get().is_some() {
        return;
    }
    let mut last = PERSIST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    if gen <= *last || (coalesce && PERSIST_GEN.load(Ordering::SeqCst) > gen) {
        return;
    }
    if let Err(e) = save(&registry_path(), snapshot) {
        eprintln!("windows.json save failed: {e}");
    } else {
        *last = gen;
    }
}

/// Synchronous persist — reserved for app quit so the final state is flushed
/// before process exit.
fn persist() {
    let (gen, snapshot) =
        with_registry(|r| (PERSIST_GEN.fetch_add(1, Ordering::SeqCst) + 1, r.clone()));
    persist_snapshot(gen, &snapshot, false);
}

/// Non-blocking persist for live main-thread callers (window move/resize, open,
/// close) so AppKit UI events never stall on disk I/O.
fn persist_async() {
    let (gen, snapshot) =
        with_registry(|r| (PERSIST_GEN.fetch_add(1, Ordering::SeqCst) + 1, r.clone()));
    tokio::task::spawn_blocking(move || {
        persist_snapshot(gen, &snapshot, true);
    });
}

pub fn mark_quitting() {
    QUITTING.store(true, Ordering::SeqCst);
}

pub fn is_quitting() -> bool {
    QUITTING.load(Ordering::SeqCst)
}

/// Window kinds, by label:
///   * `main` / `w<N>` — full app windows, persisted in this registry;
///   * `popout-<N>` — native pop-outs of one route (popout.rs; frames are kept
///     per route in `popouts.json`, not here, and they aren't restored);
///   * `otto-bar` / `otto-tray` / `otto-clipboard` — the assistant bar, tray
///     popover and clipboard-history panels: hidden chrome, never a menu/snip
///     target, never counted as "the last window";
///   * `otto-browser-*` — browser-tab child webviews (browser.rs).
pub fn is_aux(label: &str) -> bool {
    label == crate::bar::LABEL
        || label == crate::tray::POPOVER_LABEL
        || label == crate::clipboard::LABEL
}

pub fn is_popout(label: &str) -> bool {
    label.starts_with(crate::popout::PREFIX)
}

/// A window a person works in (`main`, `w<N>`, pop-outs): valid target for
/// menu events and the snip trigger, and counted for last-window-quit.
pub fn is_app_window(label: &str) -> bool {
    !label.starts_with("otto-browser-")
        && !label.starts_with("otto-pane-")
        && !label.starts_with("room-")
        && !label.starts_with("remote-otto-")
        && !label.starts_with("host-room-")
        && !is_aux(label)
}

/// Windows whose frames this registry persists and restores.
fn is_registry_window(label: &str) -> bool {
    is_app_window(label) && !is_popout(label)
}

/// Local hosted rooms and paired remote Otto windows can outlive their
/// originating workspace, but remain ephemeral and never receive shell menu
/// commands or registry restoration.
fn keeps_app_alive(label: &str) -> bool {
    is_app_window(label) || label.starts_with("host-room-") || label.starts_with("remote-otto-")
}

/// Rune knows its primary surface. Otto also owns independent AppKit windows
/// that can outlive it. A Dock click should surface a surviving workspace
/// without reopening a closed primary or displacing a visible secondary.
pub fn reopen(app: &crate::native::AppHandle) -> bool {
    let started = std::time::Instant::now();
    let windows = app.windows();
    let live = windows.values().filter(|w| keeps_app_alive(w.label()));
    if live
        .clone()
        .any(|w| w.is_visible().unwrap_or(false) && !w.is_minimized().unwrap_or(false))
    {
        crate::startup::record_reopen_duration(started.elapsed());
        return true;
    }
    let target = live.min_by_key(|w| {
        (
            w.label() != "main",
            !is_registry_window(w.label()),
            !is_app_window(w.label()),
            w.label(),
        )
    });
    if let Some(w) = target {
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
    crate::startup::record_reopen_duration(started.elapsed());
    // With no eligible window, the last close is already requesting quit.
    true
}

/// Inspect all live app windows against currently attached monitors and pull
/// any window stranded off-screen after a display disconnect back onto a
/// surviving screen (OT-38.20).
pub fn recover_offscreen_windows(
    app: &crate::native::AppHandle,
) -> placement::WindowRecoveryReport {
    let displays = Displays::current(app);
    let mut live_frames = Vec::new();
    for (label, win) in app.windows() {
        if is_app_window(&label) {
            if let Some(frame) = live_frame(&win) {
                live_frames.push(frame);
            }
        }
    }
    let report = displays.recover_after_monitor_removal(&live_frames);
    for item in &report.recovered {
        if let Some(win) = app.get_window(&item.label) {
            place(&win, &item.recovered);
            crate::lifecycle::event(&format!(
                "window recovered off-screen label={} -> ({},{}) {}x{}",
                item.label, item.recovered.x, item.recovered.y, item.recovered.w, item.recovered.h
            ));
        }
    }
    if !report.recovered.is_empty() {
        // Persist immediately so relocated frames survive an immediate restart (OT-38.20).
        snapshot_all(app);
    }
    report
}

fn workspace_rank(label: &str) -> (bool, u32, &str) {
    let number = label.strip_prefix('w').and_then(|n| n.parse().ok());
    (label != "main", number.unwrap_or(u32::MAX), label)
}

/// The Dock and tray have one writer even after the first window closes.
/// Focus changes must not hand the job to a pop-out or another WebView.
/// Compare the live window identity as well as the label to reject stale IPC.
pub fn is_status_writer(app: &crate::native::AppHandle, view: &crate::native::Webview) -> bool {
    crate::native::on_main(|| {
        let writer = app.get_window("main").or_else(|| {
            let wins = app.windows();
            wins.values()
                .filter(|win| is_registry_window(win.label()))
                .min_by_key(|win| workspace_rank(win.label()))
                .cloned()
        });
        writer.is_some_and(|win| view.label() == win.label() && view.window() == win)
    })
}

/// Prefer the original workspace, then the focused workspace, then the oldest.
pub fn workspace_window(app: &crate::native::AppHandle) -> Option<crate::native::Window> {
    if let Some(main) = app.get_window("main") {
        return Some(main);
    }
    let wins = app.windows();
    wins.values()
        .filter(|win| is_registry_window(win.label()))
        .min_by_key(|win| {
            (
                !win.is_focused().unwrap_or(false),
                workspace_rank(win.label()),
            )
        })
        .cloned()
}

/// General shell events may also target a surviving pop-out.
pub fn primary_window(app: &crate::native::AppHandle) -> Option<crate::native::Window> {
    workspace_window(app).or_else(|| {
        let wins = app.windows();
        wins.values()
            .filter(|win| is_app_window(win.label()))
            .min_by_key(|win| (!win.is_focused().unwrap_or(false), win.label()))
            .cloned()
    })
}

/// Current physical frame of a live window (None while minimized/gone).
pub(crate) fn live_frame(win: &crate::native::Window) -> Option<WinFrame> {
    if let Some(frame) = crate::panes::original_frame(win.label()) {
        return Some(frame);
    }
    // Use one main-queue snapshot. Moving across a display boundary in
    // between position, size and scale queries would corrupt the next restore.
    crate::native::on_main(|| {
        let pos = win.outer_position().ok()?;
        let size = win.outer_size().ok()?;
        Some(WinFrame {
            label: win.label().to_string(),
            x: pos.x,
            y: pos.y,
            w: size.width,
            h: size.height,
            fullscreen: win.is_fullscreen().unwrap_or(false),
            scale: win.scale_factor().ok(),
        })
    })
}

fn remember_frame(reg: &mut Registry, frame: WinFrame) {
    match reg.windows.iter_mut().find(|w| w.label == frame.label) {
        Some(slot) => *slot = frame,
        None => reg.windows.push(frame),
    }
}

fn record_live_frames(app: &crate::native::AppHandle) {
    let frames: Vec<WinFrame> = app
        .windows()
        .values()
        .filter(|w| is_registry_window(w.label()))
        .filter_map(live_frame)
        .collect();
    with_registry(|reg| {
        for frame in frames {
            remember_frame(reg, frame);
        }
    });
}

/// Write every live window's frame into the registry (+ disk synchronously).
/// Used on quit.
pub fn snapshot_all(app: &crate::native::AppHandle) {
    record_live_frames(app);
    persist();
}

/// Snapshot every live window's frame and flush to disk off the main thread.
fn snapshot_all_async(app: &crate::native::AppHandle) {
    record_live_frames(app);
    persist_async();
}

/// Debounced snapshot: coalesce the Moved/Resized event storm into one save
/// ~400ms after the last event.
pub fn schedule_snapshot(app: &crate::native::AppHandle) {
    let gen = SAVE_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let app = app.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(400)).await;
        if SAVE_GEN.load(Ordering::SeqCst) == gen && !is_quitting() {
            // Serialize the read and merge with Destroyed. A worker holding
            // an older frame could otherwise reinsert a closed window.
            let handle = app.clone();
            let _ = app.run_on_main_thread(move || {
                if SAVE_GEN.load(Ordering::SeqCst) == gen && !is_quitting() {
                    snapshot_all_async(&handle);
                }
            });
        }
    });
}

/// The desktop host holds a close with a JS listener while the editor saves or cancels.
/// Keep the final geometry while the native handle is still available. Only
/// Destroyed commits a close, even if the same window requests it twice.
pub fn on_close_requested(app: &crate::native::AppHandle, label: &str) {
    if !is_quitting() && is_registry_window(label) {
        if let Some(frame) = app.get_window(label).as_ref().and_then(live_frame) {
            with_registry(|reg| remember_frame(reg, frame));
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum AfterDestroy {
    Ignore,
    Forgotten,
    Quit,
}

fn after_destroy(
    reg: &mut Registry,
    label: &str,
    remaining: usize,
    quitting: bool,
) -> AfterDestroy {
    if quitting || !keeps_app_alive(label) {
        return AfterDestroy::Ignore;
    }
    if remaining == 0 {
        return AfterDestroy::Quit;
    }
    if !is_registry_window(label) {
        return AfterDestroy::Ignore;
    }
    reg.windows.retain(|w| w.label != label);
    AfterDestroy::Forgotten
}

/// The native registry no longer contains the closed window. The last
/// working window keeps its saved frame for the normal quit snapshot. Hidden
/// panels may still be open, so the caller must explicitly request exit.
pub fn on_destroyed(label: &str, remaining: usize) -> bool {
    match with_registry(|reg| after_destroy(reg, label, remaining, is_quitting())) {
        AfterDestroy::Quit => true,
        AfterDestroy::Forgotten => {
            persist_async();
            false
        }
        AfterDestroy::Ignore => false,
    }
}

/// App windows (the ones that keep Otto running) other than `except`.
pub fn alive_window_count(app: &crate::native::AppHandle, except: Option<&str>) -> usize {
    app.windows()
        .keys()
        .filter(|l| keeps_app_alive(l) && Some(l.as_str()) != except)
        .count()
}

/// Builder options shared by every Otto window — parity with the `main` window
/// declared in desktop.json, plus the per-window id the SPA keys state off.
fn build_window(
    app: &crate::native::AppHandle,
    frame: &WinFrame,
) -> crate::native::Result<crate::native::WebviewWindow> {
    build_window_at(app, frame, None)
}

/// Supply the initial hash before the first navigation. A later eval could
/// race the first WebKit commit or briefly restore a previous route.
fn build_window_at(
    app: &crate::native::AppHandle,
    frame: &WinFrame,
    route: Option<&str>,
) -> crate::native::Result<crate::native::WebviewWindow> {
    let url = match route {
        Some(r) if crate::popout::route_ok(r) => format!("index.html#/{r}"),
        Some(_) => return Err("Invalid initial route".into()),
        None => "index.html".into(),
    };
    let win = WebviewWindowBuilder::new(app, &frame.label, WebviewUrl::App(url.into()))
        .title("Otto")
        .min_inner_size(980.0, 640.0)
        .overlay()
        .transparent(true)
        .accept_first_mouse(true)
        // Terminal parse (setTimeout) and paint (rAF) stall for ~1 s per
        // frame when WebKit decides an occluded window is "inactive".
        .background_throttling(crate::NO_THROTTLE)
        .initialization_script(format!("window.__OTTO_WIN__='{}';", frame.label))
        .build()?;
    place(&win, frame);
    if frame.fullscreen {
        let _ = win.set_fullscreen(true);
    }
    #[cfg(target_os = "macos")]
    {
        use window_vibrancy::NSVisualEffectMaterial;
        win.vibrancy(NSVisualEffectMaterial::Sidebar, None);
    }
    Ok(win)
}

/// Delay before recreating secondary WebViews after primary launch so they
/// never contend with the primary window's first paint and daemon handshake.
const SECONDARY_RESTORE_DELAY: Duration = Duration::from_millis(120);

/// Startup: restore the main window's frame immediately and defer secondary
/// windows recorded in the registry (clamped back on-screen if displays
/// changed) so secondary WebViews never block primary launch.
pub fn restore(app: &crate::native::AppHandle) {
    let displays = Displays::current(app);
    let entries = with_registry(|reg| reg.windows.clone());
    let mut secondary = Vec::new();
    for saved in entries {
        let frame = displays.restore(saved);
        if frame.label == "main" {
            if let Some(main) = app.get_window("main") {
                place(&main, &frame);
                if frame.fullscreen {
                    let _ = main.set_fullscreen(true);
                }
            }
            continue;
        }
        secondary.push(frame);
    }
    // Make sure the registry knows main (first launch has no file at all).
    if let Some(main) = app.get_window("main") {
        if let Some(f) = live_frame(&main) {
            with_registry(|reg| {
                if !reg.windows.iter().any(|w| w.label == "main") {
                    reg.windows.push(f);
                }
                if reg.next_id < 2 {
                    reg.next_id = 2;
                }
            });
        }
    }
    persist_async();
    // OT-38.06: Read `last_active_pane` unconditionally (both single-window
    // and multi-window restarts), restore its recorded route in the primary
    // window ahead of background dashboards, and defer secondary/dashboard
    // restores until the active pane signals ready (or bounded timeout).
    let last_pane = crate::startup::last_active_pane();
    if let Some(route) = crate::startup::restore_route_for_window(last_pane.as_ref(), "main") {
        crate::startup::begin_phase("active_pane_restore", true);
        let _ = app.emit_to("main", "otto://restore-active-pane", &route);
        if let Some(main_wv) = app.get_webview("main") {
            if let Ok(route_json) = serde_json::to_string(&route) {
                let _ = main_wv.eval(format!(
                    "(() => {{ const r = {route_json}; const h = r.startsWith('#') ? r : '#' + (r.startsWith('/') ? r : '/' + r); if (location.hash !== h) location.hash = h; }})()"
                ));
            }
        }
    }
    if !secondary.is_empty() {
        let secondary_labels: Vec<String> = secondary.iter().map(|f| f.label.clone()).collect();
        let ordered_plan =
            crate::startup::order_startup_loads(last_pane.as_ref(), &secondary_labels, &[]);
        if let Some(active_label) = last_pane.as_ref().map(|p| p.window_label.as_str()) {
            secondary.sort_by_key(|f| {
                let is_active = f.label == active_label;
                let rank = ordered_plan
                    .iter()
                    .position(|(_, item)| {
                        item == &f.label || item.starts_with(&format!("{}:", f.label))
                    })
                    .unwrap_or(usize::MAX);
                (!is_active, rank)
            });
        }
        let app = app.clone();
        let active_pane_route = last_pane
            .as_ref()
            .map(|p| (p.window_label.clone(), p.route.clone()));
        tokio::spawn(async move {
            // Wait for the primary active pane to become ready before restoring
            // secondary windows/dashboards (bounded by SECONDARY_RESTORE_DELAY * 6).
            let _ = tokio::task::spawn_blocking(|| {
                crate::startup::wait_for_active_pane_ready(SECONDARY_RESTORE_DELAY * 6)
            })
            .await;
            if is_quitting() {
                return;
            }
            let handle = app.clone();
            let _ = app.run_on_main_thread(move || {
                if is_quitting() {
                    return;
                }
                let mut dropped = false;
                for frame in secondary {
                    match build_window(&handle, &frame) {
                        Ok(_win) => {
                            if let Some((ref target_label, ref route)) = active_pane_route {
                                if target_label == &frame.label && !route.is_empty() {
                                    let _ = handle.emit_to(
                                        &frame.label,
                                        "otto://restore-active-pane",
                                        route,
                                    );
                                }
                            }
                        }
                        Err(e) => {
                            eprintln!("could not restore window {}: {e}", frame.label);
                            with_registry(|reg| reg.windows.retain(|w| w.label != frame.label));
                            dropped = true;
                        }
                    }
                }
                if dropped {
                    persist_async();
                }
            });
        });
    }
}

/// `File → New Window`: mint the next label, cascade from the focused window,
/// record it, create it.
pub fn create_new_window(app: &crate::native::AppHandle) {
    if let Err(e) = create_workspace(app, None) {
        eprintln!("could not create window: {e}");
    }
}

pub(crate) fn create_workspace(
    app: &crate::native::AppHandle,
    route: Option<&str>,
) -> crate::native::Result<crate::native::Window> {
    let displays = Displays::current(app);
    let base = app
        .windows()
        .values()
        .find(|w| w.is_focused().unwrap_or(false) && is_registry_window(w.label()))
        .and_then(live_frame)
        .or_else(|| app.get_window("main").as_ref().and_then(live_frame));
    let mut frame = base.map(|f| displays.points(f)).unwrap_or(WinFrame {
        label: String::new(),
        x: 120,
        y: 120,
        w: 1280,
        h: 800,
        fullscreen: false,
        scale: Some(1.),
    });
    frame.label = with_registry(|reg| {
        let n = reg.next_id.max(2);
        reg.next_id = n + 1;
        format!("w{n}")
    });
    frame.x += 24;
    frame.y += 24;
    frame.fullscreen = false;
    displays.fit(&mut frame);
    let win = build_window_at(app, &frame, route)?;
    let actual = live_frame(&win).unwrap_or(frame);
    with_registry(|reg| remember_frame(reg, actual));
    persist_async();
    Ok(win)
}

/// Snip editor window: a normal `w<N>` window (same ACL/registry/restore
/// path as File → New Window) whose init script pre-routes the SPA to
/// `#/snip/<id>`. The caller (snip.rs) validates the id.
pub fn create_snip_window(app: &crate::native::AppHandle, snip_id: &str) -> Result<(), String> {
    let displays = Displays::current(app);
    let base = app
        .windows()
        .values()
        .find(|w| w.is_focused().unwrap_or(false) && is_registry_window(w.label()))
        .and_then(live_frame)
        .or_else(|| app.get_window("main").as_ref().and_then(live_frame));
    let mut frame = base.map(|f| displays.points(f)).unwrap_or(WinFrame {
        label: String::new(),
        x: 120,
        y: 120,
        w: 1160,
        h: 800,
        fullscreen: false,
        scale: Some(1.),
    });
    frame.label = with_registry(|reg| {
        let n = reg.next_id.max(2);
        reg.next_id = n + 1;
        format!("w{n}")
    });
    frame.x += 48;
    frame.y += 48;
    frame.w = frame.w.min(1160);
    frame.h = frame.h.min(820);
    frame.fullscreen = false;
    displays.fit(&mut frame);
    let route = format!("snip/{snip_id}");
    match build_window_at(app, &frame, Some(&route)) {
        Ok(win) => {
            let actual = live_frame(&win).unwrap_or(frame);
            with_registry(|reg| remember_frame(reg, actual));
            persist_async();
            // The capture usually starts while another app (Chrome, …) is
            // frontmost — the global shortcut works app-unfocused — so the
            // editor must claim the foreground itself or it opens buried.
            let _ = win.set_focus();
            Ok(())
        }
        Err(e) => Err(format!("could not create snip window: {e}")),
    }
}

/// Live window labels for the SPA's stale-state GC (`windows_registry` command).
pub fn windows_registry() -> Vec<String> {
    with_registry(|reg| reg.windows.iter().map(|w| w.label.clone()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(label: &str) -> WinFrame {
        WinFrame {
            label: label.into(),
            x: 40,
            y: 60,
            w: 1000,
            h: 700,
            fullscreen: false,
            scale: Some(1.),
        }
    }

    #[test]
    fn canceled_and_repeated_requests_keep_the_last_frame_for_relaunch() {
        for label in ["main", "w2"] {
            let mut reg = Registry {
                next_id: 3,
                windows: vec![frame(label)],
            };
            // A cancel delivers no Destroyed. A later request may have new geometry.
            remember_frame(&mut reg, frame(label));
            assert_eq!(reg.windows, [frame(label)]);
            let mut moved = frame(label);
            moved.x = 200;
            moved.fullscreen = true;
            remember_frame(&mut reg, moved.clone());
            remember_frame(&mut reg, moved.clone());
            assert_eq!(after_destroy(&mut reg, label, 0, false), AfterDestroy::Quit);
            assert_eq!(reg.windows, [moved]);
            assert_eq!(reg.next_id, 3);
        }
    }

    #[test]
    fn another_window_can_close_while_the_editor_is_deciding() {
        let mut reg = Registry {
            next_id: 3,
            windows: vec![frame("main"), frame("w2")],
        };
        remember_frame(&mut reg, frame("w2"));
        assert_eq!(reg.windows, [frame("main"), frame("w2")]);
        assert_eq!(
            after_destroy(&mut reg, "main", 1, false),
            AfterDestroy::Forgotten
        );
        assert_eq!(reg.windows, [frame("w2")]);
        assert_eq!(after_destroy(&mut reg, "w2", 0, false), AfterDestroy::Quit);
        assert_eq!(reg.windows, [frame("w2")]);
    }

    #[test]
    fn explicit_quit_preserves_all_windows_and_auxiliary_destruction_never_quits() {
        let mut reg = Registry {
            next_id: 3,
            windows: vec![frame("main"), frame("w2")],
        };
        assert_eq!(after_destroy(&mut reg, "w2", 1, true), AfterDestroy::Ignore);
        assert_eq!(
            after_destroy(&mut reg, "main", 0, true),
            AfterDestroy::Ignore
        );
        for label in ["otto-tray", "otto-bar", "otto-clipboard", "otto-pane-main"] {
            assert_eq!(
                after_destroy(&mut reg, label, 0, false),
                AfterDestroy::Ignore
            );
        }
        assert_eq!(reg.windows, [frame("main"), frame("w2")]);
    }

    #[test]
    fn popouts_hosted_rooms_and_remote_otto_keep_app_open_without_joining_the_registry() {
        for label in ["popout-1", "host-room-1", "remote-otto-1"] {
            let mut reg = Registry {
                next_id: 2,
                windows: vec![frame("main")],
            };
            assert_eq!(
                after_destroy(&mut reg, "main", 1, false),
                AfterDestroy::Forgotten
            );
            assert!(reg.windows.is_empty());
            assert_eq!(after_destroy(&mut reg, label, 0, false), AfterDestroy::Quit);
            assert!(reg.windows.is_empty());
        }
    }

    #[test]
    fn workspace_order_is_stable_across_focus_and_numeric_labels() {
        let mut labels = ["w101", "w3", "main", "w10", "w2"];
        labels.sort_by_key(|label| workspace_rank(label));
        assert_eq!(labels, ["main", "w2", "w3", "w10", "w101"]);
    }

    #[test]
    fn ephemeral_and_remote_windows_never_enter_registry() {
        assert!(is_registry_window("main"));
        assert!(is_registry_window("w2"));
        for label in [
            "otto-pane-window-main",
            "otto-pane-main",
            "room-1",
            "host-room-1",
            "remote-otto-1",
            "otto-browser-1",
            "otto-bar",
            "otto-tray",
            "otto-clipboard",
            "popout-1",
        ] {
            assert!(
                !is_registry_window(label),
                "{label} must not be restored as a host"
            );
        }
    }

    #[test]
    fn hosted_room_and_remote_otto_keep_app_alive_without_becoming_a_shell_target() {
        assert!(keeps_app_alive("main"));
        assert!(keeps_app_alive("host-room-1"));
        assert!(keeps_app_alive("remote-otto-1"));
        assert!(!is_app_window("host-room-1"));
        assert!(!is_app_window("remote-otto-1"));
        assert!(!is_registry_window("host-room-1"));
        assert!(!is_registry_window("remote-otto-1"));
        for label in ["room-1", "otto-bar", "otto-tray", "otto-pane-main"] {
            assert!(!keeps_app_alive(label));
        }
    }

    #[test]
    fn verify_registry_file_accepts_valid_or_missing_and_rejects_corrupt() {
        let dir = std::env::temp_dir().join(format!("otto-winver-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("windows.json");
        assert_eq!(verify_registry_file(&path).unwrap(), 0);
        let reg = Registry {
            next_id: 2,
            windows: vec![frame("main")],
        };
        save(&path, &reg).unwrap();
        assert_eq!(verify_registry_file(&path).unwrap(), 1);
        fs::write(&path, b"{not valid json").unwrap();
        assert!(verify_registry_file(&path).is_err());
        let bad = Registry {
            next_id: 2,
            windows: vec![WinFrame {
                label: "main".into(),
                x: 0,
                y: 0,
                w: 0,
                h: 700,
                fullscreen: false,
                scale: Some(1.0),
            }],
        };
        save(&path, &bad).unwrap();
        assert!(verify_registry_file(&path).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_load_round_trip() {
        let dir = std::env::temp_dir().join(format!("otto-winreg-{}", std::process::id()));
        let path = dir.join("windows.json");
        let reg = Registry {
            next_id: 4,
            windows: vec![
                WinFrame {
                    label: "main".into(),
                    x: 10,
                    y: 20,
                    w: 1280,
                    h: 800,
                    fullscreen: false,
                    scale: Some(1.),
                },
                WinFrame {
                    label: "w2".into(),
                    x: 40,
                    y: 60,
                    w: 1000,
                    h: 700,
                    fullscreen: true,
                    scale: Some(1.),
                },
            ],
        };
        save(&path, &reg).expect("save");
        assert_eq!(load(&path), reg);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_missing_or_corrupt_defaults() {
        let dir = std::env::temp_dir().join(format!("otto-winreg-bad-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let missing = dir.join("nope.json");
        assert_eq!(load(&missing), Registry::default());
        let corrupt = dir.join("bad.json");
        std::fs::write(&corrupt, b"{not json").unwrap();
        assert_eq!(load(&corrupt), Registry::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clamp_keeps_visible_frame_and_recentres_lost_one() {
        let monitors = vec![(0, 0, 2560u32, 1440u32)];
        let mut ok = WinFrame {
            label: "w2".into(),
            x: 100,
            y: 100,
            w: 1280,
            h: 800,
            fullscreen: false,
            scale: Some(1.),
        };
        let before = ok.clone();
        clamp_frame(&mut ok, &monitors);
        assert_eq!(ok, before, "on-screen frame must be untouched");

        // Window living on a monitor that no longer exists (far right).
        let mut lost = WinFrame {
            label: "w3".into(),
            x: 5000,
            y: 100,
            w: 1280,
            h: 800,
            fullscreen: false,
            scale: Some(1.),
        };
        clamp_frame(&mut lost, &monitors);
        assert_eq!(lost.x, (2560 - 1280) / 2);
        assert_eq!(lost.y, (1440 - 800) / 2);

        // No monitor info → leave alone rather than guess.
        let mut untouched = WinFrame {
            label: "w4".into(),
            x: 5000,
            y: 100,
            w: 100,
            h: 100,
            fullscreen: false,
            scale: Some(1.),
        };
        let before = untouched.clone();
        clamp_frame(&mut untouched, &[]);
        assert_eq!(untouched, before);
    }

    #[test]
    fn fit_frame_pulls_cascaded_frame_fully_on_screen() {
        let monitors = vec![(1728, 30, 2560u32, 1440u32)];
        // +24 cascade from a monitor-filling base: corner lands off-screen.
        let mut f = WinFrame {
            label: "w2".into(),
            x: 1752,
            y: 54,
            w: 2560,
            h: 1410,
            fullscreen: false,
            scale: Some(1.),
        };
        fit_frame(&mut f, &monitors);
        assert!(f.x + f.w as i32 <= 1728 + 2560, "right edge on-screen");
        assert!(f.y + f.h as i32 <= 30 + 1440, "bottom edge on-screen");
        assert!(f.x >= 1728 && f.y >= 30, "top-left on-screen");
        assert_eq!((f.w, f.h), (2560, 1410), "size preserved when it fits");
    }

    #[test]
    fn fit_frame_shrinks_oversized_frame_to_monitor() {
        let monitors = vec![(0, 0, 1512u32, 982u32)];
        let mut f = WinFrame {
            label: "w2".into(),
            x: 24,
            y: 24,
            w: 2560,
            h: 1410,
            fullscreen: false,
            scale: Some(1.),
        };
        fit_frame(&mut f, &monitors);
        assert_eq!((f.w, f.h), (1512, 982));
        assert_eq!((f.x, f.y), (0, 0));
    }

    #[test]
    fn fit_frame_leaves_fitting_frame_and_empty_monitors_alone() {
        let monitors = vec![(0, 0, 2560u32, 1440u32)];
        let mut ok = WinFrame {
            label: "w2".into(),
            x: 100,
            y: 100,
            w: 1280,
            h: 800,
            fullscreen: false,
            scale: Some(1.),
        };
        let before = ok.clone();
        fit_frame(&mut ok, &monitors);
        assert_eq!(ok, before);
        let mut untouched = before.clone();
        fit_frame(&mut untouched, &[]);
        assert_eq!(untouched, before);
    }

    #[test]
    fn fit_frame_uses_largest_overlap_monitor() {
        // Two monitors side by side; frame mostly on the second.
        let monitors = vec![(0, 0, 1512u32, 982u32), (1512, 0, 2560u32, 1440u32)];
        let mut f = WinFrame {
            label: "w2".into(),
            x: 1600,
            y: 400,
            w: 2560,
            h: 1410,
            fullscreen: false,
            scale: Some(1.),
        };
        fit_frame(&mut f, &monitors);
        // Fitted within the SECOND monitor's bounds.
        assert!(f.x >= 1512);
        assert!(f.x + f.w as i32 <= 1512 + 2560);
        assert!(f.y + f.h as i32 <= 1440);
    }

    #[test]
    fn native_controls_are_bound_to_local_views() {
        use crate::native::bridge::{local_view, permits};
        for label in [
            "main",
            "w2",
            "w34",
            "popout-7",
            "otto-pane-w2",
            "otto-pane-main",
            crate::bar::LABEL,
            crate::tray::POPOVER_LABEL,
            "otto-ide-window",
            "ide-2",
        ] {
            assert!(local_view(label), "{label}");
            for command in [
                "window_drag",
                "window_close",
                "window_destroy",
                "window_toggle_maximize",
                "view_zoom",
            ] {
                assert!(permits(label, command), "{label} {command}");
            }
        }
        for label in [
            "",
            "w",
            "w0",
            "wrong",
            "otto-pane-window-main",
            "otto-pane-room-2",
            "otto-browser-1",
            "room-1",
            "remote-otto-2",
            "popout-foreign",
        ] {
            assert!(!local_view(label), "{label}");
        }
    }

    #[test]
    fn save_is_atomic_and_leaves_no_temp_files() {
        let dir =
            std::env::temp_dir().join(format!("otto-windows-atomic-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("windows.json");
        let reg = Registry {
            next_id: 2,
            windows: vec![WinFrame {
                label: "main".into(),
                x: 100,
                y: 200,
                w: 1280,
                h: 800,
                fullscreen: false,
                scale: Some(1.),
            }],
        };
        save(&path, &reg).expect("atomic save succeeds");
        let loaded = load(&path);
        assert_eq!(loaded, reg);
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(leftovers.is_empty(), "leftover tmp files: {leftovers:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
