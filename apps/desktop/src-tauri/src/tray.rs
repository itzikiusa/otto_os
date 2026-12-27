//! Menu-bar (tray) item + its popover.
//!
//! The status item shows Otto's paired O glyph in four states:
//!   * idle      — template glyph (tinted by macOS for light/dark menu bars);
//!   * running   — template glyph + a dot (work is running);
//!   * needs you — amber glyph + dot (an approval or question is waiting);
//!   * controlled — red glyph + an open ring (another Mac controls this one).
//!     It wins over the others, and either click opens the menu with Stop on top.
//!
//! The Rust side holds no bearer token, so it can't ask the daemon itself: the
//! primary app window reports live counts through `tray_set_status` (driving
//! the glyph and tooltip without booting a hidden popover WebView). The
//! popover page (`#/tray`) builds lazily on first click and disconnects its
//! socket/pollers while hidden.
//!
//! Left click toggles a 360×520 popover anchored under the icon — a
//! non-activating panel (panel.rs) with native popover vibrancy that hides
//! when it loses key status. Right click opens a small native menu (Open
//! Otto / Ask Otto / Keep Awake ▸ / Settings / Quit) whose ids main.rs
//! handles; while keep awake is on, its time left is the item's title.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::native::{AppHandle, LogicalPosition, WebviewUrl, WebviewWindowBuilder};
use muda::{CheckMenuItem, Menu, PredefinedMenuItem, Submenu};
use serde::Serialize;
use tray_icon::{Icon, TrayIcon};
use tray_icon::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

pub const TRAY_ID: &str = "otto";
pub const POPOVER_LABEL: &str = "otto-tray";
const POPOVER_W: f64 = 360.0;
const POPOVER_H: f64 = 520.0;
/// Gap between the menu bar and the popover's top edge.
const POPOVER_GAP: f64 = 6.0;
/// A click on the icon while the popover is open first resigns the popover's
/// key status (which hides it), then delivers the click — without this guard
/// that click would immediately reopen it.
const REOPEN_GUARD_MS: u64 = 300;

/// Tray menu ids (handled in main.rs `on_menu_event`).
pub const MENU_OPEN: &str = "tray-open";
pub const MENU_ASK: &str = "tray-ask";
pub const MENU_SETTINGS: &str = "tray-settings";
pub const MENU_RESTART_DAEMON: &str = "tray-restart-daemon";
pub const MENU_STOP_CONTROL: &str = "tray-stop-control";
pub const MENU_AWAKE_ON_POWER: &str = "tray-awake-on-power";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Glyph {
    Idle,
    Running,
    NeedsYou,
    Controlled,
}

impl Glyph {
    fn from_counts(running: u32, needs_you: u32) -> Self {
        if needs_you > 0 {
            Glyph::NeedsYou
        } else if running > 0 {
            Glyph::Running
        } else {
            Glyph::Idle
        }
    }
}

struct TrayState {
    glyph: Option<Glyph>,
    tooltip: Option<String>,
}

static CURRENT: Mutex<TrayState> = Mutex::new(TrayState {
    glyph: None,
    tooltip: None,
});
/// Running, needs you: what the glyph goes back to when nobody controls this Mac.
static COUNTS: Mutex<(u32, u32)> = Mutex::new((0, 0));
static LAST_BLUR_HIDE_MS: AtomicU64 = AtomicU64::new(0);

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

// ---- glyph rasterizer ----------------------------------------------------
//
// 36×36 RGBA = an 18pt status-bar icon at @2x (tray-icon sizes the NSImage to
// 18pt tall). The paired O and optional status dot are 4×4 supersampled.

const ICON_PX: u32 = 36;
/// Amber for "needs you" — visible on both light and dark menu bars (a
/// non-template image is drawn as-is, so it can't use the system tint).
const AMBER: [u8; 3] = [0xBB, 0x79, 0x00];
/// Red for "controlled", drawn as-is for the same reason.
const RED: [u8; 3] = [0xE0, 0x35, 0x2B];

fn coverage(px: u32, py: u32, inside: impl Fn(f64, f64) -> bool) -> f64 {
    const N: u32 = 4;
    let mut hits = 0;
    for sy in 0..N {
        for sx in 0..N {
            let x = px as f64 + (sx as f64 + 0.5) / N as f64;
            let y = py as f64 + (sy as f64 + 0.5) / N as f64;
            if inside(x, y) {
                hits += 1;
            }
        }
    }
    hits as f64 / (N * N) as f64
}

