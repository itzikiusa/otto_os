//! Clipboard history: a Raycast-style panel of what you copied, summoned by a
//! global shortcut (⌘⌃⇧V by default, the `clipboard` id in shortcuts.rs).
//!
//! PRIVACY BOUNDARY — everything lives in this desktop shell. Capture
//! (mac.rs), storage and search never touch the daemon: the shell has no
//! bearer token and no HTTP surface, so the history can't reach the daemon's
//! API, MCP, agents, sessions, the phone/remote surface or telemetry. Its
//! content is readable only by the panel window: every command that returns
//! content checks the caller is `otto-clipboard` (the other local views can
//! invoke app commands, so the label check is the gate — the main window,
//! which agents can drive, gets status and settings only). The panel page
//! never signs in to the daemon (App.svelte), and nothing here logs content.
//!
//! Off until the person turns it on in the panel or Settings; turning it off
//! deletes the history. Stored in `<app data>/clipboard/` (0700; files 0600):
//! `history.json`, `settings.json`, `images/<id>.png` + `<id>.thumb.png`,
//! and small app icons in `icons/`.

pub mod history;
mod mac;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::native::{AppHandle, LogicalPosition, WebviewUrl, WebviewWindowBuilder};
use history::{Entry, Kind, PastePlan};
use objc2::MainThreadMarker;
use objc2_app_kit::NSPasteboard;
use serde::{Deserialize, Serialize};

pub const LABEL: &str = "otto-clipboard";
pub const DEFAULT_SHORTCUT: &str = "Cmd+Ctrl+Shift+V";
/// changeCount polling: macOS has no pasteboard-changed notification.
const POLL: Duration = Duration::from_millis(750);
const PANEL_W: f64 = 760.0;
const PANEL_H: f64 = 480.0;
/// What a list row carries of an entry's text (the preview asks for the rest).
const ROW_TEXT: usize = 300;

/// Debounce window for coalescing rapid `history.json` writes off-lock.
const SAVE_DEBOUNCE: Duration = Duration::from_millis(500);
/// Upper bound so sustained copying still flushes periodically.
const SAVE_MAX_WAIT: Duration = Duration::from_millis(2000);

#[derive(Clone, Default, Serialize, Deserialize)]
struct Settings {
    enabled: bool,
    paused: bool,
    #[serde(default)]
    excluded_bundle_ids: Vec<String>,
}

fn normalized_exclusions(ids: Vec<String>) -> Result<Vec<String>, String> {
    if ids.len() > 256 {
        return Err("Choose at most 256 excluded apps".into());
    }
    let mut result = Vec::new();
    for raw in ids {
        let id = raw.trim();
        if id.len() > 255
            || !id.contains('.')
            || id.split('.').any(|part| {
                part.is_empty() || !part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
            })
        {
            return Err("Enter a valid app bundle identifier".into());
        }
        if !result
            .iter()
            .any(|old: &String| old.eq_ignore_ascii_case(id))
        {
            result.push(id.to_owned());
        }
    }
    Ok(result)
}

impl Settings {
    // A display name is not an identity. If we have a block list and can’t
    // identify the frontmost app, skip the copy entirely.
    fn captures(&self, source: Option<&history::Source>) -> bool {
        self.enabled
            && !self.paused
            && (self.excluded_bundle_ids.is_empty()
                || source
                    .and_then(|s| s.bundle_id.as_deref())
                    .is_some_and(|id| {
                        !id.is_empty()
                            && !self
                                .excluded_bundle_ids
                                .iter()
                                .any(|e| e.eq_ignore_ascii_case(id))
                    }))
    }
}

struct Store {
    dir: PathBuf,
    settings: Settings,
    entries: Vec<Entry>,
    access: mac::Access,
    /// The pasteboard's changeCount last seen — tracked even while off or
    /// paused, so what was copied meanwhile is never read later.
    change_count: isize,
    /// The app Return pastes into (frontmost when the panel opened).
    target: Option<history::Source>,
    /// Dirty tracking for the background persistence thread (no disk I/O under `STORE`).
    history_dirty: bool,
    settings_dirty: bool,
    flush_now: bool,
    save_gen: u64,
    /// Latest `save_gen` the background saver finished attempting.
    flushed_gen: u64,
    /// Latest `save_gen` whose `history.json` / `settings.json` write succeeded.
    history_ok_gen: u64,
    settings_ok_gen: u64,
}

static STORE: Mutex<Option<Store>> = Mutex::new(None);
/// Wakes the pasteboard watcher when capture is enabled/resumed or stopped so
/// the watcher thread stays completely parked (0 wakeups) while off or paused.
static WAKE: Condvar = Condvar::new();
/// Wakes the background persistence thread when `history.json` or `settings.json`
/// becomes dirty (0 wakeups when clean).
static SAVE_WAKE: Condvar = Condvar::new();
/// Wakes callers waiting for a privacy-sensitive save generation to persist.
static SAVE_DONE: Condvar = Condvar::new();

