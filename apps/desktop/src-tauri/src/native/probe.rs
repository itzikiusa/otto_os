//! Isolated native acceptance harness, entered only by the example binaries.
//! Nothing in the installed application reads an environment switch to enable it.
//! The fixture never starts the supervisor, window persistence or shortcuts.
use super::*;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    OnceLock,
};

pub enum Fixture {
    Document(&'static str),
    Spa {
        base: String,
        init: String,
    },
    Rooms {
        loaded: Box<dyn Fn(&Webview) + Send + Sync>,
    },
    Scheme(&'static str, &'static str),
}
type Start = Box<dyn FnOnce(&AppHandle) -> Result<()>>;
thread_local! {static START: RefCell<Option<Start>>=const{RefCell::new(None)};}
pub(crate) static MODE: OnceLock<Fixture> = OnceLock::new();
static SENTINEL: AtomicUsize = AtomicUsize::new(0);
pub fn calls() -> usize {
    SENTINEL.load(Ordering::SeqCst)
}
pub(super) fn sentinel() -> usize {
    SENTINEL.fetch_add(1, Ordering::SeqCst) + 1
}
pub(super) fn setup() -> Result<()> {
    let start = START.take().ok_or("No native probe registered")?;
    crate::build_menu(&app()).map_err(err)?;
    start(&app())
}
pub fn run(fixture: Fixture, start: impl FnOnce(&AppHandle) -> Result<()> + 'static) {
    if !cfg!(debug_assertions) {
        panic!("Run native probes in a debug build")
    }
    if let Fixture::Spa { base, .. } = &fixture {
        let url = Url::parse(base).expect("fixture URL");
        assert_eq!(url.host_str(), Some("127.0.0.1"));
        assert_eq!(url.scheme(), "http");
        assert!(url.port().is_some_and(|port| port != 7700));
        assert_eq!(base, &url.origin().ascii_serialization());
    }
    assert!(MODE.set(fixture).is_ok());
    START.set(Some(Box::new(start)));
    super::launch();
}
pub(super) fn event(event: RunEvent) {
    if let RunEvent::WindowEvent { label, event } = event {
        match event {
            WindowEvent::CloseRequested { api } => {
                if crate::panes::intercept_close(&app(), &label) {
                    api.prevent_close()
                }
            }
            WindowEvent::Resized => crate::panes::resized(&app(), &label),
            WindowEvent::Destroyed => {
                crate::panes::destroyed(&app(), &label);
                crate::host_rooms::destroyed(&label);
                crate::popout::on_destroyed(&label);
            }
            _ => {}
        }
    }
}
pub fn live_frame(window: &Window) -> Option<crate::windows::WinFrame> {
    crate::windows::live_frame(window)
}
pub fn open_fixture_popout(app: &AppHandle) -> std::result::Result<String, String> {
    assert!(matches!(MODE.get(), Some(Fixture::Document(_))));
    crate::popout::open_popout(app.clone(), "settings/appearance".into(), None)
}
pub fn open_fixture_workspace(app: &AppHandle) -> Result<()> {
    assert!(matches!(MODE.get(), Some(Fixture::Document(_))));
    crate::popout::open_in_otto(app.clone(), Some("settings/appearance".into()))
}
pub fn wait_for_commit(view: &Webview) -> Result<()> {
    assert!(MODE.get().is_some() && !super::is_main());
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .map_err(err)?
        .block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(8), view.first_commit())
                .await
                .map_err(err)?
        })
}
/// Keep a mutation in flight while the workspace reloads. Dropping the
/// reservation releases the real bridge queue without a timing assumption.
pub fn hold_mutations(view: &Webview) -> impl Send {
    assert!(matches!(MODE.get(), Some(Fixture::Document(_))));
    view.reserve("browser_open").unwrap().1
}
pub fn browser_tracks(view: &Webview) -> bool {
    assert!(matches!(MODE.get(), Some(Fixture::Document(_))));
    crate::browser::has_tab(view.label())
}
pub fn restore_fixture_layout(win: &Window, saved: &crate::windows::WinFrame) {
    assert!(matches!(MODE.get(), Some(Fixture::Document(_))));
    let json = serde_json::to_vec(saved).unwrap();
    let frame = crate::windows::placement::Displays::current(&app())
        .restore(serde_json::from_slice(&json).unwrap());
    crate::windows::placement::place(win, &frame);
}
pub use crate::{
    panes::{intercept_close, menu_host, original_frame},
    windows::{is_status_writer, mark_quitting, primary_window, reopen},
};