/// Render one glyph state. Template variants are black-on-transparent (macOS
/// recolours them); needs-you is amber, controlled is red, both drawn as-is.
pub fn render(glyph: Glyph) -> Vec<u8> {
    // Undo the -18° shear of ui/public/favicon.svg. Each O is a 5.5-wide
    // stroke around a capsule of radius 6.5 with a 9-unit straight section.
    let shear = 18.0_f64.to_radians().tan();
    let mark = |x: f64, y: f64| {
        let y = (y - 18.0) / 0.84;
        let x = (x - 18.0) / 0.84 + shear * y;
        let capsule = |dx: f64, dy: f64| {
            let d2 = dx * dx + (dy.abs() - 4.5).max(0.0).powi(2);
            (3.75 * 3.75..=9.25 * 9.25).contains(&d2)
        };
        capsule(x + 6.5, y - 3.0) || capsule(x - 6.5, y + 3.0)
    };
    // The lower-right corner leaves the upper loop fully readable.
    let (dot_x, dot_y, dot_r) = (30.5_f64, 30.5_f64, 4.5_f64);
    // Open in the middle while controlled: the state does not depend on colour.
    let hole = if glyph == Glyph::Controlled { 2.0 } else { 0.0 };
    let dot = move |x: f64, y: f64| {
        let d2 = (x - dot_x).powi(2) + (y - dot_y).powi(2);
        (hole * hole..=dot_r * dot_r).contains(&d2)
    };
    // A thin transparent ring separates the status dot from the glyph.
    let ring = move |x: f64, y: f64| {
        (x - dot_x).powi(2) + (y - dot_y).powi(2) <= (dot_r + 1.5) * (dot_r + 1.5)
    };
    let with_dot = glyph != Glyph::Idle;
    let rgb = match glyph {
        Glyph::NeedsYou => AMBER,
        Glyph::Controlled => RED,
        Glyph::Idle | Glyph::Running => [0, 0, 0],
    };
    let mut buf = Vec::with_capacity((ICON_PX * ICON_PX * 4) as usize);
    for py in 0..ICON_PX {
        for px in 0..ICON_PX {
            let mut a = coverage(px, py, mark);
            if with_dot {
                let knock = coverage(px, py, ring);
                a *= 1.0 - knock;
                a = a.max(coverage(px, py, dot));
            }
            buf.extend_from_slice(&[rgb[0], rgb[1], rgb[2], (a * 255.0).round() as u8]);
        }
    }
    buf
}

fn cached_rgba(glyph: Glyph) -> &'static [u8] {
    static IDLE: OnceLock<Vec<u8>> = OnceLock::new();
    static RUNNING: OnceLock<Vec<u8>> = OnceLock::new();
    static NEEDS_YOU: OnceLock<Vec<u8>> = OnceLock::new();
    static CONTROLLED: OnceLock<Vec<u8>> = OnceLock::new();
    let slot = match glyph {
        Glyph::Idle => &IDLE,
        Glyph::Running => &RUNNING,
        Glyph::NeedsYou => &NEEDS_YOU,
        Glyph::Controlled => &CONTROLLED,
    };
    slot.get_or_init(|| render(glyph)).as_slice()
}

fn icon(glyph: Glyph) -> Icon {
    Icon::from_rgba(cached_rgba(glyph).to_vec(), ICON_PX, ICON_PX)
        .expect("constant icon dimensions")
}

// ---- tray item -----------------------------------------------------------

pub fn init(app: &AppHandle) {
    if let Err(e) = build_tray(app) {
        eprintln!("menu-bar item unavailable: {e}");
    }
}

