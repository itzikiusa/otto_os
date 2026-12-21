//! "What is this agent doing right now": one line projected from a turn's
//! timeline items (`otto_agent_protocol::live_line::project`), carried by
//! Thread Flows agents and Workflows steps. Display only — never evidence.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// The longest `LiveLine::last_message`, in characters.
pub const LIVE_MESSAGE_MAX: usize = 400;
/// The longest command shown in a live line, in characters.
pub const LIVE_COMMAND_MAX: usize = 120;

/// What kind of work a [`LiveLine`] describes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LiveToolKind {
    Edit,
    Command,
    Read,
    Search,
    Web,
    Tool,
    Subagent,
    Approval,
    Thinking,
    Message,
    /// A kind a newer daemon added.
    #[serde(other)]
    Unknown,
}

/// The live line of a running agent. Every text is redacted and bounded:
/// `activity` ≤ ~160 chars, `detail` ≤ 120, `last_message` ≤ 400. It names
/// the subject of a tool call (a path, a command, a query), never its output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveLine {
    /// "Editing src/x.rs", "Running cargo test -p x", "Ran cargo test · exit 1",
    /// "Waiting for approval", "Thinking".
    pub activity: String,
    /// The subject alone (path, command, query, sub-agent), when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// The newest assistant message of the turn, whitespace-collapsed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_message: Option<String>,
    /// When the agent last produced anything (an item change or output).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_activity_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_kind: Option<LiveToolKind>,
}
