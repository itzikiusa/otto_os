// Otto desktop shell — thin Rune host around the SPA + daemon supervisor.
// No business logic lives here: menus, vibrancy, notifications, ottod
// lifecycle, and the native companion layer (global shortcuts, the assistant
// bar panel, the menu-bar item + popover, pop-out windows).

mod appkit_guard;
mod bar;
mod browser;
mod browser_file;
mod clipboard;
mod fs_atomic;
mod host_rooms;
mod keep_awake;
mod lifecycle;
pub mod native;
mod panel;
mod panes;
mod panes_policy;
mod panic_guard;
mod popout;
mod quit;
mod remote_otto;
mod room_trust;
mod rooms;
mod shortcuts;
mod snip;
mod startup;
mod supervisor;
mod throttle;
mod tray;
mod updater;
mod windows;

use muda::{Menu, MenuItem, PredefinedMenuItem, Submenu};

/// The webview background-throttling policy every builder passes as
/// `crate::NO_THROTTLE` (see `throttle.rs`).
pub(crate) use throttle::NO_THROTTLE;

pub fn run() {
    // Durable lifecycle log first: launch + the previous run's fate.
    lifecycle::init();
    lifecycle::watch_signals();
    // AppKit-dispatched callbacks can't unwind: log panics, contain them below.
    panic_guard::install();
    // AppKit's own Objective-C exceptions would abort the app the same way:
    // remove the known trigger and catch the rest before they escape AppKit.
    appkit_guard::disable_writing_tools_affordance();
    appkit_guard::install_exception_guard();
    appkit_guard::install_uncaught_exception_logger();
    native::launch();
}

fn menu_event(app: &native::AppHandle, id: &str) {
    match id {
        "new-window" => windows::create_new_window(app),
        // File ▸ Close Window (⌘⇧W): the focused app window, via
        // the regular CloseRequested path (pop-out frame save,
        // window-set bookkeeping). The bar / tray panels never
        // take it.
        "close-window" => {
            if let Some((l, w)) = app
                .windows()
                .into_iter()
                .find(|(l, w)| windows::is_app_window(l) && w.is_focused().unwrap_or(false))
            {
                lifecycle::event(&format!("menu close-window label={l}"));
                let _ = w.close();
            }
        }
        // View ▸ Hard Reload Window (⌃⇧⌘R): native WebKit reload
        // on the focused window (or `main`) so a wedged JS main
        // thread can still recover without restarting the app.
        "hard_reload_window" => {
            let target = app
                .webview_windows()
                .into_values()
                .find(|w| windows::is_app_window(w.label()) && w.is_focused().unwrap_or(false))
                .or_else(|| {
                    app.webview_windows()
                        .into_values()
                        .find(|w| w.is_focused().unwrap_or(false))
                })
                .or_else(|| app.get_webview_window("main"));
            if let Some(win) = target {
                lifecycle::event(&format!("menu hard_reload_window label={}", win.label()));
                let _ = win.reload();
            }
        }
        "quit" => quit::quit_app(app, "menu quit"),
        "recover-offscreen-windows" => {
            let _ = windows::recover_offscreen_windows(app);
        }
        updater::MENU_ID => updater::on_menu(app),
        updater::RESTART_MENU_ID => updater::on_restart_menu(app),
        "emoji-palette" => {
            #[cfg(target_os = "macos")]
            {
                let _ = app.run_on_main_thread(|| {
                    appkit_guard::order_front_character_palette();
                });
            }
        }
        // Menu-bar item's right-click menu (tray.rs).
        tray::MENU_OPEN => {
            let _ = popout::open_in_otto(app.clone(), None);
        }
        tray::MENU_ASK => tray::ask(app),
        id if id.starts_with(keep_awake::MENU_PREFIX) => keep_awake::on_menu(app, id),
        tray::MENU_SETTINGS => {
            let _ = popout::open_in_otto(app.clone(), Some("settings/appearance".into()));
        }
        // A live but wedged daemon survives every relaunch (the
        // boot path never kills one): `kickstart -k` it, or
        // reinstall when the job isn't loaded (error-handling-5-01).
        tray::MENU_RESTART_DAEMON => {
            let handle = app.clone();
            tokio::spawn(async move {
                if let Err(e) = supervisor::daemon_restart(handle.clone()).await {
                    lifecycle::durable(&format!("tray restart daemon failed: {e}"));
                    let mut report = supervisor::daemon_status().await;
                    report.healthy = false;
                    report.detail = format!("restart failed: {e}");
                    supervisor::publish(&handle, &report);
                }
            });
        }
        _ => {
            // The bar / tray panels never take menu events (their
            // pages have no menu bridge) — only app windows do.
            let focused = app
                .windows()
                .into_iter()
                .find(|(l, w)| {
                    (windows::is_app_window(l) || l.starts_with(panes::PREFIX))
                        && w.is_focused().unwrap_or(false)
                })
                .map(|(l, _)| l);
            match focused {
                // menu.ts listens per-webview-window, so a targeted
                // emit reaches exactly one window.
                Some(l) => {
                    let host = panes::menu_host(app, &l);
                    let _ = app.emit_to(host, "otto://menu", id.to_string());
                }
                // Undo / Redo with no app window focused (the
                // floating bar or a tray panel is key): never
                // rewind an edit in a window the user isn't in.
                None if matches!(id, "undo" | "redo") => {}
                None => {
                    if let Some(win) = windows::primary_window(app) {
                        let _ =
                            app.emit_to(String::from(win.label()), "otto://menu", id.to_string());
                    }
                }
            }
        }
    }
}

