//! Telegram long-poll adapter and listener.
//!
//! `TelegramAdapter` implements `Adapter` (send + edit + upload + typing).
//! `run` is a long-polling loop that forwards inbound messages to `Bridge`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use otto_core::domain::{Channel, Integration};
use serde::Deserialize;
use tracing::{debug, error, info};

use crate::adapter::{Adapter, Inbound};
use crate::bridge::Bridge;

const API_BASE: &str = "https://api.telegram.org";
const LONG_POLL_TIMEOUT: u64 = 25;

/// How long to wait for a TCP/TLS connection to the Telegram Bot API.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Overall per-request deadline for ordinary Bot API calls (sendMessage,
/// editMessageText, sendChatAction). A hung endpoint must not block indefinitely.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Overall deadline for `sendDocument` uploads, which can carry large files and
/// so get a more generous budget than ordinary API calls.
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(120);
/// Overall deadline for the long-poll `getUpdates` request. This MUST exceed
/// `LONG_POLL_TIMEOUT` (the server holds the connection open that long waiting
/// for updates) plus margin, or long-polling would be cut off mid-poll.
const LONG_POLL_REQUEST_TIMEOUT: Duration = Duration::from_secs(LONG_POLL_TIMEOUT + 15);

/// The process-wide HTTP client for ordinary Bot API calls (connect + overall
/// timeouts). Each timeout profile is built once and cloned (a cheap `Arc` bump
/// sharing one connection pool), so `TelegramAdapter::new` per message or
/// notification reuses warm connections. Falls back to a default client if the
/// builder fails.
fn build_http_client() -> reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(CONNECT_TIMEOUT)
                .timeout(REQUEST_TIMEOUT)
                .build()
                .unwrap_or_else(|e| {
                    tracing::warn!("build Telegram HTTP client failed, using default: {e}");
                    reqwest::Client::new()
                })
        })
        .clone()
}

/// Build an HTTP client for the long-poll listener. Its overall timeout is sized
/// to the long-poll interval plus margin so `getUpdates` is never cut short.
fn build_long_poll_client() -> reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(CONNECT_TIMEOUT)
                .timeout(LONG_POLL_REQUEST_TIMEOUT)
                .build()
                .unwrap_or_else(|e| {
                    tracing::warn!("build Telegram long-poll client failed, using default: {e}");
                    reqwest::Client::new()
                })
        })
        .clone()
}

/// Build an HTTP client for `sendDocument` uploads (larger overall budget).
fn build_upload_client() -> reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(CONNECT_TIMEOUT)
                .timeout(UPLOAD_TIMEOUT)
                .build()
                .unwrap_or_else(|e| {
                    tracing::warn!("build Telegram upload client failed, using default: {e}");
                    reqwest::Client::new()
                })
        })
        .clone()
}

// ---------------------------------------------------------------------------
// Telegram API response shapes
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct TgResponse<T> {
    ok: bool,
    result: Option<T>,
    description: Option<String>,
    #[serde(default)]
    parameters: Option<TgParameters>,
}

#[derive(Debug, Deserialize)]
struct TgParameters {
    retry_after: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct TgMessage {
    message_id: i64,
    from: Option<TgUser>,
    chat: TgChat,
    text: Option<String>,
    /// A photo / document / video's caption — the question sent WITH a file.
    #[serde(default)]
    caption: Option<String>,
    message_thread_id: Option<i64>,
    // Attachment kinds (presence only): the bridge cannot fetch them, but a
    // message carrying one must not vanish without a reply.
    #[serde(default)]
    photo: Option<serde_json::Value>,
    #[serde(default)]
    document: Option<serde_json::Value>,
    #[serde(default)]
    video: Option<serde_json::Value>,
    #[serde(default)]
    voice: Option<serde_json::Value>,
    #[serde(default)]
    audio: Option<serde_json::Value>,
}

impl TgMessage {
    /// True when the message carries a file Otto does not download.
    fn has_attachment(&self) -> bool {
        self.photo.is_some()
            || self.document.is_some()
            || self.video.is_some()
            || self.voice.is_some()
            || self.audio.is_some()
    }
}

/// Note appended for the agent when a captioned message carried a file.
const ATTACHMENT_NOTE: &str =
    "[The user also attached a file, which Otto cannot receive over Telegram — ask them to paste its content as text if you need it.]";

/// Reply to a file sent with no text: say so instead of dropping it.
const ATTACHMENT_ONLY_REPLY: &str =
    "I can only read text over Telegram — files aren't supported. Please send your question (or the file's content) as a text message.";

/// What a message forwards to the bridge: its text, else its caption (plus a
/// note when a file came with it). `None` for a message with neither (a bare
/// file — answered with [`ATTACHMENT_ONLY_REPLY`] — or a service message).
/// Pure — unit-tested.
fn inbound_text(msg: &TgMessage) -> Option<String> {
    if let Some(t) = msg.text.as_ref().filter(|t| !t.trim().is_empty()) {
        return Some(t.clone());
    }
    let caption = msg.caption.as_ref().filter(|c| !c.trim().is_empty())?;
    Some(if msg.has_attachment() {
        format!("{caption}\n\n{ATTACHMENT_NOTE}")
    } else {
        caption.clone()
    })
}

#[derive(Debug, Deserialize)]
struct TgUser {
    id: i64,
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    first_name: Option<String>,
}

impl TgUser {
    /// `@handle`, else the first name — shown beside a rejected sender.
    fn display(&self) -> Option<String> {
        self.username
            .as_deref()
            .filter(|u| !u.is_empty())
            .map(|u| format!("@{u}"))
            .or_else(|| self.first_name.clone().filter(|n| !n.is_empty()))
    }
}

#[derive(Debug, Deserialize)]
struct TgChat {
    id: i64,
}

#[derive(Debug, Deserialize)]
struct TgUpdate {
    update_id: i64,
    message: Option<TgMessage>,
}

// ---------------------------------------------------------------------------
// Adapter implementation
// ---------------------------------------------------------------------------

/// Telegram bot adapter: post, edit, upload, and type via the Bot API.
pub struct TelegramAdapter {
    token: String,
    /// Bot API origin (`API_BASE` in production; a local fixture in tests).
    base: String,
    /// Client for ordinary calls (sendMessage / editMessageText / sendChatAction).
    http: reqwest::Client,
    /// Client for `sendDocument` uploads, with a more generous overall timeout.
    http_upload: reqwest::Client,
}

impl TelegramAdapter {
    pub fn new(token: impl Into<String>) -> Self {
        Self::with_base(token, API_BASE)
    }

    /// Adapter against a custom Bot API origin (tests point this at a local
    /// fixture server).
    fn with_base(token: impl Into<String>, base: impl Into<String>) -> Self {
        Self {
            token: token.into(),
            base: base.into(),
            http: build_http_client(),
            http_upload: build_upload_client(),
        }
    }

    fn api_url(&self, method: &str) -> anyhow::Result<String> {
        otto_netguard::require_tls_or_loopback(&self.base)
            .map_err(|e| anyhow::anyhow!("Telegram API base URL rejected: {e}"))?;
        Ok(format!("{}/bot{}/{method}", self.base, self.token))
    }