fn with_store<R>(f: impl FnOnce(&mut Store) -> R) -> Result<R, String> {
    let mut g = STORE.lock().unwrap_or_else(|p| p.into_inner());
    g.as_mut()
        .map(f)
        .ok_or_else(|| "clipboard history is unavailable".to_string())
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Run `f` on the main thread (AppKit) and wait for it; direct when already
/// there (sync commands run on the main thread).
fn on_main<T: Send + 'static>(
    app: &AppHandle,
    f: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    if MainThreadMarker::new().is_some() {
        return Some(f());
    }
    let (tx, rx) = std::sync::mpsc::channel();
    app.run_on_main_thread(move || {
        let _ = tx.send(f());
    })
    .ok()?;
    rx.recv().ok()
}

// ---- storage ---------------------------------------------------------------

/// Owner-only, atomic (`create_new` sibling temp + mode `0o600` + `sync_all` + `rename`).
/// Requires the caller's `0700` private directory to already exist.
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    crate::fs_atomic::write_atomic_mode_existing_dir(path, bytes, Some(0o600))
}

fn private_dir(dir: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
}

fn read_json<T: for<'de> Deserialize<'de> + Default>(path: &Path) -> T {
    fs::read(path)
        .ok()
        .and_then(|raw| serde_json::from_slice(&raw).ok())
        .unwrap_or_default()
}

fn image_path(dir: &Path, id: &str, thumb: bool) -> PathBuf {
    dir.join("images").join(if thumb {
        format!("{id}.thumb.png")
    } else {
        format!("{id}.png")
    })
}

/// Mark history and/or settings dirty for background off-lock persistence and
/// return the generation assigned to this request.
/// Regular copies coalesce for [`SAVE_DEBOUNCE`]; privacy-sensitive clears and
/// settings toggles pass `immediate = true` and wait via [`wait_for_save`].
fn schedule_save(s: &mut Store, history: bool, settings: bool, immediate: bool) -> u64 {
    if history {
        s.history_dirty = true;
    }
    if settings {
        s.settings_dirty = true;
    }
    if immediate {
        s.flush_now = true;
    }
    s.save_gen += 1;
    let gen = s.save_gen;
    SAVE_WAKE.notify_one();
    gen
}

fn persist_snapshot(
    dir: &Path,
    entries: Option<&[Entry]>,
    settings: Option<&Settings>,
) -> (bool, bool) {
    let mut history_ok = true;
    let mut settings_ok = true;
    if let Some(entries) = entries {
        if !matches!(
            serde_json::to_vec(entries).map(|raw| write_private(&dir.join("history.json"), &raw)),
            Ok(Ok(()))
        ) {
            history_ok = false;
        }
    }
    if let Some(settings) = settings {
        if !matches!(
            serde_json::to_vec(&settings)
                .map(|raw| write_private(&dir.join("settings.json"), &raw)),
            Ok(Ok(()))
        ) {
            settings_ok = false;
        }
    }
    if !history_ok || !settings_ok {
        eprintln!("clipboard history: could not save"); // never the content
    }
    (history_ok, settings_ok)
}

/// Wait until the background saver has persisted at least `target_gen` (and
/// succeeded on every requested file). Ensures Clear / Disable never
/// acknowledge before deletion is durable on disk.
fn wait_for_save(target_gen: u64, need_history: bool, need_settings: bool) -> Result<(), String> {
    let mut g = STORE.lock().unwrap_or_else(|p| p.into_inner());
    loop {
        let Some(s) = g.as_ref() else {
            return Err("clipboard history is unavailable".to_string());
        };
        if s.flushed_gen >= target_gen {
            let hist_ok = !need_history || s.history_ok_gen >= target_gen;
            let sett_ok = !need_settings || s.settings_ok_gen >= target_gen;
            return if hist_ok && sett_ok {
                Ok(())
            } else {
                Err("could not save clipboard history".to_string())
            };
        }
        g = SAVE_DONE.wait(g).unwrap_or_else(|p| p.into_inner());
    }
}

