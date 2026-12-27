//! Native command boundary. The view, window and app always come from the
//! receiving WebKit instance. No client-supplied identity is authoritative.
use super::*;
use base64::Engine;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;
use std::{
    ffi::{c_char, CString},
    sync::{
        atomic::{AtomicU64, Ordering},
        LazyLock, Mutex,
    },
};
use tokio::sync::{oneshot, watch};

/// Only known, locally constructed views may install a bridge. Check the
/// webview itself. A remote browser child shares its host's NSWindow.
pub(crate) fn local_view(label: &str) -> bool {
    fn numbered(label: &str, prefix: &str) -> bool {
        label
            .strip_prefix(prefix)
            .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
    }
    crate::panes_policy::host_label(label)
        || label
            .strip_prefix("otto-pane-")
            .is_some_and(crate::panes_policy::host_label)
        || matches!(
            label,
            crate::bar::LABEL
                | crate::tray::POPOVER_LABEL
                | crate::clipboard::LABEL
                | "otto-ide-window"
        )
        || [crate::popout::PREFIX, "host-room-", "ide-"]
            .into_iter()
            .any(|prefix| numbered(label, prefix))
}

pub(crate) fn permits(label: &str, command: &str) -> bool {
    local_view(label)
        && (label != crate::clipboard::LABEL || command.starts_with("clipboard_"))
        && (!command.starts_with("screen_") || crate::screen::allowed(label))
}

