//! Show an isolated remote view only after its leaf pin matches and WebKit
//! commits a document for that origin. A slow subresource must not delay pairing.
use tauri::{webview::PageLoadEvent, Url};
use tokio::{
    sync::oneshot,
    time::{timeout, Duration},
};

pub const UNREACHABLE: &str = "No certificate received. Check the HTTPS address, port and connection to the other Mac, then try again.";
const CHANGED: &str = "Certificate mismatch. Check the fingerprint on the other Mac. If it changed intentionally, forget the saved computer before pairing again.";
const NO_PAGE: &str = "The certificate matched, but the sign-in page didn’t load. Retry, or use the HTTPS address from Phone access on the other Mac for Tailscale Serve.";

pub fn allowed(source: &Url, target: &Url) -> bool {
    target.origin() == source.origin()
        && target.scheme() == "https"
        && target.username().is_empty()
        && target.password().is_none()
}

pub fn committed(source: &Url, target: &Url, event: PageLoadEvent) -> bool {
    // On macOS Wry maps didCommitNavigation to Started. Finished also
    // qualifies, but waiting for it requires every resource to finish.
    matches!(event, PageLoadEvent::Started | PageLoadEvent::Finished) && allowed(source, target)
}

pub async fn wait(
    verified: oneshot::Receiver<bool>,
    loaded: oneshot::Receiver<()>,
) -> Result<(), &'static str> {
    if !timeout(Duration::from_secs(20), verified)
        .await
        .map_err(|_| UNREACHABLE)?
        .map_err(|_| UNREACHABLE)?
    {
        return Err(CHANGED);
    }
    // A cold tailnet route can consume most of the handshake budget.
    // Start a fresh timer for the first document after the pin matches.
    timeout(Duration::from_secs(30), loaded)
        .await
        .map_err(|_| NO_PAGE)?
        .map_err(|_| NO_PAGE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn require_the_paired_origin_at_commit() {
        let url = Url::parse("https://mac.example:7701").unwrap();
        assert!(committed(
            &url,
            &url.join("login").unwrap(),
            PageLoadEvent::Started
        ));
        for other in [
            "about:blank",
            "https://mac.example",
            "https://other.example:7701",
        ] {
            assert!(!committed(
                &url,
                &Url::parse(other).unwrap(),
                PageLoadEvent::Started
            ));
        }
    }

    #[tokio::test]
    async fn a_commit_cannot_bypass_verification_and_errors_identify_the_stage() {
        for (pin, page, result) in [
            (None, true, Err(UNREACHABLE)),
            (Some(false), true, Err(CHANGED)),
            (Some(true), false, Err(NO_PAGE)),
            (Some(true), true, Ok(())),
        ] {
            let (checked, verified) = oneshot::channel();
            let (done, loaded) = oneshot::channel();
            if page {
                done.send(()).unwrap();
            } else {
                drop(done);
            }
            if let Some(pin) = pin {
                checked.send(pin).unwrap();
            } else {
                drop(checked);
            }
            assert_eq!(wait(verified, loaded).await, result);
        }
    }
}
