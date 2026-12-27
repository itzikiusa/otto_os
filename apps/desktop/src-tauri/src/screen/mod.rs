//! Screens of another Mac. On the controlled Mac this app captures, encodes and
//! plays input ([`host`], native/screen_host.m); on the viewing one it decodes
//! and draws ([`viewer`], native/screen_view.m). Both ends speak
//! otto-screen-link over UDP ([`udp`]). Who may do any of it is the daemon's
//! decision: it reaches the app through [`daemon`], with a key that is used once.
//!
//! No key, picture, typed text or clipboard ever goes to a log or a web view.

mod daemon;
mod host;
mod network;
mod peer;
pub mod probe;
mod udp;
mod unlock;
mod viewer;

pub use host::{controller, stop_by_person};
pub use viewer::{
    screen_bounds, screen_close, screen_focus, screen_fullscreen, screen_open, screen_options,
    screen_send, screen_show, screen_snapshot, screen_visible, Options, Place,
};

use otto_screen_link::desktop::{Ask, Permissions};
use otto_screen_link::msg::HostState;
use std::ffi::{c_char, CStr, CString};
use std::sync::{Mutex, MutexGuard};

/// Why a session ends when the same Mac opens another one; also what the daemon says.
const AGAIN: &str = "Opened in another window.";

extern "C" {
    fn otto_host_permissions() -> *mut c_char;
    fn otto_host_ask(what: i32);
    fn otto_host_quit();
}

/// Every map and state here is written in one step, so a panic elsewhere
/// leaves nothing half done behind a poisoned lock.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Text for a native call. A NUL cannot be in anything a person or macOS made.
fn c_text(text: &str) -> CString {
    CString::new(text.replace('\0', "")).unwrap_or_default()
}

/// # Safety
/// `text` is NULL or a string that lives through this call.
unsafe fn borrowed(text: *const c_char) -> Option<String> {
    (!text.is_null()).then(|| CStr::from_ptr(text).to_string_lossy().into_owned())
}

/// # Safety
/// `text` is NULL or a malloc'd string nobody else frees.
unsafe fn taken(text: *mut c_char) -> Option<String> {
    let copy = borrowed(text);
    libc::free(text.cast());
    copy
}

/// Remember the name of what is on view now.
fn note_shown(names: &mut Vec<String>, state: &HostState) {
    const MOST: usize = 50;
    let screen = state.screens.iter().find(|s| s.id == state.showing);
    let app = state.apps.iter().find(|a| a.id == state.showing);
    let name = screen.map(|s| &s.name).or(app.map(|a| &a.name));
    if let Some(name) = name.map(|n| plain_name(n)) {
        if names.len() < MOST && !names.contains(&name) {
            names.push(name);
        }
    }
}

/// The name of another Mac, as a menu and a notification can show it: it was
/// chosen over there, so it must not bring line breaks or turned text.
fn plain_name(name: &str) -> String {
    const LONGEST: usize = 40;
    let clean: String = name
        .chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .collect();
    let clean = clean.trim();
    if clean.is_empty() {
        return "another Mac".into();
    }
    if clean.chars().count() <= LONGEST {
        return clean.into();
    }
    let short: String = clean.chars().take(LONGEST - 1).collect();
    format!("{}…", short.trim_end())
}

/// The pages that may show another Mac: Otto's own windows, pop-outs and the
/// windows of rooms hosted here. A `room-` window shows a page of another
/// computer and never gets here. A side pane cannot hold a native view: its page
/// opens a window for it. The small panels have no use for one.
pub fn allowed(label: &str) -> bool {
    let numbered = |prefix: &str| {
        label
            .strip_prefix(prefix)
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    };
    crate::panes_policy::host_label(label)
        || numbered(crate::popout::PREFIX)
        || numbered("host-room-")
}