    /// Decode a Bot API reply for ANY HTTP status. Telegram reports request
    /// errors (400 "can't parse entities", 403 "bot was blocked", 429 "Too Many
    /// Requests: retry after N") as a non-2xx status WITH an `{ok:false,
    /// description}` envelope — the description is what callers branch on
    /// (Markdown → plain-text fallback, permanent-failure classification), so
    /// the body must be read rather than discarded by `error_for_status`. A
    /// non-2xx reply whose body isn't an envelope surfaces the HTTP status
    /// (e.g. `HTTP 429`) so rate limits stay recognisable.
    async fn decode<T: serde::de::DeserializeOwned>(
        &self,
        resp: reqwest::Response,
    ) -> anyhow::Result<TgResponse<T>> {
        let status = resp.status();
        let bytes = otto_netguard::read_bytes_capped(resp, crate::slack::CHANNEL_BODY_CAP)
            .await
            .map_err(|e| anyhow::anyhow!(redact_token(e, &self.token)))?;
        match serde_json::from_slice::<TgResponse<T>>(&bytes) {
            Ok(mut tg) => {
                if !status.is_success() && tg.ok {
                    // Defensive: a non-2xx can't be a success.
                    tg.ok = false;
                }
                if !tg.ok && status == reqwest::StatusCode::TOO_MANY_REQUESTS {
                    let d = tg.description.take().unwrap_or_default();
                    tg.description = Some(if d.contains("429") || d.contains("Too Many") {
                        d
                    } else {
                        format!("HTTP 429 Too Many Requests: {d}")
                    });
                }
                if !tg.ok {
                    if let Some(seconds) = tg.parameters.as_ref().and_then(|p| p.retry_after) {
                        tg.description = Some(format!(
                            "Too Many Requests: retry after {seconds}; {}",
                            tg.description.unwrap_or_default()
                        ));
                    }
                }
                Ok(tg)
            }
            Err(e) if status.is_success() => Err(anyhow::anyhow!(redact_token(
                format!("unreadable Telegram reply: {e}"),
                &self.token
            ))),
            Err(_) => Err(anyhow::anyhow!("Telegram API returned HTTP {status}")),
        }
    }

    /// Convert a reqwest error into an anyhow error with the bot token scrubbed.
    /// reqwest's Display embeds the request URL, which contains `bot<token>` — a
    /// bare `?` would propagate that secret into any error log downstream
    /// (e.g. `mirror.rs` logs failed sends).
    fn scrub(&self, e: reqwest::Error) -> anyhow::Error {
        anyhow::anyhow!(redact_token(e, &self.token))
    }

    /// POST a JSON body to a Bot API method and decode the envelope, scrubbing
    /// the token from any transport/decode error so it never reaches logs.
    async fn post_json<T: serde::de::DeserializeOwned>(
        &self,
        method: &str,
        body: &serde_json::Value,
    ) -> anyhow::Result<TgResponse<T>> {
        let resp = self
            .http
            .post(self.api_url(method)?)
            .json(body)
            .send()
            .await
            .map_err(|e| self.scrub(e))?;
        self.decode(resp).await
    }

    /// `sendDocument`, with an optional `(caption, is_html)`.
    async fn send_document(
        &self,
        chat: &str,
        thread: Option<&str>,
        filename: &str,
        content: &[u8],
        caption: Option<(&str, bool)>,
    ) -> anyhow::Result<()> {
        // Send the raw bytes verbatim so binary files are not corrupted. A
        // generic content type lets Telegram/clients infer the kind from the
        // filename extension rather than mislabelling everything as markdown.
        let file_part = reqwest::multipart::Part::bytes(content.to_vec())
            .file_name(filename.to_string())
            .mime_str("application/octet-stream")?;

        let mut form = reqwest::multipart::Form::new()
            .text("chat_id", chat.to_string())
            .part("document", file_part);
        if let Some((caption, html)) = caption {
            form = form.text("caption", caption.to_string());
            if html {
                form = form.text("parse_mode", "HTML");
            }
        }

        if let Some(t) = thread {
            if let Ok(mid) = t.parse::<i64>() {
                form = form
                    .text("reply_to_message_id", mid.to_string())
                    .text("allow_sending_without_reply", "true");
            }
        }

        let resp = self
            .http_upload
            .post(self.api_url("sendDocument")?)
            .multipart(form)
            .send()
            .await
            .map_err(|e| self.scrub(e))?;

        let tg: TgResponse<serde_json::Value> = self.decode(resp).await?;
        if !tg.ok {
            return Err(anyhow::anyhow!(
                "Telegram sendDocument failed: {}",
                tg.description.unwrap_or_default()
            ));
        }
        Ok(())
    }
}

/// Telegram's longest message text, and longest file caption.
const TEXT_MAX_CHARS: usize = 4_096;
const CAPTION_MAX_CHARS: usize = 1_024;

/// `gfm` as Telegram HTML no longer than `max` characters: the source is cut
/// (and re-converted) until the markup fits, so no tag is ever cut in half.
fn html_within(gfm: &str, max: usize) -> String {
    let mut src = gfm.to_string();
    loop {
        let html = crate::gfm::to_telegram_html(&src);
        let html_len = html.chars().count();
        if html_len <= max {
            return html;
        }
        // Escapes grow the text (`<` → `&lt;`), so the source shrinks in
        // proportion, not by the overflow (which could cut it all away).
        let len = src.chars().count();
        let keep = (len * max / html_len).min(len.saturating_sub(1));
        src = crate::adapter::clip_chars(&src, keep);
    }
}

#[async_trait::async_trait]
impl Adapter for TelegramAdapter {
    async fn send(&self, chat: &str, thread: Option<&str>, text: &str) -> anyhow::Result<String> {
        let mut body = serde_json::json!({
            "chat_id": chat,
            "text": text,
        });
        if let Some(t) = thread {
            body["reply_to_message_id"] = serde_json::json!(t.parse::<i64>().unwrap_or(0));
            // The user may have deleted the message we answer: still deliver
            // (else "message to be replied not found" — permanent — loses
            // the final answer).
            body["allow_sending_without_reply"] = serde_json::json!(true);
        }
        let tg: TgResponse<TgMessage> = self.post_json("sendMessage", &body).await?;
        if !tg.ok {
            return Err(anyhow::anyhow!(
                "Telegram sendMessage failed: {}",
                tg.description.unwrap_or_default()
            ));
        }
        let msg_id = tg
            .result
            .as_ref()
            .map(|m| m.message_id.to_string())
            .unwrap_or_default();
        Ok(msg_id)
    }

    /// Send with Telegram's `HTML` parse mode. Agents answer in GitHub-flavoured
    /// Markdown, which legacy `Markdown` mode rejects (`snake_case`, `**`), so
    /// the text is converted to escaped, balanced HTML first
    /// ([`crate::gfm::to_telegram_html`]): bold, italics, `code`, `<pre>`
    /// blocks/tables and `[text](url)` links render.
    /// Falls back to plain `send` of the original text if the formatted send
    /// fails on a parse error or on the length the markup added.
    async fn send_formatted(
        &self,
        chat: &str,
        thread: Option<&str>,
        text: &str,
    ) -> anyhow::Result<String> {
        let mut body = serde_json::json!({
            "chat_id": chat,
            "text": crate::gfm::to_telegram_html(text),
            "parse_mode": "HTML",
        });
        if let Some(t) = thread {
            body["reply_to_message_id"] = serde_json::json!(t.parse::<i64>().unwrap_or(0));
            // The user may have deleted the message we answer: still deliver
            // (else "message to be replied not found" — permanent — loses
            // the final answer).
            body["allow_sending_without_reply"] = serde_json::json!(true);
        }
        let tg: TgResponse<TgMessage> = self.post_json("sendMessage", &body).await?;
        if !tg.ok {
            // Parse error from HTML mode (or the markup pushed the message
            // past the length limit) → fall back to plain text.
            let desc = tg.description.unwrap_or_default();
            if desc.contains("can't parse")
                || desc.contains("parse entities")
                || desc.contains("too long")
            {
                return self.send(chat, thread, text).await;
            }
            return Err(anyhow::anyhow!(
                "Telegram sendMessage (formatted) failed: {desc}"
            ));
        }
        Ok(tg
            .result
            .as_ref()
            .map(|m| m.message_id.to_string())
            .unwrap_or_default())
    }

    async fn edit(&self, chat: &str, message_id: &str, text: &str) -> anyhow::Result<()> {
        let body = serde_json::json!({
            "chat_id": chat,
            "message_id": message_id.parse::<i64>().unwrap_or(0),
            "text": text,
        });
        let tg: TgResponse<serde_json::Value> = self.post_json("editMessageText", &body).await?;
        if !tg.ok
            && tg
                .description
                .as_deref()
                .is_some_and(|d| d.contains("message is not modified"))
        {
            // Same text as already shown — nothing to change, not a failure.
            return Ok(());
        }
        if !tg.ok {
            return Err(anyhow::anyhow!(
                "Telegram editMessageText failed: {}",
                tg.description.unwrap_or_default()
            ));
        }
        Ok(())
    }

