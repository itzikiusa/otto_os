//! A paired Otto runs as a web client in an isolated WebKit profile. No local
//! API URL, login, desktop bridge or privileged shell capability travels with it.

mod connection;
pub mod pane;
use crate::native::{Url, WebviewUrl, WebviewWindowBuilder};
use crate::room_trust;
use connection::{allowed, UNREACHABLE};
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;
use tokio::sync::oneshot;
use wry::NewWindowResponse;

static NEXT_WINDOW: AtomicU64 = AtomicU64::new(1);
const PREPARE: &str = "Otto couldn’t prepare an isolated view.";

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

fn validate_caller(webview: &crate::native::Webview) -> Result<(), String> {
    let caller = webview.url().map_err(|_| PREPARE)?;
    if !crate::windows::is_app_window(webview.label())
        || !matches!(
            (caller.scheme(), caller.host_str()),
            ("tauri", Some("localhost")) | ("https", Some("tauri.localhost"))
        )
    {
        return Err("Pair computers from the local Otto desktop app.".into());
    }
    Ok(())
}

fn pairing(origin: &str, fingerprint: &str) -> Result<(Url, [u8; 32]), String> {
    let url = destination(origin).ok_or("Enter the other computer’s HTTPS address.")?;
    let fingerprint = room_trust::parse_fingerprint(fingerprint)
        .ok_or("Enter the SHA-256 fingerprint from the other computer.")?;

    Ok((url, fingerprint))
}

