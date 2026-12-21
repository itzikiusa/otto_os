//! Transport abstraction: each messaging channel (Telegram, Slack, …) implements
//! `Adapter` so the mirror/bridge layer is channel-agnostic.

use otto_core::domain::Channel;

/// A message received from a channel that needs to be forwarded to an agent.
#[derive(Debug, Clone)]
pub struct Inbound {
    /// The Otto workspace this integration belongs to.
    pub workspace_id: String,
    /// Channel-native chat/conversation id (e.g. Telegram chat_id, Slack channel id).
    pub chat: String,
    /// Thread/topic id within the chat, if applicable.
    pub thread: Option<String>,
    /// Channel-native user identifier (numeric id string).
    pub user: String,
    /// The sender's display name / @handle when the platform sends one — only
    /// shown to the owner beside a rejected sender (S5-308). Never trusted.
    pub user_name: Option<String>,
    /// The user's message text.
    pub text: String,
    /// A human EDIT of an earlier message (Slack `message_changed`), not a new
    /// one: the bridge never re-fires commands or triggers for it (an edited
    /// `Action: Workflow` must not start a second run) and marks it for the
    /// agent as an edit.
    pub edited: bool,
    /// The files the listener downloaded for THIS message (Slack only), as
    /// data: a workflow run copies exactly these, never paths read back out
    /// of `text` (DR-109). Empty for every other channel.
    pub attachments: Vec<InboundAttachment>,
}

/// One file attached to an inbound message, as the listener received it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboundAttachment {
    /// The sender's file name, unsanitised (display only; never a path).
    pub name: String,
    pub mime: String,
    pub size_bytes: u64,
    /// Where the listener saved it (`$TMPDIR/otto-slack-…`); `None` when the
    /// download failed.
    pub path: Option<std::path::PathBuf>,
    /// Why there is no `path`.
    pub error: Option<String>,
}

/// Edit errors after which the message can no longer be edited — deleted,
/// not ours, or past the channel's edit window (Telegram: 48 h): post a new
/// message instead of retrying (DR-025).
pub fn edit_needs_new_post(err: &anyhow::Error) -> bool {
    let s = err.to_string();
    [
        "message_not_found",
        "cant_update_message",
        "edit_window_closed",
        "message to edit not found",
        "message can't be edited",
    ]
    .iter()
    .any(|m| s.contains(m))
}

/// `s` cut to at most `max` characters, the cut marked with "…".
pub fn clip_chars(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    if max == 0 {
        return "…".to_string();
    }
    let mut indices = s.char_indices();
    if let Some((cut, _)) = indices.nth(max - 1) {
        if indices.next().is_some() {
            let mut out = String::with_capacity(cut + '…'.len_utf8());
            out.push_str(&s[..cut]);
            out.push('…');
            return out;
        }
    }
    s.to_string()
}

/// The earlier messages of a thread, written to a private file for a fresh
/// agent to read before it answers ([`Adapter::thread_history`]).
#[derive(Debug, Clone)]
pub struct ThreadHistory {
    pub path: std::path::PathBuf,
    pub messages: usize,
}

/// Sending/editing abstraction for a messaging channel.
#[async_trait::async_trait]
pub trait Adapter: Send + Sync {
    /// Every earlier message of `thread` — all of them, up to the inbound
    /// message this adapter carries — for a NEW agent joining the thread.
    /// `Ok(None)`: nothing earlier, or a transport with no readable history
    /// (Telegram's Bot API, webhooks). An error means the history exists but
    /// could not be read completely; it is never to be treated as empty.
    async fn thread_history(
        &self,
        _chat: &str,
        _thread: Option<&str>,
    ) -> anyhow::Result<Option<ThreadHistory>> {
        Ok(None)
    }

    /// Post a new message to `chat` (optionally in `thread`).
    /// Returns the channel-native message id of the new message.
    async fn send(&self, chat: &str, thread: Option<&str>, text: &str) -> anyhow::Result<String>;

    /// Post a message with channel-native rich-text formatting enabled.
    ///
    /// `text` is GitHub-flavoured Markdown (what agents write); each adapter
    /// converts it to its dialect ([`crate::gfm`]). For Slack this sets
    /// `mrkdwn: true` so `*bold*`, `_italic_`, `` `code` `` and `<URL|label>`
    /// links render. For Telegram this uses `HTML` parse mode with escaped
    /// text, so bold, italics, `code`, code blocks and links render.
    ///
    /// The default implementation falls back to plain `send` so adapters that
    /// don't support formatted text still work.
    async fn send_formatted(
        &self,
        chat: &str,
        thread: Option<&str>,
        text: &str,
    ) -> anyhow::Result<String> {
        self.send(chat, thread, text).await
    }

    /// Report a bridge-side failure to the sender ("couldn't deliver your
    /// message", "couldn't start a session"). Chat channels post it like any
    /// message; a webhook — whose `send` is a no-op (no activity feed) —
    /// overrides it so the caller is told instead of waiting forever.
    async fn send_notice(
        &self,
        chat: &str,
        thread: Option<&str>,
        text: &str,
    ) -> anyhow::Result<String> {
        self.send(chat, thread, text).await
    }

    /// Edit a previously sent message in-place (used for the rolling activity feed).
    async fn edit(&self, chat: &str, message_id: &str, text: &str) -> anyhow::Result<()>;

    /// [`Adapter::edit`] with the formatting of [`Adapter::send_formatted`]
    /// (`text` is GFM), cut to the channel's limit after conversion. An
    /// error [`edit_needs_new_post`] accepts means: post a new message.
    async fn edit_formatted(&self, chat: &str, message_id: &str, text: &str) -> anyhow::Result<()> {
        self.edit(chat, message_id, text).await
    }

    /// Which channel this adapter is for.
    fn channel(&self) -> Channel;

    /// Source of this turn. Never infer it from a thread root for replies.
    fn source_message_id(&self) -> Option<&str> {
        None
    }

    /// Upload a file attachment to the conversation.
    ///
    /// `content` is the file's raw bytes — passed verbatim so binary files
    /// (images, PDFs, …) are uploaded intact. Default implementation is a no-op
    /// (returns `Ok(())`).  Adapters that support file uploads override this.
    async fn upload(
        &self,
        _chat: &str,
        _thread: Option<&str>,
        _filename: &str,
        _content: &[u8],
    ) -> anyhow::Result<()> {
        Ok(())
    }

    /// [`Adapter::upload`] with a one-line GFM `caption` shown with the file
    /// (Slack `initial_comment`, Telegram `caption`). Default: no caption.
    async fn upload_with_caption(
        &self,
        chat: &str,
        thread: Option<&str>,
        filename: &str,
        content: &[u8],
        caption: &str,
    ) -> anyhow::Result<()> {
        let _ = caption;
        self.upload(chat, thread, filename, content).await
    }

    /// Send a "typing…" indicator to the chat.
    ///
    /// Default implementation is a no-op.  Telegram overrides this.
    async fn typing(&self, _chat: &str) -> anyhow::Result<()> {
        Ok(())
    }

    /// Whether [`Adapter::typing`] does anything. The mirror skips its typing
    /// loop entirely for adapters that keep the no-op default (Slack, webhooks)
    /// instead of waking every few seconds to call it.
    fn supports_typing(&self) -> bool {
        false
    }
}