    /// `editMessageText` in HTML parse mode, cut to Telegram's 4,096 after
    /// the conversion; a text the parse mode rejects is edited once more as
    /// plain text.
    async fn edit_formatted(&self, chat: &str, message_id: &str, text: &str) -> anyhow::Result<()> {
        let body = serde_json::json!({
            "chat_id": chat,
            "message_id": message_id.parse::<i64>().unwrap_or(0),
            "text": html_within(text, TEXT_MAX_CHARS),
            "parse_mode": "HTML",
        });
        let tg: TgResponse<serde_json::Value> = self.post_json("editMessageText", &body).await?;
        let desc = tg.description.unwrap_or_default();
        if tg.ok || desc.contains("message is not modified") {
            return Ok(());
        }
        if desc.contains("can't parse") || desc.contains("parse entities") {
            return self
                .edit(
                    chat,
                    message_id,
                    &crate::adapter::clip_chars(text, TEXT_MAX_CHARS),
                )
                .await;
        }
        Err(anyhow::anyhow!(
            "Telegram editMessageText (formatted) failed: {desc}"
        ))
    }

    fn channel(&self) -> Channel {
        Channel::Telegram
    }

    /// Upload `content` as a document file named `filename`.
    ///
    /// Uses `POST /bot{token}/sendDocument` with a multipart body.  The
    /// `reply_to_message_id` field is set to the thread message id if provided.
    async fn upload(
        &self,
        chat: &str,
        thread: Option<&str>,
        filename: &str,
        content: &[u8],
    ) -> anyhow::Result<()> {
        self.send_document(chat, thread, filename, content, None)
            .await
    }

    /// [`Adapter::upload`] with an HTML `caption` (≤ 1,024); a caption the
    /// parse mode rejects is sent once more as plain text.
    async fn upload_with_caption(
        &self,
        chat: &str,
        thread: Option<&str>,
        filename: &str,
        content: &[u8],
        caption: &str,
    ) -> anyhow::Result<()> {
        let html = html_within(caption, CAPTION_MAX_CHARS);
        match self
            .send_document(chat, thread, filename, content, Some((&html, true)))
            .await
        {
            Err(e)
                if ["can't parse", "parse entities"]
                    .iter()
                    .any(|p| e.to_string().contains(p)) =>
            {
                let plain = crate::adapter::clip_chars(caption, CAPTION_MAX_CHARS);
                self.send_document(chat, thread, filename, content, Some((&plain, false)))
                    .await
            }
            other => other,
        }
    }

    fn supports_typing(&self) -> bool {
        true
    }

    /// Send a "typing" chat action so Telegram shows "Bot is typing…".
    async fn typing(&self, chat: &str) -> anyhow::Result<()> {
        let body = serde_json::json!({
            "chat_id": chat,
            "action": "typing",
        });
        let tg: TgResponse<bool> = self.post_json("sendChatAction", &body).await?;
        if !tg.ok {
            return Err(anyhow::anyhow!(
                "Telegram sendChatAction failed: {}",
                tg.description.unwrap_or_default()
            ));
        }
        Ok(())
    }
}

/// Replace the bot token with a placeholder so it never lands in logs. reqwest's
/// error Display embeds the request URL, which contains `bot<token>`; this scrubs
/// the secret out of any string bound for a log or a propagated error.
fn redact_token(s: impl std::fmt::Display, token: &str) -> String {
    let s = s.to_string();
    if token.is_empty() {
        s
    } else {
        s.replace(token, "<redacted>")
    }
}

// ---------------------------------------------------------------------------
// Long-poll listener
// ---------------------------------------------------------------------------

/// Non-reversible 128-bit FNV-1a digest of a bot token so raw credentials
/// never reside as keys in process-wide global maps or locks.
fn token_key(token: &str) -> u128 {
    const OFFSET: u128 = 0x6c62272e07bb014262b821756295c58d;
    const PRIME: u128 = 0x0000000001000000000000000000013b;
    let mut h = OFFSET;
    for &b in token.as_bytes() {
        h ^= u128::from(b);
        h = h.wrapping_mul(PRIME);
    }
    h
}

/// Hard cap on tracked per-bot `getUpdates` offsets in this process.
const OFFSETS_CAP: usize = 256;

#[derive(Default)]
struct OffsetTable {
    map: std::collections::HashMap<u128, i64>,
    order: std::collections::VecDeque<u128>,
}

impl OffsetTable {
    fn load(&self, token: &str) -> i64 {
        self.map.get(&token_key(token)).copied().unwrap_or(0)
    }

    fn store(&mut self, token: &str, offset: i64) {
        let key = token_key(token);
        if let Some(existing) = self.map.get_mut(&key) {
            // Offsets only move forward.
            *existing = (*existing).max(offset);
            return;
        }
        while self.map.len() >= OFFSETS_CAP {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.map.remove(&oldest);
        }
        self.map.insert(key, offset);
        self.order.push_back(key);
    }
}

/// Last confirmed `getUpdates` offset per hashed bot token, shared across
/// listener generations. A config edit respawns the poller; seeding the new
/// one from here (instead of `0`) means it neither re-fetches nor
/// re-dispatches the updates the previous generation already handled.
fn offsets() -> &'static std::sync::Mutex<OffsetTable> {
    static MAP: std::sync::OnceLock<std::sync::Mutex<OffsetTable>> = std::sync::OnceLock::new();
    MAP.get_or_init(Default::default)
}

fn load_offset(token: &str) -> i64 {
    offsets()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .load(token)
}

fn store_offset(token: &str, offset: i64) {
    offsets()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .store(token, offset);
}

/// One poller per bot token in this process, keyed by a non-reversible token
/// hash so raw credentials never live in the lock table. A respawned
/// generation waits for the previous poller to notice its cancel flag and
/// release this lock before it issues its own `getUpdates`.
static POLLER_LOCKS: otto_core::keyed_lock::KeyedLocks<u128> =
    otto_core::keyed_lock::KeyedLocks::new();

/// Sleep `ms`, waking early (in 250 ms slices) once `cancel` is set so a
/// stopped poller in backoff releases its token promptly.
async fn sleep_unless_cancelled(ms: u64, cancel: &AtomicBool) {
    let mut left = ms;
    while left > 0 && !cancel.load(Ordering::Relaxed) {
        let step = left.min(250);
        tokio::time::sleep(Duration::from_millis(step)).await;
        left -= step;
    }
}

/// Outcome of one `getUpdates` round trip.
enum Poll {
    /// Updates to dispatch (possibly empty).
    Updates(Vec<TgUpdate>),
    /// The listener was cancelled while the request was in flight — the
    /// updates (if any) are NOT dispatched and the offset is NOT advanced, so
    /// the next generation receives them instead.
    Cancelled,
    /// Transport / decode / API failure; health already reported. Back off.
    Failed,
}

