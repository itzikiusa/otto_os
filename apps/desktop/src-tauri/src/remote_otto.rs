//! A paired Otto runs as a web client in a fresh private window. No local
//! API URL, login, Tauri bridge or privileged shell capability travels with it.

use crate::room_trust;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;
use tauri::webview::{NewWindowResponse, PageLoadEvent};
use tauri::{Url, WebviewUrl, WebviewWindowBuilder};
use tokio::sync::oneshot;

static NEXT_WINDOW: AtomicU64 = AtomicU64::new(1);
const PREPARE: &str = "Otto couldn’t prepare a private window.";
const UNREACHABLE: &str = "Couldn’t verify this computer. Check the address, network listener and connection, then try again.";
const CHANGED: &str = "Certificate mismatch. Check the fingerprint on the other Mac. If it changed intentionally, forget the saved computer before pairing again.";

fn destination(origin: &str) -> Option<Url> {
    let url = Url::parse(origin).ok()?;
    let host = url.host_str()?;
    // Accept only the canonical origin, excluding userinfo, paths, query
    // strings, fragments and local aliases (including tauri.localhost).
    if url.scheme() != "https"
        || url.origin().ascii_serialization() != origin
        || url.port() == Some(0)
        || host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with('.')
        || host.starts_with("127.")
        || host.starts_with("0.")
        || matches!(host, "[::]" | "[::1]")
        || host.starts_with("[::ffff:")
    {
        return None;
    }
    Some(url)
}

fn allowed(source: &Url, target: &Url) -> bool {
    target.origin() == source.origin()
        && target.scheme() == "https"
        && target.username().is_empty()
        && target.password().is_none()
}

#[tauri::command]
pub async fn open_remote_otto(
    app: tauri::AppHandle,
    webview: tauri::Webview,
    origin: String,
    fingerprint: String,
) -> Result<(), String> {
    let caller = webview.url().map_err(|_| PREPARE)?;
    if !crate::windows::is_app_window(webview.label())
        || !matches!(
            (caller.scheme(), caller.host_str()),
            ("tauri", Some("localhost")) | ("https", Some("tauri.localhost"))
        )
    {
        return Err("Pair computers from the local Otto desktop app.".into());
    }
    let url = destination(&origin).ok_or("Enter the other computer’s HTTPS address.")?;
    let fingerprint = room_trust::parse_fingerprint(&fingerprint)
        .ok_or("Enter the SHA-256 fingerprint from the other computer.")?;

    // WebKit checks delegates for optional methods at creation time.
    let (ready, installed) = oneshot::channel();
    webview
        .with_webview(move |platform| {
            room_trust::install(platform.inner());
            let _ = ready.send(());
        })
        .map_err(|_| PREPARE)?;
    installed.await.map_err(|_| PREPARE)?;
    open_private(&app, url, fingerprint).await
}

async fn open_private(
    app: &tauri::AppHandle,
    url: Url,
    fingerprint: [u8; 32],
) -> Result<(), String> {
    let host = url
        .host_str()
        .ok_or(PREPARE)?
        .trim_matches(['[', ']'])
        .to_owned();
    let port = url.port_or_known_default().ok_or(PREPARE)?;
    let label = format!(
        "remote-otto-{}",
        NEXT_WINDOW.fetch_add(1, Ordering::Relaxed)
    );
    let navigation = url.clone();
    let page = url.clone();
    let (finished, loaded) = oneshot::channel();
    let finished = Mutex::new(Some(finished));

    // about:blank is local to WebKit. No request to the target is issued
    // until the per-view pin is registered and all IPC has been stripped.
    let blank = Url::parse("about:blank").map_err(|_| PREPARE)?;
    let window = WebviewWindowBuilder::new(app, label, WebviewUrl::External(blank))
        .title(format!("Otto — {}", url.origin().ascii_serialization()))
        .inner_size(1180.0, 780.0)
        .min_inner_size(480.0, 360.0)
        .visible(false)
        .incognito(true)
        .disable_drag_drop_handler()
        .on_navigation(move |next| allowed(&navigation, next))
        .on_new_window(|_, _| NewWindowResponse::Deny)
        .on_download(|_, _| false)
        .on_page_load(move |_, payload| {
            if payload.event() == PageLoadEvent::Finished && allowed(&page, payload.url()) {
                if let Some(tx) = finished.lock().unwrap_or_else(|p| p.into_inner()).take() {
                    let _ = tx.send(());
                }
            }
        })
        .build()
        .map_err(|_| PREPARE)?;

    let (destroyed, closed) = oneshot::channel();
    let destroyed = Mutex::new(Some(destroyed));
    window.on_window_event(move |event| {
        if matches!(event, tauri::WindowEvent::Destroyed) {
            if let Some(tx) = destroyed.lock().unwrap_or_else(|p| p.into_inner()).take() {
                let _ = tx.send(());
            }
        }
    });
    let result: Result<(), &str> = async {
        let (checked, verified) = oneshot::channel();
        let (registered, ready) = oneshot::channel();
        window
            .with_webview(move |platform| {
                // SAFETY: fresh private WebKit view, running on the main thread.
                let isolated = unsafe {
                    room_trust::isolate_and_pin(platform.inner(), host, port, fingerprint, checked)
                };
                let _ = registered.send(isolated);
            })
            .map_err(|_| PREPARE)?;
        ready.await.map_err(|_| PREPARE)?.ok_or(PREPARE)?;
        window.navigate(url).map_err(|_| UNREACHABLE)?;
        tokio::time::timeout(Duration::from_secs(15), async {
            if !verified.await.map_err(|_| UNREACHABLE)? {
                return Err(CHANGED);
            }
            loaded.await.map_err(|_| UNREACHABLE)
        })
        .await
        .map_err(|_| UNREACHABLE)??;
        window.show().map_err(|_| PREPARE)?;
        let _ = window.set_focus();
        Ok(())
    }
    .await;
    if result.is_err() && window.destroy().is_ok() {
        // destroy() queues a native close. An immediate retry can otherwise
        // reuse a window ID while Tauri is still processing the old close.
        let _ = tokio::time::timeout(Duration::from_secs(2), closed).await;
    }
    result.map_err(String::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_canonical_remote_https_origins() {
        for origin in [
            "https://studio.example",
            "https://192.168.60.96:7701",
            "https://[fd00::4]:7000",
        ] {
            assert!(destination(origin).is_some(), "{origin}");
        }
        for invalid in [
            "http://studio.example",
            "tauri://localhost",
            "https://tauri.localhost",
            "https://localhost.",
            "https://127.1",
            "https://127.0.0.1:7700",
            "https://[::1]",
            "https://[::ffff:7f00:1]",
            "https://0.0.0.0",
            "https://alice:password@remote.example",
            "https://remote.example/",
            "https://remote.example:0",
            "https://remote.example/?token=1",
            "https://remote.example#danger",
            "https://remote.example/path",
        ] {
            assert!(destination(invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn navigation_stays_within_verified_origin() {
        let base = destination("https://studio.example:7701").unwrap();
        assert!(allowed(&base, &base.join("#/settings").unwrap()));
        for next in [
            "https://studio.example:7702",
            "https://studio.example",
            "https://evil.example:7701",
            "http://studio.example:7701",
            "tauri://localhost",
            "about:blank",
            "https://x@studio.example:7701",
        ] {
            assert!(!allowed(&base, &Url::parse(next).unwrap()), "{next}");
        }
    }
}
