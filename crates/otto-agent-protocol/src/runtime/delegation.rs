//! Delegation rules: what a Threads agent is told about subagents.
//!
//! After T3 Code (MIT, Copyright (c) 2026 T3 Tools Inc.)
//! `packages/provider-core/src/server/orchestrationInstructions.ts`: short
//! rules ride a thread's first prompt (every provider takes a prompt; not
//! every one takes a system prompt), so the agent delegates from one sentence
//! ("do this with a Codex subagent"), picks the provider and model from
//! `otto_thread_capabilities`, and waits to be woken instead of polling. Only
//! the driver sees them: the timeline keeps the person's own words. A
//! subagent gets its own rules in its task header instead
//! ([`task_header`]).

use std::borrow::Cow;

use otto_core::agent_runtime::{RuntimePromptReq, RuntimeSession, TurnInput};

use super::{Inner, State};

/// Opens and closes the rules block (the fake CLIs strip it).
pub const RULES_OPEN: &str = "<otto_instructions>";
pub const RULES_CLOSE: &str = "</otto_instructions>";

/// Text Otto puts ahead of the person's words (the rules, a switch's
/// handoff, a subagent's task header): never a thread's title.
pub(super) fn is_preamble(text: &str) -> bool {
    let t = text.trim_start();
    [RULES_OPEN, "[Context handoff from", "[Subagent task from"]
        .iter()
        .any(|p| t.starts_with(p))
}

/// The rules a thread's agent gets once per conversation.
pub const RULES: &str = "## Otto subagents
Ordinary tasks need none of this. When the user asks for a subagent, another provider or model (Codex, Grok, Claude, …), or parallel parts:
- Delegate with otto_thread_open: one subagent per part, `prompt` = a self-contained task (it does not see this conversation; no secrets). For your own provider and model your native subagent tool is fine.
- Call otto_thread_capabilities once before the first otto_thread_open: the providers, models and efforts enabled here. A provider or model that is missing: say so; never substitute another.
- Completion wakes you: each subagent's reply arrives here when it finishes. Do not poll it (otto_thread_read, sleep, loops). After delegating, do the rest of your own work, then end your turn.
- A subagent that failed: tell the user why (its reply carries the error); do not retry it or open another unasked.
- otto_thread_message sends a finished subagent follow-up work; otto_thread_close stops one you no longer need (remove:true also deletes it once it has answered).";

/// What the driver sends for `req` in `st`'s thread: a provider switch's
/// context handoff (`fresh::with_handoff`), then [`with_rules`] on a
/// conversation's first regular input. A slash command or refused startup
/// control leaves the rules available for the next message.
pub(super) fn for_driver<'a>(
    inner: &Inner,
    st: &State,
    req: &'a RuntimePromptReq,
    workspace_text: bool,
) -> (Cow<'a, RuntimePromptReq>, TurnInput) {
    let switched = super::fresh::with_handoff(st, req);
    let first = !st.proj.context_has_prompt || req.fresh_context || switched.is_some();
    let instructed = with_rules(
        inner.host.teaches_delegation(),
        &st.session,
        switched.as_ref().unwrap_or(req),
        first,
    );
    // The assembly decisions are authoritative. A user can type exactly
    // the same words and none of those words belong in this summary.
    let input = TurnInput {
        provider: st.session.provider,
        access_mode: st.session.access_mode,
        plan: req.plan,
        delegation_instructions: instructed.is_some(),
        history_handoff: switched.is_some(),
        workspace_text,
    };
    let sent = instructed
        .or(switched)
        .map_or(Cow::Borrowed(req), Cow::Owned);
    (sent, input)
}

/// The rules ahead of the person's words on a conversation's first turn
/// (`first`) of a top-level thread whose host teaches delegation. A
/// subagent, a compared thread and a slash command (it must stay first) go
/// as they are.
fn with_rules(
    teaches: bool,
    session: &RuntimeSession,
    req: &RuntimePromptReq,
    first: bool,
) -> Option<RuntimePromptReq> {
    let plain = !teaches
        || !first
        || req.skip_delegation_instructions
        || session.child_of().is_some()
        || session.council().is_some()
        // A reviewer's prompt stays byte-identical, and it does not delegate.
        || matches!(
            session.meta.as_ref().and_then(|m| m.get("source")).and_then(|v| v.as_str()),
            Some("review" | "review_summarizer")
        )
        || crate::driver::is_slash_command(&req.text);
    if plain {
        return None;
    }
    let rules = format!("{RULES_OPEN}\n{RULES}\n{RULES_CLOSE}\n\n");
    Some(RuntimePromptReq {
        text: format!("{rules}{}", req.text),
        // The rules are the same for every thread: a common start grows by them.
        shared_len: match req.shared_len {
            0 => 0,
            shared => rules.len() + shared,
        },
        ..req.clone()
    })
}