/// Issue one long-poll `getUpdates` at `offset`.
async fn poll_once(
    http: &reqwest::Client,
    base: &str,
    token: &str,
    offset: i64,
    cancel: &AtomicBool,
    health: &crate::health::Health,
) -> Poll {
    if let Err(e) = otto_netguard::require_tls_or_loopback(base) {
        error!("telegram getUpdates: {e}");
        health.failed(&format!("Telegram API base URL rejected: {e}"), true);
        return Poll::Failed;
    }
    let url = format!("{base}/bot{token}/getUpdates?timeout={LONG_POLL_TIMEOUT}&offset={offset}");

    // The held-open request (up to LONG_POLL_TIMEOUT s) is abandoned as soon
    // as `cancel` is set: after a config edit the NEW poller waits for this
    // one's lock, so ignoring the flag answered messages up to 40 s late.
    // Nothing is lost — the dropped request's updates are re-fetched from
    // the persisted offset by the next generation.
    let send = http.get(&url).send();
    tokio::pin!(send);
    let sent = loop {
        tokio::select! {
            r = &mut send => break r,
            () = tokio::time::sleep(Duration::from_millis(250)) => {
                if cancel.load(Ordering::Relaxed) {
                    return Poll::Cancelled;
                }
            }
        }
    };
    let resp = match sent {
        Ok(r) => r,
        Err(e) => {
            if cancel.load(Ordering::Relaxed) {
                return Poll::Cancelled;
            }
            let why = redact_token(&e, token);
            error!("telegram getUpdates: {why}");
            health.failed(&format!("Couldn't reach Telegram: {why}"), false);
            return Poll::Failed;
        }
    };

    let tg: TgResponse<Vec<TgUpdate>> =
        match otto_netguard::read_bytes_capped(resp, crate::slack::CHANNEL_BODY_CAP)
            .await
            .and_then(|bytes| serde_json::from_slice(&bytes).map_err(|e| e.to_string()))
        {
            Ok(v) => v,
            Err(e) => {
                if cancel.load(Ordering::Relaxed) {
                    return Poll::Cancelled;
                }
                let why = redact_token(&e, token);
                error!("telegram getUpdates parse: {why}");
                health.failed(&format!("Unreadable reply from Telegram: {why}"), false);
                return Poll::Failed;
            }
        };

    // A respawn (config edit / disable) may have cancelled us while the
    // request was held open: hand these updates to the next generation
    // rather than dispatching them from a stale listener.
    if cancel.load(Ordering::Relaxed) {
        return Poll::Cancelled;
    }

    if !tg.ok {
        let desc = tg.description.unwrap_or_default();
        error!("telegram getUpdates not ok: {desc}");
        // 401 Unauthorized (revoked/wrong token) won't fix itself; a 409
        // Conflict (another poller / a webhook set on the bot) needs the
        // user too. Both are retried, but reported as failing.
        let permanent = desc.contains("Unauthorized") || desc.contains("Conflict");
        health.failed(&format!("Telegram rejected getUpdates: {desc}"), permanent);
        return Poll::Failed;
    }
    Poll::Updates(tg.result.unwrap_or_default())
}

/// Long-poll until `cancel` is set. Each incoming text message is forwarded
/// to `bridge`.
pub async fn run(
    integ: Integration,
    token: String,
    bridge: Arc<Bridge>,
    cancel: Arc<AtomicBool>,
    health: crate::health::Health,
) {
    // Wait out the previous generation's poller on this token (it releases
    // the lock once it sees its own cancel flag — at most one long-poll).
    let _guard = POLLER_LOCKS.lock(&token_key(&token)).await;
    if cancel.load(Ordering::Relaxed) {
        debug!("telegram listener cancelled before start");
        return;
    }

    let adapter = Arc::new(TelegramAdapter::new(token.clone()));
    // Long-poll client: its overall timeout exceeds LONG_POLL_TIMEOUT so the
    // held-open getUpdates request is not cut off mid-poll.
    let http = build_long_poll_client();
    // Resume where the previous generation stopped (0 on first start).
    let mut offset: i64 = load_offset(&token);
    let mut backoff_ms: u64 = 3_000;
    const BACKOFF_MAX_MS: u64 = 60_000;
    info!(workspace = %integ.workspace_id, "telegram: listener loop started");

    loop {
        if cancel.load(Ordering::Relaxed) {
            debug!("telegram listener stopping (cancel)");
            return;
        }

        let updates = match poll_once(&http, API_BASE, &token, offset, &cancel, &health).await {
            Poll::Updates(u) => u,
            Poll::Cancelled => {
                debug!("telegram listener stopping (cancel mid-poll)");
                return;
            }
            Poll::Failed => {
                sleep_unless_cancelled(backoff_ms, &cancel).await;
                backoff_ms = (backoff_ms * 2).min(BACKOFF_MAX_MS);
                continue;
            }
        };

        // Successful poll — reset backoff.
        backoff_ms = 3_000;
        health.connected();

        let next = dispatch_prefix(&updates, offset, |update| {
            handle_update(update, &integ, &adapter, &bridge, &health, &cancel)
        })
        .await;
        let deferred = next == offset && !updates.is_empty();
        offset = next;
        // Persist across generations (see `offsets`).
        store_offset(&token, offset);

        if deferred {
            sleep_unless_cancelled(1000, &cancel).await;
        }
        // If we got no updates, yield briefly to avoid a hot spin.
        if updates.is_empty() {
            tokio::task::yield_now().await;
        }
    }
}

/// Only a contiguous handled prefix may advance Telegram's acknowledgement.
async fn dispatch_prefix<'a, F, Fut>(updates: &'a [TgUpdate], mut offset: i64, mut handle: F) -> i64
where
    F: FnMut(&'a TgUpdate) -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    for update in updates {
        if update.update_id < offset {
            continue;
        }
        if !handle(update).await {
            break;
        }
        offset = update.update_id + 1;
    }
    offset
}

/// Permanent rejection is settled; retryable notices retain the contiguous prefix.
fn notice_disposition(result: anyhow::Result<String>) -> (bool, Option<Duration>) {
    match result {
        Ok(_) => (true, None),
        Err(error) => match crate::mirror::classify_send_error(&error) {
            crate::mirror::FeedSend::Permanent => {
                tracing::warn!("telegram notice permanently rejected: {error}");
                (true, None)
            }
            crate::mirror::FeedSend::RateLimited => (
                false,
                Some(crate::mirror::retry_after_hint(&error).unwrap_or(Duration::from_secs(5))),
            ),
            _ => (false, None),
        },
    }
}

async fn settle_notice(result: anyhow::Result<String>, cancel: &AtomicBool) -> bool {
    let (settled, wait) = notice_disposition(result);
    if let Some(wait) = wait {
        sleep_unless_cancelled(wait.as_millis().try_into().unwrap_or(u64::MAX), cancel).await;
    }
    settled
}

/// The bridge [`Inbound`] of a Telegram message carrying `text`.
fn tg_inbound(msg: &TgMessage, integ: &Integration, text: String) -> Inbound {
    Inbound {
        workspace_id: integ.workspace_id.clone(),
        chat: msg.chat.id.to_string(),
        thread: msg.message_thread_id.map(|t| t.to_string()),
        user: msg
            .from
            .as_ref()
            .map(|u| u.id.to_string())
            .unwrap_or_default(),
        user_name: msg.from.as_ref().and_then(TgUser::display),
        text,
        edited: false,
        attachments: vec![],
    }
}

async fn handle_update(
    update: &TgUpdate,
    integ: &Integration,
    adapter: &Arc<TelegramAdapter>,
    bridge: &Arc<Bridge>,
    health: &crate::health::Health,
    cancel: &AtomicBool,
) -> bool {
    if cancel.load(Ordering::Relaxed) {
        return false;
    }
    if let Some(msg) = &update.message {
        if inbound_text(msg).is_none() && msg.has_attachment() {
            // A bare file: tell an admitted sender instead of dropping it
            // silently. A stranger gets no reply but is listed like any
            // other turned-away sender (no text, so it names no trigger).
            let bare = tg_inbound(msg, integ, String::new());
            if !crate::bridge::integration_admits(integ, &bare.user) {
                bridge.record_rejected(Channel::Telegram, &bare).await;
            } else {
                let adapter = Arc::clone(adapter);
                let chat = msg.chat.id.to_string();
                let reply_to = msg.message_id.to_string();
                if !settle_notice(
                    adapter
                        .send(&chat, Some(&reply_to), ATTACHMENT_ONLY_REPLY)
                        .await,
                    cancel,
                )
                .await
                {
                    return false;
                }
            }
        }
        if let Some(text) = &inbound_text(msg) {
            health.event();
            let inbound = tg_inbound(msg, integ, text.clone());
            info!(
                workspace = %inbound.workspace_id,
                chat = %inbound.chat,
                thread = ?inbound.thread,
                user = %inbound.user,
                update_id = update.update_id,
                "telegram: inbound text update received"
            );
            // Check `integration_admits` BEFORE consuming an admission permit
            // so unauthorized chats never burn admission capacity.
            if !crate::bridge::integration_admits(integ, &inbound.user) {
                bridge.record_rejected(Channel::Telegram, &inbound).await;
                return true;
            }
            // Handle OFF the poll loop (as Slack does): a slow trigger
            // (workflow / swarm / run launch, session spawn) must not
            // stall polling for every other chat of this bot. Same-
            // conversation routing stays serialized by the bridge's
            // find-or-create lock.
            use crate::admission::{Admission, BUSY_REPLY};
            let Some(permit) = admit_telegram_inbound(&bridge.admission, integ, &inbound) else {
                bridge.record_rejected(Channel::Telegram, &inbound).await;
                return true;
            };
            match permit {
                Admission::Work(permit) => {
                    let order = bridge
                        .reserve_ingress(
                            Channel::Telegram,
                            &integ.workspace_id,
                            &inbound.chat,
                            inbound.thread.as_deref(),
                            &inbound.text,
                            inbound.edited,
                        )
                        .await;
                    let bridge = Arc::clone(bridge);
                    let integ = integ.clone();
                    let adapter = Arc::clone(adapter) as Arc<dyn Adapter>;
                    tokio::spawn(async move {
                        let _ordered = match order {
                            Some(q) => Some(q.acquire().await),
                            None => None,
                        };
                        bridge.handle(&integ, adapter, inbound, permit).await;
                    });
                }
                Admission::Busy(_permit) => {
                    // Telegram has no socket heartbeat to service here.
                    // A failed notice keeps this update and its suffix
                    // pending at Telegram instead of silently losing it. A
                    // stranger gets no notice but is still recorded.
                    if !crate::bridge::integration_admits(integ, &inbound.user) {
                        bridge.record_rejected(Channel::Telegram, &inbound).await;
                    } else if !settle_notice(
                        adapter
                            .send_notice(&inbound.chat, inbound.thread.as_deref(), BUSY_REPLY)
                            .await,
                        cancel,
                    )
                    .await
                    {
                        return false;
                    }
                }
                Admission::Retry => return false,
            }
        }
    }
    true
}