fn setup(app: &native::AppHandle) -> Result<(), String> {
    startup::begin_phase("primary_window_lookup", true);
    let window = app
        .get_webview_window("main")
        .ok_or_else(|| String::from("main window missing"))?;
    startup::end_phase("primary_window_lookup", None);

    // Sidebar vibrancy behind the whole window; the SPA keeps content
    // opaque and lets it show through the sidebar/titlebar chrome only
    // (shell/App.svelte `otto-vibrant`).
    #[cfg(target_os = "macos")]
    {
        use window_vibrancy::NSVisualEffectMaterial;
        window.vibrancy(NSVisualEffectMaterial::Sidebar, None);
    }

    startup::begin_phase("menu_build", true);
    build_menu(app).map_err(|e| e.to_string())?;
    startup::end_phase("menu_build", None);
    // SIGTERM (deploy.sh) now asks this app to quit, under a deadline.
    quit::register(app);

    // Kick off daemon health-check / install BEFORE restoring windows so
    // daemon startup overlaps primary window framing and never waits on
    // secondary WebViews.
    startup::begin_phase("daemon_health", true);
    let handle = app.clone();
    tokio::spawn(async move {
        let report = supervisor::ensure_and_publish(&handle).await;
        startup::end_phase(
            "daemon_health",
            Some(if report.healthy {
                "healthy".into()
            } else {
                "offline".into()
            }),
        );
    });

    // Heartbeat: bounds when a silent death (SIGKILL, memory
    // pressure) happened.
    let alive = app.clone();
    lifecycle::heartbeat(move || windows::alive_window_count(&alive, None));

    // Frame the primary window immediately and defer secondary window
    // recreation until after the primary window is shown and focused.
    startup::begin_phase("primary_window_restore", true);
    windows::restore(app);
    // Ensure WKWebView is explicitly first responder so AppKit's text
    // input context routes arrow/function keys to navigation selectors.
    let _ = window.set_focus();
    startup::end_phase("primary_window_restore", None);

    // Menu-bar status icon only (both the assistant bar and the tray
    // popover build lazily on first summon so boot avoids spare
    // WebContent processes).
    startup::begin_phase("tray_and_companion_init", false);
    tray::init(app);
    // Clipboard history: its store + pasteboard watcher (reads
    // nothing until the person turns it on); the panel builds lazily.
    clipboard::init(app);

    // Every system-wide chord (snip ⌘⌃⇧2, assistant ⌥Space, voice)
    // from the shortcuts registry; a chord another app holds only
    // disables that one global trigger.
    shortcuts::init(app);

    // Updates: finish an interrupted install, then (release builds
    // only) check 60 s after launch and every 30 min.
    updater::init(app);
    // Defer real background indexing & plugin/space warm producers until first
    // user interaction settles (or the unattended timeout fires) so cold boot
    // stays responsive (OT-38.07).
    let _ = startup::schedule_deferred_indexing("plugin-compat-index", || {
        let _ = updater::update_plugin_compatibility(None);
    });
    let warm_app = app.clone();
    let _ = startup::schedule_deferred_indexing("workspace-index-warm", move || {
        let _ = updater::update_space_requirements();
        let _ = warm_app.emit(
            "otto://indexing-released",
            serde_json::json!({
                "released": true,
                "tasks": ["plugin-compat-index", "workspace-index-warm"]
            }),
        );
    });
    startup::end_phase("tray_and_companion_init", None);

    Ok(())
}