/// What macOS lets Otto do here. Asks macOS each time: not for the main thread.
fn permissions() -> Permissions {
    // SAFETY: a malloc'd JSON string, ours to free.
    let json = unsafe { taken(otto_host_permissions()) }.unwrap_or_default();
    Permissions {
        network: network::allowed(),
        ..serde_json::from_str(&json).unwrap_or_default()
    }
}

/// Which page of System Settings that is; the same answer as in `Permissions`.
pub fn control_place() -> &'static str {
    let since = objc2_foundation::NSOperatingSystemVersion {
        majorVersion: 27,
        minorVersion: 3,
        patchVersion: 0,
    };
    let moved =
        objc2_foundation::NSProcessInfo::processInfo().isOperatingSystemAtLeastVersion(since);
    if moved {
        "override"
    } else {
        "accessibility"
    }
}

/// Open the place in System Settings where Otto gets mouse and keyboard. The
/// clipboard history needs the same permission to paste.
pub fn ask_control() {
    // SAFETY: no arguments to keep alive, any thread.
    unsafe { otto_host_ask(1) }
}

/// "Send all shortcuts" needs the same permission on this Mac, the viewing one.
pub fn screen_ask_shortcuts() {
    ask_control();
}

fn ask(what: Ask) {
    match what {
        // SAFETY: as in ask_control.
        Ask::Capture => unsafe { otto_host_ask(0) },
        Ask::Control => ask_control(),
        Ask::StayAwake => {
            if let Err(e) = awake::set(true) {
                crate::lifecycle::event(&format!("stay awake on power failed: {e}"));
            }
            crate::tray::show_controlled(&crate::native::app());
        }
        Ask::Network => network::ask(),
    }
}

pub fn init() {
    awake::restore();
    daemon::start();
}

/// A page may have gone with this window.
pub fn window_destroyed() {
    viewer::sweep();
}