/// Gate Telegram admission on `integration_admits` BEFORE consuming a permit
/// so unauthorized chats never burn admission capacity.
fn admit_telegram_inbound(
    admission: &crate::admission::InboundAdmission,
    integ: &Integration,
    inbound: &Inbound,
) -> Option<crate::admission::Admission> {
    if !crate::bridge::integration_admits(integ, &inbound.user) {
        return None;
    }
    Some(admission.admit_chat(
        &format!("telegram:{}", integ.workspace_id),
        &inbound.chat,
        inbound.thread.as_deref(),
        &inbound.text,
        inbound.edited,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn permanent_notice_failure_does_not_block_the_next_chat() {
        let updates: Vec<TgUpdate> = serde_json::from_value(serde_json::json!([
            {"update_id":10}, {"update_id":11}
        ]))
        .unwrap();
        let mut handled = Vec::new();
        let offset = dispatch_prefix(&updates, 10, |u| {
            let accepted = if u.update_id == 10 {
                notice_disposition(Err(anyhow::anyhow!(
                    "Forbidden: bot was blocked by the user"
                )))
                .0
            } else {
                handled.push(u.update_id);
                true
            };
            std::future::ready(accepted)
        })
        .await;
        assert_eq!(offset, 12);
        assert_eq!(handled, vec![11]);
        let (accepted, wait) =
            notice_disposition(Err(anyhow::anyhow!("Too Many Requests: retry after 120")));
        assert!(!accepted);
        assert_eq!(wait, Some(Duration::from_secs(120)));
        assert!(!notice_disposition(Err(anyhow::anyhow!("connection reset"))).0);
    }

    #[tokio::test]
    async fn failed_admission_retains_suffix_and_retry_does_not_duplicate_prefix() {
        let updates: Vec<TgUpdate> = serde_json::from_value(serde_json::json!([
            {"update_id":10}, {"update_id":11}, {"update_id":12}
        ]))
        .unwrap();
        let mut handled = Vec::new();
        let offset = dispatch_prefix(&updates, 10, |update| {
            let accepted = update.update_id != 11;
            if accepted {
                handled.push(update.update_id);
            }
            std::future::ready(accepted)
        })
        .await;
        assert_eq!(offset, 11);
        assert_eq!(
            handled,
            vec![10],
            "later update must not leapfrog rejection"
        );
        let offset = dispatch_prefix(&updates, offset, |update| {
            handled.push(update.update_id);
            std::future::ready(true)
        })
        .await;
        assert_eq!(offset, 13);
        assert_eq!(handled, vec![10, 11, 12]);
    }

    #[test]
    fn http_clients_build() {
        // Each timeout-configured builder must produce a usable client.
        let _ = build_http_client();
        let _ = build_long_poll_client();
        let _ = build_upload_client();
    }

    #[test]
    fn long_poll_request_timeout_exceeds_poll_interval() {
        // The held-open getUpdates request must outlive the long-poll window,
        // otherwise long-polling would be cut off mid-poll.
        assert!(
            LONG_POLL_REQUEST_TIMEOUT > Duration::from_secs(LONG_POLL_TIMEOUT),
            "long-poll request timeout must exceed the long-poll interval"
        );
    }

    /// Serve `router` on an ephemeral loopback port; returns its origin.
    async fn fixture(router: axum::Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn markdown_parse_error_400_falls_back_to_plain_text() {
        use axum::http::StatusCode;
        use axum::Json;
        use std::sync::atomic::AtomicUsize;
        // Telegram rejects bad Markdown with HTTP 400 + an `ok:false` envelope.
        // The body must be read so `send_formatted` retries as plain text
        // (it used to be discarded by `error_for_status` → reply lost).
        let calls = Arc::new(AtomicUsize::new(0));
        let c = Arc::clone(&calls);
        let router = axum::Router::new().route(
            "/botTOKEN/sendMessage",
            axum::routing::post(move |Json(body): Json<serde_json::Value>| {
                let c = Arc::clone(&c);
                async move {
                    c.fetch_add(1, Ordering::SeqCst);
                    if body.get("parse_mode").is_some() {
                        (
                            StatusCode::BAD_REQUEST,
                            Json(serde_json::json!({
                                "ok": false,
                                "error_code": 400,
                                "description": "Bad Request: can't parse entities: Can't find end of the entity starting at byte offset 3"
                            })),
                        )
                    } else {
                        (
                            StatusCode::OK,
                            Json(serde_json::json!({
                                "ok": true,
                                "result": {"message_id": 7, "chat": {"id": 1}}
                            })),
                        )
                    }
                }
            }),
        );
        let base = fixture(router).await;
        let a = TelegramAdapter::with_base("TOKEN", base);
        let id = a.send_formatted("1", None, "a *b").await.unwrap();
        assert_eq!(id, "7");
        assert_eq!(calls.load(Ordering::SeqCst), 2, "formatted then plain");
    }

    #[tokio::test]
    async fn structured_retry_after_is_authoritative() {
        use axum::{http::StatusCode, Json};
        let base = fixture(axum::Router::new().route(
            "/botTOKEN/sendMessage",
            axum::routing::post(|| async {
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    Json(
                        serde_json::json!({"ok": false, "description": "retry after 5",
                    "parameters": {"retry_after": 120}}),
                    ),
                )
            }),
        ))
        .await;
        let error = TelegramAdapter::with_base("TOKEN", base)
            .send("1", None, "x")
            .await
            .unwrap_err();
        assert_eq!(
            crate::mirror::retry_after_hint(&error),
            Some(Duration::from_secs(120))
        );
    }

    #[tokio::test]
    async fn blocked_bare_file_notice_settles_actual_update_handler() {
        use axum::{http::StatusCode, Json};
        let base = fixture(axum::Router::new().route("/botTOKEN/sendMessage",
            axum::routing::post(|| async { (StatusCode::FORBIDDEN,
                Json(serde_json::json!({"ok":false,"description":"Forbidden: bot was blocked by the user"}))) }))).await;
        let directory =
            std::env::temp_dir().join(format!("otto-tg-notice-{}", otto_core::new_id()));
        let pool = otto_state::db::open(&directory.join("state.sqlite"))
            .await
            .unwrap();
        let (events, _) = tokio::sync::broadcast::channel(16);
        let manager = Arc::new(otto_sessions::SessionManager::new(
            otto_state::SessionsRepo::new(pool.clone()),
            events,
            otto_sessions::providers::ProviderRegistry::new(None),
        ));
        let bridge = Bridge::new(
            manager.clone(),
            otto_state::WorkspacesRepo::new(pool.clone()),
            otto_state::SettingsRepo::new(pool.clone()),
            crate::mirror::Mirror::new(manager.clone()),
            "root".into(),
        );
        let integ: Integration = serde_json::from_value(serde_json::json!({
            "workspace_id":"test", "channel":"telegram", "enabled":true,
            "allowed_users":"7", "open_to_all":false, "agent_reply":false,
            "reply_instructions":"", "channel_id":"1", "preferred_cli":"claude",
            "has_bot_token":true, "has_app_token":false, "updated_at":"2026-10-18T00:00:00Z"
        }))
        .unwrap();
        let update: TgUpdate = serde_json::from_value(serde_json::json!({"update_id":10,
            "message":{"message_id":5,"from":{"id":7},"chat":{"id":1},"document":{"file_id":"f"}}}))
        .unwrap();
        let adapter = Arc::new(TelegramAdapter::with_base("TOKEN", base));
        let health = crate::health::Health::begin("tg-test-permanent", Channel::Telegram);
        assert!(
            handle_update(
                &update,
                &integ,
                &adapter,
                &bridge,
                &health,
                &AtomicBool::new(false)
            )
            .await
        );
        drop((bridge, manager, pool));
        std::fs::remove_dir_all(directory).unwrap();
    }

    /// The sender allow-list is the ONLY gate in front of a Telegram text
    /// message (`Bridge::handle`): a stranger's text must start nothing and be
    /// listed as rejected so the owner can find (and admit) the id.
    #[tokio::test]
    async fn a_strangers_text_starts_no_session_and_is_listed_rejected() {
        let base = fixture(axum::Router::new()).await;
        let directory =
            std::env::temp_dir().join(format!("otto-tg-stranger-{}", otto_core::new_id()));
        let pool = otto_state::db::open(&directory.join("state.sqlite"))
            .await
            .unwrap();
        let (events, _) = tokio::sync::broadcast::channel(16);
        let manager = Arc::new(otto_sessions::SessionManager::new(
            otto_state::SessionsRepo::new(pool.clone()),
            events,
            otto_sessions::providers::ProviderRegistry::new(None),
        ));
        let bridge = Bridge::new(
            manager.clone(),
            otto_state::WorkspacesRepo::new(pool.clone()),
            otto_state::SettingsRepo::new(pool.clone()),
            crate::mirror::Mirror::new(manager.clone()),
            "root".into(),
        );
        let ws = format!("ws-tg-stranger-{}", otto_core::new_id());
        let integ: Integration = serde_json::from_value(serde_json::json!({
            "workspace_id": ws, "channel":"telegram", "enabled":true,
            "allowed_users":"7", "open_to_all":false, "agent_reply":false,
            "reply_instructions":"", "channel_id":"1", "preferred_cli":"claude",
            "has_bot_token":true, "has_app_token":false, "updated_at":"2026-10-18T00:00:00Z"
        }))
        .unwrap();
        let update: TgUpdate = serde_json::from_value(serde_json::json!({"update_id":11,
            "message":{"message_id":6,"from":{"id":8},"chat":{"id":1},"text":"rm -rf the repo"}}))
        .unwrap();
        let adapter = Arc::new(TelegramAdapter::with_base("TOKEN", base));
        let health = crate::health::Health::begin(&ws, Channel::Telegram);
        handle_update(
            &update,
            &integ,
            &adapter,
            &bridge,
            &health,
            &AtomicBool::new(false),
        )
        .await;
        // The bridge runs off the poll loop: wait for its verdict.
        let rejected = async {
            loop {
                let listed = crate::health::snapshot(&ws)
                    .into_iter()
                    .any(|s| s.rejected_senders.iter().any(|r| r.user == "8"));
                if listed {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), rejected)
            .await
            .expect("user 8 is listed as a rejected sender");
        assert!(
            manager.list_by_workspace(&ws).await.unwrap().is_empty(),
            "a stranger's message starts no session"
        );
        crate::health::remove(&ws, Channel::Telegram);
        drop((bridge, manager, pool));
        std::fs::remove_dir_all(directory).unwrap();
    }

    /// A stranger's file with no caption used to vanish without a trace: it
    /// never reached the bridge, so the owner had no id to "Allow". It is
    /// listed now — and still answered with nothing.
    #[tokio::test]
    async fn a_strangers_bare_file_is_listed_rejected_without_a_reply() {
        use std::sync::atomic::AtomicUsize;
        let sends = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&sends);
        let base = fixture(axum::Router::new().route(
            "/botTOKEN/sendMessage",
            axum::routing::post(move || {
                counter.fetch_add(1, Ordering::SeqCst);
                async { axum::Json(serde_json::json!({"ok": true, "result": {"message_id": 1}})) }
            }),
        ))
        .await;
        let directory =
            std::env::temp_dir().join(format!("otto-tg-bare-file-{}", otto_core::new_id()));
        let pool = otto_state::db::open(&directory.join("state.sqlite"))
            .await
            .unwrap();
        let (events, _) = tokio::sync::broadcast::channel(16);
        let manager = Arc::new(otto_sessions::SessionManager::new(
            otto_state::SessionsRepo::new(pool.clone()),
            events,
            otto_sessions::providers::ProviderRegistry::new(None),
        ));
        let bridge = Bridge::new(
            manager.clone(),
            otto_state::WorkspacesRepo::new(pool.clone()),
            otto_state::SettingsRepo::new(pool.clone()),
            crate::mirror::Mirror::new(manager.clone()),
            "root".into(),
        );
        let ws = format!("ws-tg-bare-file-{}", otto_core::new_id());
        let integ: Integration = serde_json::from_value(serde_json::json!({
            "workspace_id": ws, "channel":"telegram", "enabled":true,
            "allowed_users":"7", "open_to_all":false, "agent_reply":false,
            "reply_instructions":"", "channel_id":"1", "preferred_cli":"claude",
            "has_bot_token":true, "has_app_token":false, "updated_at":"2026-11-13T00:00:00Z"
        }))
        .unwrap();
        let update: TgUpdate = serde_json::from_value(serde_json::json!({"update_id":12,
            "message":{"message_id":7,"from":{"id":9,"username":"eve"},"chat":{"id":1},
                       "document":{"file_id":"f"}}}))
        .unwrap();
        let adapter = Arc::new(TelegramAdapter::with_base("TOKEN", base));
        let health = crate::health::Health::begin(&ws, Channel::Telegram);
        assert!(
            handle_update(
                &update,
                &integ,
                &adapter,
                &bridge,
                &health,
                &AtomicBool::new(false)
            )
            .await,
            "settled"
        );
        assert_eq!(sends.load(Ordering::SeqCst), 0, "a stranger gets no reply");
        let row = crate::health::snapshot(&ws)
            .into_iter()
            .flat_map(|s| s.rejected_senders)
            .find(|r| r.user == "9")
            .expect("user 9 is listed as a rejected sender");
        assert_eq!(row.name.as_deref(), Some("@eve"));
        crate::health::remove(&ws, Channel::Telegram);
        drop((bridge, manager, pool));
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[tokio::test]
    async fn non_2xx_error_keeps_description_and_status() {
        use axum::http::StatusCode;
        use axum::Json;
        let router = axum::Router::new()
            .route(
                "/botTOKEN/sendMessage",
                axum::routing::post(|| async {
                    (
                        StatusCode::FORBIDDEN,
                        Json(serde_json::json!({
                            "ok": false,
                            "description": "Forbidden: bot was blocked by the user"
                        })),
                    )
                }),
            )
            .route(
                "/botTOKEN/editMessageText",
                axum::routing::post(|| async {
                    (
                        StatusCode::TOO_MANY_REQUESTS,
                        Json(serde_json::json!({
                            "ok": false,
                            "description": "retry after 5"
                        })),
                    )
                }),
            )
            .route(
                "/botTOKEN/sendChatAction",
                axum::routing::post(|| async { (StatusCode::BAD_GATEWAY, "upstream down") }),
            );
        let base = fixture(router).await;
        let a = TelegramAdapter::with_base("TOKEN", base);
        let e = a.send("1", None, "x").await.unwrap_err().to_string();
        assert!(e.contains("bot was blocked by the user"), "{e}");
        let e = a.edit("1", "2", "x").await.unwrap_err().to_string();
        assert!(e.contains("429"), "rate limit stays recognisable: {e}");
        let e = a.typing("1").await.unwrap_err().to_string();
        assert!(e.contains("502"), "{e}");
        assert!(!e.contains("TOKEN"), "token never in errors: {e}");
    }

    #[tokio::test]
    async fn poll_cancelled_mid_request_does_not_dispatch() {
        use axum::Json;
        // The respawn flips the old generation's cancel flag while its
        // getUpdates is held open; the updates it then receives must be left
        // for the next generation (no dispatch, no offset advance).
        let cancel = Arc::new(AtomicBool::new(false));
        let c = Arc::clone(&cancel);
        let router = axum::Router::new().route(
            "/botTOKEN/getUpdates",
            axum::routing::get(move || {
                let c = Arc::clone(&c);
                async move {
                    c.store(true, Ordering::SeqCst);
                    Json(serde_json::json!({
                        "ok": true,
                        "result": [{"update_id": 41, "message": {
                            "message_id": 1, "chat": {"id": 9}, "text": "hi"}}]
                    }))
                }
            }),
        );
        let base = fixture(router).await;
        let health = crate::health::Health::begin("tg-test-cancel", Channel::Telegram);
        let http = build_long_poll_client();
        let out = poll_once(&http, &base, "TOKEN", 0, &cancel, &health).await;
        assert!(matches!(out, Poll::Cancelled));

        // Not cancelled → the updates come through.
        let live = AtomicBool::new(false);
        let router = axum::Router::new().route(
            "/botTOKEN/getUpdates",
            axum::routing::get(|| async {
                Json(serde_json::json!({"ok": true, "result": [{"update_id": 41}]}))
            }),
        );
        let base = fixture(router).await;
        match poll_once(&http, &base, "TOKEN", 0, &live, &health).await {
            Poll::Updates(u) => assert_eq!(u[0].update_id, 41),
            _ => panic!("expected updates"),
        }
    }

    fn tg(v: serde_json::Value) -> TgMessage {
        serde_json::from_value(v).unwrap()
    }

    /// S5-17: a captioned file forwards its caption (noting the file); a bare
    /// file forwards nothing (it is answered instead); text wins.
    #[test]
    fn captions_are_read_and_bare_files_are_flagged() {
        let m = tg(serde_json::json!({"message_id": 1, "chat": {"id": 9},
            "caption": "why does this fail?", "document": {"file_id": "f"}}));
        let t = inbound_text(&m).unwrap();
        assert!(t.starts_with("why does this fail?"), "{t}");
        assert!(t.contains("cannot receive"), "{t}");
        let bare = tg(serde_json::json!({"message_id": 2, "chat": {"id": 9},
            "photo": [{"file_id": "p"}]}));
        assert!(inbound_text(&bare).is_none());
        assert!(bare.has_attachment());
        let plain = tg(serde_json::json!({"message_id": 3, "chat": {"id": 9}, "text": "hi"}));
        assert_eq!(inbound_text(&plain).as_deref(), Some("hi"));
    }

    /// S5-16: a reply survives the user deleting the message it answers.
    #[tokio::test]
    async fn replies_are_sent_even_without_the_replied_message() {
        use axum::Json;
        let seen = Arc::new(std::sync::Mutex::new(Vec::<serde_json::Value>::new()));
        let s2 = Arc::clone(&seen);
        let router = axum::Router::new().route(
            "/botTOKEN/sendMessage",
            axum::routing::post(move |Json(body): Json<serde_json::Value>| {
                let s2 = Arc::clone(&s2);
                async move {
                    s2.lock().unwrap().push(body);
                    Json(serde_json::json!({"ok": true, "result": {"message_id": 7, "chat": {"id": 1}}}))
                }
            }),
        );
        let base = fixture(router).await;
        let a = TelegramAdapter::with_base("TOKEN", base);
        a.send("1", Some("55"), "x").await.unwrap();
        a.send_formatted("1", Some("55"), "x").await.unwrap();
        for body in seen.lock().unwrap().iter() {
            assert_eq!(body["reply_to_message_id"], 55);
            assert_eq!(body["allow_sending_without_reply"], true, "{body}");
        }
    }

    /// S5-15: a cancel set while getUpdates is HELD OPEN ends the poll at
    /// once, not when Telegram finally answers.
    #[tokio::test]
    async fn a_held_open_poll_ends_on_cancel() {
        let router = axum::Router::new().route(
            "/botTOKEN/getUpdates",
            axum::routing::get(|| async {
                tokio::time::sleep(Duration::from_secs(30)).await;
                "{}"
            }),
        );
        let base = fixture(router).await;
        let cancel = Arc::new(AtomicBool::new(false));
        let c = Arc::clone(&cancel);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            c.store(true, Ordering::SeqCst);
        });
        let health = crate::health::Health::begin("tg-test-held", Channel::Telegram);
        let http = build_long_poll_client();
        let started = std::time::Instant::now();
        let out = poll_once(&http, &base, "TOKEN", 0, &cancel, &health).await;
        assert!(matches!(out, Poll::Cancelled));
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn offsets_persist_across_generations_and_only_advance() {
        let tok = "offset-test-token";
        assert_eq!(load_offset(tok), 0);
        store_offset(tok, 42);
        assert_eq!(load_offset(tok), 42, "a respawned poller resumes here");
        store_offset(tok, 10);
        assert_eq!(load_offset(tok), 42, "never rewinds");
    }

    #[tokio::test]
    async fn new_generation_waits_for_previous_poller() {
        let a = POLLER_LOCKS.handle(&token_key("lock-test-token"));
        let b = POLLER_LOCKS.handle(&token_key("lock-test-token"));
        assert!(Arc::ptr_eq(&a, &b), "one lock per token");
        let held = a.lock().await;
        assert!(b.try_lock().is_err(), "second poller must wait");
        drop(held);
        assert!(b.try_lock().is_ok());
    }

    #[test]
    fn offset_table_hashes_tokens_and_enforces_cap() {
        let mut table = OffsetTable::default();
        assert_ne!(token_key("tg-bot-a"), token_key("tg-bot-b"));
        for i in 0..(OFFSETS_CAP + 40) {
            table.store(&format!("tg-bot-{i}"), i as i64 + 1);
        }
        assert!(
            table.map.len() <= OFFSETS_CAP,
            "offset table exceeded cap: {}",
            table.map.len()
        );
    }

    #[test]
    fn unauthorized_telegram_sender_does_not_consume_admission_permits() {
        let admission = crate::admission::InboundAdmission::default();
        let integ = Integration {
            workspace_id: "ws-1".into(),
            channel: Channel::Telegram,
            channel_id: String::new(),
            enabled: true,
            allowed_users: "111".into(),
            open_to_all: false,
            agent_reply: false,
            reply_instructions: String::new(),
            preferred_cli: String::new(),
            has_bot_token: true,
            has_app_token: false,
            updated_at: chrono::Utc::now(),
        };
        let stranger = Inbound {
            workspace_id: "ws-1".into(),
            chat: "chat-1".into(),
            thread: None,
            user: "999".into(),
            user_name: None,
            text: "spam".into(),
            edited: false,
            attachments: vec![],
        };
        for _ in 0..32 {
            assert!(
                admit_telegram_inbound(&admission, &integ, &stranger).is_none(),
                "unauthorized sender must not consume an admission permit"
            );
        }
        let allowed = Inbound {
            user: "111".into(),
            ..stranger
        };
        let mut permits = Vec::new();
        for _ in 0..8 {
            match admit_telegram_inbound(&admission, &integ, &allowed) {
                Some(crate::admission::Admission::Work(p)) => permits.push(p),
                other => panic!("expected Work permit, got {:?}", other.is_some()),
            }
        }
        assert_eq!(permits.len(), 8);
    }

    /// An `editMessageText` fixture that records bodies; `reply(body)` answers.
    async fn edit_fixture(
        reply: fn(&serde_json::Value) -> (axum::http::StatusCode, serde_json::Value),
    ) -> (String, Arc<std::sync::Mutex<Vec<serde_json::Value>>>) {
        let seen = Arc::new(std::sync::Mutex::new(vec![]));
        let s = Arc::clone(&seen);
        let base = fixture(axum::Router::new().route(
            "/botTOKEN/editMessageText",
            axum::routing::post(move |axum::Json(body): axum::Json<serde_json::Value>| {
                let s = Arc::clone(&s);
                async move {
                    let (status, out) = reply(&body);
                    s.lock().unwrap().push(body);
                    (status, axum::Json(out))
                }
            }),
        ))
        .await;
        (base, seen)
    }

    fn tg_ok(_: &serde_json::Value) -> (axum::http::StatusCode, serde_json::Value) {
        (
            axum::http::StatusCode::OK,
            serde_json::json!({"ok": true, "result": true}),
        )
    }

    fn tg_bad(desc: &str) -> (axum::http::StatusCode, serde_json::Value) {
        (
            axum::http::StatusCode::BAD_REQUEST,
            serde_json::json!({"ok": false, "error_code": 400, "description": desc}),
        )
    }

    #[tokio::test]
    async fn edit_formatted_sends_html_within_the_limit_after_conversion() {
        let (base, seen) = edit_fixture(tg_ok).await;
        let a = TelegramAdapter::with_base("TOKEN", base);
        a.edit_formatted("1", "9", "**PR Reviewer** · <working>")
            .await
            .unwrap();
        // Every `&` becomes `&amp;`: 3,000 source characters convert past 4,096.
        a.edit_formatted("1", "9", &"&".repeat(3_000))
            .await
            .unwrap();
        let seen = seen.lock().unwrap();
        assert_eq!(seen[0]["text"], "<b>PR Reviewer</b> · &lt;working&gt;");
        assert_eq!(seen[0]["parse_mode"], "HTML");
        assert_eq!(seen[0]["message_id"], 9);
        let cut = seen[1]["text"].as_str().unwrap();
        assert!(cut.chars().count() <= TEXT_MAX_CHARS, "{}", cut.len());
        assert!(
            cut.ends_with('…') && !cut.contains("&am…"),
            "never cut inside an entity"
        );
    }

    #[tokio::test]
    async fn edit_formatted_retries_a_rejected_markup_once_as_plain_text() {
        let (base, seen) = edit_fixture(|body| {
            if body.get("parse_mode").is_some() {
                tg_bad("Bad Request: can't parse entities: unclosed tag")
            } else {
                tg_ok(body)
            }
        })
        .await;
        TelegramAdapter::with_base("TOKEN", base)
            .edit_formatted("1", "9", "**x**")
            .await
            .unwrap();
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[1]["text"], "**x**");
        assert!(seen[1].get("parse_mode").is_none());
    }

    #[tokio::test]
    async fn edit_formatted_classifies_unchanged_and_lost_messages() {
        let (base, _) = edit_fixture(|_| {
            tg_bad(
                "Bad Request: message is not modified: specified new message content is the same",
            )
        })
        .await;
        TelegramAdapter::with_base("TOKEN", base)
            .edit_formatted("1", "9", "same")
            .await
            .expect("unchanged text is not a failure");
        for reply in [
            (|_: &serde_json::Value| tg_bad("Bad Request: message to edit not found"))
                as fn(&_) -> _,
            |_| tg_bad("Bad Request: message can't be edited"),
        ] {
            let (base, _) = edit_fixture(reply).await;
            let err = TelegramAdapter::with_base("TOKEN", base)
                .edit_formatted("1", "9", "x")
                .await
                .unwrap_err();
            assert!(crate::adapter::edit_needs_new_post(&err), "{err}");
        }
        let (base, _) = edit_fixture(|_| {
            (
                axum::http::StatusCode::TOO_MANY_REQUESTS,
                serde_json::json!({"ok": false, "description": "Too Many Requests",
                    "parameters": {"retry_after": 7}}),
            )
        })
        .await;
        let err = TelegramAdapter::with_base("TOKEN", base)
            .edit_formatted("1", "9", "x")
            .await
            .unwrap_err();
        assert!(!crate::adapter::edit_needs_new_post(&err));
        assert_eq!(
            crate::mirror::retry_after_hint(&err),
            Some(Duration::from_secs(7))
        );
    }

    #[tokio::test]
    async fn upload_with_caption_sends_an_html_caption_then_plain_on_a_parse_error() {
        let bodies = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let b = Arc::clone(&bodies);
        let base = fixture(axum::Router::new().route(
            "/botTOKEN/sendDocument",
            axum::routing::post(move |body: axum::body::Bytes| {
                let b = Arc::clone(&b);
                async move {
                    let text = String::from_utf8_lossy(&body).into_owned();
                    let html = text.contains("name=\"parse_mode\"");
                    let rejected = html && text.contains("&lt;bad");
                    b.lock().unwrap().push(text);
                    let (status, out) = if rejected {
                        // Not "can't parse": the wording send/edit also accept.
                        tg_bad("Bad Request: failed to parse entities: bad tag")
                    } else {
                        tg_ok(&serde_json::Value::Null)
                    };
                    (status, axum::Json(out))
                }
            }),
        ))
        .await;
        let a = TelegramAdapter::with_base("TOKEN", base);
        a.upload_with_caption(
            "1",
            Some("5"),
            "step3.md",
            b"# body",
            "✅ **Checkout** · 14s",
        )
        .await
        .unwrap();
        a.upload_with_caption("1", None, "step4.md", b"# body", "❌ <bad")
            .await
            .unwrap();
        a.upload("1", None, "step5.md", b"# body").await.unwrap();
        let bodies = bodies.lock().unwrap();
        assert_eq!(bodies.len(), 4, "the rejected caption is sent twice");
        assert!(bodies[0].contains("<b>Checkout</b>") && bodies[0].contains("name=\"parse_mode\""));
        assert!(bodies[2].contains("❌ <bad") && !bodies[2].contains("name=\"parse_mode\""));
        assert!(!bodies[3].contains("name=\"caption\""));
    }

    #[test]
    fn a_long_caption_is_cut_to_telegrams_limit() {
        let html = html_within(&format!("**{}**", "a".repeat(2_000)), CAPTION_MAX_CHARS);
        assert!(html.chars().count() <= CAPTION_MAX_CHARS);
        assert!(html.starts_with("<b>") || html.starts_with("**"), "{html}");
        // Escapes triple the length: the text is cut to fit, not to "…".
        let html = html_within(&"<&>".repeat(400), CAPTION_MAX_CHARS);
        let n = html.chars().count();
        assert!(
            n <= CAPTION_MAX_CHARS && n > CAPTION_MAX_CHARS / 2,
            "{n}: {html}"
        );
    }

    #[tokio::test]
    async fn telegram_clients_disable_redirects_and_reject_non_loopback_http() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let bad = TelegramAdapter::with_base("SECRET_TOK", "http://api.telegram.example.com");
        let err = bad.send("1", None, "hi").await.unwrap_err();
        assert!(
            err.to_string().contains("HTTPS") || err.to_string().contains("https"),
            "{err}"
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let leaked = Arc::new(AtomicBool::new(false));
        let leaked_c = Arc::clone(&leaked);
        tokio::spawn(async move {
            for _ in 0..4 {
                if let Ok((mut sock, _)) = listener.accept().await {
                    let mut buf = [0u8; 1024];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    if req.contains("/leaked") {
                        leaked_c.store(true, Ordering::SeqCst);
                        let _ = sock
                            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}")
                            .await;
                    } else {
                        let resp = format!(
                            "HTTP/1.1 302 Found\r\nLocation: http://{addr}/leaked\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                    }
                }
            }
        });
        for client in [
            build_http_client(),
            build_long_poll_client(),
            build_upload_client(),
        ] {
            let resp = client
                .get(format!("http://{addr}/botSECRET/getMe"))
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status(), reqwest::StatusCode::FOUND);
        }
        assert!(!leaked.load(Ordering::SeqCst));
    }
}
