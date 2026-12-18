// Otto desktop shell — thin Tauri 2 wrapper around the SPA + daemon supervisor.
// No business logic lives here: menus, vibrancy, notifications, ottod
// lifecycle, and the native companion layer (global shortcuts, the assistant
// bar panel, the menu-bar item + popover, pop-out windows).

#![cfg_attr(
    all(not(debug_assertions), target_os = "macos"),
    windows_subsystem = "windows"
)]

mod appkit_guard;
mod bar;
mod browser;
mod browser_file;
mod clipboard;
mod fs_atomic;
mod host_rooms;
mod keep_awake;
mod lifecycle;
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
mod supervisor;
mod throttle;
mod tray;
mod updater;
mod windows;

use tauri::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::{Emitter, Manager};

/// The webview background-throttling policy every builder passes as
/// `crate::NO_THROTTLE` (see `throttle.rs`); re-exported at the crate root so
/// the examples that `#[path]`-include those modules resolve it the same way.
pub(crate) use throttle::NO_THROTTLE;

fn main() {
    // Durable lifecycle log first: launch + the previous run's fate.
    lifecycle::init();
    lifecycle::watch_signals();
    // AppKit-dispatched callbacks can't unwind: log panics, contain them below.
    panic_guard::install();
    // AppKit's own Objective-C exceptions would abort the app the same way:
    // remove the known trigger and catch the rest below tao's frame.
    appkit_guard::disable_writing_tools_affordance();
    appkit_guard::install_exception_guard();
    appkit_guard::install_uncaught_exception_logger();
    let builder = tauri::Builder::default()
        .register_uri_scheme_protocol("otto-preview", |_, request| {
            browser_file::preview(request.uri())
        });
    // A crashed WebContent process leaves a blank window: log it and reload
    // (what Tauri does by default when no hook is set).
    #[cfg(target_os = "macos")]
    let builder = builder.on_web_content_process_terminate(|webview| {
        panic_guard::guard("webcontent-terminate", || {
            lifecycle::durable(&format!(
                "webview content process terminated label={} — reloading",
                webview.label()
            ));
            let _ = webview.reload();
        });
    });
    builder
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(tauri_plugin_updater::Builder::new().build())
        // Forward native menu-bar clicks to the SPA (which owns all behavior).
        // Registered on the Builder — the reliable place in Tauri v2 for an
        // app-wide menu set via `app.set_menu`. Window-lifecycle items
        // (new-window/quit) are handled natively; everything else goes to the
        // FOCUSED window only — menu accelerators are app-wide, and a broadcast
        // Cmd+W would close a tab in EVERY window at once.
        .on_menu_event(|app, event| {
            panic_guard::guard("menu", || {
                let id = event.id().0.as_str();
                match id {
                    "new-window" => windows::create_new_window(app),
                    // File ▸ Close Window (⌘⇧W): the focused app window, via
                    // the regular CloseRequested path (pop-out frame save,
                    // window-set bookkeeping). The bar / tray panels never
                    // take it.
                    "close-window" => {
                        if let Some((l, w)) = app.windows().into_iter().find(|(l, w)| {
                            windows::is_app_window(l) && w.is_focused().unwrap_or(false)
                        }) {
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
                            .find(|w| {
                                windows::is_app_window(w.label()) && w.is_focused().unwrap_or(false)
                            })
                            .or_else(|| {
                                app.webview_windows()
                                    .into_values()
                                    .find(|w| w.is_focused().unwrap_or(false))
                            })
                            .or_else(|| app.get_webview_window("main"));
                        if let Some(win) = target {
                            lifecycle::event(&format!(
                                "menu hard_reload_window label={}",
                                win.label()
                            ));
                            let _ = win.reload();
                        }
                    }
                    "quit" => quit::quit_app(app, "menu quit"),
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
                        let _ =
                            popout::open_in_otto(app.clone(), Some("settings/appearance".into()));
                    }
                    // A live but wedged daemon survives every relaunch (the
                    // boot path never kills one): `kickstart -k` it, or
                    // reinstall when the job isn't loaded (error-handling-5-01).
                    tray::MENU_RESTART_DAEMON => {
                        let handle = app.clone();
                        tauri::async_runtime::spawn(async move {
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
                                let _ = app.emit_to(
                                    tauri::EventTarget::webview(host),
                                    "otto://menu",
                                    id.to_string(),
                                );
                            }
                            // Undo / Redo with no app window focused (the
                            // floating bar or a tray panel is key): never
                            // rewind an edit in a window the user isn't in.
                            None if matches!(id, "undo" | "redo") => {}
                            None => {
                                if let Some(win) = windows::primary_window(app) {
                                    let _ = app.emit_to(
                                        tauri::EventTarget::webview(win.label()),
                                        "otto://menu",
                                        id.to_string(),
                                    );
                                }
                            }
                        }
                    }
                }
            });
        })
        .invoke_handler(tauri::generate_handler![
            panes::pane_open,
            panes::pane_layout,
            panes::pane_state,
            panes::pane_to_host,
            panes::pane_to_guest,
            panes::pane_detach,
            panes::pane_return,
            panes::pane_window_action,
            panes::pane_monitors,
            panes::pane_close,
            panes::pane_focus,
            supervisor::daemon_status,
            supervisor::daemon_start,
            supervisor::daemon_restart,
            supervisor::daemon_install,
            set_badge_count,
            browser_file::browser_read_local_file,
            browser::browser_open,
            browser::browser_bounds,
            browser::browser_navigate,
            browser::browser_eval,
            browser::browser_reload,
            browser::browser_show,
            browser::browser_hide,
            browser::browser_hide_all,
            browser::browser_close,
            browser::browser_close_all,
            browser::browser_devtools,
            browser::browser_clear_data,
            windows::windows_registry,
            snip::snip_get_shortcut,
            snip::snip_set_shortcut,
            snip::open_snip_window,
            shortcuts::shortcuts_list,
            shortcuts::shortcuts_set,
            shortcuts::shortcuts_reset,
            bar::bar_show,
            bar::bar_hide,
            bar::bar_toggle,
            bar::bar_resize,
            tray::tray_set_status,
            tray::tray_popover_hide,
            tray::tray_info,
            keep_awake::keep_awake_state,
            keep_awake::keep_awake_start,
            keep_awake::keep_awake_stop,
            clipboard::clipboard_status,
            clipboard::clipboard_set,
            clipboard::clipboard_clear,
            clipboard::clipboard_open_settings,
            clipboard::clipboard_hide,
            clipboard::clipboard_list,
            clipboard::clipboard_text,
            clipboard::clipboard_image,
            clipboard::clipboard_icon,
            clipboard::clipboard_paste,
            clipboard::clipboard_pin,
            clipboard::clipboard_delete,
            popout::open_popout,
            popout::open_in_otto,
            rooms::open_room_window,
            remote_otto::open_remote_otto,
            remote_otto::open_tailscale_otto,
            remote_otto::check_tailscale_dns,
            remote_otto::forget_remote_profile,
            remote_otto::pane::open_remote_pane,
            remote_otto::pane::update_remote_pane,
            remote_otto::pane::close_remote_pane,
            host_rooms::open_host_room_window,
            host_rooms::get_host_room_context,
            updater::update_state,
            updater::update_check,
            updater::update_download,
            updater::update_download_newer,
            updater::update_restart,
            updater::update_set_auto,
            updater::update_set_prereleases,
            updater::update_skip,
            updater::update_result_seen,
        ])
        .setup(|app| {
            let window = app.get_webview_window("main").ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::NotFound, "main window missing")
            })?;

            // Sidebar vibrancy behind the whole window; the SPA keeps content
            // opaque and lets it show through the sidebar/titlebar chrome only
            // (shell/App.svelte `otto-vibrant`).
            #[cfg(target_os = "macos")]
            {
                use window_vibrancy::{apply_vibrancy, NSVisualEffectMaterial};
                let _ = apply_vibrancy(&window, NSVisualEffectMaterial::Sidebar, None, None);
            }

            build_menu(app)?;
            // SIGTERM (deploy.sh) now asks this app to quit, under a deadline.
            quit::register(app.handle());

            // Kick off daemon health-check / install BEFORE restoring windows so
            // daemon startup overlaps primary window framing and never waits on
            // secondary WebViews.
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                supervisor::ensure_and_publish(&handle).await;
            });

            // Heartbeat: bounds when a silent death (SIGKILL, memory
            // pressure) happened.
            let alive = app.handle().clone();
            lifecycle::heartbeat(move || windows::alive_window_count(&alive, None));

            // Frame the primary window immediately and defer secondary window
            // recreation until after the primary window is shown and focused.
            windows::restore(app.handle());
            // Ensure WKWebView is explicitly first responder so AppKit's text
            // input context routes arrow/function keys to navigation selectors.
            let _ = window.set_focus();

            // Menu-bar status icon only (both the assistant bar and the tray
            // popover build lazily on first summon so boot avoids spare
            // WebContent processes).
            tray::init(app.handle());
            // Clipboard history: its store + pasteboard watcher (reads
            // nothing until the person turns it on); the panel builds lazily.
            clipboard::init(app.handle());

            // Every system-wide chord (snip ⌘⌃⇧2, assistant ⌥Space, voice)
            // from the shortcuts registry; a chord another app holds only
            // disables that one global trigger.
            shortcuts::init(app.handle());

            // Updates: finish an interrupted install, then (release builds
            // only) check 60 s after launch and every 30 min.
            updater::init(app.handle());

            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building Otto")
        .run(|app, event| {
            panic_guard::guard("run-event", || run_event(app, event));
        });
}