fn spawn_saver() {
    std::thread::spawn(|| loop {
        let (dir, entries, settings, target_gen) = {
            let mut g = STORE.lock().unwrap_or_else(|p| p.into_inner());
            loop {
                let dirty = g
                    .as_ref()
                    .is_some_and(|s| s.history_dirty || s.settings_dirty);
                if dirty {
                    break;
                }
                g = SAVE_WAKE.wait(g).unwrap_or_else(|p| p.into_inner());
            }
            // Coalesce bursts of copies for SAVE_DEBOUNCE (bounded by SAVE_MAX_WAIT)
            // unless an immediate flush was requested (clear / settings toggle).
            let first_dirty = Instant::now();
            while let Some(s) = g.as_ref() {
                if s.flush_now {
                    break;
                }
                let remaining_max = SAVE_MAX_WAIT.saturating_sub(first_dirty.elapsed());
                if remaining_max.is_zero() {
                    break;
                }
                let gen_before = s.save_gen;
                let wait = SAVE_DEBOUNCE.min(remaining_max);
                let (next_g, timeout) = SAVE_WAKE
                    .wait_timeout(g, wait)
                    .unwrap_or_else(|p| p.into_inner());
                g = next_g;
                if timeout.timed_out()
                    || g.as_ref()
                        .is_none_or(|s| s.flush_now || s.save_gen == gen_before)
                {
                    break;
                }
            }
            let Some(s) = g.as_mut() else { continue };
            let dir = s.dir.clone();
            let entries = s.history_dirty.then(|| s.entries.clone());
            let settings = s.settings_dirty.then(|| s.settings.clone());
            let target_gen = s.save_gen;
            s.history_dirty = false;
            s.settings_dirty = false;
            s.flush_now = false;
            (dir, entries, settings, target_gen)
        };
        // Serialize and write completely off-lock.
        let (hist_ok, sett_ok) = persist_snapshot(&dir, entries.as_deref(), settings.as_ref());
        {
            let mut g = STORE.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(s) = g.as_mut() {
                s.flushed_gen = s.flushed_gen.max(target_gen);
                if entries.is_some() && hist_ok {
                    s.history_ok_gen = s.history_ok_gen.max(target_gen);
                }
                if settings.is_some() && sett_ok {
                    s.settings_ok_gen = s.settings_ok_gen.max(target_gen);
                }
            }
            SAVE_DONE.notify_all();
        }
    });
}

fn forget_images(dir: &Path, gone: &[Entry]) {
    let live_ids: std::collections::HashSet<String> = {
        let g = STORE.lock().unwrap_or_else(|p| p.into_inner());
        g.as_ref()
            .filter(|s| s.dir == dir)
            .map(|s| {
                s.entries
                    .iter()
                    .filter(|e| e.kind == Kind::Image)
                    .map(|e| e.id.clone())
                    .collect()
            })
            .unwrap_or_default()
    };
    for e in gone
        .iter()
        .filter(|e| e.kind == Kind::Image && !live_ids.contains(&e.id))
    {
        let _ = fs::remove_file(image_path(dir, &e.id, false));
        let _ = fs::remove_file(image_path(dir, &e.id, true));
    }
}

/// `sips` (always on macOS) converts/shrinks images to PNG; outputs 0600.
fn sips_png(src: &Path, dst: &Path, max_px: Option<u32>) -> bool {
    if src.to_string_lossy().starts_with('-') || dst.to_string_lossy().starts_with('-') {
        return false;
    }
    let mut cmd = Command::new("/usr/bin/sips");
    cmd.args(["-s", "format", "png"]);
    if let Some(px) = max_px {
        cmd.args(["-Z", &px.to_string()]);
    }
    let ok = cmd
        .arg(src)
        .arg("--out")
        .arg(dst)
        .stdin(std::process::Stdio::null())
        .output()
        .is_ok_and(|o| o.status.success());
    ok && fs::set_permissions(dst, fs::Permissions::from_mode(0o600)).is_ok()
}

pub fn init(app: &AppHandle) {
    let Ok(dir) = app.app_data_dir().map(|d| d.join("clipboard")) else {
        eprintln!("clipboard history unavailable: no app data dir");
        return;
    };
    if private_dir(&dir.join("images"))
        .and_then(|_| private_dir(&dir))
        .is_err()
    {
        eprintln!("clipboard history unavailable: cannot create its folder");
        return;
    }
    let settings: Settings = read_json(&dir.join("settings.json"));
    let mut entries: Vec<Entry> = if settings.enabled {
        read_json(&dir.join("history.json"))
    } else {
        Vec::new()
    };
    forget_images(&dir, &history::prune(&mut entries, now_ms()));
    let change_count = NSPasteboard::generalPasteboard().changeCount(); // setup runs on main
    *STORE.lock().unwrap_or_else(|p| p.into_inner()) = Some(Store {
        dir,
        settings,
        entries,
        access: mac::Access::Allowed,
        change_count,
        target: None,
        history_dirty: false,
        settings_dirty: false,
        flush_now: false,
        save_gen: 0,
        flushed_gen: 0,
        history_ok_gen: 0,
        settings_ok_gen: 0,
    });
    spawn_saver();
    let app = app.clone();
    std::thread::spawn(move || loop {
        {
            let mut g = STORE.lock().unwrap_or_else(|p| p.into_inner());
            while !g
                .as_ref()
                .is_some_and(|s| s.settings.enabled && !s.settings.paused)
            {
                // Park with zero wakeups while clipboard capture is off or paused.
                g = WAKE.wait(g).unwrap_or_else(|p| p.into_inner());
            }
            let _ = WAKE.wait_timeout(g, POLL);
        }
        poll_once(&app);
    });
}

// ---- capture ---------------------------------------------------------------

