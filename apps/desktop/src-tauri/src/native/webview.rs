use super::*;
use std::{ffi::c_void, path::PathBuf};
use wry::{
    NewWindowFeatures, NewWindowResponse, WebView, WebViewBuilderExtDarwin, WebViewBuilderExtMacos,
    WebViewExtDarwin, WebViewExtMacOS,
};

// A label can be reused after closing a pane or tab. Keep outstanding
// commands, load callbacks and replies bound to the exact original view.
static NEXT_VIEW: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

struct View {
    serial: u64,
    document: Cell<u64>,
    committed: tokio::sync::watch::Receiver<bool>,
    order: RefCell<bridge::Order>,
    exports: RefCell<std::sync::Arc<download::Document>>,
    parent: RefCell<Window>,
    local: bool,
    guard: Cell<bool>,
    inner: WebView,
}
extern "C" {
    fn otto_local_frames(view: *mut c_void);
    fn otto_remote_downloads(view: *mut c_void);
}
fn ptr(view: &WebView) -> *mut c_void {
    objc2::rc::Retained::as_ptr(&view.webview())
        .cast_mut()
        .cast()
}
impl Drop for View {
    fn drop(&mut self) {
        self.exports.get_mut().invalidate();
        // Answers WebKit's open questions while the view can still hear them.
        // Does nothing for a view that is not a browser tab.
        unsafe { crate::browser_page::detach(ptr(&self.inner)) };
        unsafe { window::otto_detach(ptr(&self.inner)) }
    }
}
thread_local! {
    static VIEWS:RefCell<HashMap<String,Rc<View>>>=RefCell::new(HashMap::new());
}
pub(super) fn remove_owned(parent: &Window) {
    for v in app().webviews().into_values() {
        if &v.window() == parent {
            let _ = v.close();
        }
    }
}
#[derive(Clone)]
pub struct Webview(String, u64);
/// A WKWebView outlives its document across reloads. Keep queued child
/// operations tied to the page that requested them, even after an await.
pub(crate) struct Document {
    pub view: Webview,
    generation: u64,
}
impl Document {
    /// Check and mutate on the main queue in one operation. A navigation
    /// must not commit between validation and showing a native child.
    pub fn with_window<T: Send>(&self, f: impl FnOnce(Window) -> Result<T> + Send) -> Result<T> {
        self.view.with(|v| {
            if v.document.get() != self.generation {
                return Err("The calling page has reloaded.".into());
            }
            let parent = v.parent.borrow().clone();
            f(parent)
        })
    }
}
pub struct PlatformView(*mut c_void);
impl PlatformView {
    pub fn inner(&self) -> *mut c_void {
        self.0
    }
}
impl Webview {
    pub(super) fn reserve(&self, command: &str) -> Result<(Document, bridge::Turn)> {
        self.with(|view| {
            let caller = Document {
                view: self.clone(),
                generation: view.document.get(),
            };
            Ok((caller, view.order.borrow_mut().reserve(command)))
        })
    }
    pub(super) fn closed(label: &str) -> Self {
        Self(label.into(), 0)
    }
    pub(super) fn current(label: &str) -> Self {
        app()
            .get_webview(label)
            .unwrap_or_else(|| Self::closed(label))
    }
    pub fn label(&self) -> &str {
        &self.0
    }
    pub fn app_handle(&self) -> AppHandle {
        app()
    }
    fn is_live(&self) -> bool {
        self.with(|_| Ok(())).is_ok()
    }
    fn with<T: Send>(&self, f: impl FnOnce(&View) -> Result<T> + Send) -> Result<T> {
        on_main(|| {
            let v = VIEWS
                .with_borrow(|views| {
                    views
                        .get(&self.0)
                        .filter(|view| view.serial == self.1)
                        .cloned()
                })
                .ok_or("View is closed")?;
            f(&v)
        })
    }
    pub fn window(&self) -> Window {
        self.with(|v| Ok(v.parent.borrow().clone()))
            .unwrap_or_default()
    }
    pub fn set_focus(&self) -> Result<()> {
        self.with(|v| v.inner.focus().map_err(err))
    }
    pub fn clear_all_browsing_data(&self) -> Result<()> {
        self.with(|v| v.inner.clear_all_browsing_data().map_err(err))
    }
    pub fn is_devtools_open(&self) -> bool {
        self.with(|v| Ok(v.inner.is_devtools_open()))
            .unwrap_or(false)
    }
    pub fn close(&self) -> Result<()> {
        on_main(|| {
            let old = VIEWS.with_borrow_mut(|views| {
                if views.get(&self.0).is_some_and(|v| v.serial == self.1) {
                    views.remove(&self.0)
                } else {
                    None
                }
            });
            if old.is_some() {
                crate::browser::closed_view(self.label());
            }
            drop(old);
            Ok(())
        })
    }
    pub fn reparent(&self, w: &Window) -> Result<()> {
        self.with(|v| {
            let parent = w.host()?;
            unsafe { window::otto_attach(parent.container.as_ptr(), ptr(&v.inner)) };
            *v.parent.borrow_mut() = w.clone();
            Ok(())
        })
    }
    pub fn with_webview(&self, f: impl FnOnce(PlatformView) + Send) -> Result<()> {
        self.with(|v| {
            f(PlatformView(ptr(&v.inner)));
            Ok(())
        })
    }
    pub fn show(&self) -> Result<()> {
        self.with(|v| v.inner.set_visible(true).map_err(err))
    }
    pub fn hide(&self) -> Result<()> {
        self.with(|v| v.inner.set_visible(false).map_err(err))
    }
    pub fn set_auto_resize(&self, fill: bool) -> Result<()> {
        self.with(|v| {
            unsafe { window::otto_autosize(ptr(&v.inner), fill) };
            Ok(())
        })
    }
    pub fn size(&self) -> Result<PhysicalSize<u32>> {
        self.with(|v| {
            Ok(v.inner
                .bounds()
                .map_err(err)?
                .size
                .to_physical(self.window().scale_factor()?))
        })
    }
    pub fn set_bounds(&self, r: Rect) -> Result<()> {
        self.with(|v| v.inner.set_bounds(r).map_err(err))
    }
    pub fn set_position(&self, p: impl Into<Position>) -> Result<()> {
        let position = p.into();
        self.with(|v| {
            v.inner
                .set_bounds(Rect {
                    position,
                    ..v.inner.bounds().map_err(err)?
                })
                .map_err(err)
        })
    }
    pub fn set_size(&self, s: impl Into<Size>) -> Result<()> {
        let size = s.into();
        self.with(|v| {
            v.inner
                .set_bounds(Rect {
                    size,
                    ..v.inner.bounds().map_err(err)?
                })
                .map_err(err)
        })
    }
    pub fn eval(&self, js: impl AsRef<str>) -> Result<()> {
        let js = js.as_ref();
        self.with(|v| v.inner.evaluate_script(js).map_err(err))
    }
    /// Wry buffers the script body before the first WebKit commit but discards
    /// its return callback. Wait without holding either the view or main queue.
    /// Dropping an unopened tab cancels the wait.
    pub(crate) async fn first_commit(&self) -> Result<()> {
        let mut ready = self.with(|v| Ok(v.committed.clone()))?;
        ready
            .wait_for(|committed| *committed)
            .await
            .map_err(|_| "Tab closed before its page loaded".to_owned())?;
        Ok(())
    }
    pub fn eval_with_callback(
        &self,
        js: impl AsRef<str>,
        f: impl Fn(String) + Send + 'static,
    ) -> Result<()> {
        let js = js.as_ref();
        self.with(|v| v.inner.evaluate_script_with_callback(js, f).map_err(err))
    }
    pub fn reload(&self) -> Result<()> {
        self.with(|v| v.inner.reload().map_err(err))
    }
    pub fn navigate(&self, url: Url) -> Result<()> {
        self.with(|v| v.inner.load_url(url.as_str()).map_err(err))
    }
    pub fn url(&self) -> Result<Url> {
        self.with(|v| Url::parse(&v.inner.url().map_err(err)?).map_err(err))
    }
    pub fn zoom(&self, scale: f64) -> Result<()> {
        if !(0.5..=3.).contains(&scale) {
            return Err("Invalid zoom".into());
        }
        self.with(|v| v.inner.zoom(scale).map_err(err))
    }
    pub(super) fn guarded(&self) -> bool {
        self.with(|v| Ok(v.guard.get())).unwrap_or(false)
    }
    pub(super) fn exports(&self) -> Result<std::sync::Arc<download::Document>> {
        self.with(|v| Ok(v.exports.borrow().clone()))
    }
    fn end_document(&self) {
        let _ = self.with(|v| {
            let previous = v.document.get();
            v.document.set(previous.wrapping_add(1));
            v.exports.take().invalidate();
            v.guard.set(false);
            // The new shell starts with no active browser or remote pane.
            // WebKit reloads do not run Svelte's component unmount handlers.
            // A navigation in a child must never hide its owner's other tabs.
            let parent = v.parent.borrow().clone();
            if previous != 0 && v.local && parent.label() == self.label() {
                crate::browser::browser_hide_all(app(), parent.clone());
                crate::remote_otto::pane::close_for_document(&parent);
            }
            Ok(())
        });
    }
    pub(super) fn guard(&self, on: bool) -> Result<()> {
        self.with(|v| {
            v.guard.set(on);
            Ok(())
        })
    }
    pub(super) fn emit(&self, event: &str, payload: &serde_json::Value) -> Result<()> {
        self.with(|v| {
            if !v.local {
                return Err("External views do not receive native events".into());
            }
            let pair = serde_json::to_string(&(event, payload)).map_err(err)?;
            v.inner
                .evaluate_script(&format!("window.__OTTO_DESKTOP__?.receive(...{pair})"))
                .map_err(err)
        })
    }
}
impl AppHandle {
    pub fn get_webview(&self, label: &str) -> Option<Webview> {
        on_main(|| {
            VIEWS.with_borrow(|views| views.get(label).map(|v| Webview(label.into(), v.serial)))
        })
    }
    pub fn webviews(&self) -> HashMap<String, Webview> {
        on_main(|| {
            VIEWS.with_borrow(|views| {
                views
                    .iter()
                    .map(|(l, v)| (l.clone(), Webview(l.clone(), v.serial)))
                    .collect()
            })
        })
    }
    pub async fn remove_profile(&self, id: [u8; 16]) -> Result<()> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.run_on_main_thread(move || {
            WebView::remove_data_store(&id, move |result| {
                let _ = tx.send(result.map_err(err));
            })
        })?;
        rx.await.map_err(err)?
    }
}
impl Window {
    pub fn add_child(
        &self,
        b: WebviewBuilder,
        p: impl Into<Position>,
        s: impl Into<Size>,
    ) -> Result<Webview> {
        b.install(
            self,
            Some(Rect {
                position: p.into(),
                size: s.into(),
            }),
        )
    }
}

