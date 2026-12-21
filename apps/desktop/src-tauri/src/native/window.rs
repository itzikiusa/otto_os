// Only labels and serials cross the Tokio/AppKit boundary. Native objects and references
// to them stay on the main queue, including during WebKit callback reentry.
use super::*;
use raw_window_handle::{
    AppKitWindowHandle, HandleError, HasWindowHandle, RawWindowHandle, WindowHandle,
};
use std::ffi::{c_char, c_void, CStr, CString};
use std::ptr::NonNull;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Frame {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Screen {
    frame: Frame,
    visible: Frame,
    scale: f64,
}
#[repr(C)]
struct WindowState {
    frame: Frame,
    content: Frame,
    scale: f64,
    screen: i32,
    key: bool,
    visible: bool,
    zoomed: bool,
    full: bool,
    top: bool,
    minimized: bool,
}
type Ptr = *mut c_void;
extern "C" {
    fn otto_workspace(container: Ptr) -> Ptr;
    fn otto_primary(container: Ptr) -> Ptr;
    fn otto_create(
        label: *const c_char,
        title: *const c_char,
        width: f64,
        height: f64,
        min_width: f64,
        min_height: f64,
        panel: bool,
        overlay: bool,
        transparent: bool,
    ) -> Ptr;
    fn otto_release(window: Ptr, primary: bool);
    fn otto_content(window: Ptr) -> Ptr;
    pub(super) fn otto_autosize(view: Ptr, fill: bool);
    pub(super) fn otto_detach(view: Ptr);
    pub(super) fn otto_attach(parent: Ptr, child: Ptr);
    fn otto_badge(n: i64);
    pub(super) fn otto_quit();
    fn otto_show(w: Ptr);
    fn otto_hide(w: Ptr);
    fn otto_focus(w: Ptr);
    fn otto_minimize(w: Ptr);
    fn otto_unminimize(w: Ptr);
    fn otto_zoom(w: Ptr);
    fn otto_full(w: Ptr);
    fn otto_top(w: Ptr, top: bool);
    fn otto_drag(w: Ptr);
    fn otto_position(w: Ptr, x: f64, y: f64);
    fn otto_size(w: Ptr, width: f64, height: f64);
    fn otto_min_size(w: Ptr, width: f64, height: f64);
    fn otto_state(w: Ptr) -> WindowState;
    fn otto_screens(buf: *mut Screen, limit: i32) -> i32;
    fn otto_cursor() -> Frame;
}

#[no_mangle]
extern "C" fn otto_screens_changed() {
    dispatch2::DispatchQueue::main().exec_async(|| {
        crate::panic_guard::guard("screens-changed", || {
            let _ = crate::windows::recover_offscreen_windows(&app());
        });
    });
}

#[no_mangle]
extern "C" fn otto_window_event(label: *const c_char, event: i32) {
    // SAFETY: OttoObserver borrows its label for the duration of this callback.
    let label = unsafe { CStr::from_ptr(label) }
        .to_string_lossy()
        .into_owned();
    let Some(w) = app().get_window(&label) else {
        return;
    };
    // AppKit can notify synchronously in setFrame. Re-enter only after
    // the caller has released its pane layout / window registry locks.
    dispatch2::DispatchQueue::main().exec_async(move || {
        crate::panic_guard::guard("window-event", || {
            if w.host().is_err() {
                return;
            }
            let event = match event {
                0 => {
                    let _ = w.close();
                    return;
                }
                1 => WindowEvent::Moved,
                2 => WindowEvent::Resized,
                _ => WindowEvent::Focused(false),
            };
            super::event(RunEvent::WindowEvent { label, event });
        });
    });
}

#[derive(Debug, Clone, Copy)]
pub struct Area {
    pub position: PhysicalPosition<i32>,
    pub size: PhysicalSize<u32>,
}
#[derive(Clone)]
pub struct Monitor {
    area: Area,
    visible: Area,
    scale: f64,
    name: Option<String>,
}
impl Monitor {
    pub fn contains_point(&self, x: f64, y: f64) -> bool {
        let origin = self.area.position.to_logical::<f64>(self.scale);
        let size = self.area.size.to_logical::<f64>(self.scale);
        (origin.x..origin.x + size.width).contains(&x)
            && (origin.y..origin.y + size.height).contains(&y)
    }
    pub fn scale_factor(&self) -> f64 {
        self.scale
    }
    pub fn name(&self) -> Option<&String> {
        self.name.as_ref()
    }
    pub fn position(&self) -> &PhysicalPosition<i32> {
        &self.area.position
    }
    pub fn size(&self) -> &PhysicalSize<u32> {
        &self.area.size
    }
    pub fn work_area(&self) -> &Area {
        &self.visible
    }
}
impl Frame {
    fn physical(self, scale: f64) -> Area {
        Area {
            position: LogicalPosition::new(self.x, self.y).to_physical(scale),
            size: LogicalSize::new(self.width, self.height).to_physical(scale),
        }
    }
}
impl AppHandle {
    pub fn available_monitors(&self) -> Result<Vec<Monitor>> {
        on_main(|| unsafe {
            let mut screens =
                vec![Screen::default(); otto_screens(std::ptr::null_mut(), 0).max(0) as usize];
            let count = otto_screens(screens.as_mut_ptr(), screens.len() as i32);
            screens.truncate(count.max(0) as usize);
            Ok(screens
                .into_iter()
                .map(|s| Monitor {
                    area: s.frame.physical(s.scale),
                    visible: s.visible.physical(s.scale),
                    scale: s.scale,
                    name: None,
                })
                .collect())
        })
    }
    pub fn monitor_under_cursor(&self) -> Option<Monitor> {
        on_main(|| {
            let p = unsafe { otto_cursor() };
            let screens = self.available_monitors().ok()?;
            screens
                .iter()
                .find(|m| m.contains_point(p.x, p.y))
                .or_else(|| screens.first())
                .cloned()
        })
    }
}

pub(super) struct Host {
    serial: u64,
    window: NonNull<c_void>,
    pub container: NonNull<c_void>,
    primary: bool,
    closed: RefCell<Vec<Box<dyn FnOnce()>>>,
}

impl Drop for Host {
    fn drop(&mut self) {
        // SAFETY: one +1 reference from otto_create / otto_primary.
        unsafe { otto_release(self.window.as_ptr(), self.primary) };
    }
}
impl HasWindowHandle for Host {
    fn window_handle(&self) -> std::result::Result<WindowHandle<'_>, HandleError> {
        // SAFETY: retained window owns its content, Rune retains the primary
        // slot until after the host has been torn down.
        Ok(unsafe {
            WindowHandle::borrow_raw(RawWindowHandle::AppKit(AppKitWindowHandle::new(
                self.container,
            )))
        })
    }
}
thread_local! {
    static NEXT_WINDOW: Cell<u64> = const { Cell::new(1) };
    static HOSTS: RefCell<HashMap<String,Rc<Host>>> = RefCell::new(HashMap::new());
}
pub(super) fn host(label: &str) -> Result<Rc<Host>> {
    HOSTS
        .with_borrow(|hosts| hosts.get(label).cloned())
        .ok_or_else(|| "The window has closed.".into())
}
fn register(label: String, window: Ptr, container: Option<NonNull<c_void>>) -> Result<Window> {
    let window = NonNull::new(window).ok_or("AppKit could not create the window.")?;
    let primary = container.is_some();
    let container = container
        .or_else(|| NonNull::new(unsafe { otto_content(window.as_ptr()) }))
        .ok_or("Missing content view.")?;
    let serial = NEXT_WINDOW.with(|next| next.replace(next.get() + 1));
    let host = Rc::new(Host {
        serial,
        window,
        container,
        primary,
        closed: Default::default(),
    });
    HOSTS.with_borrow_mut(|hosts| hosts.insert(label.clone(), host));
    Ok(Window(label, serial))
}
pub(super) fn primary(view: &rune::NativeView) -> Result<Window> {
    let RawWindowHandle::AppKit(handle) = view.window_handle().map_err(err)?.as_raw() else {
        return Err("Expected a Mac view".into());
    };
    register(
        "main".into(),
        unsafe { otto_primary(handle.ns_view.as_ptr()) },
        NonNull::new(unsafe { otto_workspace(handle.ns_view.as_ptr()) }),
    )
}