fn poll_once(app: &AppHandle) {
    let Ok((capture, last)) =
        with_store(|s| (s.settings.enabled && !s.settings.paused, s.change_count))
    else {
        return;
    };
    if !capture {
        return;
    }
    let tick = on_main(app, move || {
        let pb = NSPasteboard::generalPasteboard();
        let (count, access) = (pb.changeCount(), mac::access(&pb));
        let read = (capture && count != last && access == mac::Access::Allowed)
            .then(|| mac::frontmost())
            .filter(|source| with_store(|s| s.settings.captures(source.as_ref())).unwrap_or(false))
            .map(|source| (mac::read(&pb), source));
        (count, access, read)
    });
    let Some((count, access, read)) = tick else {
        return;
    };
    let _ = with_store(|s| {
        s.change_count = count;
        s.access = access;
    });
    if let Some((snap, source)) = read {
        if capture_snapshot(snap, source).unwrap_or(false) {
            let _ = app.emit_to(LABEL, "otto://clipboard-changed", ());
        }
    }
}

/// Turn one read into an entry (storing a new image's files) and record it.
fn capture_snapshot(snap: mac::Snapshot, source: Option<history::Source>) -> Result<bool, String> {
    let Some(dir) = with_store(|s| s.settings.captures(source.as_ref()).then(|| s.dir.clone()))?
    else {
        return Ok(false);
    };
    let now = now_ms();
    let base = |kind: Kind, id: String, text: String, size: u64| Entry {
        id,
        kind,
        text,
        width: 0,
        height: 0,
        size,
        source: source.clone(),
        first_ms: now,
        last_ms: now,
        count: 1,
        pinned: false,
    };
    let mut created_image_files = false;
    let entry = if !snap.files.is_empty() {
        let text = snap.files.join("\n");
        base(
            Kind::File,
            history::content_id(Kind::File, text.as_bytes()),
            text.clone(),
            text.len() as u64,
        )
    } else if let Some(text) = snap.text {
        let kind = history::text_kind(&text);
        base(
            kind,
            history::content_id(kind, text.as_bytes()),
            text.clone(),
            text.len() as u64,
        )
    } else if let Some(img) = snap.image {
        let id = history::content_id(Kind::Image, &img.bytes);
        let (full, thumb) = (image_path(&dir, &id, false), image_path(&dir, &id, true));
        if !full.exists() {
            let stored = if img.png {
                write_private(&full, &img.bytes).is_ok()
            } else {
                let tiff = full.with_extension("tiff");
                let ok = write_private(&tiff, &img.bytes).is_ok() && sips_png(&tiff, &full, None);
                let _ = fs::remove_file(&tiff);
                ok
            };
            if !stored || !sips_png(&full, &thumb, Some(160)) {
                let _ = fs::remove_file(&full);
                return Ok(false);
            }
            created_image_files = true;
        }
        let size = fs::metadata(&full).map(|m| m.len()).unwrap_or(0);
        Entry {
            width: img.width,
            height: img.height,
            ..base(Kind::Image, id, String::new(), size)
        }
    } else {
        return Ok(false); // skipped by policy, or nothing we record
    };
    let rejected_entry = created_image_files.then(|| entry.clone());
    let (dir_for_forget, gone, recorded) = with_store(|s| {
        // Re-check active capture under the store lock so a concurrent
        // disable/pause never lets an in-flight snapshot slip into history.
        if !s.settings.captures(source.as_ref()) {
            return (s.dir.clone(), Vec::new(), false);
        }
        history::record(&mut s.entries, entry);
        let gone = history::prune(&mut s.entries, now);
        schedule_save(s, true, false, false);
        (s.dir.clone(), gone, true)
    })?;
    if !recorded {
        if let Some(discarded) = rejected_entry {
            forget_images(&dir_for_forget, &[discarded]);
        }
        return Ok(false);
    }
    if !gone.is_empty() {
        forget_images(&dir_for_forget, &gone);
    }
    Ok(true)
}

// ---- the panel -------------------------------------------------------------

fn build(app: &AppHandle) -> crate::native::Result<crate::native::WebviewWindow> {
    if let Some(w) = app.get_webview_window(LABEL) {
        return Ok(w);
    }
    let win =
        WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("index.html#/clipboard".into()))
            .title("Clipboard History")
            .inner_size(PANEL_W, PANEL_H)
            .panel()
            .transparent(true)
            .visible(false)
            .accept_first_mouse(true)
            .initialization_script(format!("window.__OTTO_WIN__='{LABEL}';"))
            .build()?;
    Ok(win)
}

/// Centred on the screen under the cursor, in its upper third.
fn place(app: &AppHandle, win: &crate::native::WebviewWindow) {
    let Some(m) = app.monitor_under_cursor() else {
        return;
    };
    let (s, wa) = (m.scale_factor(), m.work_area());
    let (x, y) = (wa.position.x as f64 / s, wa.position.y as f64 / s);
    let (w, h) = (wa.size.width as f64 / s, wa.size.height as f64 / s);
    let _ = win.set_position(LogicalPosition::new(
        x + (w - PANEL_W) / 2.0,
        y + (h - PANEL_H) / 3.0,
    ));
}