pub enum WebviewUrl {
    App(PathBuf),
    External(Url),
    /// An external view that loads nothing itself: WebKit, a saved state or a
    /// local file fills it.
    Blank,
}
/// A `WKWebViewConfiguration` made by WebKit for a window a page opened.
struct Configuration(*mut c_void);
// SAFETY: only read on the main thread, inside the request that supplied it.
unsafe impl Send for Configuration {}
type Navigation = Box<dyn Fn(&Url) -> bool + Send>;
type Popup = Box<dyn Fn(Url, NewWindowFeatures) -> NewWindowResponse + Send>;
type Load = Box<dyn Fn(PageLoadEvent, &Url) + Send>;
pub struct WebviewBuilder {
    label: String,
    url: WebviewUrl,
    init: Vec<String>,
    transparent: bool,
    first: bool,
    throttle: Option<wry::BackgroundThrottlingPolicy>,
    private: bool,
    profile: Option<[u8; 16]>,
    nav: Option<Navigation>,
    popup: Option<Popup>,
    load: Option<Load>,
    deny_downloads: bool,
    downloads_from: Option<Url>,
    user_agent: Option<&'static str>,
    configuration: Option<Configuration>,
}
impl WebviewBuilder {
    pub fn new(label: impl Into<String>, url: WebviewUrl) -> Self {
        Self {
            label: label.into(),
            url,
            init: vec![],
            transparent: false,
            first: false,
            throttle: None,
            private: false,
            profile: None,
            nav: None,
            popup: None,
            load: None,
            deny_downloads: false,
            downloads_from: None,
            user_agent: None,
            configuration: None,
        }
    }
    pub fn transparent(mut self, v: bool) -> Self {
        self.transparent = v;
        self
    }
    pub fn accept_first_mouse(mut self, v: bool) -> Self {
        self.first = v;
        self
    }
    pub fn background_throttling(mut self, v: wry::BackgroundThrottlingPolicy) -> Self {
        self.throttle = Some(v);
        self
    }
    pub fn initialization_script(mut self, s: impl Into<String>) -> Self {
        self.init.push(s.into());
        self
    }
    pub fn user_agent(mut self, v: &'static str) -> Self {
        self.user_agent = Some(v);
        self
    }
    /// Keep a page's new window tied to the page that opened it.
    ///
    /// # Safety
    /// `v` is the live configuration WebKit passed for that window.
    pub unsafe fn configuration(mut self, v: *mut c_void) -> Self {
        self.configuration = Some(Configuration(v));
        self
    }
    pub fn incognito(mut self, v: bool) -> Self {
        self.private = v;
        self
    }
    pub fn profile_identifier(mut self, v: [u8; 16]) -> Self {
        self.profile = Some(v);
        self
    }
    pub fn on_navigation(mut self, f: impl Fn(&Url) -> bool + Send + 'static) -> Self {
        self.nav = Some(Box::new(f));
        self
    }
    pub fn on_page_load(mut self, f: impl Fn(PageLoadEvent, &Url) + Send + 'static) -> Self {
        self.load = Some(Box::new(f));
        self
    }
    pub fn on_new_window(
        mut self,
        f: impl Fn(Url, NewWindowFeatures) -> NewWindowResponse + Send + 'static,
    ) -> Self {
        self.popup = Some(Box::new(f));
        self
    }
    pub fn deny_downloads(mut self) -> Self {
        self.deny_downloads = true;
        self
    }
    /// Save downloads served by `origin` (its own http(s), blob: and data:
    /// URLs) into ~/Downloads and reveal each finished file in Finder; every
    /// other download is refused.
    pub fn downloads_from(mut self, origin: Url) -> Self {
        self.downloads_from = Some(origin);
        self
    }
    pub(super) fn install(self, parent: &Window, bounds: Option<Rect>) -> Result<Webview> {
        on_main(move || {
            let label = self.label;
            if app().get_webview(&label).is_some() {
                return Err("View already exists".into());
            }
            let host = parent.host()?;
            let (local, url) = match self.url {
                WebviewUrl::App(path) => (true, Some(assets::local_url(&path)?)),
                WebviewUrl::External(url) => (false, Some(url)),
                WebviewUrl::Blank => (false, None),
            };
            let serial = NEXT_VIEW.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let view = Webview(label.clone(), serial);
            let mut b = wry::WebViewBuilder::new()
                .with_transparent(self.transparent)
                .with_accept_first_mouse(self.first)
                .with_incognito(self.private)
                .with_focused(bounds.is_none())
                .with_devtools(
                    cfg!(debug_assertions) || (!local && label.starts_with(crate::browser::PREFIX)),
                );
            if let Some(url) = url {
                b = b.with_url(url.as_str())
            }
            if let Some(agent) = self.user_agent {
                b = b.with_user_agent(agent)
            }
            if let Some(Configuration(raw)) = self.configuration {
                // SAFETY: see `configuration`.
                let shared = unsafe { objc2::rc::Retained::retain(raw.cast()) }
                    .ok_or("WebKit gave no window configuration")?;
                b = b.with_webview_configuration(shared)
            }
            if let Some(p) = self.profile {
                b = b.with_data_store_identifier(p)
            }
            if let Some(t) = self.throttle {
                b = b.with_background_throttling(t)
            }
            if let Some(probe::Fixture::Scheme(scheme, html)) = probe::MODE.get() {
                b = b.with_custom_protocol(scheme.to_string(), move |_, _| {
                    http::Response::builder()
                        .header("Content-Type", "text/html")
                        .header("Content-Security-Policy", "default-src 'none'")
                        .body(std::borrow::Cow::Borrowed(html.as_bytes()))
                        .unwrap()
                });
            }
            let child = bounds.is_some();
            if let Some(r) = bounds {
                b = b.with_bounds(r)
            }
            if local {
                if probe::MODE.get().is_some() {
                    b = b.with_incognito(true)
                }
                let key = uuid::Uuid::new_v4().to_string();
                let script = bridge::bootstrap(&label, &key)?;
                let caller = view.clone();
                b = b
                    .with_custom_protocol(assets::SCHEME.into(), assets::serve)
                    .with_custom_protocol("otto-preview".into(), |_, req| {
                        crate::browser_file::preview(req.uri()).map(std::borrow::Cow::Borrowed)
                    })
                    .with_initialization_script(script)
                    .with_ipc_handler(move |req| bridge::receive(&caller, &key, req.body()));
                for js in self.init {
                    b = b.with_initialization_script(js)
                }
            }
            let nav = self.nav;
            let popup = self.popup;
            let load = self.load;
            let opening = view.clone();
            let loading = view.clone();
            let crashed = view.clone();
            let (commit, committed) = tokio::sync::watch::channel(false);
            b = b
                .with_navigation_handler(move |raw| {
                    Url::parse(&raw).is_ok_and(|u| {
                        (!local || assets::document(&u))
                            && nav.as_ref().is_none_or(|check| check(&u))
                    })
                })
                .with_new_window_req_handler(move |raw, features| {
                    match (&popup, Url::parse(&raw)) {
                        (Some(f), Ok(url)) if opening.is_live() => f(url, features),
                        _ => NewWindowResponse::Deny,
                    }
                })
                .with_on_page_load_handler(move |e, raw| {
                    // A late callback must not repopulate closed tab state
                    // or address another view that reused the same label.
                    if !loading.is_live() {
                        return;
                    }
                    commit.send_replace(true);
                    if matches!(e, PageLoadEvent::Started) {
                        loading.end_document();
                    }
                    if matches!(e, PageLoadEvent::Finished) {
                        if let Some(probe::Fixture::Rooms { loaded }) = probe::MODE.get() {
                            loaded(&loading);
                        }
                    }
                    if let (Some(f), Ok(u)) = (&load, Url::parse(&raw)) {
                        f(e, &u)
                    }
                })
                .with_on_web_content_process_terminate_handler(move || {
                    crashed.end_document();
                    crate::lifecycle::durable(&format!(
                        "WebContent stopped for {}. Reloading",
                        crashed.label()
                    ));
                    let _ = crashed.reload();
                });
            let remote_downloads = self.downloads_from.is_some();
            if let Some(origin) = self.downloads_from {
                b = b
                    .with_download_started_handler(move |url, path| {
                        match crate::downloads::destination(&origin, &url, path) {
                            Some(target) => {
                                *path = target;
                                true
                            }
                            None => false,
                        }
                    })
                    .with_download_completed_handler(|_, path, ok| {
                        crate::downloads::finished(path, ok)
                    });
            } else if self.deny_downloads {
                b = b.with_download_started_handler(|_, _| false)
            }
            let inner = b.build_as_child(&*host).map_err(err)?;
            if remote_downloads {
                // data: downloads only from the daemon's top-level document.
                unsafe { otto_remote_downloads(ptr(&inner)) };
            }
            if local {
                // Register on the Wry class before installing the local-only
                // forwarding delegate. Paired/guest views use Wry directly.
                crate::room_trust::install(ptr(&inner));
                unsafe { otto_local_frames(ptr(&inner)) };
            }
            if !child {
                unsafe { window::otto_autosize(ptr(&inner), true) }
            }
            VIEWS.with_borrow_mut(|views| {
                views.insert(
                    label,
                    Rc::new(View {
                        serial,
                        document: Cell::new(0),
                        committed,
                        order: RefCell::default(),
                        exports: RefCell::default(),
                        parent: RefCell::new(parent.clone()),
                        local,
                        guard: Cell::new(false),
                        inner,
                    }),
                )
            });
            Ok(view)
        })
    }
}

