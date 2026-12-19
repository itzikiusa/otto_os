//! Rune owns the application lifetime, Metal surface, layout and input of
//! the main window. AppKit supplies attached panels and secondary windows.
//! The same web workspace used by remote clients lives in a Rune NativeView.
mod assets;
pub(crate) mod bridge;
mod download;
pub mod probe;
mod webview;
mod window;

pub use bridge::Binary;
pub use dpi::{LogicalPosition, LogicalSize, PhysicalPosition, PhysicalSize, Position, Size};
use rune::{App, AppSpec, CloseResponse, Color, NativeView, TextStyle, Titlebar, Tx};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};
pub use url::Url;
pub use webview::*;
pub use window::*;
pub use wry::{PageLoadEvent, Rect};

pub type Result<T> = std::result::Result<T, String>;
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

pub(crate) const DESKTOP_CONF: &str = include_str!("../../desktop.json");
static CONFIG: std::sync::LazyLock<Config> =
    std::sync::LazyLock::new(|| serde_json::from_str(DESKTOP_CONF).expect("invalid desktop.json"));

#[derive(serde::Deserialize)]
struct Config {
    identifier: String,
    app: Application,
}
#[derive(serde::Deserialize)]
struct Application {
    windows: [MainWindow; 1],
    security: Security,
}
#[derive(serde::Deserialize)]
struct Security {
    csp: String,
}
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct MainWindow {
    title: String,
    width: f32,
    height: f32,
    min_width: f32,
    min_height: f32,
    transparent: bool,
    accept_first_mouse: bool,
}

#[derive(Default, Clone)]
pub struct AppHandle {
    #[cfg(test)]
    pub update_test: Option<std::sync::Arc<(String, String)>>,
}

pub fn app() -> AppHandle {
    AppHandle::default()
}
fn is_main() -> bool {
    objc2::MainThreadMarker::new().is_some()
}

/// Synchronous native queries must also work inside a menu or WebKit
/// callback. Never dispatch synchronously back onto our own queue.
pub fn on_main<T: Send>(f: impl FnOnce() -> T + Send) -> T {
    if is_main() {
        return f();
    }
    let mut result = None;
    dispatch2::DispatchQueue::main().exec_sync(|| {
        result = Some(std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)));
    });
    match result.expect("main queue returned without executing work") {
        Ok(v) => v,
        Err(p) => std::panic::resume_unwind(p),
    }
}

impl AppHandle {
    pub fn run_on_main_thread(&self, f: impl FnOnce() + Send + 'static) -> Result<()> {
        dispatch2::DispatchQueue::main().exec_async(move || {
            crate::panic_guard::guard("main queue", f);
        });
        Ok(())
    }
    pub fn exit(&self, code: i32) {
        if probe::MODE.get().is_some() {
            std::process::exit(code)
        }
        let _ = self.run_on_main_thread(move || {
            if !crate::windows::is_quitting() {
                event(RunEvent::ExitRequested { code: Some(code) });
            }
            unsafe { window::otto_quit() };
        });
    }
    pub fn app_data_dir(&self) -> Result<std::path::PathBuf> {
        dirs::data_dir()
            .map(|p| p.join(&CONFIG.identifier))
            .ok_or_else(|| "No Application Support folder".into())
    }
    pub fn emit_to(
        &self,
        target: impl AsRef<str>,
        name: &str,
        value: impl serde::Serialize,
    ) -> Result<()> {
        let payload = serde_json::to_value(value).map_err(err)?;
        Webview::current(target.as_ref()).emit(name, &payload)
    }
    pub fn emit(&self, name: &str, value: impl serde::Serialize) -> Result<()> {
        let payload = serde_json::to_value(value).map_err(err)?;
        for view in self.webviews().into_values() {
            let _ = view.emit(name, &payload);
        }
        Ok(())
    }
}

#[derive(Clone, Default)]
pub struct CloseRequest(Rc<Cell<bool>>);
impl CloseRequest {
    pub fn prevent_close(&self) {
        self.0.set(true);
    }
}
pub enum WindowEvent {
    CloseRequested { api: CloseRequest },
    Moved,
    Resized,
    Focused(bool),
    Destroyed,
}
pub enum RunEvent {
    ExitRequested { code: Option<i32> },
    WindowEvent { label: String, event: WindowEvent },
    Opened { urls: Vec<Url> },
    Exit,
}
fn event(event: RunEvent) {
    if probe::MODE.get().is_some() {
        probe::event(event)
    } else {
        crate::run_event(&app(), event)
    }
}

struct Desktop {
    slot: NativeView,
    mounted: bool,
    pending: Vec<Url>,
    error: Option<String>,
}