/// Otto quits: let go of keys and buttons, lock again, and tell the other side.
/// Runs on the main thread, so it waits only briefly.
pub fn shutdown() {
    host::shutdown();
    viewer::shutdown();
    let end = udp::now() + 400 * udp::MS;
    while udp::now() < end && !(host::all_quiet() && viewer::all_quiet()) {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    // Last: nothing can lock this Mac any more once the process is gone.
    // SAFETY: no arguments; it returns at once when no session left a lock.
    unsafe { otto_host_quit() };
}

/// "Always While on Power": a Mac that sleeps cannot be reached. The display may
/// still sleep, and on battery macOS ignores the assertion. Kept over a
/// relaunch, unlike the timed Keep Awake.
pub mod awake {
    use super::lock;
    use objc2_foundation::NSString;
    use std::ffi::c_void;
    use std::path::PathBuf;
    use std::sync::Mutex;

    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        fn IOPMAssertionCreateWithName(
            kind: *const c_void,
            level: u32,
            name: *const c_void,
            id: *mut u32,
        ) -> i32;
        fn IOPMAssertionRelease(id: u32) -> i32;
    }

    static HELD: Mutex<Option<u32>> = Mutex::new(None);

    fn marker() -> Option<PathBuf> {
        let dir = crate::native::app().app_data_dir().ok()?;
        Some(dir.join("awake-on-power"))
    }

    /// The assertion `caffeinate -s` holds.
    fn take() -> Result<u32, String> {
        const LEVEL_ON: u32 = 255;
        let kind = NSString::from_str("PreventSystemSleep");
        let name = NSString::from_str("Otto stays reachable for your other Macs");
        let mut id = 0;
        // SAFETY: an NSString is a CFString; both live through the call.
        let status = unsafe {
            IOPMAssertionCreateWithName(
                std::ptr::from_ref(&*kind).cast(),
                LEVEL_ON,
                std::ptr::from_ref(&*name).cast(),
                &mut id,
            )
        };
        if status == 0 {
            Ok(id)
        } else {
            Err(format!("macOS refused ({status:#x})"))
        }
    }

    pub fn on() -> bool {
        lock(&HELD).is_some()
    }

    pub(super) fn hold(on: bool) -> Result<(), String> {
        let mut held = lock(&HELD);
        if on && held.is_none() {
            *held = Some(take()?);
        } else if !on {
            if let Some(id) = held.take() {
                // SAFETY: taken above and released once.
                unsafe { IOPMAssertionRelease(id) };
            }
        }
        Ok(())
    }

    pub fn set(on: bool) -> Result<(), String> {
        hold(on)?;
        let marker = marker().ok_or("no Application Support folder")?;
        if on {
            crate::fs_atomic::write_atomic(&marker, b"1").map_err(|e| e.to_string())
        } else {
            match std::fs::remove_file(marker) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
                _ => Ok(()),
            }
        }
    }

    pub fn restore() {
        if marker().is_some_and(|m| m.exists()) {
            if let Err(e) = hold(true) {
                crate::lifecycle::event(&format!("stay awake on power failed: {e}"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_of_another_computer_never_shows_a_screen() {
        for label in ["main", "w2", "popout-1", "host-room-4"] {
            assert!(allowed(label), "{label}");
        }
        for label in [
            "room-1",
            "host-room-",
            "host-room-guest",
            "remote-otto-1",
            "otto-browser-4-main-x",
            "otto-pane-main",
            "otto-pane-room-1",
            "otto-tray",
            "otto-bar",
            "otto-clipboard",
            "w1",
            "",
        ] {
            assert!(!allowed(label), "{label}");
        }
    }

    #[test]
    fn a_name_from_another_mac_stays_one_plain_line() {
        assert_eq!(plain_name("MacBook Pro M3"), "MacBook Pro M3");
        assert_eq!(plain_name(" Studio\n\u{202e}Mac "), "StudioMac");
        assert_eq!(plain_name("\u{200b}\t"), "another Mac");
        let long = plain_name(&"ä".repeat(200));
        assert_eq!(long.chars().count(), 40);
        assert!(long.ends_with('…'));
    }

    #[test]
    fn what_was_on_view_is_named_once() {
        use otto_screen_link::msg::{AppWindow, Screen};
        let mut state = HostState {
            screens: vec![Screen {
                id: "screen:1".into(),
                name: "Studio Display".into(),
                ..Screen::default()
            }],
            apps: vec![AppWindow {
                id: "app:com.apple.Safari".into(),
                name: "Safari".into(),
            }],
            ..HostState::default()
        };
        let mut names = Vec::new();
        for showing in [
            "",
            "screen:1",
            "app:com.apple.Safari",
            "screen:1",
            "app:gone",
        ] {
            state.showing = showing.into();
            note_shown(&mut names, &state);
        }
        assert_eq!(names, ["Studio Display", "Safari"]);
        // Also one that is shortened, and never more than 50.
        state.showing = "screen:1".into();
        state.screens[0].name = "ä".repeat(200);
        note_shown(&mut names, &state);
        note_shown(&mut names, &state);
        assert_eq!(names.len(), 3);
        for i in 0..100 {
            state.screens[0].name = format!("Display {i}");
            note_shown(&mut names, &state);
        }
        assert_eq!(names.len(), 50);
    }

    #[test]
    fn staying_awake_is_an_assertion_macos_lists() {
        let listed = || {
            let out = std::process::Command::new("/usr/bin/pmset")
                .args(["-g", "assertions"])
                .output()
                .expect("pmset runs");
            let pid = format!("pid {}(", std::process::id());
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .filter(|l| l.contains(&pid) && l.contains("PreventSystemSleep"))
                .count()
        };
        awake::hold(true).unwrap();
        awake::hold(true).unwrap();
        assert!(awake::on());
        assert_eq!(listed(), 1, "asking twice holds one");
        awake::hold(false).unwrap();
        assert!(!awake::on());
        assert_eq!(listed(), 0);
    }
}
