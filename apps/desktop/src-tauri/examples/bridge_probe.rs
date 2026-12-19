//! Verify the real WKWebView boundary and NSWindow close behavior in Rune.
//! Never launches a daemon or opens a user profile.
use otto_desktop::native::{probe, Webview, WebviewUrl, WebviewWindowBuilder};
use serde_json::Value;
use std::time::{Duration, Instant};

fn evaluate(view: &Webview, script: &str) -> Value {
    let (tx, rx) = std::sync::mpsc::channel();
    view.eval_with_callback(script, move |v| {
        let _ = tx.send(v);
    })
    .unwrap();
    let raw = rx
        .recv_timeout(Duration::from_secs(4))
        .expect("JavaScript callback");
    serde_json::from_str(&raw).unwrap_or_else(|_| panic!("Bad JS result: {raw}"))
}
fn wait_for(label: &str, mut ready: impl FnMut() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(
            start.elapsed() < Duration::from_secs(6),
            "Timed out waiting for {label}"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn hidden(view: &Webview) -> bool {
    let mut hidden = false;
    view.with_webview(|platform| {
        // SAFETY: with_webview keeps the WKWebView alive on the main thread.
        let wk = platform.inner().cast::<objc2::runtime::AnyObject>();
        hidden = unsafe { objc2::msg_send![wk, isHidden] };
    })
    .unwrap();
    hidden
}

fn browser_in_two_windows(
    owner: &Webview,
    other: &Webview,
    ready: &std::sync::mpsc::Receiver<()>,
) -> Webview {
    // Use the same SPA tab id in two windows and the real command path.
    // This fixture only permits private about:blank tabs.
    for view in [owner, other] {
        evaluate(
            view,
            r#"
            window.tab = async (command, args = {}) =>
                window.__OTTO_DESKTOP__.invoke('browser_' + command, { id: 'one', ...args });
            window.tabReady = false;
            (async () => {
                // The panel fires these without awaiting the previous result.
                const bounds = {url:'about:blank', x:14, y:47, width:280, height:205};
                const batch = [];
                for (let i = 0; i < 3; i++) {
                    batch.push(tab('open', bounds), tab('hide'), tab('close'));
                }
                batch.push(tab('open', bounds), tab('open', bounds),
                    tab('bounds', {x:22, y:50, width:310, height:220}),
                    tab('hide'), tab('show'));
                const label = window.__OTTO_DESKTOP__.metadata.currentWebview.label;
                const js = 'document.title=' + JSON.stringify(label) + ';typeof window.__OTTO_DESKTOP__';
                const responses = await Promise.all([...batch, tab('eval', {js})]);
                window.tabBridge = JSON.parse(responses.at(-1));
                window.tabReady = true;
            })().catch(error => window.tabError = String(error));
            true
        "#,
        );
        wait_for("browser child", || {
            evaluate(view, "window.tabReady || !!window.tabError") == true
        });
        assert_eq!(
            evaluate(view, "window.tabError || window.tabBridge"),
            "undefined"
        );
    }
    // Reload only the workspace, with no Svelte unmount. Its new document
    // starts with no notion of the old active tab. The live page's form and
    // the other window must survive. A paired computer, however, only lives
    // for one document and cannot be reclaimed by the new instance.
    let app = owner.app_handle();
    let tab = |host: &Webview| {
        let id = host.label();
        app.get_webview(&format!("otto-browser-{}-{id}-one", id.len()))
            .unwrap()
    };
    let paired = |host: &Webview| {
        use otto_desktop::native::{LogicalPosition, LogicalSize, WebviewBuilder};
        let id = format!("remote-otto-{}-{}", host.label(), uuid::Uuid::new_v4());
        host.window()
            .add_child(
                WebviewBuilder::new(id, WebviewUrl::External("about:blank".parse().unwrap()))
                    .incognito(true),
                LogicalPosition::new(340., 50.),
                LogicalSize::new(120., 160.),
            )
            .unwrap()
    };
    let live = tab(owner);
    let sibling = tab(other);
    let remote = paired(owner);
    let sibling_remote = paired(other);
    assert!(!hidden(&live) && !hidden(&sibling));
    evaluate(
        &live,
        "document.body.innerHTML='<input>'; document.querySelector('input').value='unsaved'; true",
    );
    // Confirm receipt of a queued show through a following synchronous IPC.
    // It must not reveal this tab once another document owns the workspace.
    let held = probe::hold_mutations(owner);
    evaluate(
        owner,
        r#"
        tab('show').then(() => window.unexpectedShow = true);
        window.__OTTO_DESKTOP__.invoke('window_guard', {enabled:false})
            .then(() => window.received = true);
        true
    "#,
    );
    wait_for("queued show", || {
        evaluate(owner, "window.received===true") == true
    });
    assert_eq!(evaluate(owner, "!!window.unexpectedShow"), false);
    owner.reload().unwrap();
    ready
        .recv_timeout(Duration::from_secs(8))
        .expect("workspace reload");
    assert!(
        hidden(&live),
        "old live tab still covers the reloaded workspace"
    );
    assert!(
        !hidden(&sibling),
        "reload hid a different window's live tab"
    );
    assert!(
        app.get_webview(remote.label()).is_none(),
        "remote pane outlived the document"
    );
    assert!(!hidden(&sibling_remote));
    sibling_remote.close().unwrap();
    drop(held);
    evaluate(
        owner,
        r#"
        window.tab = async (command, args = {}) =>
            window.__OTTO_DESKTOP__.invoke('browser_' + command, { id: 'one', ...args });
        tab('bounds', {x:14, y:47, width:280, height:205})
            .then(() => window.drained = true);
        true
    "#,
    );
    wait_for("new document mutation", || {
        evaluate(owner, "window.drained===true") == true
    });
    assert!(
        hidden(&live),
        "a queued show from the previous document ran"
    );
    evaluate(owner, "tab('open', {url:'about:blank', x:14, y:47, width:280, height:205}).then(() => window.reopened = true);true");
    wait_for("reclaimed tab", || {
        evaluate(owner, "window.reopened===true") == true
    });
    assert!(!hidden(&live));
    assert_eq!(
        evaluate(&live, "document.querySelector('input').value"),
        "unsaved"
    );
    println!("RELOAD old overlay hidden, queued show ignored, live form preserved, temporary remote pane released, other window unaffected");
    evaluate(
        owner,
        "tab('close_all').then(() => window.closedTabs=true);true",
    );
    wait_for("first window's tabs closed", || {
        evaluate(owner, "window.closedTabs===true") == true
    });
    assert!(!probe::browser_tracks(&live));
    evaluate(
        other,
        r#"
        tab('eval', {js:'document.title'}).then(raw => {
            window.retained = JSON.parse(raw);
            window.retainedReady = true;
        });
        true
    "#,
    );
    wait_for("independent tab", || {
        evaluate(other, "window.retainedReady===true") == true
    });
    assert_eq!(evaluate(other, "window.retained"), other.label());
    assert!(probe::browser_tracks(&sibling));
    sibling
}

fn restore_across_displays(app: &otto_desktop::native::AppHandle) {
    use otto_desktop::native::{LogicalPosition, LogicalSize};
    let window = WebviewWindowBuilder::new(app, "w48", WebviewUrl::App("index.html".into()))
        .overlay()
        .incognito(true)
        .build()
        .unwrap();
    let screens = app.available_monitors().unwrap();
    let move_to = |i: usize| {
        let screen = &screens[i];
        let area = screen.work_area();
        let scale = screen.scale_factor();
        let origin = area.position.to_logical::<f64>(scale);
        let bounds = area.size.to_logical::<f64>(scale);
        window
            .set_size(LogicalSize::new(
                800f64.min(bounds.width),
                560f64.min(bounds.height),
            ))
            .unwrap();
        window
            .set_position(LogicalPosition::new(origin.x + 8., origin.y + 8.))
            .unwrap();
        wait_for("the requested display", || {
            window
                .current_monitor()
                .unwrap()
                .is_some_and(|m| m.position() == screen.position())
        });
    };
    for index in 0..screens.len() {
        move_to(index);
        let saved = probe::live_frame(&window).unwrap();
        assert_eq!(saved.scale, Some(screens[index].scale_factor()));
        move_to((index + 1) % screens.len());
        window.set_size(LogicalSize::new(430., 340.)).unwrap();
        probe::restore_fixture_layout(&window, &saved);
        wait_for("saved display, origin and size", || {
            probe::live_frame(&window).is_some_and(|actual| {
                actual.scale == saved.scale
                    && actual.x.abs_diff(saved.x) <= 2
                    && actual.y.abs_diff(saved.y) <= 2
                    && actual.w == saved.w
                    && actual.h == saved.h
            })
        });
        println!(
            "RESTORED display={index} scale={:?} position_and_size=true",
            saved.scale
        );
    }
    window.destroy().unwrap();
}

fn concurrent_popouts(app: &otto_desktop::native::AppHandle) {
    let before = app.webview_windows().len();
    let barrier = std::sync::Barrier::new(8);
    let labels: Vec<String> = std::thread::scope(|s| {
        let opens: Vec<_> = (0..8)
            .map(|_| {
                s.spawn(|| {
                    barrier.wait();
                    probe::open_fixture_popout(app).unwrap()
                })
            })
            .collect();
        opens.into_iter().map(|t| t.join().unwrap()).collect()
    });
    assert!(labels.iter().all(|label| label == &labels[0]));
    assert_eq!(app.webview_windows().len(), before + 1);
    app.get_webview_window(&labels[0])
        .unwrap()
        .destroy()
        .unwrap();
    let reopened = probe::open_fixture_popout(app).unwrap();
    assert_ne!(reopened, labels[0]);
    app.get_webview_window(&reopened)
        .unwrap()
        .destroy()
        .unwrap();
    assert_eq!(app.webview_windows().len(), before);
}

fn main() {
    probe::run(
        probe::Fixture::Document(
            "<!doctype html><title>Otto local fixture</title><body>Workspace</body>",
        ),
        |app| {
            let (loaded, ready) = std::sync::mpsc::channel();
            let open = |label: &str| {
                let loaded = loaded.clone();
                WebviewWindowBuilder::new(app, label, WebviewUrl::App("index.html".into()))
                    .on_page_load(move |event, _| {
                        if matches!(event, wry::PageLoadEvent::Finished) {
                            let _ = loaded.send(());
                        }
                    })
                    .build()
            };
            let main = open("main")?;
            let second = open("w2")?;
            let app = app.clone();
            std::thread::spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    for _ in 0..2 {
                        ready
                            .recv_timeout(Duration::from_secs(8))
                            .expect("view finished loading");
                    }
                    let owner = main.webview();
                    let guard = second.webview();
                    for v in [&owner, &guard] {
                        wait_for("bridge ready", || {
                            evaluate(v, "Boolean(window.__OTTO_DESKTOP__ && document.body)") == true
                        });
                        assert_eq!(
                            evaluate(v, "window.__OTTO_DESKTOP__.metadata.currentWebview.label"),
                            v.label()
                        );
                    }
                    evaluate(
                        &owner,
                        r#"
                    window.result = [];
                    const listener = e => window.result.push(e.data);
                    window.addEventListener('message', listener);
                    const frame = document.createElement('iframe');
                    frame.setAttribute('sandbox','allow-scripts');
                    frame.src = "data:text/html," + encodeURIComponent("<script>parent.postMessage(typeof window.__OTTO_DESKTOP__, '*')</script>");
                    document.body.appendChild(frame);
                    true
                "#,
                    );
                    wait_for("sandboxed child without desktop access", || {
                        evaluate(&owner, "window.result[0] === 'undefined'") == true
                    });
                    // A frame may navigate to its own content. The privileged owner cannot.
                    evaluate(
                        &owner,
                        "window.location.assign('data:text/html,unexpected'); true",
                    );
                    std::thread::sleep(Duration::from_millis(250));
                    assert_eq!(evaluate(&owner, "document.title"), "Otto local fixture");
                    let retained = browser_in_two_windows(&owner, &guard, &ready);
                    concurrent_popouts(&app);
                    restore_across_displays(&app);
                    evaluate(
                        &guard,
                        r#"
                    const host=window.__OTTO_DESKTOP__;
                    window.asked=0;
                    const handler=host.transformCallback(()=>{window.asked++});
                    const entry={event:'otto://close-requested',handler};
                    (async () => {
                        const id=await host.invoke('plugin:event|listen',entry);
                        await Promise.all([
                            host.invoke('plugin:event|unlisten',{eventId:id}),
                            host.invoke('plugin:event|listen',entry)
                        ]);
                        window.registered=true;
                    })();
                    true
                "#,
                    );
                    wait_for("close listener", || {
                        evaluate(&guard, "window.registered===true") == true
                    });
                    second.close().unwrap();
                    wait_for("close guard", || {
                        evaluate(&guard, "window.asked===1") == true
                    });
                    assert!(app.get_webview("w2").is_some());
                    guard
                        .eval("void window.__OTTO_DESKTOP__.invoke('window_destroy')")
                        .unwrap();
                    wait_for("allowed close", || app.get_window("w2").is_none());
                    assert!(app.get_webview(retained.label()).is_none());
                    assert!(
                        !probe::browser_tracks(&retained),
                        "closed window retained a tab URL"
                    );
                    let replacement =
                        WebviewWindowBuilder::new(&app, "w2", WebviewUrl::App("index.html".into()))
                            .build()
                            .unwrap();
                    assert!(guard.eval("window.obsolete=true").is_err());
                    guard.close().unwrap();
                    assert!(second.reload().is_err());
                    assert!(second.hide().is_err());
                    // A delayed cleanup from the old panel must be harmless.
                    second.destroy().unwrap();
                    assert!(app.get_webview("w2").is_some());
                    assert!(replacement.is_visible().unwrap());
                    assert!(probe::is_status_writer(&app, &owner));
                    assert!(!probe::is_status_writer(&app, &replacement.webview()));
                    main.close().unwrap();
                    assert!(app.get_webview("main").is_none());
                    assert!(!probe::is_status_writer(&app, &owner));
                    assert!(!probe::is_status_writer(&app, &guard));
                    assert!(probe::is_status_writer(&app, &replacement.webview()));
                    assert_eq!(probe::primary_window(&app).unwrap(), replacement);
                    replacement.minimize().unwrap();
                    wait_for("secondary minimized", || {
                        replacement.is_minimized().unwrap()
                    });
                    assert!(probe::reopen(&app));
                    wait_for("Dock reopen", || {
                        !replacement.is_minimized().unwrap() && replacement.is_visible().unwrap()
                    });
                    assert!(app.get_window("main").is_none());
                    replacement.destroy().unwrap();
                    println!("PASS native menus, view identity, sandboxed frame, confined top navigation, isolated browser tabs, unsaved close guard, label reuse and closing the primary window");
                }));
                app.exit(i32::from(result.is_err()));
            });
            Ok(())
        },
    );
}
