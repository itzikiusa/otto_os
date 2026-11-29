//! Hook that lets a structured inbound channel message **start a workflow run**
//! instead of starting a normal session. otto-channels can't depend on
//! otto-server (where the workflow engine lives), so the `Bridge` holds an
//! `Arc<dyn WorkflowChatTrigger>` that otto-server implements and injects.
//!
//! The recognized message shape (case-insensitive field labels) is:
//! ```text
//! Action: Workflow
//! Name: <workflow name>
//! Msg: please do x y z, follow all relevant rules
//! Jira ticket: PROJ-1111
//! Working Directory: ~/path
//! Relevant Info: ~/a, ~/b
//! Goals:
//!   - 100% test coverage
//!   - under 2 minutes runtime
//! ```

use async_trait::async_trait;

use crate::adapter::InboundAttachment;

/// What the bridge should tell the channel after a workflow run was started.
#[derive(Debug, Clone)]
pub struct WorkflowChatAck {
    /// Message to post back to the originating chat.
    pub reply: String,
}

/// Implemented by otto-server: parse a structured `Action: Workflow` message,
/// resolve the workflow by name in the workspace, and start a run.
#[async_trait]
pub trait WorkflowChatTrigger: Send + Sync {
    /// Returns `Some(ack)` if the message started a workflow run (the bridge then
    /// replies + skips normal session creation), else `None` (normal routing).
    /// `attachments` are the files the listener downloaded for this message
    /// ([`crate::adapter::Inbound::attachments`]) — the only files a run copies.
    /// `user_name` is the sender's name when the event carries one
    /// ([`crate::adapter::Inbound::user_name`]), stored as the run's origin.
    #[allow(clippy::too_many_arguments)]
    async fn try_start(
        &self,
        workspace_id: &str,
        channel: &str,
        chat: &str,
        thread: Option<&str>,
        user: &str,
        user_name: Option<&str>,
        text: &str,
        attachments: &[InboundAttachment],
    ) -> Option<WorkflowChatAck>;

    /// Returns `Some(ack)` if the message is a CONTROL command (`status` /
    /// `skip` / `abort`, multi-synonym & case-insensitive) for a workflow run
    /// currently active on THIS thread — the bridge replies + skips normal
    /// routing. `None` ⇒ not a control command, or no active run matches this
    /// thread, so normal routing proceeds. Checked BEFORE `try_start` so a reply
    /// in a running run's thread controls it instead of starting a new run.
    /// `attachments` as for [`Self::try_start`] (a steering `note` copies them).
    #[allow(clippy::too_many_arguments)]
    async fn try_control(
        &self,
        workspace_id: &str,
        channel: &str,
        chat: &str,
        thread: Option<&str>,
        user: &str,
        text: &str,
        attachments: &[InboundAttachment],
    ) -> Option<WorkflowChatAck> {
        let _ = (workspace_id, channel, chat, thread, user, text, attachments);
        None
    }

    /// The bridge dropped this message: its sender is not on the
    /// integration's `allowed_users` list. Record it where the owner looks
    /// when "the trigger does nothing" — the implementor matches the text to
    /// a chat binding / explicitly named workflow and stamps that trigger
    /// rejected; anything else is ignored. Must stay cheap and must NEVER
    /// reply (answering a stranger would let anyone probe the bot). Called
    /// only for a fresh (not edited) message.
    async fn note_rejected_sender(
        &self,
        workspace_id: &str,
        channel: &str,
        chat: &str,
        thread: Option<&str>,
        user: &str,
        text: &str,
    ) {
        let _ = (workspace_id, channel, chat, thread, user, text);
    }
}
