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

use serde::{Deserialize, Serialize};
use tauri::{Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindowBuilder};

/// One window's persisted placement (physical pixels, like tauri reports them).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct WinFrame {
    pub label: String,
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    #[serde(default)]
    pub fullscreen: bool,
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

/// Atomic save: write a unique sibling temp file, then rename over the target.
pub fn save(path: &Path, reg: &Registry) -> std::io::Result<()> {
    let bytes = serde_json::to_vec_pretty(reg)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = path.with_extension(format!("json.tmp.{}.{seq}", std::process::id()));
    if let Err(e) = fs::write(&tmp, &bytes) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

/// Clamp a frame onto the available monitors (each `(x, y, w, h)` in physical
/// px). A frame whose title-bar region intersects no monitor (unplugged screen)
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
    let reg = guard.get_or_insert_with(|| load(&registry_path()));
    f(reg)
}

fn persist_snapshot(gen: u64, snapshot: &Registry, coalesce: bool) {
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
    tauri::async_runtime::spawn_blocking(move || {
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

/// Local hosted rooms can outlive their originating workspace, but remain
/// ephemeral and never receive shell menu commands or registry restoration.
fn keeps_app_alive(label: &str) -> bool {
    is_app_window(label) || label.starts_with("host-room-")
}

/// The window "Open Otto" should surface: `main`, else the focused app window,
/// else any app window.
pub fn primary_window(app: &tauri::AppHandle) -> Option<tauri::Window> {
    if let Some(main) = app.get_window("main") {
        return Some(main);
    }
    let wins = app.windows();
    wins.values()
        .find(|w| is_app_window(w.label()) && w.is_focused().unwrap_or(false))
        .or_else(|| wins.values().find(|w| is_registry_window(w.label())))
        .or_else(|| wins.values().find(|w| is_app_window(w.label())))
        .cloned()
}

pub(crate) fn monitors_of(app: &tauri::AppHandle) -> Vec<(i32, i32, u32, u32)> {
    app.available_monitors()
        .map(|ms| {
            ms.iter()
                .map(|m| {
                    let p = m.position();
                    let s = m.size();
                    (p.x, p.y, s.width, s.height)
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Current physical frame of a live window (None while minimized/gone).
pub(crate) fn live_frame(win: &tauri::Window) -> Option<WinFrame> {
    if let Some(frame) = crate::panes::original_frame(win.label()) {
        return Some(frame);
    }
    let pos = win.outer_position().ok()?;
    let size = win.outer_size().ok()?;
    Some(WinFrame {
        label: win.label().to_string(),
        x: pos.x,
        y: pos.y,
        w: size.width,
        h: size.height,
        fullscreen: win.is_fullscreen().unwrap_or(false),
    })
}

fn remember_frame(reg: &mut Registry, frame: WinFrame) {
    match reg.windows.iter_mut().find(|w| w.label == frame.label) {
        Some(slot) => *slot = frame,
        None => reg.windows.push(frame),
    }
}

fn record_live_frames(app: &tauri::AppHandle) {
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
pub fn snapshot_all(app: &tauri::AppHandle) {
    record_live_frames(app);
    persist();
}

/// Snapshot every live window's frame and flush to disk off the main thread.
fn snapshot_all_async(app: &tauri::AppHandle) {
    record_live_frames(app);
    persist_async();
}

/// Debounced snapshot: coalesce the Moved/Resized event storm into one save
/// ~400ms after the last event.
pub fn schedule_snapshot(app: &tauri::AppHandle) {
    let gen = SAVE_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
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

/// Tauri holds a close with a JS listener while the editor saves or cancels.
/// Keep the final geometry while the native handle is still available. Only
/// Destroyed commits a close, even if the same window requests it twice.
pub fn on_close_requested(app: &tauri::AppHandle, label: &str) {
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

/// Tauri has already removed the native window from its manager. The last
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
pub fn alive_window_count(app: &tauri::AppHandle, except: Option<&str>) -> usize {
    app.windows()
        .keys()
        .filter(|l| keeps_app_alive(l) && Some(l.as_str()) != except)
        .count()
}

/// Builder options shared by every Otto window — parity with the `main` window
/// declared in tauri.conf.json, plus the per-window id the SPA keys state off.
fn build_window(app: &tauri::AppHandle, frame: &WinFrame) -> tauri::Result<tauri::WebviewWindow> {
    build_window_with_init(app, frame, None)
}

/// `extra_init` is appended to the identity init script — used by the snip
/// editor window to inject its initial route (`__OTTO_ROUTE__`). Callers are
/// responsible for only passing validated, quote-free payloads.
fn build_window_with_init(
    app: &tauri::AppHandle,
    frame: &WinFrame,
    extra_init: Option<&str>,
) -> tauri::Result<tauri::WebviewWindow> {
    let win = WebviewWindowBuilder::new(app, &frame.label, WebviewUrl::App("index.html".into()))
        .title("Otto")
        .min_inner_size(980.0, 640.0)
        .title_bar_style(tauri::TitleBarStyle::Overlay)
        .hidden_title(true)
        .transparent(true)
        .accept_first_mouse(true)
        .disable_drag_drop_handler()
        // Terminal parse (setTimeout) and paint (rAF) stall for ~1 s per
        // frame when WebKit decides an occluded window is "inactive".
        .background_throttling(crate::NO_THROTTLE)
        .initialization_script(format!(
            "window.__OTTO_WIN__='{}';{}",
            frame.label,
            extra_init.unwrap_or("")
        ))
        .build()?;
    let _ = win.set_position(PhysicalPosition::new(frame.x, frame.y));
    let _ = win.set_size(PhysicalSize::new(frame.w, frame.h));
    if frame.fullscreen {
        let _ = win.set_fullscreen(true);
    }
    #[cfg(target_os = "macos")]
    {
        use window_vibrancy::{apply_vibrancy, NSVisualEffectMaterial};
        let _ = apply_vibrancy(&win, NSVisualEffectMaterial::Sidebar, None, None);
    }
    Ok(win)
}

/// Delay before recreating secondary WebViews after primary launch so they
/// never contend with the primary window's first paint and daemon handshake.
const SECONDARY_RESTORE_DELAY: Duration = Duration::from_millis(120);

/// Startup: restore the main window's frame immediately and defer secondary
/// windows recorded in the registry (clamped back on-screen if displays
/// changed) so secondary WebViews never block primary launch.
pub fn restore(app: &tauri::AppHandle) {
    let monitors = monitors_of(app);
    let entries = with_registry(|reg| reg.windows.clone());
    let mut secondary = Vec::new();
    for mut frame in entries {
        clamp_frame(&mut frame, &monitors);
        if frame.label == "main" {
            if let Some(main) = app.get_window("main") {
                let _ = main.set_position(PhysicalPosition::new(frame.x, frame.y));
                let _ = main.set_size(PhysicalSize::new(frame.w, frame.h));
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
    if !secondary.is_empty() {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(SECONDARY_RESTORE_DELAY).await;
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
                    if let Err(e) = build_window(&handle, &frame) {
                        eprintln!("could not restore window {}: {e}", frame.label);
                        with_registry(|reg| reg.windows.retain(|w| w.label != frame.label));
                        dropped = true;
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
pub fn create_new_window(app: &tauri::AppHandle) {
    let monitors = monitors_of(app);
    let base = app
        .windows()
        .values()
        .find(|w| w.is_focused().unwrap_or(false) && is_registry_window(w.label()))
        .and_then(live_frame)
        .or_else(|| app.get_window("main").as_ref().and_then(live_frame));
    let mut frame = base.unwrap_or(WinFrame {
        label: String::new(),
        x: 120,
        y: 120,
        w: 1280,
        h: 800,
        fullscreen: false,
    });
    frame.label = with_registry(|reg| {
        let n = reg.next_id.max(2);
        reg.next_id = n + 1;
        format!("w{n}")
    });
    frame.x += 24;
    frame.y += 24;
    frame.fullscreen = false;
    clamp_frame(&mut frame, &monitors); // recentre if it landed on no monitor
    fit_frame(&mut frame, &monitors); // then keep every edge grabbable
    match build_window(app, &frame) {
        Ok(_) => {
            with_registry(|reg| reg.windows.push(frame));
            persist_async();
        }
        Err(e) => eprintln!("could not create window: {e}"),
    }
}

/// Snip editor window: a normal `w<N>` window (same ACL/registry/restore
/// path as File → New Window) whose init script pre-routes the SPA to
/// `#/snip/<id>`. The id is validated by the caller (snip.rs) — alnum only —
/// before it is embedded in the script.
pub fn create_snip_window(app: &tauri::AppHandle, snip_id: &str) -> Result<(), String> {
    let monitors = monitors_of(app);
    let base = app
        .windows()
        .values()
        .find(|w| w.is_focused().unwrap_or(false) && is_registry_window(w.label()))
        .and_then(live_frame)
        .or_else(|| app.get_window("main").as_ref().and_then(live_frame));
    let mut frame = base.unwrap_or(WinFrame {
        label: String::new(),
        x: 120,
        y: 120,
        w: 1160,
        h: 800,
        fullscreen: false,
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
    clamp_frame(&mut frame, &monitors);
    fit_frame(&mut frame, &monitors);
    let init = format!("window.__OTTO_ROUTE__='snip/{snip_id}';");
    match build_window_with_init(app, &frame, Some(&init)) {
        Ok(win) => {
            with_registry(|reg| reg.windows.push(frame));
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
#[tauri::command]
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
        for label in [
            "otto-tray",
            "otto-bar",
            "otto-clipboard",
            "otto-pane-main",
            "remote-otto-1",
        ] {
            assert_eq!(
                after_destroy(&mut reg, label, 0, false),
                AfterDestroy::Ignore
            );
        }
        assert_eq!(reg.windows, [frame("main"), frame("w2")]);
    }

    #[test]
    fn popouts_and_hosted_rooms_keep_otto_open_without_joining_the_registry() {
        for label in ["popout-1", "host-room-1"] {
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
    fn ephemeral_and_remote_windows_never_enter_registry() {
        assert!(is_registry_window("main"));
        assert!(is_registry_window("w2"));
        for label in [
            "otto-pane-window-main",
            "otto-pane-main",
            "room-1",
            "host-room-1",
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
    fn hosted_room_keeps_app_alive_without_becoming_a_shell_target() {
        assert!(keeps_app_alive("main"));
        assert!(keeps_app_alive("host-room-1"));
        assert!(!is_app_window("host-room-1"));
        assert!(!is_app_window("remote-otto-1"));
        assert!(!is_registry_window("host-room-1"));
        for label in ["room-1", "otto-bar", "otto-tray", "otto-pane-main"] {
            assert!(!keeps_app_alive(label));
        }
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
                },
                WinFrame {
                    label: "w2".into(),
                    x: 40,
                    y: 60,
                    w: 1000,
                    h: 700,
                    fullscreen: true,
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
        };
        fit_frame(&mut f, &monitors);
        // Fitted within the SECOND monitor's bounds.
        assert!(f.x >= 1512);
        assert!(f.x + f.w as i32 <= 1512 + 2560);
        assert!(f.y + f.h as i32 <= 1440);
    }

    /// Guard: the capability file must grant IPC to every real Otto window
    /// (`main`, `w2`, `w3`, …) or drag/maximize/menu/zoom silently die in
    /// secondary windows.
    ///
    /// Security invariant, pinned two ways: embedded-browser tabs
    /// (`otto-browser-*`) are child WEBVIEWS of these very windows, so they
    /// PASS tauri's window-label predicate — what actually denies them IPC is
    /// the execution context: this capability must stay local-only (no
    /// `remote` block, `local` not disabled, no `webviews` list). The label
    /// assertions below are a second tripwire against someone widening the
    /// patterns themselves (e.g. `"*"` or `"otto-*"`).
    #[test]
    fn capability_covers_secondary_windows_but_not_browser() {
        // '*'-only glob, mirroring how tauri matches capability window
        // patterns. Any other glob syntax must extend this helper, not
        // silently mismatch tauri semantics.
        fn glob_match(pat: &str, s: &str) -> bool {
            assert!(
                !pat.contains('?') && !pat.contains('['),
                "extend glob_match for {pat}"
            );
            match pat.split_once('*') {
                None => pat == s,
                Some((pre, rest)) => {
                    assert!(!rest.contains('*'), "extend glob_match for {pat}");
                    s.strip_prefix(pre)
                        .is_some_and(|tail| tail.ends_with(rest) && tail.len() >= rest.len())
                }
            }
        }
        let raw = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/capabilities/default.json"
        ))
        .expect("capability file");
        let cap: serde_json::Value = serde_json::from_slice(&raw).expect("valid json");
        let patterns: Vec<String> = cap["windows"]
            .as_array()
            .expect("windows array")
            .iter()
            .map(|v| v.as_str().expect("string pattern").to_string())
            .collect();
        let covered = |label: &str| patterns.iter().any(|p| glob_match(p, label));
        assert!(covered("main"), "main window must keep IPC");
        assert!(covered("w2"), "first secondary window needs IPC");
        assert!(covered("w34"), "all minted w<N> labels need IPC");
        // Pop-outs and the two panels load the bundled SPA and need IPC too
        // (listen, invoke, drag) — labels pinned to the modules' constants.
        assert!(
            covered(&format!("{}7", crate::popout::PREFIX)),
            "pop-outs need IPC"
        );
        assert!(covered(crate::bar::LABEL), "assistant bar needs IPC");
        assert!(
            covered(crate::tray::POPOVER_LABEL),
            "tray popover needs IPC"
        );
        assert!(
            covered("otto-ide-window") && covered("ide-2"),
            "standalone IDE windows need IPC"
        );
        // Tripwire only: browser webviews reach the label predicate via their
        // PARENT window's label, so this alone can't protect them — the
        // context assertions below are the real gate.
        assert!(
            !covered("otto-browser-1"),
            "window patterns must never be widened toward otto-browser-*"
        );
        // The actual remote-content gate: local-only execution context. A
        // `remote` block (or `local: false`, or a `webviews` list naming the
        // browser webviews) would hand IPC to remote pages inside these
        // windows.
        assert!(
            cap.get("remote").is_none(),
            "capability must not grant a remote execution context"
        );
        assert!(
            cap.get("local").and_then(|v| v.as_bool()).unwrap_or(true),
            "capability must stay enabled for the local context only"
        );
        assert!(
            cap.get("webviews").is_none(),
            "capability must match by window label, never by webview label"
        );
        // Drag + double-click-maximize both go through JS IPC (windowDrag.ts).
        let perms: Vec<&str> = cap["permissions"]
            .as_array()
            .expect("permissions array")
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        assert!(perms.contains(&"core:window:allow-start-dragging"));
        assert!(perms.contains(&"core:window:allow-toggle-maximize"));
        // A JS `onCloseRequested` listener (the snip editor) makes Tauri hold
        // the native close and finish it with `destroy()`: without it the
        // window ignores Close, the red button and Delete alike.
        assert!(perms.contains(&"core:window:allow-close"));
        assert!(perms.contains(&"core:window:allow-destroy"));
    }

    /// Guard: `opener:allow-open-url` as a bare string only enables the
    /// command — its URL scope is EMPTY, so `open_url` answers ForbiddenUrl
    /// for every link and no external link in the app opens (terminal URLs,
    /// PR links, markdown links all go through ui/src/lib/external.ts). The
    /// grant must carry exactly the schemes `safeExternalUrl()` lets through.
    #[test]
    fn capability_scopes_open_url_to_web_and_mail_links() {
        let raw = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/capabilities/default.json"
        ))
        .expect("capability file");
        let cap: serde_json::Value = serde_json::from_slice(&raw).expect("valid json");
        let grant = cap["permissions"]
            .as_array()
            .expect("permissions array")
            .iter()
            .find(|p| p["identifier"] == "opener:allow-open-url")
            .expect("opener:allow-open-url must be granted WITH a url scope (object form)");
        let mut allowed: Vec<&str> = grant["allow"]
            .as_array()
            .expect("allow list")
            .iter()
            .map(|e| e["url"].as_str().expect("url entry"))
            .collect();
        allowed.sort_unstable();
        assert_eq!(allowed, ["http://*", "https://*", "mailto:*"]);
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