pub fn show(app: &AppHandle) {
    let Ok(win) = build(app) else { return };
    crate::bar::hide(app);
    crate::tray::hide_popover(app);
    place(app, &win);
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        // Non-activating: the app in front stays in front, so Return can
        // paste straight back into it.
        let target = mac::frontmost();
        let _ = with_store(|s| s.target = target);
        crate::panel::show_without_activation(&win);
        let _ = handle.emit_to(LABEL, "otto://clipboard-shown", ());
    });
}

pub fn hide(app: &AppHandle) {
    if let Some(win) = app.get_webview_window(LABEL) {
        let _ = win.hide();
    }
}

pub fn toggle(app: &AppHandle) {
    match app
        .get_webview_window(LABEL)
        .and_then(|w| w.is_visible().ok())
    {
        Some(true) => hide(app),
        _ => show(app),
    }
}

/// Lost key status (a click elsewhere): dismiss, deferred like the tray's.
pub fn on_blur(app: &AppHandle) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || hide(&handle));
}

// ---- commands: status + settings (any Otto window; no content) -------------

#[derive(Serialize)]
pub struct Status {
    enabled: bool,
    paused: bool,
    excluded_bundle_ids: Vec<String>,
    access: mac::Access,
    /// Accessibility granted (Return pastes; else it copies only).
    accessibility: bool,
    count: usize,
    target: Option<String>,
}

fn status() -> Result<Status, String> {
    let accessibility = mac::accessibility(false);
    with_store(|s| Status {
        enabled: s.settings.enabled,
        paused: s.settings.paused,
        excluded_bundle_ids: s.settings.excluded_bundle_ids.clone(),
        access: s.access,
        accessibility,
        count: s.entries.len(),
        target: s.target.as_ref().map(|t| t.name.clone()),
    })
}

fn take_entries_for_clear(s: &mut Store) -> (PathBuf, Vec<Entry>) {
    (s.dir.clone(), std::mem::take(&mut s.entries))
}

pub fn clipboard_status() -> Result<Status, String> {
    status()
}

fn apply_settings_update(
    s: &mut Store,
    enabled: Option<bool>,
    paused: Option<bool>,
    pb_snapshot: Option<(isize, mac::Access)>,
) -> (u64, Option<(PathBuf, Vec<Entry>)>) {
    let was_active = s.settings.enabled && !s.settings.paused;
    let mut cleared_files = None;
    if let Some(on) = enabled {
        s.settings.enabled = on;
        s.settings.paused = false;
        if !on {
            cleared_files = Some(take_entries_for_clear(s));
        }
    }
    if let Some(p) = paused {
        s.settings.paused = p;
    }
    let now_active = s.settings.enabled && !s.settings.paused;
    if !was_active && now_active {
        // Apply the pre-snapshotted changeCount atomically with activating
        // capture so poll_once never observes capture==true with a stale count.
        if let Some((count, access)) = pb_snapshot {
            s.change_count = count;
            s.access = access;
        }
    }
    let cleared = cleared_files.is_some();
    let save_gen = schedule_save(s, cleared, true, true);
    (save_gen, cleared_files)
}

/// Turn capture on/off (off deletes the history) or pause/resume it.
pub async fn clipboard_set(
    app: AppHandle,
    enabled: Option<bool>,
    paused: Option<bool>,
    excluded_bundle_ids: Option<Vec<String>>,
) -> Result<Status, String> {
    let exclusions = excluded_bundle_ids.map(normalized_exclusions).transpose()?;
    // Snapshot the pasteboard changeCount BEFORE enabling/resuming capture so
    // anything copied while disabled or paused is never retroactively captured.
    let pb_snapshot = if enabled == Some(true) || paused == Some(false) {
        on_main(&app, || {
            let pb = NSPasteboard::generalPasteboard();
            (pb.changeCount(), mac::access(&pb))
        })
    } else {
        None
    };
    let (save_gen, cleared_files) = with_store(|s| {
        if let Some(ids) = exclusions {
            s.settings.excluded_bundle_ids = ids;
        }
        apply_settings_update(s, enabled, paused, pb_snapshot)
    })?;
    let cleared = cleared_files.is_some();
    tokio::task::spawn_blocking(move || {
        if let Some((dir, gone)) = cleared_files {
            forget_images(&dir, &gone);
        }
        wait_for_save(save_gen, cleared, true)
    })
    .await
    .map_err(|e| e.to_string())??;
    WAKE.notify_all();
    status()
}