/// The app's run-event handler (window lifecycle), called from AppKit's
/// event dispatch — keep it under `panic_guard::guard`.
fn run_event(app: &crate::native::AppHandle, event: crate::native::RunEvent) {
    match event {
        // Cmd+Q (or last-window close) → snapshot the whole window set so
        // the next launch restores it; a lone window close just forgets
        // that window (handled after Destroyed).
        crate::native::RunEvent::ExitRequested { code, .. } => {
            lifecycle::durable(&format!(
                "exit requested ({})",
                match code {
                    Some(c) => format!("app.exit({c})"),
                    None => "all windows closed".to_string(),
                }
            ));
            // Nothing prevents an exit: bound it (a plain non-last window
            // close never reaches here).
            quit::arm("exit request");
            windows::mark_quitting();
            windows::snapshot_all(app);
        }
        crate::native::RunEvent::WindowEvent { label, event, .. } => match event {
            crate::native::WindowEvent::CloseRequested { api, .. } => {
                if panes::intercept_close(app, &label) {
                    lifecycle::event(&format!(
                        "close requested label={label} → kept (pane returned to its host)"
                    ));
                    api.prevent_close();
                    return;
                }
                lifecycle::close_requested(&label, windows::alive_window_count(app, Some(&label)));
                if windows::is_popout(&label) {
                    popout::save_frame(app, &label);
                }
                windows::on_close_requested(app, &label);
            }
            crate::native::WindowEvent::Moved | crate::native::WindowEvent::Resized => {
                if matches!(event, crate::native::WindowEvent::Resized) {
                    panes::resized(app, &label);
                }
                // Pop-outs remember frames per route; the bar/tray panels
                // are placed by code and never persisted.
                if windows::is_popout(&label) {
                    popout::schedule_save(app, &label);
                } else if windows::is_app_window(&label) {
                    windows::schedule_snapshot(app);
                }
            }
            crate::native::WindowEvent::Destroyed => {
                let remaining = windows::alive_window_count(app, Some(&label));
                lifecycle::destroyed(&label, remaining);
                panes::destroyed(app, &label);
                host_rooms::destroyed(&label);
                if label.starts_with("room-") || label.starts_with("host-room-") {
                    let any_room = app.windows().keys().any(|k| {
                        k != &label && (k.starts_with("room-") || k.starts_with("host-room-"))
                    });
                    updater::set_active_call_from_host(app, any_room);
                }
                if windows::is_popout(&label) {
                    popout::on_destroyed(&label);
                }
                if windows::on_destroyed(&label, remaining) {
                    quit::quit_app(app, &format!("last app window closed (label={label})"));
                }
            }
            crate::native::WindowEvent::Focused(false) if label == tray::POPOVER_LABEL => {
                tray::on_blur(app);
            }
            crate::native::WindowEvent::Focused(false) if label == clipboard::LABEL => {
                clipboard::on_blur(app);
            }
            _ => {}
        },
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        crate::native::RunEvent::Opened { urls } => {
            popout::handle_open_urls(app, &urls);
        }
        // Also AppKit's `terminate:` (AppleScript quit), which skips
        // ExitRequested: bound whatever teardown follows.
        crate::native::RunEvent::Exit => {
            quit::arm("exit");
            lifecycle::clean_exit("exit (clean)");
        }
    }
}