fn mount(slot: &NativeView) -> Result<()> {
    let main = window::primary(slot)?;
    if probe::MODE.get().is_some() {
        if let Err(message) = probe::setup() {
            eprintln!("probe startup failed: {message}");
            std::process::exit(1);
        }
        return Ok(());
    }
    let cfg = &CONFIG.app.windows[0];
    let builder = WebviewBuilder::new("main", WebviewUrl::App("index.html".into()))
        .transparent(cfg.transparent)
        .accept_first_mouse(cfg.accept_first_mouse)
        .background_throttling(crate::NO_THROTTLE);
    builder.install(&main, None)?;
    crate::setup(&app())
}
fn poll(s: &mut Desktop, _time: f64, tx: &mut Tx) -> bool {
    if s.mounted || s.error.is_some() {
        return false;
    }
    if !s.slot.in_window() {
        // NativeView is attached during presentation. Yield to AppKit first.
        tx.wake_after(std::time::Duration::from_millis(8));
        return false;
    }
    // Missing assets can be repaired while this window is open. Never
    // start the supervisor or touch persisted windows until the UI exists.
    if probe::MODE.get().is_none() && !assets::ready() {
        s.error = Some(
            if cfg!(debug_assertions) {
                "Build the interface with npm --prefix ui run build, then try again."
            } else {
                "The interface files are missing. Restore the complete Otto app, then try again."
            }
            .into(),
        );
        return true;
    }
    s.mounted = true;
    if let Err(message) = mount(&s.slot) {
        crate::lifecycle::durable(&format!("desktop startup failed: {message}"));
        s.error = Some(message);
    } else if !s.pending.is_empty() {
        event(RunEvent::Opened {
            urls: std::mem::take(&mut s.pending),
        });
    }
    true
}
pub fn launch() {
    let runtime = tokio::runtime::Runtime::new().expect("Otto background runtime");
    let _entered = runtime.enter();
    let cfg = &CONFIG.app.windows[0];
    let spec = AppSpec {
        min_size: Some(if probe::MODE.get().is_some() {
            (300., 180.)
        } else {
            (cfg.min_width, cfg.min_height)
        }),
        poll: Some(poll),
        ..AppSpec::new(
            cfg.title.as_str(),
            (cfg.width, cfg.height),
            || Desktop {
                slot: NativeView::new(),
                mounted: false,
                pending: Vec::new(),
                error: None,
            },
            |s, _| {
                if let Some(error) = &s.error {
                    let retry = (!s.mounted).then(|| {
                        rune::row()
                            .key("retry")
                            .role("button")
                            .label("Try Again")
                            .focusable(true)
                            .hit()
                            .center()
                            .h(32.)
                            .px(18.)
                            .radius(7.)
                            .fill(Color::WHITE.alpha(0.16))
                            .border(1., Color::WHITE.alpha(0.25))
                            .on_press(|s: &mut Desktop| s.error = None)
                            .child(
                                rune::text("Try Again")
                                    .font(TextStyle::new(14., 550.))
                                    .color(Color::WHITE),
                            )
                    });
                    return rune::col()
                        .w_full()
                        .h_full()
                        .center()
                        .gap(14.)
                        .fill(Color::BLACK)
                        .child(
                            rune::text("Otto couldn’t start")
                                .font(TextStyle::new(22., 600.))
                                .color(Color::WHITE),
                        )
                        .child(
                            rune::text(error.clone())
                                .wrap()
                                .font(TextStyle::new(14., 400.))
                                .color(Color::WHITE.alpha(0.82)),
                        )
                        .children(retry);
                }
                rune::el()
                    .key("otto-workspace")
                    .w_full()
                    .h_full()
                    .native_view(&s.slot)
            },
        )
    };
    App::new(spec)
        .transparent(cfg.transparent)
        .titlebar(Titlebar::new(28.).traffic_lights(12., 7.))
        .on_reopen(|s, _, _| s.mounted && s.error.is_none() && crate::windows::reopen(&app()))
        .on_open_url(|s, url, _| {
            if let Ok(u) = Url::parse(url) {
                if s.mounted && s.error.is_none() {
                    event(RunEvent::Opened { urls: vec![u] })
                } else {
                    s.pending.push(u)
                }
            }
        })
        .on_close_request(|s, _| {
            if s.error.is_some() {
                return CloseResponse::Close;
            }
            if let Some(w) = app().get_window("main") {
                let _ = w.close();
            }
            CloseResponse::Defer
        })
        .on_quit(|s, _| {
            // A failed launch never replaces a saved window layout. Menu
            // Quit and an explicit exit have already taken their snapshot.
            if s.mounted && s.error.is_none() && !crate::windows::is_quitting() {
                event(RunEvent::ExitRequested { code: None });
            }
            event(RunEvent::Exit);
        })
        .run();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn desktop_config_preserves_existing_profile_and_bundle_version() {
        assert_eq!(CONFIG.identifier, "com.otto.app");
        let json: serde_json::Value = serde_json::from_str(DESKTOP_CONF).unwrap();
        assert_eq!(json["version"], env!("CARGO_PKG_VERSION"));
        let window = &CONFIG.app.windows[0];
        assert!(window.width >= window.min_width && window.height >= window.min_height);
        assert!(window.accept_first_mouse && window.transparent);
        assert!(CONFIG.app.security.csp.contains("object-src 'none'"));
    }
}
