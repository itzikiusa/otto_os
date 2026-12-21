//! Bridge the runtime's send acknowledgement to the same two registries
//! used by the launch provisioner and the owner-authorized context routes.
//! No database, filesystem or memory reads occur under the runtime lock.
use std::sync::Arc;

use otto_agent_protocol::{StagedTurnContext, TurnContextHook};
use otto_context::{
    OneTurnOmissionRegistry, SessionDecisionTracker, TurnDecisionOutcome, UpdateConsentState,
};
use otto_core::domain::Workspace;

#[cfg_attr(test, derive(Default))]
pub(super) struct WorkspaceTurns {
    decisions: Arc<SessionDecisionTracker>,
    omissions: Arc<OneTurnOmissionRegistry>,
}

impl WorkspaceTurns {
    pub(super) fn new() -> Self {
        Self {
            decisions: Arc::clone(otto_context::global_decision_tracker()),
            omissions: Arc::clone(otto_context::global_omission_registry()),
        }
    }
}

impl TurnContextHook for WorkspaceTurns {
    fn stage_turn(
        &self,
        session_id: &str,
        workspace: &Workspace,
        viewer_id: Option<&str>,
        _cwd: &str,
        _provider: &str,
        turn_number: u64,
    ) -> StagedTurnContext {
        let mut staged = StagedTurnContext::default();
        let Some(owner) = viewer_id.filter(|id| !id.trim().is_empty()) else {
            return staged;
        };
        if workspace.archived {
            return staged;
        }
        // The registry validates these IDs against the optional-section
        // allowlist. Never copy an entire freshly rendered context into a
        // prompt: it may contain private notes or unapproved workspace edits.
        if let Some(omission) = self.omissions.peek(&workspace.id, session_id) {
            if omission.scheduled_by == owner && !omission.omitted_sections.is_empty() {
                staged.omitted_sections = omission.omitted_sections;
                staged.omission_token = Some(omission.revision.to_string());
            }
        }
        // Decision baselines are keyed by session ID alone. Check their
        // workspace before stage_turn can invalidate a superseded approval.
        if self
            .decisions
            .active_snapshot(session_id)
            .is_none_or(|s| s.workspace_id != workspace.id)
        {
            return staged;
        }
        if let Some(TurnDecisionOutcome::Staged {
            packet,
            prompt_addon,
            ..
        }) = self
            .decisions
            .stage_turn(session_id, workspace, turn_number)
        {
            // A packet is approved and committed as a whole. If it carries
            // omitted text, leave it pending for the next eligible turn.
            let overlaps = staged
                .omitted_sections
                .iter()
                .any(|id| id == "extra_context")
                && packet
                    .sections
                    .iter()
                    .any(|s| s.field == "extra_context_md");
            if packet.workspace_id == workspace.id
                && matches!(&packet.consent, UpdateConsentState::Approved { approved_by, .. } if approved_by == owner)
                && !overlaps
                && !prompt_addon.trim().is_empty()
            {
                staged.prompt_prefix = Some(prompt_addon);
                staged.delivery_token = Some(packet.packet_id);
            }
        }
        staged
    }