// A delayed close, focus or reparent must never target a replacement with the same label.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Window(String, u64);
pub type WebviewWindow = Window;
impl AppHandle {
    pub fn windows(&self) -> HashMap<String, Window> {
        on_main(|| {
            HOSTS.with_borrow(|hosts| {
                hosts
                    .iter()
                    .map(|(l, h)| (l.clone(), Window(l.clone(), h.serial)))
                    .collect()
            })
        })
    }
    pub fn get_window(&self, label: &str) -> Option<Window> {
        on_main(|| host(label).ok().map(|h| Window(label.into(), h.serial)))
    }
    pub fn get_webview_window(&self, label: &str) -> Option<Window> {
        self.get_webview(label).and_then(|_| self.get_window(label))
    }
    pub fn webview_windows(&self) -> HashMap<String, Window> {
        self.windows()
            .into_iter()
            .filter(|(l, _)| self.get_webview(l).is_some())
            .collect()
    }
}
impl Window {
    pub fn label(&self) -> &str {
        &self.0
    }
    pub fn webview(&self) -> Webview {
        on_main(|| {
            if self.host().is_ok() {
                Webview::current(&self.0)
            } else {
                Webview::closed(&self.0)
            }
        })
    }
    pub(super) fn host(&self) -> Result<Rc<Host>> {
        let h = host(&self.0)?;
        if self.1 != h.serial {
            return Err("The window has closed.".into());
        }
        Ok(h)
    }
    fn with<T: Send>(&self, f: impl FnOnce(Ptr) -> T + Send) -> Result<T> {
        on_main(|| {
            let h = self.host()?;
            Ok(f(h.window.as_ptr()))
        })
    }
    pub fn ns_window(&self) -> Result<Ptr> {
        if !is_main() {
            return Err("AppKit requires the main thread".into());
        }
        Ok(self.host()?.window.as_ptr())
    }
    fn state(&self) -> Result<WindowState> {
        self.with(|w| unsafe { otto_state(w) })
    }
    pub fn is_focused(&self) -> Result<bool> {
        Ok(self.state()?.key)
    }
    pub fn is_visible(&self) -> Result<bool> {
        Ok(self.state()?.visible)
    }
    pub fn is_minimized(&self) -> Result<bool> {
        Ok(self.state()?.minimized)
    }
    pub fn is_maximized(&self) -> Result<bool> {
        Ok(self.state()?.zoomed)
    }
    pub fn is_fullscreen(&self) -> Result<bool> {
        Ok(self.state()?.full)
    }
    pub fn is_always_on_top(&self) -> Result<bool> {
        Ok(self.state()?.top)
    }
    pub fn scale_factor(&self) -> Result<f64> {
        Ok(self.state()?.scale)
    }
    pub fn outer_position(&self) -> Result<PhysicalPosition<i32>> {
        let s = self.state()?;
        Ok(s.frame.physical(s.scale).position)
    }
    pub fn outer_size(&self) -> Result<PhysicalSize<u32>> {
        let s = self.state()?;
        Ok(s.frame.physical(s.scale).size)
    }
    pub fn inner_position(&self) -> Result<PhysicalPosition<i32>> {
        let s = self.state()?;
        Ok(s.content.physical(s.scale).position)
    }
    pub fn inner_size(&self) -> Result<PhysicalSize<u32>> {
        let s = self.state()?;
        Ok(s.content.physical(s.scale).size)
    }
    pub fn current_monitor(&self) -> Result<Option<Monitor>> {
        let idx = self.state()?.screen;
        Ok(app().available_monitors()?.into_iter().nth(idx as usize))
    }
    pub fn set_position(&self, pos: impl Into<Position>) -> Result<()> {
        let pos = pos.into();
        self.with(|w| unsafe {
            let p = pos.to_logical::<f64>(otto_state(w).scale);
            otto_position(w, p.x, p.y)
        })
    }
    pub fn set_size(&self, size: impl Into<Size>) -> Result<()> {
        let size = size.into();
        self.with(|w| unsafe {
            let s = size.to_logical::<f64>(otto_state(w).scale);
            otto_size(w, s.width, s.height)
        })
    }
    pub fn set_min_size(&self, min: Option<LogicalSize<f64>>) -> Result<()> {
        let s = min.unwrap_or_default();
        self.with(|w| unsafe { otto_min_size(w, s.width, s.height) })
    }
    pub fn set_badge_count(&self, count: Option<i64>) -> Result<()> {
        self.with(|_| unsafe { otto_badge(count.unwrap_or_default()) })
    }
    pub fn set_always_on_top(&self, on: bool) -> Result<()> {
        self.with(|w| unsafe { otto_top(w, on) })
    }
    pub fn set_fullscreen(&self, on: bool) -> Result<()> {
        self.with(|w| unsafe {
            if otto_state(w).full != on {
                otto_full(w)
            }
        })
    }
    pub fn toggle_maximize(&self) -> Result<()> {
        self.with(|w| unsafe { otto_zoom(w) })
    }
    pub fn maximize(&self) -> Result<()> {
        if !self.is_maximized()? {
            self.toggle_maximize()?
        }
        Ok(())
    }
    pub fn unmaximize(&self) -> Result<()> {
        if self.is_maximized()? {
            self.toggle_maximize()?
        }
        Ok(())
    }
    pub fn minimize(&self) -> Result<()> {
        self.with(|w| unsafe { otto_minimize(w) })
    }
    pub fn unminimize(&self) -> Result<()> {
        self.with(|w| unsafe { otto_unminimize(w) })
    }
    pub fn start_drag(&self) -> Result<()> {
        self.with(|w| unsafe { otto_drag(w) })
    }
    pub fn show(&self) -> Result<()> {
        self.with(|w| unsafe { otto_show(w) })
    }
    pub fn hide(&self) -> Result<()> {
        self.with(|w| unsafe { otto_hide(w) })
    }
    pub fn set_focus(&self) -> Result<()> {
        self.with(|w| unsafe { otto_focus(w) })?;
        on_main(|| {
            self.host()?;
            if let Some(v) = app().get_webview(&self.0) {
                v.set_focus()?
            }
            Ok(())
        })
    }
    pub fn reload(&self) -> Result<()> {
        self.webview().reload()
    }
    pub fn navigate(&self, url: Url) -> Result<()> {
        self.webview().navigate(url)
    }
    pub fn with_webview(&self, f: impl FnOnce(PlatformView) + Send + 'static) -> Result<()> {
        self.webview().with_webview(f)
    }
    pub fn on_window_event(&self, f: impl FnOnce(&WindowEvent) + Send + 'static) {
        on_main(|| {
            if let Ok(h) = self.host() {
                h.closed
                    .borrow_mut()
                    .push(Box::new(move || f(&WindowEvent::Destroyed)))
            }
        });
    }
    pub fn close(&self) -> Result<()> {
        on_main(|| {
            if self.webview().guarded() {
                return self
                    .webview()
                    .emit("otto://close-requested", &serde_json::Value::Null);
            }
            self.finish_close()
        })
    }
    pub fn finish_close(&self) -> Result<()> {
        on_main(|| {
            self.host()?;
            let api = CloseRequest::default();
            super::event(RunEvent::WindowEvent {
                label: self.0.clone(),
                event: WindowEvent::CloseRequested { api: api.clone() },
            });
            if api.0.get() {
                return Ok(());
            }
            self.destroy()
        })
    }
    pub fn destroy(&self) -> Result<()> {
        on_main(|| {
            if self.host().is_err() {
                return Ok(());
            }
            let Some(h) = HOSTS.with_borrow_mut(|hosts| hosts.remove(&self.0)) else {
                return Ok(());
            };
            super::webview::remove_owned(self);
            for f in h.closed.take() {
                f()
            }
            drop(h);
            super::event(RunEvent::WindowEvent {
                label: self.0.clone(),
                event: WindowEvent::Destroyed,
            });
            Ok(())
        })
    }
}