/// Construction runs on the main queue as a single operation so the view
/// and native window either both become visible or both get released.
pub struct WebviewWindowBuilder {
    window: WindowBuilder,
    view: WebviewBuilder,
}
impl WebviewWindowBuilder {
    pub fn new(app: &AppHandle, label: impl Into<String>, url: WebviewUrl) -> Self {
        let label = label.into();
        Self {
            window: WindowBuilder::new(app, &label),
            view: WebviewBuilder::new(label, url),
        }
    }
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.window = self.window.title(title);
        self
    }
    pub fn inner_size(mut self, w: f64, h: f64) -> Self {
        self.window = self.window.inner_size(w, h);
        self
    }
    pub fn min_inner_size(mut self, w: f64, h: f64) -> Self {
        self.window = self.window.min_inner_size(w, h);
        self
    }
    pub fn panel(mut self) -> Self {
        self.window.panel = true;
        self
    }
    pub fn overlay(mut self) -> Self {
        self.window.overlay = true;
        self
    }
    pub fn visible(mut self, v: bool) -> Self {
        self.window.visible = v;
        self
    }
    pub fn transparent(mut self, v: bool) -> Self {
        self.window.transparent = v;
        self.view = self.view.transparent(v);
        self
    }
    pub fn accept_first_mouse(mut self, v: bool) -> Self {
        self.view = self.view.accept_first_mouse(v);
        self
    }
    pub fn background_throttling(mut self, v: wry::BackgroundThrottlingPolicy) -> Self {
        self.view = self.view.background_throttling(v);
        self
    }
    pub fn initialization_script(mut self, s: impl Into<String>) -> Self {
        self.view = self.view.initialization_script(s);
        self
    }
    pub fn incognito(mut self, v: bool) -> Self {
        self.view = self.view.incognito(v);
        self
    }
    pub fn profile_identifier(mut self, v: [u8; 16]) -> Self {
        self.view = self.view.profile_identifier(v);
        self
    }
    pub fn on_navigation(mut self, f: impl Fn(&Url) -> bool + Send + 'static) -> Self {
        self.view = self.view.on_navigation(f);
        self
    }
    pub fn on_page_load(mut self, f: impl Fn(PageLoadEvent, &Url) + Send + 'static) -> Self {
        self.view = self.view.on_page_load(f);
        self
    }
    pub fn on_new_window(
        mut self,
        f: impl Fn(Url, NewWindowFeatures) -> NewWindowResponse + Send + 'static,
    ) -> Self {
        self.view = self.view.on_new_window(f);
        self
    }
    pub fn deny_downloads(mut self) -> Self {
        self.view = self.view.deny_downloads();
        self
    }
    pub fn downloads_from(mut self, origin: Url) -> Self {
        self.view = self.view.downloads_from(origin);
        self
    }
    pub fn build(self) -> Result<WebviewWindow> {
        on_main(move || {
            let visible = self.window.visible;
            let w = if self.view.label == "main" && probe::MODE.get().is_some() {
                let w = app().get_window("main").ok_or("Missing Rune window")?;
                let (width, height) = self.window.size;
                w.set_size(LogicalSize::new(width, height))?;
                w
            } else {
                self.window.visible(false).build()?
            };
            if let Err(e) = self.view.install(&w, None) {
                let _ = w.destroy();
                return Err(e);
            }
            if visible {
                w.set_focus()?
            }
            Ok(w)
        })
    }
}