pub async fn clipboard_clear() -> Result<Status, String> {
    let ((dir, gone), save_gen) = with_store(|s| {
        let files = take_entries_for_clear(s);
        let gen = schedule_save(s, true, false, true);
        (files, gen)
    })?;
    tokio::task::spawn_blocking(move || {
        forget_images(&dir, &gone);
        wait_for_save(save_gen, true, false)
    })
    .await
    .map_err(|e| e.to_string())??;
    status()
}

/// The System Settings pane a permission lives in (fixed URLs only).
pub fn clipboard_open_settings(pane: String) -> Result<(), String> {
    let anchor = match pane.as_str() {
        "accessibility" => {
            mac::accessibility(true); // lists Otto in the pane
            "Privacy_Accessibility"
        }
        "paste" => "Privacy_Pasteboard",
        _ => return Err("unknown settings pane".into()),
    };
    let mut child = Command::new("/usr/bin/open")
        .arg(format!(
            "x-apple.systempreferences:com.apple.preference.security?{anchor}"
        ))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    tokio::task::spawn_blocking(move || {
        let _ = child.wait();
    });
    Ok(())
}

pub fn clipboard_hide(app: AppHandle) {
    hide(&app);
}

// ---- commands: content (the panel window only) -----------------------------

fn panel_only(webview: &crate::native::Webview) -> Result<(), String> {
    if webview.label() == LABEL {
        Ok(())
    } else {
        Err("clipboard history is readable only in its own panel".into())
    }
}

fn find(id: &str) -> Result<(Entry, PathBuf), String> {
    with_store(|s| {
        s.entries
            .iter()
            .find(|e| e.id == id)
            .cloned()
            .map(|e| (e, s.dir.clone()))
    })?
    .ok_or_else(|| "that entry is gone".to_string())
}

/// Newest first, filtered; each row's text cut to its first characters.
pub fn clipboard_list(
    webview: crate::native::Webview,
    query: String,
    kind: Option<Kind>,
) -> Result<Vec<Entry>, String> {
    panel_only(&webview)?;
    let query_lower = query.trim().to_lowercase();
    with_store(|s| {
        s.entries
            .iter()
            .filter(|e| history::matches_normalized(e, &query_lower, kind))
            .map(|e| Entry {
                id: e.id.clone(),
                kind: e.kind,
                text: e.text.chars().take(ROW_TEXT).collect(),
                width: e.width,
                height: e.height,
                size: e.size,
                source: e.source.clone(),
                first_ms: e.first_ms,
                last_ms: e.last_ms,
                count: e.count,
                pinned: e.pinned,
            })
            .collect()
    })
}

pub fn clipboard_text(webview: crate::native::Webview, id: String) -> Result<String, String> {
    panel_only(&webview)?;
    Ok(find(&id)?.0.text)
}

pub async fn clipboard_image(
    webview: crate::native::Webview,
    id: String,
    thumb: bool,
) -> Result<crate::native::Binary, String> {
    panel_only(&webview)?;
    let (e, dir) = find(&id)?;
    let path = image_path(&dir, &e.id, thumb);
    tokio::task::spawn_blocking(move || fs::read(path))
        .await
        .map_err(|e| e.to_string())?
        .map(crate::native::Binary::new)
        .map_err(|e| e.to_string())
}

/// A source app's icon as a 64 px PNG, cached in `icons/`.
pub async fn clipboard_icon(
    app: AppHandle,
    webview: crate::native::Webview,
    bundle_id: String,
) -> Result<crate::native::Binary, String> {
    panel_only(&webview)?;
    if bundle_id.is_empty()
        || !bundle_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return Err("bad bundle id".into());
    }
    let icons = with_store(|s| s.dir.join("icons"))?;
    let png = icons.join(format!("{bundle_id}.png"));
    let png_exists = {
        let png_check = png.clone();
        tokio::task::spawn_blocking(move || png_check.exists())
            .await
            .map_err(|e| e.to_string())?
    };
    if !png_exists {
        let id = bundle_id.clone();
        let tiff = on_main(&app, move || mac::app_icon_tiff(&id))
            .flatten()
            .ok_or("no icon")?;
        let tmp = icons.join(format!("{bundle_id}.tiff"));
        let png_out = png.clone();
        let ok = tokio::task::spawn_blocking(move || {
            let ok = private_dir(&icons).is_ok()
                && write_private(&tmp, &tiff).is_ok()
                && sips_png(&tmp, &png_out, Some(64));
            let _ = fs::remove_file(&tmp);
            ok
        })
        .await
        .map_err(|e| e.to_string())?;
        if !ok {
            return Err("no icon".into());
        }
    }
    tokio::task::spawn_blocking(move || fs::read(&png))
        .await
        .map_err(|e| e.to_string())?
        .map(crate::native::Binary::new)
        .map_err(|e| e.to_string())
}