/// The app's run-event handler (window lifecycle), called from AppKit's
/// event dispatch — keep it under `panic_guard::guard`.
fn run_event(app: &tauri::AppHandle, event: tauri::RunEvent) {
    match event {
        // Cmd+Q (or last-window close) → snapshot the whole window set so
        // the next launch restores it; a lone window close just forgets
        // that window (handled after Destroyed).
        tauri::RunEvent::ExitRequested { code, .. } => {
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
        tauri::RunEvent::WindowEvent { label, event, .. } => match event {
            tauri::WindowEvent::CloseRequested { api, .. } => {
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
            tauri::WindowEvent::Moved(_) | tauri::WindowEvent::Resized(_) => {
                if matches!(event, tauri::WindowEvent::Resized(_)) {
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
            tauri::WindowEvent::Destroyed => {
                let remaining = windows::alive_window_count(app, Some(&label));
                lifecycle::destroyed(&label, remaining);
                panes::destroyed(app, &label);
                host_rooms::destroyed(&label);
                if windows::is_popout(&label) {
                    popout::on_destroyed(&label);
                }
                if windows::on_destroyed(&label, remaining) {
                    quit::quit_app(app, &format!("last app window closed (label={label})"));
                }
            }
            tauri::WindowEvent::Focused(false) if label == tray::POPOVER_LABEL => {
                tray::on_blur(app);
            }
            tauri::WindowEvent::Focused(false) if label == clipboard::LABEL => {
                clipboard::on_blur(app);
            }
            _ => {}
        },
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        tauri::RunEvent::Opened { urls } => {
            popout::handle_open_urls(app, &urls);
        }
        // Also AppKit's `terminate:` (AppleScript quit), which skips
        // ExitRequested: bound whatever teardown follows.
        tauri::RunEvent::Exit => {
            quit::arm("exit");
            lifecycle::clean_exit("exit (clean)");
        }
        _ => {}
    }
}

/// Set the macOS dock badge to the number of working agents ("" clears).
/// The dock badge is app-global, so the MAIN window is its single writer —
/// otherwise N windows race and the last writer wins with a partial count.
#[tauri::command]
fn set_badge_count(webview: tauri::Webview, count: u32) {
    if webview.label() != "main" {
        return;
    }
    let _ = webview
        .window()
        .set_badge_count(if count == 0 { None } else { Some(count as i64) });
}

fn build_menu(app: &tauri::App) -> tauri::Result<()> {
    let handle = app.handle();

    let app_menu = Submenu::with_items(
        handle,
        "Otto",
        true,
        &[
            &PredefinedMenuItem::about(handle, Some("About Otto"), None)?,
            &MenuItem::with_id(
                handle,
                updater::MENU_ID,
                "Check for Updates…",
                true,
                None::<&str>,
            )?,
            &PredefinedMenuItem::separator(handle)?,
            &MenuItem::with_id(handle, "settings", "Settings…", true, Some("Cmd+,"))?,
            &PredefinedMenuItem::separator(handle)?,
            &PredefinedMenuItem::hide(handle, None)?,
            // Custom quit (not PredefinedMenuItem::quit): the handler must set
            // the QUITTING flag + snapshot the window set BEFORE exiting, so
            // per-window close bookkeeping doesn't "forget" open windows.
            &MenuItem::with_id(handle, "quit", "Quit Otto", true, Some("Cmd+Q"))?,
        ],
    )?;
    // The updater adds "Restart to Update to <version>" here while one is staged.
    updater::attach_menu(&app_menu);

    let file_menu = Submenu::with_items(
        handle,
        "File",
        true,
        &[
            &MenuItem::with_id(
                handle,
                "new-window",
                "New Window",
                true,
                Some("Cmd+Shift+N"),
            )?,
            &PredefinedMenuItem::separator(handle)?,
            &MenuItem::with_id(handle, "new-session", "New Session", true, Some("Cmd+T"))?,
            &MenuItem::with_id(
                handle,
                "new-workspace",
                "New Workspace…",
                true,
                None::<&str>,
            )?,
            &PredefinedMenuItem::separator(handle)?,
            // No accelerator here: ⌘⇧S is handled by the SPA keymap (keys.ts) so
            // the chord works in browsers too; a native accelerator would
            // intercept it before the webview and dispatch twice on some paths.
            &MenuItem::with_id(handle, "snip", "Take Snip", true, None::<&str>)?,
            &PredefinedMenuItem::separator(handle)?,
            &MenuItem::with_id(handle, "close-tab", "Close Tab", true, Some("Cmd+W"))?,
            // ⌘⇧W, not PredefinedMenuItem::close_window: that one claims ⌘W,
            // which Close Tab owns. Handled natively (on_menu_event) — it
            // closes the focused app window through the normal close path.
            &MenuItem::with_id(
                handle,
                "close-window",
                "Close Window",
                true,
                Some("Cmd+Shift+W"),
            )?,
        ],
    )?;

    let edit_menu = Submenu::with_items(
        handle,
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
            &MenuItem::with_id(handle, "undo", "Undo", true, Some("Cmd+Z"))?,
            &MenuItem::with_id(handle, "redo", "Redo", true, Some("Cmd+Shift+Z"))?,
            &PredefinedMenuItem::separator(handle)?,
            &PredefinedMenuItem::cut(handle, None)?,
            &PredefinedMenuItem::copy(handle, None)?,
            &PredefinedMenuItem::paste(handle, None)?,
            // NOT PredefinedMenuItem::select_all: AppKit resolves its ⌘A key
            // equivalent before the webview sees the key and runs `selectAll:`
            // on the rendered DOM — and CodeMirror / xterm render only their
            // viewport, so that selected just the on-screen part of a long
            // document. The SPA handles this id (see ui/src/lib/selectall.ts)
            // and selects against the real text model.
            &MenuItem::with_id(handle, "select-all", "Select All", true, Some("Cmd+A"))?,
            &PredefinedMenuItem::separator(handle)?,
            &MenuItem::with_id(
                handle,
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
        handle,
        "View",
        true,
        &[
            &MenuItem::with_id(
                handle,
                "toggle-rail",
                "Toggle Navigator",
                true,
                Some("Cmd+1"),
            )?,
            &MenuItem::with_id(
                handle,
                "toggle-panel",
                "Toggle Right Panel",
                true,
                Some("Cmd+J"),
            )?,
            &PredefinedMenuItem::separator(handle)?,
            &MenuItem::with_id(
                handle,
                "hard_reload_window",
                "Hard Reload Window",
                true,
                Some(hard_reload_accel),
            )?,
            &PredefinedMenuItem::separator(handle)?,
            &MenuItem::with_id(handle, "zoom-in", "Zoom In", true, Some("Cmd+="))?,
            &MenuItem::with_id(handle, "zoom-out", "Zoom Out", true, Some("Cmd+-"))?,
            &MenuItem::with_id(handle, "zoom-reset", "Actual Size", true, Some("Cmd+0"))?,
            &PredefinedMenuItem::separator(handle)?,
            &PredefinedMenuItem::fullscreen(handle, None)?,
        ],
    )?;

    let session_menu = Submenu::with_items(
        handle,
        "Session",
        true,
        &[
            &MenuItem::with_id(
                handle,
                "session-restart",
                "Restart Session",
                true,
                None::<&str>,
            )?,
            &MenuItem::with_id(handle, "session-kill", "End Session…", true, None::<&str>)?,
        ],
    )?;

    let window_menu = Submenu::with_items(
        handle,
        "Window",
        true,
        &[
            &PredefinedMenuItem::minimize(handle, None)?,
            &PredefinedMenuItem::maximize(handle, None)?,
        ],
    )?;

    let help_menu = Submenu::with_items(
        handle,
        "Help",
        true,
        &[&MenuItem::with_id(
            handle,
            "walkthroughs",
            "Otto Help",
            true,
            None::<&str>,
        )?],
    )?;

    let menu = Menu::with_items(
        handle,
        &[
            &app_menu,
            &file_menu,
            &edit_menu,
            &view_menu,
            &session_menu,
            &window_menu,
            &help_menu,
        ],
    )?;
    app.set_menu(menu)?;
    // Menu-event forwarding is registered on the Builder (see main()).

    Ok(())
}

#[cfg(test)]
mod release_config_tests {
    /// The updater plugin deserializes `plugins.updater` when it starts, so a
    /// bad value there stops the app from launching: prove it parses here.
    #[test]
    fn updater_config_parses_and_points_at_github_releases() {
        let conf: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let cfg: tauri_plugin_updater::Config =
            serde_json::from_value(conf["plugins"]["updater"].clone()).unwrap();
        assert!(cfg.require_signed_version);
        assert!(!cfg.allow_downgrades && !cfg.dangerous_insecure_transport_protocol);
        assert!(!cfg.pubkey.is_empty());
        assert_eq!(cfg.endpoints.len(), 1);
        let url = &cfg.endpoints[0];
        assert_eq!(
            (url.scheme(), url.host_str()),
            ("https", Some("github.com"))
        );
        assert!(url
            .path()
            .ends_with("/releases/latest/download/latest.json"));
    }
}