/// The right-click menu. Rebuilt when keep awake turns on or off (its
/// submenu's label and Turn Off item follow the state), and when another Mac
/// starts or stops controlling this one.
fn menu() -> muda::Result<Menu> {
    let awake = crate::keep_awake::state().active;
    let item = |id: &str, text: &str| crate::menu_item(id, text, true, None::<&str>);
    let keep_awake = Submenu::with_items(
        if awake {
            "Keep Awake — On"
        } else {
            "Keep Awake"
        },
        true,
        &[
            &item("keep-awake-15", "For 15 Minutes")?,
            &item("keep-awake-60", "For 1 Hour")?,
            &item("keep-awake-120", "For 2 Hours")?,
            &item(crate::keep_awake::MENU_CUSTOM, "For a Custom Time…")?,
            &item("keep-awake-on", "Indefinitely")?,
            &PredefinedMenuItem::separator(),
            &CheckMenuItem::with_id(
                MENU_AWAKE_ON_POWER,
                "Always While on Power",
                true,
                crate::screen::awake::on(),
                None,
            ),
            &PredefinedMenuItem::separator(),
            &crate::menu_item("keep-awake-off", "Turn Off", awake, None::<&str>)?,
        ],
    )?;
    let menu = Menu::with_items(&[
        &crate::menu_item(MENU_OPEN, "Open Otto", true, None::<&str>)?,
        &crate::menu_item(MENU_ASK, "Ask Otto…", true, None::<&str>)?,
        &PredefinedMenuItem::separator(),
        &keep_awake,
        &PredefinedMenuItem::separator(),
        &crate::menu_item(MENU_SETTINGS, "Settings…", true, None::<&str>)?,
        &crate::menu_item(MENU_RESTART_DAEMON, "Restart Daemon", true, None::<&str>)?,
        &PredefinedMenuItem::separator(),
        // Same id as the app menu's Quit: main.rs runs the snapshot-then-
        // exit path for it.
        &crate::menu_item("quit", "Quit Otto", true, None::<&str>)?,
    ])?;
    if let Some(name) = crate::screen::controller() {
        let line = menu_text(&controlled_by(&name));
        menu.insert_items(
            &[
                &crate::menu_item("tray-controlled-by", &line, false, None::<&str>)?,
                &item(MENU_STOP_CONTROL, "Stop")?,
                &PredefinedMenuItem::separator(),
            ],
            0,
        )?;
    }
    Ok(menu)
}

fn controlled_by(name: &str) -> String {
    format!("Controlled by {name}")
}

/// A menu takes one & as the mark of a shortcut letter.
fn menu_text(text: &str) -> String {
    text.replace('&', "&&")
}

/// Another Mac started or stopped controlling this one, or "Always While on
/// Power" changed.
pub fn show_controlled(app: &AppHandle) {
    let _ = app.run_on_main_thread(|| {
        let Some(tray) = tray() else { return };
        // Stop must be one click away, not behind the popover.
        tray.set_show_menu_on_left_click(crate::screen::controller().is_some());
        if let Ok(m) = menu() {
            tray.set_menu(Some(Box::new(m)));
        }
        show_look();
    });
}

pub fn toggle_awake_on_power(app: &AppHandle) {
    if let Err(e) = crate::screen::awake::set(!crate::screen::awake::on()) {
        crate::lifecycle::durable(&format!("stay awake on power failed: {e}"));
    }
    show_controlled(app);
}

/// Keep awake changed or its countdown ticked: the time left as the status
/// item's title (beside the glyph), and the menu when it turned on/off.
pub fn show_keep_awake(app: &AppHandle, rebuild_menu: bool) {
    let _ = app.run_on_main_thread(move || {
        let Some(tray) = tray() else { return };
        tray.set_title(crate::keep_awake::title(
            crate::keep_awake::state(),
            now_ms(),
        ));
        if rebuild_menu {
            if let Ok(m) = menu() {
                tray.set_menu(Some(Box::new(m)));
            }
        }
    });
}
thread_local! {static STATUS:std::cell::OnceCell<TrayIcon>=const{std::cell::OnceCell::new()};}
fn tray() -> Option<TrayIcon> {
    STATUS.with(|s| s.get().cloned())
}

fn build_tray(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    let status = TrayIconBuilder::new()
        .with_id(TRAY_ID)
        .with_icon_templated(icon(Glyph::Idle))
        .with_tooltip("Otto")
        .with_menu(Box::new(menu()?))
        .with_menu_on_left_click(false)
        .build()?;
    STATUS.with(|s| {
        let _ = s.set(status);
    });
    let app = app.clone();
    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            rect,
            ..
        } = event
        {
            // Then the click has opened the menu.
            if crate::screen::controller().is_none() {
                crate::panic_guard::guard("tray", || toggle_popover(&app, Some(rect)));
            }
        }
    }));
    *CURRENT.lock().unwrap_or_else(|p| p.into_inner()) = TrayState {
        glyph: Some(Glyph::Idle),
        tooltip: Some("Otto".to_string()),
    };
    Ok(())
}