/// Put an entry on the clipboard; with `paste`, also hide the panel and send
/// ⌘V to the app in front. Resolves whether it pasted (false = copied only:
/// no Accessibility permission, or a plain copy was asked for).
pub async fn clipboard_paste(
    app: AppHandle,
    webview: crate::native::Webview,
    id: String,
    paste: bool,
) -> Result<bool, String> {
    panel_only(&webview)?;
    let (e, dir) = find(&id)?;
    let png = if e.kind == Kind::Image {
        let path = image_path(&dir, &e.id, false);
        tokio::task::spawn_blocking(move || fs::read(path).ok())
            .await
            .ok()
            .flatten()
    } else {
        None
    };
    let plan = if paste {
        history::paste_plan(mac::accessibility(false))
    } else {
        PastePlan::CopyOnly
    };
    let written = on_main(&app, move || {
        mac::write(&NSPasteboard::generalPasteboard(), &e, png.as_deref())
    });
    if written != Some(true) {
        return Err("macOS refused the clipboard write".into());
    }
    if plan == PastePlan::CopyOnly {
        return Ok(false);
    }
    let expected_target = with_store(|s| s.target.clone())?;
    let current_before_hide = on_main(&app, mac::frontmost).flatten();
    if !history::target_matches(expected_target.as_ref(), current_before_hide.as_ref()) {
        hide(&app);
        return Ok(false);
    }
    hide(&app);
    let app_handle = app.clone();
    std::thread::spawn(move || {
        // Let the panel order out so the target window is key again, then
        // re-verify the frontmost app still matches the promised destination
        // before dispatching ⌘V (UX #138).
        std::thread::sleep(Duration::from_millis(150));
        let current = on_main(&app_handle, mac::frontmost).flatten();
        if history::target_matches(expected_target.as_ref(), current.as_ref()) {
            mac::send_cmd_v();
        }
    });
    Ok(true)
}

pub fn clipboard_pin(
    webview: crate::native::Webview,
    id: String,
    pinned: bool,
) -> Result<(), String> {
    panel_only(&webview)?;
    with_store(|s| {
        if let Some(e) = s.entries.iter_mut().find(|e| e.id == id) {
            e.pinned = pinned;
        }
        schedule_save(s, true, false, false);
    })
}