pub fn bootstrap(label: &str, key: &str) -> Result<String> {
    if !local_view(label) {
        return Err("This view cannot access the desktop bridge".into());
    }
    let params = serde_json::to_string(&(label, key)).map_err(err)?;
    Ok(format!("{}(...{params});", include_str!("bridge.js")))
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Call {
    id: u64,
    key: String,
    document_id: String,
    command: String,
    args: Value,
}

/// Assign order on the WebKit callback thread before Tokio can reorder work.
/// One sender per mutation lives until that mutation finishes (including a
/// failure). A reader can wait on that sender without blocking later writes.
#[derive(Default)]
pub(super) struct Order(Option<watch::Receiver<()>>);

#[derive(Default)]
pub(super) struct Turn {
    previous: Option<watch::Receiver<()>>,
    release: Option<watch::Sender<()>>,
}
impl Order {
    pub(super) fn reserve(&mut self, name: &str) -> Turn {
        // Keep network, permissions, file access and provider work independent.
        if name == "browser_read_local_file" {
            return Turn::default();
        }
        // An action can wait for a person (a Save sheet) or for the page.
        // A picture of a screen comes after what was done to it before.
        if matches!(name, "browser_eval" | "browser_action" | "screen_snapshot") {
            return Turn {
                previous: self.0.clone(),
                release: None,
            };
        }
        if ![
            "browser_",
            "screen_",
            "window_",
            "pane_",
            "bar_",
            "tray_",
            "keep_awake_",
            "shortcuts_",
            "snip_",
            "view_zoom",
            "set_badge_count",
            "update_remote_pane",
            "close_remote_pane",
        ]
        .iter()
        .any(|prefix| name.starts_with(prefix))
        {
            return Turn::default();
        }
        let (tx, rx) = watch::channel(());
        Turn {
            previous: self.0.replace(rx),
            release: Some(tx),
        }
    }
}
impl Turn {
    async fn begin(self) -> Option<watch::Sender<()>> {
        if let Some(mut previous) = self.previous {
            // The sender is never cloned or sent a value. Closing it releases
            // all waiters even if the previous command unwound.
            let _ = previous.changed().await;
        }
        self.release
    }
}

pub fn receive(view: &Webview, key: &str, body: &str) {
    let Ok(call) = serde_json::from_str::<Call>(body) else {
        return;
    };
    if call.key != key || !view.url().is_ok_and(|url| assets::document(&url)) {
        return;
    }
    let Call {
        id,
        document_id,
        command,
        args,
        ..
    } = call;
    // Guard transitions must respect the order of WebKit messages. A late
    // unsubscribe must never clear a new editor's unsaved-changes guard.
    if command == "window_guard" && permits(view.label(), &command) {
        let result = arg::<bool>(&args, "enabled")
            .and_then(|on| view.guard(on))
            .map(|()| Value::Null);
        reply(view, &document_id, id, result);
        return;
    }
    let Ok((caller, turn)) = view.reserve(&command) else {
        return;
    };
    // A reload can commit between this WebKit callback and the worker.
    // Never apply an old Save request to the replacement document.
    let export = if command == "save_export" {
        super::download::capture(view)
    } else {
        None
    };
    let recipient = view.clone();
    tokio::spawn(async move {
        let _release = turn.begin().await;
        let task = tokio::spawn(dispatch(caller, command, args, export));
        let result = task
            .await
            .unwrap_or_else(|_| Err("Desktop command stopped unexpectedly".into()));
        reply(&recipient, &document_id, id, result);
    });
}

fn reply(view: &Webview, document_id: &str, id: u64, result: Result<Value>) {
    let ok = result.is_ok();
    let value = result.unwrap_or_else(Value::String);
    if let Ok(reply) = serde_json::to_string(&(document_id, id, ok, value)) {
        let _ = view.eval(format!("window.__OTTO_DESKTOP__?.reply(...{reply})"));
    }
}

#[derive(Serialize)]
pub struct Binary(String);
impl Binary {
    pub fn new(bytes: Vec<u8>) -> Self {
        Self(base64::engine::general_purpose::STANDARD.encode(bytes))
    }
}
fn json(value: impl Serialize) -> Result<Value> {
    serde_json::to_value(value).map_err(err)
}
fn arg<T: DeserializeOwned>(args: &Value, key: &str) -> Result<T> {
    T::deserialize(&args[key]).map_err(|_| format!("Invalid or missing argument {key}"))
}
pub(crate) fn external(raw: &str) -> Result<Url> {
    let url = Url::parse(raw).map_err(|_| "Invalid URL")?;
    if !matches!(url.scheme(), "http" | "https" | "mailto") {
        return Err("Unsupported external URL".into());
    }
    Ok(url)
}
fn is_document(path: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 == 0)
        && path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| {
                matches!(
                    ext.to_ascii_lowercase().as_str(),
                    "txt"
                        | "md"
                        | "rs"
                        | "go"
                        | "c"
                        | "cpp"
                        | "h"
                        | "hpp"
                        | "cs"
                        | "swift"
                        | "kt"
                        | "java"
                        | "ts"
                        | "tsx"
                        | "css"
                        | "svelte"
                        | "vue"
                        | "json"
                        | "toml"
                        | "xml"
                        | "yaml"
                        | "yml"
                        | "log"
                        | "csv"
                        | "pdf"
                        | "png"
                        | "jpg"
                        | "jpeg"
                        | "heic"
                        | "gif"
                        | "webp"
                )
            })
}
fn open_item(path: &str, reveal: bool) -> Result<()> {
    let path = std::path::Path::new(path);
    if !path.is_absolute() || !path.exists() {
        return Err("Select a local file first".into());
    }
    // The IDE can ask to open a document. Applications, scripts, executable
    // files, and unknown types keep the Finder-only fallback.
    let path = path.canonicalize().map_err(err)?;
    if !reveal && !is_document(&path) {
        return Err("Reveal this item in Finder to choose an application.".into());
    }
    let mut cmd = std::process::Command::new("/usr/bin/open");
    if reveal {
        cmd.arg("-R");
    }
    if cmd.arg(path).status().map_err(err)?.success() {
        Ok(())
    } else {
        Err("Could not open the selected file".into())
    }
}