/// Being controlled hides the counts: nothing else here matters as much.
fn look(controller: Option<&str>, (running, needs_you): (u32, u32)) -> (Glyph, String) {
    match controller {
        Some(name) => (Glyph::Controlled, controlled_by(name)),
        None => (
            Glyph::from_counts(running, needs_you),
            tooltip_for(running, needs_you),
        ),
    }
}

fn show_look() {
    crate::native::on_main(|| {
        let counts = *COUNTS.lock().unwrap_or_else(|p| p.into_inner());
        let (glyph, tooltip) = look(crate::screen::controller().as_deref(), counts);
        render_glyph(glyph, &tooltip);
    });
}
fn render_glyph(glyph: Glyph, tooltip: &str) {
    let mut cur = CURRENT.lock().unwrap_or_else(|p| p.into_inner());
    let glyph_changed = cur.glyph != Some(glyph);
    let tooltip_changed = cur.tooltip.as_deref() != Some(tooltip);
    if !glyph_changed && !tooltip_changed {
        return;
    }
    let Some(tray) = tray() else {
        return;
    };
    if tooltip_changed && tray.set_tooltip(Some(tooltip)).is_ok() {
        cur.tooltip = Some(tooltip.to_string());
    }
    if glyph_changed {
        let icon_res = if matches!(glyph, Glyph::Idle | Glyph::Running) {
            tray.set_icon_templated(Some(icon(glyph)))
        } else {
            tray.set_icon(Some(icon(glyph)))
        };
        if icon_res.is_ok() {
            cur.glyph = Some(glyph);
        }
    }
}

fn tooltip_for(running: u32, needs_you: u32) -> String {
    match (running, needs_you) {
        (0, 0) => "Otto".to_string(),
        (r, 0) => format!("Otto — {r} running"),
        (0, n) => format!("Otto — {n} need{} you", if n == 1 { "s" } else { "" }),
        (r, n) => format!(
            "Otto — {n} need{} you · {r} running",
            if n == 1 { "s" } else { "" }
        ),
    }
}

/// Counts from the primary app window → glyph + tooltip.
/// The menu-bar icon is app-global, so only the primary app window writes it
/// (same single-writer rule as `set_badge_count`).
pub fn tray_set_status(
    app: AppHandle,
    webview: crate::native::Webview,
    running: u32,
    needs_you: u32,
) {
    if !crate::windows::is_status_writer(&app, &webview) {
        return;
    }
    *COUNTS.lock().unwrap_or_else(|p| p.into_inner()) = (running, needs_you);
    show_look();
}

// ---- popover -------------------------------------------------------------

fn build_popover(app: &AppHandle) -> crate::native::Result<crate::native::WebviewWindow> {
    if let Some(w) = app.get_webview_window(POPOVER_LABEL) {
        return Ok(w);
    }
    let win = WebviewWindowBuilder::new(
        app,
        POPOVER_LABEL,
        WebviewUrl::App("index.html#/tray".into()),
    )
    .title("Otto")
    .inner_size(POPOVER_W, POPOVER_H)
    .panel()
    .transparent(true)
    .visible(false)
    .accept_first_mouse(true)
    .initialization_script(format!("window.__OTTO_WIN__='{POPOVER_LABEL}';"))
    .build()?;
    win.vibrancy(window_vibrancy::NSVisualEffectMaterial::Popover, Some(12.0));
    Ok(win)
}

/// Top-left for a popover centred under the icon, clamped into the icon's
/// screen (logical points). `icon` = (x, y, w, h) logical; `screen` = (x, y,
/// w, h) logical of the monitor holding the icon.
fn popover_origin(icon: (f64, f64, f64, f64), screen: (f64, f64, f64, f64)) -> (f64, f64) {
    let (ix, iy, iw, ih) = icon;
    let (sx, sy, sw, sh) = screen;
    let x = (ix + iw / 2.0 - POPOVER_W / 2.0)
        .min(sx + sw - POPOVER_W - 8.0)
        .max(sx + 8.0);
    let y = (iy + ih + POPOVER_GAP)
        .min(sy + sh - POPOVER_H - 8.0)
        .max(sy);
    (x, y)
}

