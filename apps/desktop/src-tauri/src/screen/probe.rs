//! For examples/screen_probe.rs only: both real ends of a session in one process.
//! What the daemon does, handing over a key and an address, is done here. The
//! page can only look: no input and no clipboard.

use super::{host, udp, viewer, Options, Place};
use crate::native::probe::{page, MODE};
use crate::native::{Result, Webview};
use otto_screen_link::{key_to_text, new_key, Parts, PIC_KEY, PIC_REFINED};
use std::sync::OnceLock;

pub enum Seen {
    /// What the page hears.
    Event(serde_json::Value),
    /// A whole picture arrived. A key picture names what it and the next ones show.
    Picture {
        id: u32,
        refined: bool,
        target: Option<String>,
        at: u64,
    },
    /// It reached the glass; `at` is 0 when it never did.
    Shown {
        id: u32,
        at: u64,
    },
    Parts(Parts),
}

impl Seen {
    pub(super) fn picture(id: u32, flags: u8, data: &[u8]) -> Self {
        let target = (flags & PIC_KEY != 0).then(|| target_of(data).unwrap_or_default());
        Self::Picture {
            id,
            refined: flags & PIC_REFINED != 0,
            target,
            at: udp::now(),
        }
    }
}

/// See unpack in native/screen_host.m: the entry of ours says whether input goes
/// to the same target (1 byte) and after which request (4), then names it.
fn target_of(data: &[u8]) -> Option<String> {
    let (&count, mut rest) = data.split_first()?;
    for _ in 0..count {
        let size = usize::from(u16::from_be_bytes([*rest.first()?, *rest.get(1)?]));
        let set = rest.get(2..2 + size)?;
        if let Some((0xFF, entry)) = set.split_first() {
            return String::from_utf8(entry.get(5..)?.to_vec()).ok();
        }
        rest = &rest[2 + size..];
    }
    None
}

type Watch = Box<dyn Fn(&str, Seen) + Send + Sync>;
static WATCH: OnceLock<Watch> = OnceLock::new();

/// Costs one look at an empty cell in the installed app.
pub(super) fn seen(session: &str, what: impl FnOnce() -> Seen) {
    if let Some(watch) = WATCH.get() {
        watch(session, what());
    }
}

pub fn watch(on: impl Fn(&str, Seen) + Send + Sync + 'static) {
    assert!(MODE.get().is_some());
    assert!(WATCH.set(Box::new(on)).is_ok());
}

/// The clock of every time here.
pub fn now() -> u64 {
    udp::now()
}

pub fn permissions() -> serde_json::Value {
    serde_json::to_value(super::permissions()).unwrap_or_default()
}

/// Opens this Mac for one viewer: the key and the port.
pub fn allow(session: &str) -> Result<(String, u16)> {
    assert!(MODE.get().is_some());
    let key = key_to_text(&new_key().ok_or("no key")?);
    let port = host::start(
        session.into(),
        &key,
        "Screen probe",
        String::new(),
        None,
        false,
    )?;
    Ok((key, port))
}

/// Fills the window of `view`.
pub async fn open(
    view: &Webview,
    session: &str,
    key: &str,
    port: u16,
    size: (f64, f64),
) -> Result<()> {
    assert!(MODE.get().is_some());
    viewer::grant(
        session.into(),
        key,
        "127.0.0.1".into(),
        port,
        "Screen probe",
    );
    let place = Place {
        x: 0.,
        y: 0.,
        width: size.0,
        height: size.1,
    };
    super::screen_open(page(view)?, session.into(), place).await?;
    let page = page(view)?;
    let look = Options {
        view_only: true,
        all_shortcuts: false,
        actual: false,
        max_side: 0,
        clipboard: false,
    };
    page.with_window(|_| super::screen_options(&page, session, look))
}

pub fn show(view: &Webview, session: &str, target: &str) -> Result<()> {
    let page = page(view)?;
    page.with_window(|_| super::screen_show(&page, session, target.into()))
}

pub fn snapshot(view: &Webview, session: &str) -> Result<String> {
    let page = page(view)?;
    page.with_window(|_| super::screen_snapshot(&page, session))
}

/// Closes both ends, and says whether their threads have gone.
pub fn close(view: &Webview, session: &str) -> bool {
    if let Ok(page) = page(view) {
        let _ = page.with_window(|_| super::screen_close(&page, session));
    }
    host::stop_all("The probe closed it.");
    let end = udp::now() + udp::SECOND;
    while udp::now() < end {
        if host::all_quiet() && viewer::all_quiet() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_picture_names_its_target() {
        let picture =
            b"\x03\x00\x02\x40\x01\x00\x0E\xFF\x01\x00\x00\x01\x02screen:1\x00\x01\x44rest";
        assert_eq!(target_of(picture).as_deref(), Some("screen:1"));
        assert_eq!(target_of(b"\x01\x00\x02\x40\x01rest"), None);
        assert_eq!(target_of(b"\x02\x00\x09\xFFscr"), None);
        assert_eq!(target_of(b"\x01\x00\x03\xFF\x01\x00rest"), None);
        assert_eq!(target_of(b""), None);
    }
}