static NEXT: AtomicU64 = AtomicU64::new(1);
static NOTICES: LazyLock<Mutex<HashMap<u64, oneshot::Sender<i32>>>> =
    LazyLock::new(Default::default);
extern "C" {
    fn otto_notify(id: u64, cmd: i32, title: *const c_char, body: *const c_char);
}
#[no_mangle]
extern "C" fn otto_notification_result(id: u64, result: i32) {
    if let Some(tx) = NOTICES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&id)
    {
        let _ = tx.send(result);
    }
}
/// Shows a notice of the app's own. Nothing waits for it, and macOS leaves it out
/// when the person turned Otto's notifications off.
pub(crate) fn notify(title: &str, body: &str) {
    let (Ok(title), Ok(body)) = (CString::new(title), CString::new(body)) else {
        return;
    };
    // No one asks for the outcome of number 0.
    let _ = app().run_on_main_thread(move || unsafe {
        otto_notify(0, 2, title.as_ptr(), body.as_ptr());
    });
}
async fn notification(cmd: i32, options: &Value) -> Result<Value> {
    let title = CString::new(options["title"].as_str().unwrap_or("Otto")).map_err(err)?;
    let body = CString::new(options["body"].as_str().unwrap_or_default()).map_err(err)?;
    let (tx, rx) = oneshot::channel();
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    NOTICES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id, tx);
    on_main(|| unsafe { otto_notify(id, cmd, title.as_ptr(), body.as_ptr()) });
    let outcome = rx.await.map_err(err)?;
    if outcome < 0 {
        return Err("macOS notifications are unavailable.".into());
    }
    match cmd {
        0 => json(outcome == 1),
        1 => json(if outcome == 1 { "granted" } else { "denied" }),
        _ => Ok(Value::Null),
    }
}