/// The tray reports its rect in physical px of the menu-bar screen; convert
/// with THAT screen's scale factor and clamp the popover into it.
fn position_popover(app: &AppHandle, win: &crate::native::WebviewWindow, rect: tray_icon::Rect) {
    let monitors = app.available_monitors().unwrap_or_default();
    let ppos = (rect.position.x, rect.position.y);
    let psize = (rect.size.width as f64, rect.size.height as f64);
    // The click supplies the display even when physical coordinate ranges
    // overlap. A programmatic open may have its cursor away from the icon.
    let cursor = app.monitor_under_cursor();
    let covers_icon = |m: &&crate::native::Monitor| {
        let scale = m.scale_factor();
        m.contains_point(
            (ppos.0 + psize.0 * 0.5) / scale,
            (ppos.1 + psize.1 * 0.5) / scale,
        )
    };
    let Some(m) = cursor
        .as_ref()
        .filter(covers_icon)
        .or_else(|| monitors.iter().find(covers_icon))
        .or_else(|| monitors.first())
    else {
        return;
    };
    let scale = m.scale_factor();
    let icon = (
        ppos.0 / scale,
        ppos.1 / scale,
        psize.0 / scale,
        psize.1 / scale,
    );
    let (x, y) = popover_origin(icon, logical_rect(m));
    let _ = win.set_position(LogicalPosition::new(x, y));
}

fn logical_rect(m: &crate::native::Monitor) -> (f64, f64, f64, f64) {
    let scale = m.scale_factor();
    let p = m.position();
    let s = m.size();
    (
        p.x as f64 / scale,
        p.y as f64 / scale,
        s.width as f64 / scale,
        s.height as f64 / scale,
    )
}

pub fn show_popover(app: &AppHandle, rect: Option<tray_icon::Rect>) {
    let Ok(win) = build_popover(app) else { return };
    let rect = rect.or_else(|| crate::native::on_main(|| tray().and_then(|t| t.rect())));
    if let Some(r) = rect {
        position_popover(app, &win, r);
    }
    crate::bar::hide(app);
    let for_main = win.clone();
    let _ = app.run_on_main_thread(move || crate::panel::show_without_activation(&for_main));
    // The page refreshes its lists immediately instead of waiting a poll tick.
    let _ = app.emit_to(POPOVER_LABEL, "otto://tray-shown", ());
}

pub fn hide_popover(app: &AppHandle) {
    if let Some(win) = app.get_webview_window(POPOVER_LABEL) {
        if win.is_visible().unwrap_or(false) {
            let _ = win.hide();
            let _ = app.emit_to(POPOVER_LABEL, "otto://tray-hidden", ());
        }
    }
}

fn toggle_popover(app: &AppHandle, rect: Option<tray_icon::Rect>) {
    let visible = app
        .get_webview_window(POPOVER_LABEL)
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(false);
    if visible {
        hide_popover(app);
        return;
    }
    if now_ms().saturating_sub(LAST_BLUR_HIDE_MS.load(Ordering::SeqCst)) < REOPEN_GUARD_MS {
        return; // this click is the one that just dismissed it
    }
    show_popover(app, rect);
}

/// The popover lost key status (click elsewhere / another app): dismiss it,
/// like a native menu-bar popover.
pub fn on_blur(app: &AppHandle) {
    if app
        .get_webview_window(POPOVER_LABEL)
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(false)
    {
        LAST_BLUR_HIDE_MS.store(now_ms(), Ordering::SeqCst);
        // Hide on the next loop turn, not inside the popover's own
        // Focused(false) dispatch (re-entrant window events can abort the
        // app from AppKit’s sendEvent — see panes::destroyed).
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || hide_popover(&handle));
    }
}

pub fn tray_popover_hide(app: AppHandle) {
    hide_popover(&app);
}

#[derive(Serialize)]
pub struct TrayInfo {
    /// False when the status item couldn't be created (the page then knows
    /// its counts go nowhere).
    pub has_tray: bool,
}

pub fn tray_info(_app: AppHandle) -> TrayInfo {
    TrayInfo {
        has_tray: crate::native::on_main(|| tray().is_some()),
    }
}