/// The header a subagent's task arrives under: who delegated it, that it does
/// the work itself, and that its reply goes back on its own.
pub(super) fn task_header(from: &RuntimeSession) -> String {
    format!(
        "[Subagent task from thread \"{}\" ({}, id {}). Do the work yourself; start no \
         subagents unless this task says to. When your turn ends your reply goes back to that \
         thread on its own — do not message it.]",
        from.title,
        from.provider_slug(),
        from.id
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use otto_core::agent_runtime::{
        ChildOpener, RuntimeAccessMode, RuntimeProvider, RuntimeSessionStatus,
    };

    fn session(meta: Option<serde_json::Value>) -> RuntimeSession {
        RuntimeSession {
            title_auto: false,
            id: "lead".into(),
            workspace_id: "w".into(),
            provider: RuntimeProvider::Claude,
            title: "Share links".into(),
            cwd: "/tmp".into(),
            model: None,
            effort: None,
            native_thread_id: None,
            status: RuntimeSessionStatus::Idle,
            access_mode: RuntimeAccessMode::ApprovalRequired,
            created_by: "u".into(),
            created_at: chrono::Utc::now(),
            last_active_at: chrono::Utc::now(),
            last_sequence: 0,
            parent_id: None,
            ui_control: None,
            background_tasks: Vec::new(),
            capabilities: Default::default(),
            meta,
            last_turn_status: None,
            last_error_class: None,
        }
    }

    #[test]
    fn slash_command_names_match_the_composer_and_exclude_paths() {
        for command in [
            "/review",
            "  /tools:review.v2-X_1\nfile",
            "/plan   use /etc/hosts",
        ] {
            assert!(crate::driver::is_slash_command(command), "{command:?}");
        }
        for text in [
            "/",
            "/ text",
            " /Users/me/project fix tests",
            "/etc/hosts",
            "//share/file",
            "plain",
        ] {
            assert!(!crate::driver::is_slash_command(text), "{text:?}");
        }
    }

    #[test]
    fn the_first_turn_of_a_thread_carries_the_rules_once() {
        let s = session(None);
        let req = RuntimePromptReq::of("do this with a Codex subagent");
        let sent = with_rules(true, &s, &req, true).unwrap();
        assert!(sent.text.starts_with(RULES_OPEN));
        assert!(sent.text.ends_with("\n\ndo this with a Codex subagent"));
        assert!(sent.text.contains("otto_thread_capabilities"));
        assert!(sent.text.contains("Do not poll"));
        // Later turns, a host that does not teach, a slash command: as typed.
        assert!(with_rules(true, &s, &req, false).is_none());
        assert!(with_rules(false, &s, &req, true).is_none());
        let slash = RuntimePromptReq::of("/review");
        assert!(with_rules(true, &s, &slash, true).is_none());
    }

    #[test]
    fn review_threads_get_no_rules_and_workflow_steps_keep_them() {
        let req = RuntimePromptReq::of("review this diff");
        for source in ["review", "review_summarizer"] {
            let s = session(Some(serde_json::json!({ "source": source })));
            assert!(with_rules(true, &s, &req, true).is_none(), "{source}");
        }
        let step = session(Some(serde_json::json!({"source": "workflow"})));
        assert!(with_rules(true, &step, &req, true)
            .unwrap()
            .text
            .starts_with(RULES_OPEN));
    }

    #[test]
    fn a_subagent_gets_its_task_header_not_the_rules() {
        let child = session(Some(super::super::children::child_meta(
            &"lead".into(),
            ChildOpener::Agent,
        )));
        let req = RuntimePromptReq::of("look");
        assert!(with_rules(true, &child, &req, true).is_none());
        let h = task_header(&session(None));
        assert!(h.starts_with("[Subagent task from thread \"Share links\" (claude, id lead). "));
        assert!(h.contains("Do the work yourself"));
        assert!(!h.contains("otto_thread_message tool"));
    }
}
