//! Gmail App Password email sender (mobile plan Task 7.1).
//!
//! The foundation of the email-OTP share gate (Tasks 7.2–7.4): a user configures
//! their Gmail address + a 16-char **Gmail App Password** once, and Otto sends
//! one-time codes to share-link recipients over Gmail SMTP.
//!
//! Transport: `smtp.gmail.com:587` with **STARTTLS** + **SMTP AUTH** (the Gmail
//! address as username, the app password as password), via lettre's async
//! transport on the workspace's rustls/tokio stack. The app password is NEVER
//! stored here — it is handed to [`GmailSender`] by the route layer, which reads
//! it from the macOS Keychain (`otto-keychain`) on demand; the DB holds only an
//! opaque `secret_ref`.
//!
//! ## Validation (`verify`)
//! lettre can open + EHLO a connection (`test_connection`), but that does **not**
//! prove the credentials — Gmail accepts the connection regardless and only
//! rejects a bad app password at AUTH/`MAIL FROM` time. So [`GmailSender::verify`]
//! performs a real end-to-end check: it sends a tiny message **from the sender
//! to itself**, which forces the server through STARTTLS + AUTH and surfaces an
//! invalid app password as an error. (Gmail App Passwords have no cheap bare-AUTH
//! probe in lettre; the self-send is the cleanest reliable validation and lands
//! in the owner's own inbox.)

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use lettre::message::header::ContentType;
use lettre::message::{Attachment, MultiPart, SinglePart};
use lettre::transport::smtp::authentication::Credentials;
use lettre::transport::smtp::PoolConfig;
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};
use otto_core::{Error, Result};

/// Gmail SMTP submission host. Port 587 + STARTTLS is selected by
/// [`AsyncSmtpTransport::starttls_relay`].
const GMAIL_SMTP_HOST: &str = "smtp.gmail.com";
/// Hard per-send timeout for SMTP connect/STARTTLS/AUTH/DATA.
const SMTP_TIMEOUT: Duration = Duration::from_secs(30);
/// Keep pooled SMTP transports cached for 10 minutes per credential hash so
/// back-to-back OTPs / report emails reuse TLS connections instead of re-handshaking.
const TRANSPORT_CACHE_TTL: Duration = Duration::from_secs(600);
const TRANSPORT_CACHE_CAP: usize = 8;

type TransportCache = Mutex<HashMap<String, (Instant, AsyncSmtpTransport<Tokio1Executor>)>>;

fn transport_cache() -> &'static TransportCache {
    static C: OnceLock<TransportCache> = OnceLock::new();
    C.get_or_init(Default::default)
}

fn transport_key(from_address: &str, app_password: &str) -> String {
    otto_core::text::content_sha256(&format!("{from_address}\0{app_password}"))
}

/// A configured Gmail sender. Holds the from-address and the app password in
/// memory only for the lifetime of the call chain that built it; the password
/// is sourced from the Keychain by the caller and never persisted by this type.
pub struct GmailSender {
    /// The Gmail address mail is sent from (also the SMTP AUTH username).
    pub from_address: String,
    /// The 16-char Gmail App Password (SMTP AUTH password). Never logged.
    pub app_password: String,
}

impl GmailSender {
    /// Construct a sender from a Gmail address and its app password.
    pub fn new(from_address: impl Into<String>, app_password: impl Into<String>) -> Self {
        Self {
            from_address: from_address.into(),
            app_password: app_password.into(),
        }
    }

    /// Build or reuse a pooled async STARTTLS transport to `smtp.gmail.com:587`
    /// authenticated with the configured address + app password and bounded by
    /// [`SMTP_TIMEOUT`].
    fn transport(&self) -> Result<AsyncSmtpTransport<Tokio1Executor>> {
        let key = transport_key(&self.from_address, &self.app_password);
        {
            let mut cache = transport_cache().lock().unwrap_or_else(|e| e.into_inner());
            if let Some((at, mailer)) = cache.get_mut(&key) {
                if at.elapsed() < TRANSPORT_CACHE_TTL {
                    *at = Instant::now();
                    return Ok(mailer.clone());
                }
            }
        }
        let creds = Credentials::new(self.from_address.clone(), self.app_password.clone());
        let mailer = AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(GMAIL_SMTP_HOST)
            .map_err(|e| Error::Upstream(format!("gmail smtp transport: {e}")))?
            .credentials(creds)
            .timeout(Some(SMTP_TIMEOUT))
            .pool_config(
                PoolConfig::new()
                    .max_size(4)
                    .idle_timeout(Duration::from_secs(60)),
            )
            .build();
        {
            let mut cache = transport_cache().lock().unwrap_or_else(|e| e.into_inner());
            cache.retain(|_, (at, _)| at.elapsed() < TRANSPORT_CACHE_TTL);
            if cache.len() >= TRANSPORT_CACHE_CAP {
                if let Some(oldest) = cache
                    .iter()
                    .min_by_key(|(_, (at, _))| *at)
                    .map(|(k, _)| k.clone())
                {
                    cache.remove(&oldest);
                }
            }
            cache.insert(key, (Instant::now(), mailer.clone()));
        }
        Ok(mailer)
    }

    /// Build a plain-text [`Message`] from the sender to `to`.
    fn build(&self, to: &str, subject: &str, body: &str) -> Result<Message> {
        let from = self.from_address.parse().map_err(|e| {
            Error::Invalid(format!(
                "invalid sender address '{}': {e}",
                self.from_address
            ))
        })?;
        let to = to
            .parse()
            .map_err(|e| Error::Invalid(format!("invalid recipient address '{to}': {e}")))?;
        Message::builder()
            .from(from)
            .to(to)
            .subject(subject)
            .header(ContentType::TEXT_PLAIN)
            .body(body.to_string())
            .map_err(|e| Error::Invalid(format!("build email: {e}")))
    }

