//! The blueprint goes on where its plan was made, and what it and its builders
//! are told.

use super::*;

#[test]
fn a_conversation_is_compacted_by_its_role_and_the_window_of_its_model() {
    let limits = |provider: Option<&str>, model: Option<&str>| {
        let who = FlowRoleAssignment {
            provider: provider.map(Into::into),
            model: model.map(Into::into),
            ..FlowRoleAssignment::default()
        };
        let limit = |role| crate::engine::reuse::context_limit(role, &who);
        assert_eq!(limit(AgentRole::Implementer), limit(AgentRole::Fixer));
        for role in [
            AgentRole::Scanner,
            AgentRole::PlanReviewer,
            AgentRole::TaskReviewer,
            AgentRole::Conductor,
        ] {
            assert_eq!(limit(role), limit(AgentRole::Planner), "{role:?}");
        }
        (limit(AgentRole::Planner), limit(AgentRole::Implementer))
    };
    for model in [
        "claude-opus-5-6",
        "claude-opus-4-6",
        "claude-sonnet-5",
        "claude-haiku-5-5-20260901",
        "claude-sonnet-4-5[1m]",
        "opus",
        "Sonnet",
        "opus[1m]",
    ] {
        let wide = limits(Some("claude"), Some(model));
        assert_eq!(wide, (600_000, 400_000), "{model}");
        assert_eq!(limits(None, Some(model)), wide, "{model}");
    }
    for (provider, model) in [
        ("claude", Some("claude-opus-4-20250514")),
        ("claude", Some("claude-sonnet-4-5-20250929")),
        ("claude", Some("claude-haiku-4-5")),
        ("claude", Some("claude-3-5-sonnet-20241022")),
        ("claude", Some("something-else")),
        ("claude", None),
        ("codex", Some("a-model")),
        ("codex", Some("opus")),
    ] {
        let narrow = limits(Some(provider), model);
        assert_eq!(narrow, (200_000, 250_000), "{provider} {model:?}");
    }
}
