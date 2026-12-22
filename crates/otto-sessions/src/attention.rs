//! Who can be waiting for operator input, shared by the PTY status task,
//! Claude hooks and the session notification monitor.

use otto_core::domain::Session;
use serde_json::Value;

/// What a live session waits on its owner for: the `waiting` field of the
/// session list and detail reads. In memory only.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Waiting {
    pub kind: WaitingKind,
    /// The question, when it is known. Always `None` for an approval.
    pub text: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitingKind {
    /// A dialog on the screen: the agent cannot go on without an answer.
    Approval,
    /// The agent ended its turn with a question. It takes any message.
    Question,
}

impl Waiting {
    pub fn is_approval(&self) -> bool {
        self.kind == WaitingKind::Approval
    }

    /// The `session_attention` reasons that open and close this wait.
    pub(crate) fn reasons(&self) -> (&'static str, &'static str) {
        match self.kind {
            WaitingKind::Approval => ("prompt_open", "prompt_closed"),
            WaitingKind::Question => ("question_open", "question_closed"),
        }
    }
}

/// Use the same background sources as the session list and the PTY
/// classifier. A scheduled task must never page the operator on idle.
pub fn is_background(s: &Session) -> bool {
    s.meta
        .get("source")
        .and_then(|v| v.as_str())
        .is_some_and(|src| otto_core::domain::BACKGROUND_SESSION_SOURCES.contains(&src))
}

/// Whether a confirmed turn end / prompt of `s` applies to interactive agent
/// sessions only — not a plain shell (`shell`) or connection terminal, and not
/// background sessions (they run unattended).
pub fn attention_wanted(s: &Session) -> bool {
    s.is_foreground_agent() && s.provider != "shell"
}

/// A typed notification can also mean login success or an idle reminder.
/// Only actual requests for a decision should interrupt the operator.
pub fn blocking_notification(payload: &Value) -> Option<&str> {
    let msg = payload.get("message").and_then(Value::as_str);
    match payload.get("notification_type").and_then(Value::as_str) {
        Some("permission_prompt" | "elicitation_dialog") => Some(msg.unwrap_or("Agent is waiting")),
        Some(_) => None,
        // Older CLIs did not send a type. Preserve their permission prompts,
        // while leaving generic idle reminders to the monitor.
        None => msg.filter(|m| !m.is_empty() && !contains_ascii_ci(m, b"waiting for your input")),
    }
}

/// Zero-allocation ASCII case-insensitive substring check (`needle_lower` must be ASCII lowercase).
fn contains_ascii_ci(haystack: &str, needle_lower: &[u8]) -> bool {
    crate::host_util::contains_ascii_icase(haystack.as_bytes(), needle_lower)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn notification_attention_only_for_blocking_prompts() {
        for kind in ["auth_success", "idle_prompt"] {
            assert_eq!(
                blocking_notification(&json!({"notification_type": kind, "message": "ready"})),
                None
            );
        }
        for kind in ["permission_prompt", "elicitation_dialog"] {
            assert_eq!(
                blocking_notification(&json!({"notification_type": kind, "message": "approve?"})),
                Some("approve?")
            );
        }
        assert_eq!(
            blocking_notification(&json!({"message": "Claude is waiting for your input"})),
            None
        );
        assert_eq!(
            blocking_notification(&json!({"message": "needs approval"})),
            Some("needs approval")
        );
    }

    /// Turn-end attention is for interactive agent sessions only.
    #[test]
    fn attention_is_for_interactive_agent_sessions() {
        let mut s: Session = serde_json::from_value(serde_json::json!({
            "id": "s", "workspace_id": "w", "kind": "agent", "provider": "claude", "title": "t",
            "status": "idle", "cwd": "/tmp", "created_by": "u", "created_at": "2026-10-11T00:00:00Z",
            "last_active_at": "2026-10-11T00:00:00Z", "archived": false, "meta": {}
        }))
        .unwrap();
        assert!(attention_wanted(&s));
        s.provider = "shell".into();
        assert!(!attention_wanted(&s), "a plain shell");
        s.provider = "ssh".into();
        s.kind = otto_core::domain::SessionKind::Connection;
        assert!(!attention_wanted(&s), "a connection terminal");
        s.kind = otto_core::domain::SessionKind::Agent;
        s.provider = "codex".into();
        for source in otto_core::domain::BACKGROUND_SESSION_SOURCES {
            s.meta = serde_json::json!({ "source": source });
            assert!(is_background(&s), "{source}");
            assert!(!attention_wanted(&s), "{source}");
        }
    }

    #[test]
    fn contains_ascii_ci_handles_empty_needle_without_panic() {
        assert!(contains_ascii_ci("anything", b""));
        assert!(contains_ascii_ci("", b""));
        assert!(contains_ascii_ci(
            "Waiting For Your Input",
            b"waiting for your input"
        ));
        assert!(!contains_ascii_ci("short", b"longer needle"));
    }
}