    fn commit_turn(
        &self,
        session_id: &str,
        workspace_id: &str,
        turn_number: u64,
        delivery_token: Option<&str>,
        omission_token: Option<&str>,
    ) {
        // Both operations check the exact staged identity. An edit or a
        // replacement made while the turn was in flight belongs to a later send.
        if let Some(packet_id) = delivery_token {
            if self
                .decisions
                .active_snapshot(session_id)
                .is_some_and(|s| s.workspace_id == workspace_id)
            {
                let _ = self
                    .decisions
                    .commit_turn_delivery(session_id, packet_id, turn_number);
            }
        }
        if let Some(revision) = omission_token.and_then(|value| value.parse::<u64>().ok()) {
            let _ = self
                .omissions
                .consume_if_matching(workspace_id, session_id, revision);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace(version: i64) -> Workspace {
        Workspace {
            id: "ws".into(),
            name: "fixture".into(),
            archived: false,
            root_path: String::new(),
            settings: serde_json::json!({"context": {
                "context_version": version,
                "decisions_md": format!("Decision version {version}."),
                "memory_md": "private unrelated text",
            }}),
            created_at: chrono::Utc::now(),
        }
    }

    fn approved(ws: &Workspace) -> WorkspaceTurns {
        let hook = WorkspaceTurns::default();
        hook.decisions.record_launch("session", &workspace(1));
        let packet = hook.decisions.check_for_update("session", ws).unwrap();
        hook.decisions
            .approve_update("session", &packet.packet_id, "owner")
            .unwrap();
        hook
    }

    fn stage(hook: &WorkspaceTurns, ws: &Workspace, n: u64) -> StagedTurnContext {
        hook.stage_turn("session", ws, Some("owner"), "", "claude", n)
    }

    fn commit(hook: &WorkspaceTurns, staged: &StagedTurnContext, n: u64) {
        hook.commit_turn(
            "session",
            "ws",
            n,
            staged.delivery_token.as_deref(),
            staged.omission_token.as_deref(),
        );
    }

    #[test]
    fn failed_send_retries_then_commits_exactly_once() {
        let ws = workspace(2);
        let hook = approved(&ws);
        hook.omissions.schedule(
            "ws",
            "session",
            &["references".into(), "soul".into()],
            "owner",
        );
        let first = stage(&hook, &ws, 4);
        assert_eq!(first.omitted_sections, ["references"]);
        let prefix = first.prompt_prefix.as_deref().unwrap();
        assert!(prefix.contains("Decision version 2."));
        assert!(!prefix.contains("private unrelated text"));
        assert_eq!(hook.decisions.version_history("session").len(), 1);
        assert_eq!(stage(&hook, &ws, 4), first);
        commit(&hook, &first, 4);
        commit(&hook, &first, 4);
        let history = hook.decisions.version_history("session");
        assert_eq!(history.len(), 2);
        assert_eq!(history[1].turn_number, 4);
        assert_eq!(stage(&hook, &ws, 5), StagedTurnContext::default());
    }

    #[test]
    fn superseding_an_inflight_packet_and_omission_preserves_both_replacements() {
        let ws = workspace(2);
        let hook = approved(&ws);
        hook.omissions
            .schedule("ws", "session", &["references".into()], "owner");
        let first = stage(&hook, &ws, 1);
        hook.omissions
            .schedule("ws", "session", &["artifacts".into()], "owner");
        let latest = stage(&hook, &workspace(3), 2);
        assert!(latest.prompt_prefix.is_none());
        commit(&hook, &first, 1);
        assert_eq!(hook.decisions.version_history("session").len(), 1);
        assert_eq!(
            stage(&hook, &workspace(3), 2).omitted_sections,
            ["artifacts"]
        );
        assert_eq!(
            hook.decisions.pending_update("session").unwrap().to_version,
            3
        );
    }

    #[test]
    fn omissions_cannot_be_reintroduced_by_an_approved_packet() {
        let mut ws = workspace(2);
        ws.settings["context"]["extra_context_md"] = "omitted-note".into();
        let hook = approved(&ws);
        hook.omissions
            .schedule("ws", "session", &["extra_context".into()], "owner");
        let first = stage(&hook, &ws, 1);
        assert!(first.prompt_prefix.is_none() && first.delivery_token.is_none());
        commit(&hook, &first, 1);
        assert!(stage(&hook, &ws, 2)
            .prompt_prefix
            .unwrap()
            .contains("omitted-note"));
    }

    #[test]
    fn no_cross_owner_or_cross_workspace_delivery() {
        let ws = workspace(2);
        let hook = approved(&ws);
        hook.omissions
            .schedule("ws", "session", &["references".into()], "owner");
        for viewer in [None, Some("other")] {
            assert_eq!(
                hook.stage_turn("session", &ws, viewer, "", "claude", 1),
                StagedTurnContext::default()
            );
        }
        let mut other = workspace(3);
        other.id = "other".into();
        assert_eq!(stage(&hook, &other, 1), StagedTurnContext::default());
        let own = stage(&hook, &ws, 1);
        hook.commit_turn(
            "session",
            "other",
            1,
            own.delivery_token.as_deref(),
            own.omission_token.as_deref(),
        );
        assert_eq!(stage(&hook, &ws, 1), own);
    }
}