pub fn clipboard_delete(webview: crate::native::Webview, id: String) -> Result<(), String> {
    panel_only(&webview)?;
    let (dir, gone) = with_store(|s| {
        let (gone, keep): (Vec<Entry>, Vec<Entry>) = std::mem::take(&mut s.entries)
            .into_iter()
            .partition(|e| e.id == id);
        s.entries = keep;
        schedule_save(s, true, false, false);
        (s.dir.clone(), gone)
    })?;
    if !gone.is_empty() {
        forget_images(&dir, &gone);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_STORE_LOCK: Mutex<()> = Mutex::new(());

    fn init_test_store(dir: &Path, settings: Settings, change_count: isize) {
        let mut g = STORE.lock().unwrap_or_else(|p| p.into_inner());
        *g = Some(Store {
            dir: dir.to_path_buf(),
            settings,
            entries: Vec::new(),
            access: mac::Access::Allowed,
            change_count,
            target: None,
            history_dirty: false,
            settings_dirty: false,
            flush_now: false,
            save_gen: 0,
            flushed_gen: 0,
            history_ok_gen: 0,
            settings_ok_gen: 0,
        });
    }

    #[test]
    fn private_files_and_folders_are_owner_only() {
        let dir = std::env::temp_dir().join(format!("otto-clip-{}", std::process::id()));
        private_dir(&dir).unwrap();
        let f = dir.join("history.json");
        write_private(&f, b"[]").unwrap();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&f), 0o600);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_panel_has_only_clipboard_commands_and_local_event_listeners() {
        use crate::native::bridge::permits;
        assert!(permits(LABEL, "clipboard_list"));
        for command in [
            "window_close",
            "daemon_restart",
            "view_zoom",
            "plugin:opener|open_url",
            "plugin:notification|notify",
            "open_room_window",
        ] {
            assert!(!permits(LABEL, command));
        }
    }

    #[test]
    fn excluded_sources_never_reach_history_or_image_storage() {
        let _test_guard = TEST_STORE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let dir = std::env::temp_dir().join(format!(
            "otto-clip-exclusions-{}-{}",
            std::process::id(),
            now_ms()
        ));
        private_dir(&dir).unwrap();
        private_dir(&dir.join("images")).unwrap();
        let settings: Settings =
            serde_json::from_str(r#"{"enabled":true,"paused":false}"#).unwrap();
        assert!(settings.captures(None));
        let mut settings = settings;
        assert!(normalized_exclusions(vec!["bad id".into()]).is_err());
        settings.excluded_bundle_ids = normalized_exclusions(vec![
            " com.example.Editor ".into(),
            "com.example.editor".into(),
        ])
        .unwrap();
        assert_eq!(settings.excluded_bundle_ids.len(), 1);
        assert!(!settings.captures(None));
        let source = |id: &str| history::Source {
            name: "Editor".into(),
            bundle_id: Some(id.to_string()),
        };
        assert!(settings.captures(Some(&source("com.example.other"))));
        init_test_store(&dir, settings, 1);
        let excluded = source("COM.EXAMPLE.editor");
        assert!(!capture_snapshot(
            mac::Snapshot {
                text: Some("private".into()),
                ..Default::default()
            },
            Some(excluded.clone())
        )
        .unwrap());
        assert!(!capture_snapshot(
            mac::Snapshot {
                image: Some(mac::Image {
                    bytes: vec![1, 2],
                    width: 1,
                    height: 1,
                    png: true
                }),
                ..Default::default()
            },
            Some(excluded)
        )
        .unwrap());
        assert_eq!(fs::read_dir(dir.join("images")).unwrap().count(), 0);
        assert!(with_store(|s| s.entries.is_empty() && !s.history_dirty).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn wait_for_save_blocks_until_generation_persists_and_surfaces_errors() {
        let _test_guard = TEST_STORE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let dir = std::env::temp_dir().join(format!("otto-clip-dur-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        private_dir(&dir).unwrap();
        // Seed pre-existing history and enabled settings on disk.
        write_private(&dir.join("history.json"), br#"[{"id":"old"}]"#).unwrap();
        write_private(
            &dir.join("settings.json"),
            br#"{"enabled":true,"paused":false}"#,
        )
        .unwrap();

        {
            let mut g = STORE.lock().unwrap_or_else(|p| p.into_inner());
            *g = Some(Store {
                dir: dir.clone(),
                settings: Settings::default(),
                entries: Vec::new(),
                access: mac::Access::Allowed,
                change_count: 0,
                target: None,
                history_dirty: false,
                settings_dirty: false,
                flush_now: false,
                save_gen: 0,
                flushed_gen: 0,
                history_ok_gen: 0,
                settings_ok_gen: 0,
            });
        }
        spawn_saver();

        let save_gen = with_store(|s| schedule_save(s, true, true, true)).unwrap();
        wait_for_save(save_gen, true, true).unwrap();

        let saved_history: Vec<Entry> = read_json(&dir.join("history.json"));
        let saved_settings: Settings = read_json(&dir.join("settings.json"));
        assert!(saved_history.is_empty(), "cleared history must be on disk");
        assert!(!saved_settings.enabled, "disabled setting must be on disk");

        // Pointing at a non-existent dir causes persistence to fail and wait_for_save to Err.
        let bad_gen = with_store(|s| {
            s.dir = dir.join("missing/nested/dir");
            schedule_save(s, true, false, true)
        })
        .unwrap();
        assert!(
            wait_for_save(bad_gen, true, false).is_err(),
            "failed persistence must not acknowledge success"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resume_updates_change_count_atomically_and_guards_mid_flight_capture_and_images() {
        let _test_guard = TEST_STORE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let dir = std::env::temp_dir().join(format!("otto-clip-race-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        private_dir(&dir.join("images")).unwrap();

        // (a) Pause -> copy secret (changeCount advances 1 -> 5) -> resume updates
        // change_count atomically inside the same lock acquisition.
        init_test_store(
            &dir,
            Settings {
                enabled: true,
                paused: true,
                ..Settings::default()
            },
            1,
        );
        with_store(|s| {
            apply_settings_update(s, None, Some(false), Some((5, mac::Access::Allowed)));
            assert!(s.settings.enabled && !s.settings.paused);
            assert_eq!(s.change_count, 5);
        })
        .unwrap();

        // (b) capture_snapshot drops results when capture is paused/disabled mid-flight.
        with_store(|s| {
            s.settings.paused = true;
        })
        .unwrap();
        let snap = mac::Snapshot {
            text: Some("secret-copied-while-paused".into()),
            files: Vec::new(),
            image: None,
        };
        assert!(!capture_snapshot(snap, None).unwrap());
        assert!(with_store(|s| s.entries.is_empty()).unwrap());

        // (c) forget_images spares image files whose content-addressed id is live in STORE.
        let img_entry = Entry {
            id: "deadbeef".into(),
            kind: Kind::Image,
            text: String::new(),
            width: 1,
            height: 1,
            size: 4,
            source: None,
            first_ms: 0,
            last_ms: 0,
            count: 1,
            pinned: false,
        };
        let full = image_path(&dir, "deadbeef", false);
        let thumb = image_path(&dir, "deadbeef", true);
        write_private(&full, b"png").unwrap();
        write_private(&thumb, b"png").unwrap();
        with_store(|s| {
            s.entries.push(img_entry.clone());
        })
        .unwrap();
        forget_images(&dir, std::slice::from_ref(&img_entry));
        assert!(full.exists() && thumb.exists(), "live image must be spared");

        // Once removed from STORE, forget_images unlinks both files.
        with_store(|s| {
            s.entries.clear();
        })
        .unwrap();
        forget_images(&dir, &[img_entry]);
        assert!(!full.exists() && !thumb.exists());

        let _ = fs::remove_dir_all(&dir);
    }
}