pub struct WindowBuilder {
    label: String,
    title: String,
    pub(super) size: (f64, f64),
    min: (f64, f64),
    pub(super) visible: bool,
    pub(super) panel: bool,
    pub(super) overlay: bool,
    pub(super) transparent: bool,
}
impl WindowBuilder {
    pub fn new(_: &AppHandle, label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            title: "Otto".into(),
            size: (1280., 800.),
            min: (1., 1.),
            visible: true,
            panel: false,
            overlay: false,
            transparent: false,
        }
    }
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = title.into();
        self
    }
    pub fn inner_size(mut self, w: f64, h: f64) -> Self {
        self.size = (w, h);
        self
    }
    pub fn min_inner_size(mut self, w: f64, h: f64) -> Self {
        self.min = (w, h);
        self
    }
    pub fn visible(mut self, v: bool) -> Self {
        self.visible = v;
        self
    }
    pub fn build(self) -> Result<Window> {
        on_main(move || {
            if host(&self.label).is_ok() {
                return Err("Window already exists".into());
            }
            let label = CString::new(self.label.as_str()).map_err(err)?;
            let title = CString::new(self.title).map_err(err)?;
            let ptr = unsafe {
                otto_create(
                    label.as_ptr(),
                    title.as_ptr(),
                    self.size.0,
                    self.size.1,
                    self.min.0,
                    self.min.1,
                    self.panel,
                    self.overlay,
                    self.transparent,
                )
            };
            let w = register(self.label, ptr, None)?;
            if self.visible {
                w.set_focus()?
            }
            Ok(w)
        })
    }
}

/// The vibrancy library needs a borrowed NSView. Keep its owning Rc alive
/// across the call, including if a nested event closes the window.
impl Window {
    pub fn vibrancy(&self, material: window_vibrancy::NSVisualEffectMaterial, radius: Option<f64>) {
        on_main(|| {
            if let Ok(h) = self.host() {
                let _ = window_vibrancy::clear_vibrancy(&*h);
                let state = radius.map(|_| window_vibrancy::NSVisualEffectState::Active);
                let _ = window_vibrancy::apply_vibrancy(&*h, material, state, radius);
            }
        })
    }
}