async fn dispatch(
    caller: Document,
    command: String,
    args: Value,
    export: Option<super::download::Source>,
) -> Result<Value> {
    let webview = caller.view.clone();
    if !permits(webview.label(), &command) {
        return Err("This command is unavailable in this view.".into());
    }
    if let Some(mode) = probe::MODE.get() {
        match command.as_str() {
            "daemon_restart" if matches!(mode, probe::Fixture::Rooms { .. }) => {
                return json(probe::sentinel())
            }
            "windows_registry" => return json(["main"]),
            "open_room_window"
            | "get_host_room_context"
            | "open_host_room_window"
            | "view_zoom"
            | "window_close"
            | "window_destroy" => {}
            name if name.starts_with("pane_") => {}
            "browser_open" if args["url"] == "about:blank" => {}
            "browser_bounds" | "browser_eval" | "browser_show" | "browser_hide"
            | "browser_hide_all" | "browser_close" | "browser_close_all" => {}
            _ => return Err("Unavailable in an isolated desktop check".into()),
        }
    }
    let app = app();
    let window = webview.window();
    if window.label().is_empty() {
        return Err("The calling view has closed.".into());
    }
    match command.as_str() {
        "window_close" => json(window.close()?),
        "window_destroy" => json(window.finish_close()?),
        "window_drag" => json(window.start_drag()?),
        "window_toggle_maximize" => json(window.toggle_maximize()?),
        "window_focus" => json(window.set_focus()?),
        "view_zoom" => json(webview.zoom(arg(&args, "scale")?)?),
        "save_export" => {
            let source = export.ok_or("Exports are unavailable in this view.")?;
            super::download::save(&webview, source, arg(&args, "request")?).await
        }
        "pane_event" => json(crate::panes::leave_event(
            &webview,
            arg(&args, "target")?,
            arg(&args, "event")?,
            arg(&args, "payload")?,
        )?),
        "plugin:opener|open_url" => {
            let url = external(&arg::<String>(&args, "url")?)?;
            open::that(url.as_str()).map_err(err)?;
            Ok(Value::Null)
        }
        "plugin:opener|open_path" => json(open_item(&arg::<String>(&args, "path")?, false)?),
        "plugin:opener|reveal_item_in_dir" => {
            for path in arg::<Vec<String>>(&args, "paths")? {
                open_item(&path, true)?
            }
            Ok(Value::Null)
        }
        "plugin:notification|is_permission_granted" => notification(0, &Value::Null).await,
        "plugin:notification|request_permission" => notification(1, &Value::Null).await,
        "plugin:notification|notify" => notification(2, &args["options"]).await,
        "pane_open" => json(
            crate::panes::pane_open(app, webview, arg(&args, "route")?, arg(&args, "bounds")?)
                .await?,
        ),
        "pane_layout" => {
            crate::panes::pane_layout(app, webview, arg(&args, "bounds")?, arg(&args, "visible")?)
                .await?;
            Ok(Value::Null)
        }
        "pane_state" => json(crate::panes::pane_state(app, webview).await?),
        "pane_to_host" => {
            crate::panes::pane_to_host(app, webview, arg(&args, "message")?).await?;
            Ok(Value::Null)
        }
        "pane_to_guest" => {
            crate::panes::pane_to_guest(app, webview, arg(&args, "message")?).await?;
            Ok(Value::Null)
        }
        "pane_detach" => json(crate::panes::pane_detach(app, webview, arg(&args, "pane")?).await?),
        "pane_return" => json(crate::panes::pane_return(app, webview).await?),
        "pane_window_action" => json(
            crate::panes::pane_window_action(
                app,
                webview,
                arg(&args, "action")?,
                arg(&args, "monitor")?,
            )
            .await?,
        ),
        "pane_monitors" => json(crate::panes::pane_monitors(app, webview).await?),
        "pane_close" => {
            crate::panes::pane_close(app, webview).await?;
            Ok(Value::Null)
        }
        "pane_focus" => {
            crate::panes::pane_focus(app, webview, arg(&args, "pane")?).await?;
            Ok(Value::Null)
        }
        "daemon_status" => json(crate::supervisor::daemon_status().await),
        "daemon_start" => json(crate::supervisor::daemon_start(app).await?),
        "daemon_restart" => json(crate::supervisor::daemon_restart(app).await?),
        "daemon_install" => json(crate::supervisor::daemon_install().await?),
        "set_badge_count" => {
            crate::set_badge_count(webview, arg(&args, "count")?);
            Ok(Value::Null)
        }
        "browser_read_local_file" => json(
            crate::browser_file::browser_read_local_file(webview, arg(&args, "address")?).await?,
        ),
        "browser_eval" => json(
            crate::browser::browser_eval(app, &caller, arg(&args, "id")?, arg(&args, "js")?)
                .await?,
        ),
        "browser_action" => {
            crate::browser_page::browser_action(
                app,
                &caller,
                arg(&args, "id")?,
                arg(&args, "action")?,
                arg(&args, "value")?,
            )
            .await
        }
        "browser_clear_data" => {
            crate::browser::browser_clear_data(app, window)?;
            Ok(Value::Null)
        }
        name if name.starts_with("browser_") => caller.with_window(|window| {
            use crate::browser::*;
            use crate::browser_page::{browser_attach, browser_download, browser_open_file, Mode};
            match name {
                "browser_open" => browser_open(
                    app,
                    window,
                    arg(&args, "id")?,
                    arg(&args, "url")?,
                    Mode {
                        tabs: arg::<Option<bool>>(&args, "tabs")?.unwrap_or(false),
                        private: arg::<Option<bool>>(&args, "private")?.unwrap_or(false),
                    },
                    arg(&args, "x")?,
                    arg(&args, "y")?,
                    arg(&args, "width")?,
                    arg(&args, "height")?,
                )?,
                "browser_open_file" => {
                    return browser_open_file(
                        app,
                        window,
                        arg(&args, "id")?,
                        arg(&args, "path")?,
                        arg::<Option<bool>>(&args, "neighbours")?.unwrap_or(false),
                        arg(&args, "x")?,
                        arg(&args, "y")?,
                        arg(&args, "width")?,
                        arg(&args, "height")?,
                    )
                }
                "browser_attach" => browser_attach(
                    app,
                    window,
                    arg(&args, "id")?,
                    arg(&args, "x")?,
                    arg(&args, "y")?,
                    arg(&args, "width")?,
                    arg(&args, "height")?,
                )?,
                "browser_download" => {
                    browser_download(arg(&args, "download")?, arg(&args, "action")?)?
                }
                "browser_bounds" => browser_bounds(
                    app,
                    window,
                    arg(&args, "id")?,
                    arg(&args, "x")?,
                    arg(&args, "y")?,
                    arg(&args, "width")?,
                    arg(&args, "height")?,
                ),
                "browser_navigate" => {
                    browser_navigate(app, window, arg(&args, "id")?, arg(&args, "url")?)?
                }
                "browser_reload" => browser_reload(app, window, arg(&args, "id")?),
                "browser_show" => browser_show(app, window, arg(&args, "id")?),
                "browser_hide" => browser_hide(app, window, arg(&args, "id")?),
                "browser_hide_all" => browser_hide_all(app, window),
                "browser_close" => browser_close(app, window, arg(&args, "id")?),
                "browser_close_all" => browser_close_all(app, window),
                "browser_devtools" => browser_devtools(app, window, arg(&args, "id")?),
                _ => return Err("Unknown desktop command".into()),
            }
            Ok(Value::Null)
        }),
        "screen_open" => {
            let session = arg(&args, "session")?;
            let place = crate::screen::Place {
                x: arg(&args, "x")?,
                y: arg(&args, "y")?,
                width: arg(&args, "width")?,
                height: arg(&args, "height")?,
            };
            json(crate::screen::screen_open(caller, session, place).await?)
        }
        name if name.starts_with("screen_") => caller.with_window(|_| {
            use crate::screen::*;
            let page = &caller;
            match name {
                "screen_bounds" => json(screen_bounds(
                    page,
                    &arg::<String>(&args, "session")?,
                    Place {
                        x: arg(&args, "x")?,
                        y: arg(&args, "y")?,
                        width: arg(&args, "width")?,
                        height: arg(&args, "height")?,
                    },
                )?),
                "screen_visible" => json(screen_visible(
                    page,
                    &arg::<String>(&args, "session")?,
                    arg(&args, "visible")?,
                )?),
                "screen_focus" => json(screen_focus(page, &arg::<String>(&args, "session")?)?),
                "screen_show" => json(screen_show(
                    page,
                    &arg::<String>(&args, "session")?,
                    arg(&args, "target")?,
                )?),
                "screen_options" => json(screen_options(
                    page,
                    &arg::<String>(&args, "session")?,
                    Options {
                        view_only: arg(&args, "view_only")?,
                        all_shortcuts: arg(&args, "all_shortcuts")?,
                        actual: arg(&args, "actual")?,
                        max_side: arg(&args, "max_side")?,
                        clipboard: arg(&args, "clipboard")?,
                    },
                )?),
                "screen_send" => json(screen_send(
                    page,
                    &arg::<String>(&args, "session")?,
                    &arg::<String>(&args, "shortcut")?,
                )?),
                "screen_snapshot" => {
                    json(screen_snapshot(page, &arg::<String>(&args, "session")?)?)
                }
                "screen_fullscreen" => {
                    json(screen_fullscreen(page, &arg::<String>(&args, "session")?)?)
                }
                "screen_close" => json(screen_close(page, &arg::<String>(&args, "session")?)?),
                "screen_ask_shortcuts" => {
                    screen_ask_shortcuts();
                    Ok(Value::Null)
                }
                _ => Err("Unknown desktop command".into()),
            }
        }),
        "windows_registry" => json(crate::windows::windows_registry()),
        "snip_get_shortcut" => json(crate::snip::snip_get_shortcut(app)),
        "snip_set_shortcut" => {
            crate::snip::snip_set_shortcut(app, arg(&args, "accel")?)?;
            Ok(Value::Null)
        }
        "open_snip_window" => {
            crate::snip::open_snip_window(app, arg(&args, "snipId")?)?;
            Ok(Value::Null)
        }
        "shortcuts_list" => json(crate::shortcuts::shortcuts_list(app)),
        "shortcuts_set" => {
            crate::shortcuts::shortcuts_set(app, arg(&args, "id")?, arg(&args, "accel")?)?;
            Ok(Value::Null)
        }
        "shortcuts_reset" => {
            crate::shortcuts::shortcuts_reset(app, arg(&args, "id")?)?;
            Ok(Value::Null)
        }
        "bar_show" => {
            crate::bar::bar_show(app);
            Ok(Value::Null)
        }
        "bar_hide" => {
            crate::bar::bar_hide(app);
            Ok(Value::Null)
        }
        "bar_toggle" => {
            crate::bar::bar_toggle(app);
            Ok(Value::Null)
        }
        "bar_resize" => json(crate::bar::bar_resize(
            app,
            arg(&args, "height")?,
            arg(&args, "width")?,
            arg(&args, "radius")?,
        )?),
        "tray_set_status" => {
            crate::tray::tray_set_status(
                app,
                webview,
                arg(&args, "running")?,
                arg(&args, "needsYou")?,
            );
            Ok(Value::Null)
        }
        "tray_popover_hide" => {
            crate::tray::tray_popover_hide(app);
            Ok(Value::Null)
        }
        "tray_info" => json(crate::tray::tray_info(app)),
        "keep_awake_state" => json(crate::keep_awake::keep_awake_state()),
        "keep_awake_start" => json(crate::keep_awake::keep_awake_start(
            app,
            arg(&args, "minutes")?,
        )?),
        "keep_awake_stop" => json(crate::keep_awake::keep_awake_stop(app)),
        "clipboard_status" => json(crate::clipboard::clipboard_status()?),
        "clipboard_set" => json(
            crate::clipboard::clipboard_set(app, arg(&args, "enabled")?, arg(&args, "paused")?)
                .await?,
        ),
        "clipboard_clear" => json(crate::clipboard::clipboard_clear().await?),
        "clipboard_open_settings" => {
            crate::clipboard::clipboard_open_settings(arg(&args, "pane")?)?;
            Ok(Value::Null)
        }
        "clipboard_hide" => {
            crate::clipboard::clipboard_hide(app);
            Ok(Value::Null)
        }
        "clipboard_list" => json(crate::clipboard::clipboard_list(
            webview,
            arg(&args, "query")?,
            arg(&args, "kind")?,
        )?),
        "clipboard_text" => json(crate::clipboard::clipboard_text(
            webview,
            arg(&args, "id")?,
        )?),
        "clipboard_image" => json(
            crate::clipboard::clipboard_image(webview, arg(&args, "id")?, arg(&args, "thumb")?)
                .await?,
        ),
        "clipboard_icon" => {
            json(crate::clipboard::clipboard_icon(app, webview, arg(&args, "bundleId")?).await?)
        }
        "clipboard_paste" => json(
            crate::clipboard::clipboard_paste(
                app,
                webview,
                arg(&args, "id")?,
                arg(&args, "paste")?,
            )
            .await?,
        ),
        "clipboard_pin" => {
            crate::clipboard::clipboard_pin(webview, arg(&args, "id")?, arg(&args, "pinned")?)?;
            Ok(Value::Null)
        }
        "clipboard_delete" => {
            crate::clipboard::clipboard_delete(webview, arg(&args, "id")?)?;
            Ok(Value::Null)
        }
        "open_popout" => json(crate::popout::open_popout(
            app,
            arg(&args, "route")?,
            arg(&args, "title")?,
        )?),
        "open_in_otto" => {
            crate::popout::open_in_otto(app, arg(&args, "route")?)?;
            Ok(Value::Null)
        }
        "open_room_window" => {
            json(crate::rooms::open_room_window(app, webview, arg(&args, "url")?).await?)
        }
        "open_remote_otto" => {
            crate::remote_otto::open_remote_otto(
                app,
                webview,
                arg(&args, "origin")?,
                arg(&args, "fingerprint")?,
                arg(&args, "profile")?,
            )
            .await?;
            Ok(Value::Null)
        }
        "open_tailscale_otto" => {
            crate::remote_otto::open_tailscale_otto(
                app,
                webview,
                arg(&args, "origin")?,
                arg(&args, "profile")?,
            )
            .await?;
            Ok(Value::Null)
        }
        "check_tailscale_dns" => {
            json(crate::remote_otto::check_tailscale_dns(webview, arg(&args, "origin")?).await?)
        }
        "forget_remote_profile" => {
            crate::remote_otto::forget_remote_profile(
                app,
                webview,
                arg(&args, "origin")?,
                arg(&args, "fingerprint")?,
                arg(&args, "profile")?,
            )
            .await?;
            Ok(Value::Null)
        }
        "open_remote_pane" => {
            crate::remote_otto::pane::open_remote_pane(
                caller,
                arg(&args, "origin")?,
                arg(&args, "fingerprint")?,
                arg(&args, "profile")?,
                arg(&args, "mode")?,
                arg(&args, "bounds")?,
                arg(&args, "instance")?,
            )
            .await?;
            Ok(Value::Null)
        }
        "update_remote_pane" => {
            crate::remote_otto::pane::update_remote_pane(
                webview,
                arg(&args, "instance")?,
                arg(&args, "bounds")?,
                arg(&args, "visible")?,
            )
            .await?;
            Ok(Value::Null)
        }
        "close_remote_pane" => {
            crate::remote_otto::pane::close_remote_pane(webview, arg(&args, "instance")?).await?;
            Ok(Value::Null)
        }
        "open_host_room_window" => json(
            crate::host_rooms::open_host_room_window(
                app,
                webview,
                arg(&args, "origin")?,
                arg(&args, "credential")?,
            )
            .await?,
        ),
        "get_host_room_context" => json(crate::host_rooms::get_host_room_context(webview)?),
        "update_state" => json(crate::updater::update_state()),
        "update_check" => json(crate::updater::update_check(app, arg(&args, "quick")?).await),
        "update_download" => json(crate::updater::update_download(app)),
        "update_download_newer" => json(crate::updater::update_download_newer(app)),
        "update_restart" => {
            crate::updater::update_restart(app, arg(&args, "expectedVersion")?)?;
            Ok(Value::Null)
        }
        "update_set_auto" => json(crate::updater::update_set_auto(app, arg(&args, "on")?)),
        "update_set_prereleases" => json(crate::updater::update_set_prereleases(
            app,
            arg(&args, "on")?,
        )),
        "update_skip" => json(crate::updater::update_skip(app, arg(&args, "version")?)),
        "update_result_seen" => json(crate::updater::update_result_seen(app)),
        _ => Err("Unknown desktop command".into()),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn foreground_notice_requests_one_banner_list_entry_and_sound() {
        use block2::StackBlock;
        use objc2::{class, msg_send, rc::autoreleasepool};
        use objc2_foundation::NSObject;
        use std::cell::Cell;

        // Stand-ins keep this test independent of a bundle, permissions and
        // the user's notification center. The delegate reads no notice data.
        let placeholder = NSObject::new();
        let calls = Cell::new(0);
        let presentation = Cell::new(0);
        let complete = StackBlock::new(|options: usize| {
            calls.set(calls.get() + 1);
            presentation.set(options);
        });
        // SAFETY: The concrete delegate class in appkit.m retains its singleton.
        // All arguments and the completion block match the Objective-C selector
        // and stay alive until the synchronous callback returns.
        autoreleasepool(|_| unsafe {
            let delegate: *mut NSObject =
                msg_send![class!(OttoNotificationDelegate), sharedDelegate];
            let _: () = msg_send![
                delegate,
                userNotificationCenter: &*placeholder,
                willPresentNotification: &*placeholder,
                withCompletionHandler: &*complete
            ];
        });
        // UNUserNotificationCenter.h, UNNotificationPresentationOptions.
        const SOUND: usize = 1 << 1;
        const LIST: usize = 1 << 3;
        const BANNER: usize = 1 << 4;
        assert_eq!(calls.get(), 1);
        assert_eq!(presentation.get(), BANNER | LIST | SOUND);
    }

    #[tokio::test]
    async fn view_mutations_follow_delivery_order_but_evaluation_does_not_hold_up_close() {
        let mut order = Order::default();
        let first = order.reserve("browser_open").begin().await;
        let read = order.reserve("browser_eval");
        let close = order.reserve("browser_close");
        // A Save sheet left open must not hold up closing the tab.
        assert!(order.reserve("browser_action").release.is_none());
        assert!(read.previous.is_some());
        assert!(close.previous.is_some());
        assert!(order.reserve("daemon_status").previous.is_none());
        assert!(Order::default().reserve("browser_hide").previous.is_none());
        drop(first);
        // Close should not wait for an eval response from a busy document.
        let closing = close.begin().await;
        assert!(closing.is_some());
        assert!(read.begin().await.is_none());
        let next = order.reserve("browser_open");
        assert!(!next.previous.as_ref().unwrap().has_changed().unwrap());
        drop(closing);
        assert!(next.begin().await.is_some());
    }

    #[tokio::test]
    async fn a_picture_of_a_screen_waits_for_its_place_and_holds_up_nothing() {
        let mut order = Order::default();
        let placing = order.reserve("screen_bounds").begin().await;
        let picture = order.reserve("screen_snapshot");
        assert!(picture.previous.is_some() && picture.release.is_none());
        assert!(order.reserve("screen_close").release.is_some());
        drop(placing);
        assert!(picture.begin().await.is_none());
    }

    #[test]
    fn a_page_of_another_computer_never_reaches_a_screen_command() {
        for command in [
            "screen_open",
            "screen_send",
            "screen_snapshot",
            "screen_close",
            "screen_ask_shortcuts",
        ] {
            for label in ["main", "w2", "popout-1", "host-room-3"] {
                assert!(permits(label, command), "{label} {command}");
            }
            for label in [
                "room-1",
                "remote-otto-1",
                "otto-browser-1",
                "otto-pane-main",
                crate::tray::POPOVER_LABEL,
                crate::bar::LABEL,
                crate::clipboard::LABEL,
                "otto-ide-window",
                "ide-1",
            ] {
                assert!(!permits(label, command), "{label} {command}");
            }
        }
        // The others keep what they had.
        assert!(permits("otto-pane-main", "browser_open"));
    }

    #[test]
    fn only_web_and_mail_links_open_externally() {
        for url in [
            "http://example.com",
            "https://example.com",
            "mailto:user@example.com",
        ] {
            assert!(external(url).is_ok())
        }
        for url in [
            "file:///tmp/document",
            "javascript:noop",
            "otto://open",
            "tauri://localhost/",
        ] {
            assert!(external(url).is_err())
        }
    }
    #[test]
    fn optionals_can_be_omitted_but_required_fields_must_be_valid() {
        let args = serde_json::json!({"count":"1","quick":true});
        assert_eq!(arg::<Option<u32>>(&args, "width").unwrap(), None);
        assert!(arg::<bool>(&args, "quick").unwrap());
        assert!(arg::<u32>(&args, "count").is_err());
    }
}