/// The macOS Dock badge counts sessions waiting on the user (zero clears).
fn set_badge_count(webview: crate::native::Webview, count: u32) {
    if !windows::is_status_writer(&webview.app_handle(), &webview) {
        return;
    }
    let _ = webview
        .window()
        .set_badge_count(if count == 0 { None } else { Some(count as i64) });
}

fn menu_item(
    id: &str,
    text: &str,
    enabled: bool,
    shortcut: Option<&str>,
) -> muda::Result<MenuItem> {
    let shortcut = shortcut.map(str::parse).transpose()?;
    Ok(MenuItem::with_id(id, text, enabled, shortcut))
}

thread_local! {static MENU: std::cell::OnceCell<Menu> = const { std::cell::OnceCell::new() };}
fn build_menu(app: &crate::native::AppHandle) -> muda::Result<()> {
    let app_menu = Submenu::with_items(
        "Otto",
        true,
        &[
            &PredefinedMenuItem::about(Some("About Otto"), None),
            &crate::menu_item(updater::MENU_ID, "Check for Updates…", true, None::<&str>)?,
            &PredefinedMenuItem::separator(),
            &crate::menu_item("settings", "Settings…", true, Some("Cmd+,"))?,
            &PredefinedMenuItem::separator(),
            &PredefinedMenuItem::hide(None),
            // Custom quit (not PredefinedMenuItem::quit): the handler must set
            // the QUITTING flag + snapshot the window set BEFORE exiting, so
            // per-window close bookkeeping doesn't "forget" open windows.
            &crate::menu_item("quit", "Quit Otto", true, Some("Cmd+Q"))?,
        ],
    )?;
    // The updater adds "Restart to Update to <version>" here while one is staged.
    updater::attach_menu(&app_menu);

    let file_menu = Submenu::with_items(
        "File",
        true,
        &[
            &crate::menu_item("new-window", "New Window", true, Some("Cmd+Shift+N"))?,
            &PredefinedMenuItem::separator(),
            &crate::menu_item("new-session", "New Session", true, Some("Cmd+T"))?,
            &crate::menu_item("new-workspace", "New Workspace…", true, None::<&str>)?,
            &PredefinedMenuItem::separator(),
            // No accelerator here: ⌘⇧S is handled by the SPA keymap (keys.ts) so
            // the chord works in browsers too; a native accelerator would
            // intercept it before the webview and dispatch twice on some paths.
            &crate::menu_item("snip", "Take Snip", true, None::<&str>)?,
            &PredefinedMenuItem::separator(),
            &crate::menu_item("close-tab", "Close Tab", true, Some("Cmd+W"))?,
            // ⌘⇧W, not PredefinedMenuItem::close_window: that one claims ⌘W,
            // which Close Tab owns. Handled natively (on_menu_event) — it
            // closes the focused app window through the normal close path.
            &crate::menu_item("close-window", "Close Window", true, Some("Cmd+Shift+W"))?,
        ],
    )?;

    let edit_menu = Submenu::with_items(
        "Edit",
        true,
        &[
            // NOT PredefinedMenuItem::undo / ::redo: AppKit sends their key
            // equivalents to the web view's NATIVE undo list, which never
            // holds CodeMirror's own edits (it applies pastes and typing
            // itself) and does not reliably survive focus leaving the window
            // — so ⌘Z did nothing after a paste or a window switch. The SPA routes
            // these ids (see ui/src/lib/undoredo.ts): editor history for
            // CodeMirror, the native command for plain form fields.
            &crate::menu_item("undo", "Undo", true, Some("Cmd+Z"))?,
            &crate::menu_item("redo", "Redo", true, Some("Cmd+Shift+Z"))?,
            &PredefinedMenuItem::separator(),
            &PredefinedMenuItem::cut(None),
            &PredefinedMenuItem::copy(None),
            &PredefinedMenuItem::paste(None),
            // NOT PredefinedMenuItem::select_all: AppKit resolves its ⌘A key
            // equivalent before the webview sees the key and runs `selectAll:`
            // on the rendered DOM — and CodeMirror / xterm render only their
            // viewport, so that selected just the on-screen part of a long
            // document. The SPA handles this id (see ui/src/lib/selectall.ts)
            // and selects against the real text model.
            &crate::menu_item("select-all", "Select All", true, Some("Cmd+A"))?,
            &PredefinedMenuItem::separator(),
            &crate::menu_item(
                "emoji-palette",
                "Emoji & Symbols",
                true,
                Some("Cmd+Ctrl+Space"),
            )?,
        ],
    )?;

    #[cfg(target_os = "macos")]
    let hard_reload_accel = "Cmd+Ctrl+Shift+R";
    #[cfg(not(target_os = "macos"))]
    let hard_reload_accel = "Ctrl+Alt+Shift+R";

    let view_menu = Submenu::with_items(
        "View",
        true,
        &[
            &crate::menu_item("toggle-rail", "Toggle Navigator", true, Some("Cmd+1"))?,
            &crate::menu_item("toggle-panel", "Toggle Right Panel", true, Some("Cmd+J"))?,
            &PredefinedMenuItem::separator(),
            &crate::menu_item(
                "hard_reload_window",
                "Hard Reload Window",
                true,
                Some(hard_reload_accel),
            )?,
            &PredefinedMenuItem::separator(),
            &crate::menu_item("zoom-in", "Zoom In", true, Some("Cmd+="))?,
            &crate::menu_item("zoom-out", "Zoom Out", true, Some("Cmd+-"))?,
            &crate::menu_item("zoom-reset", "Actual Size", true, Some("Cmd+0"))?,
            &PredefinedMenuItem::separator(),
            &PredefinedMenuItem::fullscreen(None),
        ],
    )?;

    let session_menu = Submenu::with_items(
        "Session",
        true,
        &[
            &crate::menu_item("session-restart", "Restart Session", true, None::<&str>)?,
            &crate::menu_item("session-kill", "End Session…", true, None::<&str>)?,
        ],
    )?;

    let window_menu = Submenu::with_items(
        "Window",
        true,
        &[
            &PredefinedMenuItem::minimize(None),
            &PredefinedMenuItem::maximize(None),
            &PredefinedMenuItem::separator(),
            &crate::menu_item(
                "recover-offscreen-windows",
                "Recover Off-Screen Windows",
                true,
                None::<&str>,
            )?,
        ],
    )?;

    let help_menu = Submenu::with_items(
        "Help",
        true,
        &[&crate::menu_item(
            "walkthroughs",
            "Otto Help",
            true,
            None::<&str>,
        )?],
    )?;

    let menu = Menu::with_items(&[
        &app_menu,
        &file_menu,
        &edit_menu,
        &view_menu,
        &session_menu,
        &window_menu,
        &help_menu,
    ])?;
    let owner = app.clone();
    muda::MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |event: muda::MenuEvent| {
        // Example windows exercise the real menu builder in isolation.
        if native::probe::MODE.get().is_none() {
            panic_guard::guard("menu", || menu_event(&owner, &event.id.0));
        }
    })));
    menu.init_for_nsapp();
    MENU.with(|m| {
        let _ = m.set(menu);
    });

    Ok(())
}
