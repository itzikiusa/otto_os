//! Observe actual WebKit visibility with Otto's production scheduling policy.
//! Synthetic incognito document only: no daemon, user profile or app state.
use otto_desktop::native::{self, probe, WebviewUrl, WebviewWindowBuilder};
fn observe(view: &native::WebviewWindow, phase: &str) {
    let (tx, rx) = std::sync::mpsc::channel();
    view.webview().eval_with_callback("JSON.stringify({hidden:document.hidden,state:document.visibilityState,events:window.events})", move |v| { let _ = tx.send(v); }).unwrap();
    println!(
        "VISIBILITY {phase}: {}",
        rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap()
    );
}
fn main() {
    probe::run(probe::Fixture::Document("<!doctype html><title>Isolated visibility probe</title><p>Synthetic local visibility probe</p>"), move |app| {
            let view = WebviewWindowBuilder::new(
                app,
                "main",
                WebviewUrl::App("index.html".into()),
            )
            .incognito(true)
            .background_throttling(wry::BackgroundThrottlingPolicy::Disabled)
            .title("Isolated visibility proof")
            .inner_size(400.0, 200.0)
            .build()?;
            let app = app.clone();
            std::thread::spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let settle = || std::thread::sleep(std::time::Duration::from_millis(750));
                // Install through eval after navigation; production CSP rightly
                // disallows an un-nonced inline script in synthetic assets.
                settle();
                view.webview().eval("window.events=[];document.addEventListener('visibilitychange',()=>events.push({hidden:document.hidden,state:document.visibilityState}));").unwrap();
                settle();
                    observe(&view, "visible");
                    view.hide().unwrap();
                    settle();
                    observe(&view, "hidden");
                    view.show().unwrap();
                    settle();
                    observe(&view, "shown");
                    view.minimize().unwrap();
                    settle();
                    observe(&view, "minimized");
                    view.unminimize().unwrap();
                    settle();
                    observe(&view, "restored");
                }));
                if result.is_err() {
                    std::process::exit(1);
                }
                app.exit(0);
            });
            Ok(())
    });
}