/// Used by the tray menu's "Ask Otto…" and by the page's quick-ask row.
pub fn ask(app: &AppHandle) {
    hide_popover(app);
    crate::bar::show(app);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alpha_at(buf: &[u8], x: u32, y: u32) -> u8 {
        buf[((y * ICON_PX + x) * 4 + 3) as usize]
    }

    #[test]
    fn glyph_buffers_have_the_right_size_and_shape() {
        for g in [
            Glyph::Idle,
            Glyph::Running,
            Glyph::NeedsYou,
            Glyph::Controlled,
        ] {
            let buf = render(g);
            assert_eq!(buf.len(), (ICON_PX * ICON_PX * 4) as usize);
            // The shared stroke is solid and both loops are open.
            assert_eq!(alpha_at(&buf, 18, 18), 255);
            assert_eq!(alpha_at(&buf, 12, 20), 0);
            assert_eq!(alpha_at(&buf, 24, 15), 0);
            assert_eq!(alpha_at(&buf, 1, 34), 0);
        }
        // Only running / needs-you carry the status dot.
        assert_eq!(alpha_at(&render(Glyph::Idle), 30, 30), 0);
        assert_eq!(alpha_at(&render(Glyph::Running), 30, 30), 255);
        assert_eq!(alpha_at(&render(Glyph::NeedsYou), 30, 30), 255);
        // Controlled carries a ring: open in the middle, solid around it.
        let ring = render(Glyph::Controlled);
        assert_eq!(alpha_at(&ring, 30, 30), 0);
        assert_eq!(alpha_at(&ring, 33, 30), 255);
        assert_eq!(alpha_at(&ring, 27, 30), 255);
    }

    #[test]
    fn being_controlled_wins_over_the_counts_and_gives_them_back() {
        let (glyph, tooltip) = look(Some("Studio Mac"), (3, 1));
        assert_eq!(glyph, Glyph::Controlled);
        assert_eq!(tooltip, "Controlled by Studio Mac");
        let (glyph, tooltip) = look(None, (3, 1));
        assert_eq!(glyph, Glyph::NeedsYou);
        assert_eq!(tooltip, "Otto — 1 needs you · 3 running");
        let red = render(Glyph::Controlled);
        let i = ((18 * ICON_PX + 18) * 4) as usize;
        assert_eq!(&red[i..i + 3], &RED);
    }

    #[test]
    fn a_name_with_an_ampersand_stays_whole_in_the_menu() {
        assert_eq!(
            menu_text(&controlled_by("Tom & Ann")),
            "Controlled by Tom && Ann"
        );
    }

    #[test]
    fn needs_you_is_amber_and_templates_are_black() {
        let amber = render(Glyph::NeedsYou);
        let i = ((18 * ICON_PX + 18) * 4) as usize;
        assert_eq!(&amber[i..i + 3], &AMBER);
        for g in [Glyph::Idle, Glyph::Running] {
            let template = render(g);
            assert!(template
                .as_chunks::<4>()
                .0
                .iter()
                .all(|px| px[..3] == [0, 0, 0]));
        }
    }

    #[test]
    fn counts_pick_the_glyph() {
        assert_eq!(Glyph::from_counts(0, 0), Glyph::Idle);
        assert_eq!(Glyph::from_counts(3, 0), Glyph::Running);
        assert_eq!(Glyph::from_counts(3, 1), Glyph::NeedsYou);
        assert_eq!(Glyph::from_counts(0, 2), Glyph::NeedsYou);
        assert_eq!(tooltip_for(0, 1), "Otto — 1 needs you");
        assert_eq!(tooltip_for(2, 3), "Otto — 3 need you · 2 running");
    }

    #[test]
    fn popover_sits_under_the_icon_and_stays_on_screen() {
        let screen = (0.0, 0.0, 1512.0, 982.0);
        // Icon mid-bar: centred under it, just below the menu bar.
        let (x, y) = popover_origin((700.0, 0.0, 24.0, 24.0), screen);
        assert_eq!(x, 712.0 - POPOVER_W / 2.0);
        assert_eq!(y, 24.0 + POPOVER_GAP);
        // Icon at the far right edge: clamped inside the screen.
        let (x, _) = popover_origin((1500.0, 0.0, 24.0, 24.0), screen);
        assert!(x + POPOVER_W <= 1512.0);
        // Second monitor to the right: stays on that monitor.
        let (x, _) = popover_origin(
            (1512.0 + 5.0, 0.0, 24.0, 24.0),
            (1512.0, 0.0, 1920.0, 1080.0),
        );
        assert!(x >= 1512.0);
    }
}
