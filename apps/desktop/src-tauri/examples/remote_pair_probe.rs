//! Run on macOS with an HTTPS origin and the listener's SHA-256 fingerprint.
//! A hidden WebKit view loads public health (or the sign-in page with --login).
//! No saved pairing, account, website data, or daemon invocation.
#[allow(dead_code)]
#[path = "../src/room_trust.rs"]
mod room_trust;

use std::sync::Mutex;
#[path = "../src/remote_otto/connection.rs"]
mod connection;
use tauri::{Url, WebviewUrl, WebviewWindowBuilder};
use tokio::sync::oneshot;

async fn check(
    app: tauri::AppHandle,
    host_view: tauri::WebviewWindow,
    url: Url,
    pin: [u8; 32],
) -> Result<(), String> {
    let (tx, rx) = oneshot::channel();
    host_view
        .with_webview(move |view| {
            room_trust::install(view.inner());
            let _ = tx.send(());
        })
        .map_err(|e| e.to_string())?;
    rx.await.map_err(|e| e.to_string())?;
    let (tx, loaded) = oneshot::channel();
    let done = Mutex::new(Some(tx));
    let navigation = url.clone();
    let page = url.clone();
    let window = WebviewWindowBuilder::new(
        &app,
        "paired",
        WebviewUrl::External(Url::parse("about:blank").unwrap()),
    )
    .visible(false)
    .focused(false)
    .incognito(true)
    .disable_drag_drop_handler()
    .on_navigation(move |next| {
        let ok = next == &navigation;
        eprintln!("navigation: scheme={} allowed={ok}", next.scheme());
        ok
    })
    .on_new_window(|_, _| tauri::webview::NewWindowResponse::Deny)
    .on_download(|_, _| false)
    .on_page_load(move |_, payload| {
        eprintln!(
            "load event {:?}, expected URL={}",
            payload.event(),
            payload.url() == &page
        );
        if connection::committed(&page, payload.url(), payload.event()) && payload.url() == &page {
            if let Some(tx) = done.lock().unwrap().take() {
                let _ = tx.send(());
            }
        }
    })
    .build()
    .map_err(|e| e.to_string())?;
    let (checked, verified) = oneshot::channel();
    let (registered, ready) = oneshot::channel();
    let host = url.host_str().unwrap().trim_matches(['[', ']']).to_owned();
    let port = url.port_or_known_default().unwrap();
    window
        .with_webview(move |view| {
            // SAFETY: fresh WebKit view on the main thread.
            let ok = unsafe {
                room_trust::isolate_remote(
                    view.inner(),
                    room_trust::ViewTrust::Pinned {
                        host,
                        port,
                        fingerprint: pin,
                        verified: checked,
                    },
                )
            };
            let _ = registered.send(ok);
        })
        .map_err(|e| e.to_string())?;
    ready
        .await
        .map_err(|e| e.to_string())?
        .ok_or("pin setup failed")?;
    let start = std::time::Instant::now();
    window.navigate(url).map_err(|e| e.to_string())?;
    connection::wait(verified, loaded).await?;
    eprintln!(
        "certificate matched and page committed after {:?}",
        start.elapsed()
    );
    Ok(())
}

fn main() {
    let origin = std::env::args().nth(1).expect("HTTPS origin");
    let mut url = Url::parse(&origin).unwrap();
    assert_eq!(url.scheme(), "https");
    assert_eq!(url.origin().ascii_serialization(), origin);
    if !std::env::args().any(|arg| arg == "--login") {
        url.set_path("/api/v1/health");
    }
    let pin = room_trust::parse_fingerprint(&std::env::args().nth(2).expect("SHA-256 fingerprint"))
        .unwrap();
    let mut ctx = tauri::test::mock_context(tauri::test::noop_assets());
    ctx.config_mut().identifier = "com.otto.pair-probe".into();
    tauri::Builder::<tauri::Wry>::default()
        .setup(move |app| {
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            let host = WebviewWindowBuilder::new(
                app,
                "host",
                WebviewUrl::External(Url::parse("about:blank").unwrap()),
            )
            .visible(false)
            .focused(false)
            .incognito(true)
            .build()?;
            let app = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                match check(app.clone(), host, url, pin).await {
                    Ok(()) => app.exit(0),
                    Err(e) => {
                        eprintln!("{e}");
                        app.exit(1);
                    }
                }
            });
            Ok(())
        })
        .run(ctx)
        .unwrap();
}