    /// Build a multipart (text body + a single file attachment) message. The
    /// attachment is sent as `text/markdown` (the scheduled-task report format).
    fn build_with_attachment(
        &self,
        to: &str,
        subject: &str,
        body: &str,
        filename: &str,
        bytes: &[u8],
    ) -> Result<Message> {
        let from = self.from_address.parse().map_err(|e| {
            Error::Invalid(format!(
                "invalid sender address '{}': {e}",
                self.from_address
            ))
        })?;
        let to = to
            .parse()
            .map_err(|e| Error::Invalid(format!("invalid recipient address '{to}': {e}")))?;
        let content_type = ContentType::parse("text/markdown").unwrap_or(ContentType::TEXT_PLAIN);
        let attachment = Attachment::new(filename.to_string()).body(bytes.to_vec(), content_type);
        let multipart = MultiPart::mixed()
            .singlepart(SinglePart::plain(body.to_string()))
            .singlepart(attachment);
        Message::builder()
            .from(from)
            .to(to)
            .subject(subject)
            .multipart(multipart)
            .map_err(|e| Error::Invalid(format!("build email with attachment: {e}")))
    }

    /// Send a plain-text email to `to` over Gmail SMTP (STARTTLS + AUTH).
    pub async fn send(&self, to: &str, subject: &str, body: &str) -> Result<()> {
        let message = self.build(to, subject, body)?;
        let mailer = self.transport()?;
        tokio::time::timeout(SMTP_TIMEOUT, mailer.send(message))
            .await
            .map_err(|_| Error::Upstream("gmail send timed out after 30s".into()))?
            .map_err(|e| Error::Upstream(format!("gmail send: {e}")))?;
        Ok(())
    }

    /// Send a text email with one file attachment (used to deliver a scheduled-task
    /// report `.md`). Body + attachment are otherwise identical transport to `send`.
    pub async fn send_with_attachment(
        &self,
        to: &str,
        subject: &str,
        body: &str,
        filename: &str,
        bytes: &[u8],
    ) -> Result<()> {
        let message = self.build_with_attachment(to, subject, body, filename, bytes)?;
        let mailer = self.transport()?;
        tokio::time::timeout(SMTP_TIMEOUT, mailer.send(message))
            .await
            .map_err(|_| Error::Upstream("gmail send (attachment) timed out after 30s".into()))?
            .map_err(|e| Error::Upstream(format!("gmail send (attachment): {e}")))?;
        Ok(())
    }

    /// Validate the configured Gmail address + app password by sending a tiny
    /// message from the sender to **itself** — exercising STARTTLS + SMTP AUTH
    /// end-to-end. A wrong app password (or 2FA/app-password misconfig) surfaces
    /// here as an [`Error::Upstream`]. On success the sender is proven and the
    /// route may mark it verified.
    ///
    /// (lettre exposes `test_connection()`, but that only checks reachability —
    /// it does not authenticate — so it cannot validate the app password. The
    /// self-addressed probe send is the chosen, documented validation.)
    pub async fn verify(&self) -> Result<()> {
        self.send(
            &self.from_address,
            "Otto email sender verified",
            "This message confirms your Otto email sender (Gmail App Password) is configured correctly.",
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // NOTE: these tests deliberately do NOT touch real Gmail. They exercise the
    // pure, network-free paths (message + transport construction and input
    // validation). Live SMTP send/verify is covered manually / in the
    // consolidated E2E (it requires a real Gmail App Password + network).

    #[test]
    fn builds_a_plaintext_message() {
        let s = GmailSender::new("me@gmail.com", "app-password");
        let msg = s
            .build("dest@example.com", "Subj", "hello")
            .expect("message builds");
        let raw = String::from_utf8(msg.formatted()).unwrap();
        assert!(raw.contains("From: me@gmail.com"));
        assert!(raw.contains("To: dest@example.com"));
        assert!(raw.contains("Subject: Subj"));
        // The app password must never leak into the serialized message.
        assert!(!raw.contains("app-password"));
    }

    #[test]
    fn builds_multipart_with_attachment() {
        let s = GmailSender::new("me@gmail.com", "app-password");
        let msg = s
            .build_with_attachment(
                "dest@example.com",
                "Report",
                "summary body",
                "report.md",
                b"# Title\n\nReviewed: 1\n",
            )
            .expect("multipart builds");
        let raw = String::from_utf8(msg.formatted()).unwrap();
        assert!(raw.contains("report.md"), "attachment filename present");
        assert!(raw.contains("summary body"), "body present");
        assert!(raw.contains("multipart/mixed"), "is multipart");
        // The app password must never leak into the serialized message.
        assert!(!raw.contains("app-password"));
    }

    #[test]
    fn rejects_a_malformed_sender_address() {
        let s = GmailSender::new("not-an-email", "pw");
        let err = s.build("dest@example.com", "s", "b").unwrap_err();
        assert!(matches!(err, Error::Invalid(_)), "got {err:?}");
    }

    #[test]
    fn rejects_a_malformed_recipient_address() {
        let s = GmailSender::new("me@gmail.com", "pw");
        let err = s.build("not-an-email", "s", "b").unwrap_err();
        assert!(matches!(err, Error::Invalid(_)), "got {err:?}");
    }

    // Async so the pooled transport's `Drop` runs inside a tokio runtime
    // (lettre's `pool` feature requires one at drop time). Construction is still
    // network-free — no connection is opened until a send.
    #[tokio::test]
    async fn transport_builds_for_valid_host() {
        let s = GmailSender::new("me@gmail.com", "pw");
        assert!(s.transport().is_ok());
    }
}