// Keep the existing pinned store IDs stable. Serve uses system trust and a
// separate namespace so certificate renewal preserves the same origin's login.
fn store_id(url: &Url, fingerprint: Option<&[u8; 32]>, profile: &str) -> Result<[u8; 16], String> {
    let id = uuid::Uuid::parse_str(profile).map_err(|_| PREPARE)?;
    if id.to_string() != profile || id.get_version_num() != 4 {
        return Err(PREPARE.into());
    }
    let mut hash = Sha256::new();
    match fingerprint {
        Some(_) => hash.update(b"otto-remote-v1\0"),
        None => hash.update(b"otto-serve-v1\0"),
    }
    hash.update(url.origin().ascii_serialization());
    if let Some(pin) = fingerprint {
        hash.update(pin);
    }
    let digest = hash.chain_update(id.as_bytes()).finalize();
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&digest[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x80;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Ok(bytes)
}

fn profile_id(
    url: &Url,
    fingerprint: Option<&[u8; 32]>,
    profile: Option<&str>,
) -> Result<Option<[u8; 16]>, String> {
    let Some(profile) = profile else {
        return Ok(None);
    };
    if !objc2::available!(macos = 14.0) {
        return Err(
            "Remembering sign-in requires macOS 14 or later. Open privately on this Mac.".into(),
        );
    }
    store_id(url, fingerprint, profile).map(Some)
}

pub async fn forget_remote_profile(
    app: crate::native::AppHandle,
    webview: crate::native::Webview,
    origin: String,
    fingerprint: Option<String>,
    profile: String,
) -> Result<(), String> {
    validate_caller(&webview)?;
    let (url, pin) = match fingerprint {
        Some(value) => {
            let (url, pin) = pairing(&origin, &value)?;
            (url, Some(pin))
        }
        None => (serve_destination(&origin).ok_or(PREPARE)?, None),
    };
    let id = profile_id(&url, pin.as_ref(), Some(&profile))?.ok_or(PREPARE)?;
    app.remove_profile(id)
        .await
        .map_err(|_| "Close the computer’s open views and try forgetting sign-in again.".to_owned())
}

async fn install_delegate(webview: &crate::native::Webview) -> Result<(), String> {
    // WebKit checks delegates for optional methods at creation time.
    let (ready, installed) = oneshot::channel();
    webview
        .with_webview(move |platform| {
            room_trust::install(platform.inner());
            let _ = ready.send(());
        })
        .map_err(|_| PREPARE)?;
    installed.await.map_err(|_| PREPARE)?;
    Ok(())
}

pub async fn open_remote_otto(
    app: crate::native::AppHandle,
    webview: crate::native::Webview,
    origin: String,
    fingerprint: String,
    profile: Option<String>,
) -> Result<(), String> {
    validate_caller(&webview)?;
    let (url, fingerprint) = pairing(&origin, &fingerprint)?;
    let store = profile_id(&url, Some(&fingerprint), profile.as_deref())?;
    open_window(app, webview, url, Some(fingerprint), store).await
}

// Serve terminates TLS before forwarding to Otto. Its rotating certificate
// belongs to the exact MagicDNS host, independently of Otto's LAN leaf.
fn serve_destination(origin: &str) -> Option<Url> {
    let url = destination(origin)?;
    let (machine, tailnet) = url.host_str()?.strip_suffix(".ts.net")?.split_once('.')?;
    let label = |s: &str| {
        (1..=63).contains(&s.len())
            && !s.starts_with('-')
            && !s.ends_with('-')
            && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
    };
    (url.port().is_none() && label(machine) && label(tailnet)).then_some(url)
}

// Diagnostic only. A DNS test never grants trust or gates a successful
// navigation (WebKit can use a different resolver).
async fn resolves(url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    match tokio::time::timeout(Duration::from_secs(4), tokio::net::lookup_host((host, 443))).await {
        Ok(Ok(mut ips)) => ips.next().is_some(),
        _ => false,
    }
}

pub async fn check_tailscale_dns(
    webview: crate::native::Webview,
    origin: String,
) -> Result<bool, String> {
    validate_caller(&webview)?;
    let url = serve_destination(&origin).ok_or("Enter a Tailscale HTTPS address.")?;
    Ok(resolves(&url).await)
}

pub async fn open_tailscale_otto(
    app: crate::native::AppHandle,
    webview: crate::native::Webview,
    origin: String,
    profile: Option<String>,
) -> Result<(), String> {
    validate_caller(&webview)?;
    let url = serve_destination(&origin)
        .ok_or("Use the HTTPS address from Phone access on the other Mac.")?;
    let store = profile_id(&url, None, profile.as_deref())?;
    open_window(app, webview, url, None, store).await
}

async fn open_window(
    app: crate::native::AppHandle,
    webview: crate::native::Webview,
    url: Url,
    fingerprint: Option<[u8; 32]>,
    store: Option<[u8; 16]>,
) -> Result<(), String> {
    install_delegate(&webview).await?;
    let (trust, verified) = if let Some(fingerprint) = fingerprint {
        let (checked, verified) = oneshot::channel();
        let host = url
            .host_str()
            .ok_or(PREPARE)?
            .trim_matches(['[', ']'])
            .to_owned();
        let port = url.port_or_known_default().ok_or(PREPARE)?;
        (
            room_trust::ViewTrust::Pinned {
                host,
                port,
                fingerprint,
                verified: checked,
            },
            Some(verified),
        )
    } else {
        (room_trust::ViewTrust::System, None)
    };
    let label = format!(
        "remote-otto-{}",
        NEXT_WINDOW.fetch_add(1, Ordering::Relaxed)
    );
    let navigation = url.clone();
    let page = url.clone();
    let downloads = url.clone();
    let (finished, loaded) = oneshot::channel();
    let finished = Mutex::new(Some(finished));

    // about:blank is local to WebKit. No request to the target is issued
    // until the per-view trust policy is registered and all IPC has been stripped.
    let blank = Url::parse("about:blank").map_err(|_| PREPARE)?;
    let builder = WebviewWindowBuilder::new(&app, label, WebviewUrl::External(blank))
        .title(format!("Otto — {}", url.origin().ascii_serialization()))
        .inner_size(1180.0, 780.0)
        .min_inner_size(480.0, 360.0)
        .visible(false)
        .on_navigation(move |next| allowed(&navigation, next))
        // Never a second in-app window: an external http(s) link goes to the
        // system browser, anything else (file:, custom schemes) is dropped.
        .on_new_window(|next, _| {
            if let Some(link) = crate::downloads::external_link(&next) {
                let _ = open::that(link);
            }
            NewWindowResponse::Deny
        })
        .downloads_from(downloads)
        .on_page_load(move |event, url| {
            if connection::committed(&page, url, event) {
                if let Some(tx) = finished.lock().unwrap_or_else(|p| p.into_inner()).take() {
                    let _ = tx.send(());
                }
            }
        });
    let window = match store {
        Some(id) => builder.profile_identifier(id),
        None => builder.incognito(true),
    }
    .build()
    .map_err(|_| PREPARE)?;

    let (destroyed, closed) = oneshot::channel();
    let destroyed = Mutex::new(Some(destroyed));
    window.on_window_event(move |event| {
        if matches!(event, crate::native::WindowEvent::Destroyed) {
            if let Some(tx) = destroyed.lock().unwrap_or_else(|p| p.into_inner()).take() {
                let _ = tx.send(());
            }
        }
    });
    let result: Result<(), &str> = async {
        let (registered, ready) = oneshot::channel();
        window
            .with_webview(move |platform| {
                // SAFETY: fresh isolated WebKit view, running on the main thread.
                let isolated = unsafe {
                    room_trust::isolate_remote(platform.inner(), trust)
                };
                let _ = registered.send(isolated);
            })
            .map_err(|_| PREPARE)?;
        ready.await.map_err(|_| PREPARE)?.ok_or(PREPARE)?;
        window.navigate(url.clone()).map_err(|_| UNREACHABLE)?;
        if let Some(verified) = verified {
            connection::wait(verified, loaded).await?;
        } else {
            // A same-origin document commits only after WebKit accepts TLS.
            if !matches!(tokio::time::timeout(Duration::from_secs(30), loaded).await, Ok(Ok(()))) {
                if !resolves(&url).await {
                    return Err("This Mac couldn’t resolve the Tailscale name. Check Tailscale DNS settings on this Mac, then retry.");
                }
                return Err("The Tailscale name resolved, but WebKit couldn’t open the HTTPS page. Check the certificate and Phone access on the other Mac.");
            }
        }
        window.show().map_err(|_| PREPARE)?;
        let _ = window.set_focus();
        Ok(())
    }
    .await;
    if result.is_err() && window.destroy().is_ok() {
        // destroy() queues a native close. An immediate retry can otherwise
        // reuse a window ID while AppKit is still processing the old close.
        let _ = tokio::time::timeout(Duration::from_secs(2), closed).await;
    }
    result.map_err(String::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serve_accepts_only_canonical_magic_dns_https() {
        assert!(serve_destination("https://mac-1.tail42.ts.net").is_some());
        for other in [
            "http://mac.tail42.ts.net",
            "https://mac.tail42.ts.net:7701",
            "https://mac.tail42.ts.net.attacker.invalid",
            "https://mac.ts.net",
            "https://mac.a.b.ts.net",
            "https://mac.tail42.ts.net/login",
            "https://-mac.tail42.ts.net",
            "https://a@mac.tail42.ts.net",
        ] {
            assert!(serve_destination(other).is_none(), "{other}");
        }
    }

    #[test]
    fn serve_profiles_follow_the_https_origin_and_never_reuse_a_pinned_store() {
        let url = serve_destination("https://studio.tail42.ts.net").unwrap();
        let other = serve_destination("https://lab.tail42.ts.net").unwrap();
        let id = "00000000-0000-4000-8000-000000000001";
        let next = "00000000-0000-4000-8000-000000000002";
        assert_eq!(profile_id(&url, None, None).unwrap(), None);
        let saved = store_id(&url, None, id).unwrap();
        assert_eq!(store_id(&url, None, id).unwrap(), saved);
        assert_ne!(store_id(&url, None, next).unwrap(), saved);
        assert_ne!(store_id(&other, None, id).unwrap(), saved);
        assert_ne!(store_id(&url, Some(&[0; 32]), id).unwrap(), saved);
        assert!(store_id(&url, None, "invalid").is_err());
    }

    #[test]
    fn profiles_separate_users_hosts_and_certificates() {
        let url = destination("https://studio.example:7701").unwrap();
        let second = destination("https://studio.example:7702").unwrap();
        let id = "00000000-0000-4000-8000-000000000001";
        let other = "00000000-0000-4000-8000-000000000002";
        let a = store_id(&url, Some(&[1; 32]), id).unwrap();
        assert_eq!(store_id(&url, Some(&[1; 32]), id).unwrap(), a);
        assert_ne!(store_id(&second, Some(&[1; 32]), id).unwrap(), a);
        assert_ne!(store_id(&url, Some(&[2; 32]), id).unwrap(), a);
        assert_ne!(store_id(&url, Some(&[1; 32]), other).unwrap(), a);
        assert_eq!(profile_id(&url, Some(&[1; 32]), None).unwrap(), None);
        assert!(store_id(&url, Some(&[1; 32]), "").is_err());
    }

    #[test]
    fn v1_profile_markers_survive_a_fresh_lookup() {
        // Fixed v1 vectors, computed independently of store_id. Comparing two
        // calls to the current implementation would miss an incompatible change.
        // No WebKit instance or real website data participates in this test.
        let mut stores = std::collections::HashMap::from([
            (
                uuid::Uuid::parse_str("05051594-cd4d-82fe-835f-07091bb812c9").unwrap(),
                "first layout",
            ),
            (
                uuid::Uuid::parse_str("174d576a-3c10-8064-b67f-3b84851b4793").unwrap(),
                "second layout",
            ),
        ]);
        let origin = "https://studio.example:7701";
        let first = "00000000-0000-4000-8000-000000000001";
        let second = "00000000-0000-4000-8000-000000000002";
        let resolve = |origin, pin, profile| {
            let url = destination(origin).unwrap();
            profile_id(&url, Some(&[pin; 32]), profile).map(|id| id.map(uuid::Uuid::from_bytes))
        };
        assert_eq!(resolve(origin, 1, None).unwrap(), None);
        if !objc2::available!(macos = 14.0) {
            assert!(resolve(origin, 1, Some(first)).is_err());
            return;
        }
        let lookup = |origin, pin, profile| resolve(origin, pin, Some(profile)).unwrap().unwrap();
        assert_eq!(stores[&lookup(origin, 1, first)], "first layout");
        assert_eq!(stores[&lookup(origin, 1, second)], "second layout");
        for key in [
            lookup("https://lab.example:7701", 1, first),
            lookup("https://studio.example:7702", 1, first),
            lookup(origin, 2, first),
        ] {
            assert!(!stores.contains_key(&key));
        }
        // Forget uses the same resolver as both the window and the pane.
        stores.remove(&lookup(origin, 1, first));
        assert!(!stores.contains_key(&lookup(origin, 1, first)));
        assert_eq!(stores[&lookup(origin, 1, second)], "second layout");
    }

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

#[cfg(test)]
mod profile_restart_tests;
