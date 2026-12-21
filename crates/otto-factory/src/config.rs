//! How an item's kind, depth and autonomy become the flow run behind it: the
//! built-in preset and the `config_override` merged over it.

use serde_json::{Value, json};

use crate::types::{FactoryAutonomy, FactoryDepth, FactoryKind};

/// The built-in otto-flows preset an item of `kind` runs.
pub fn preset_for(kind: FactoryKind) -> &'static str {
    match kind {
        FactoryKind::Bug => "bug-hunt-fix",
        FactoryKind::Performance => "performance-optimization",
        // A chore is a small feature-shaped change; the refactor preset's
        // Record step would replay behaviour a chore rarely needs.
        FactoryKind::Feature | FactoryKind::Chore => "feature-implementation",
    }
}

/// The preset settings an item's depth and autonomy override.
///
/// * `quick`: no review-fix rounds, one agent and one worktree, the
///   correctness lens only, two verify-fix rounds.
/// * `standard`: the preset as it is.
/// * `deep`: three review-fix rounds, four verify-fix rounds, up to four
///   agents, two discovery passes.
///
/// Autonomy: `ask_every_gate` pauses after planning for the person's
/// approval; `hands_off` lets the lead answer its own questions. Neither
/// opens a pull request (Factory never does by itself in slice 1).
pub fn config_override(
    depth: FactoryDepth,
    autonomy: FactoryAutonomy,
    provider: Option<&str>,
    model: Option<&str>,
) -> Value {
    let mut config = match depth {
        FactoryDepth::Quick => json!({
            "review_fix_iterations": 0,
            "verify_fix_rounds": 2,
            "max_parallel_agents": 1,
            "max_worktrees": 1,
            "review_lenses": ["correctness"],
        }),
        FactoryDepth::Standard => json!({}),
        FactoryDepth::Deep => json!({
            "review_fix_iterations": 3,
            "verify_fix_rounds": 4,
            "max_parallel_agents": 4,
            "max_worktrees": 4,
            "discovery_passes": 2,
        }),
    };
    config["pause_after_planning"] = json!(autonomy == FactoryAutonomy::AskEveryGate);
    config["delegate_questions_to_ai"] = json!(autonomy == FactoryAutonomy::HandsOff);
    let clean = |v: Option<&str>| {
        v.map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string)
    };
    let (provider, model) = (clean(provider), clean(model));
    if provider.is_some() || model.is_some() {
        // The lead: the planner role runs the conductor, planner and scanner.
        config["roles"] = json!({"planner": {"provider": provider, "model": model}});
    }
    config
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn depth_sets_the_team_and_the_review_rounds() {
        let quick = config_override(
            FactoryDepth::Quick,
            FactoryAutonomy::AskBeforeShip,
            None,
            None,
        );
        assert_eq!(quick["review_fix_iterations"], 0);
        assert_eq!(quick["max_parallel_agents"], 1);
        assert_eq!(quick["review_lenses"], json!(["correctness"]));
        assert_eq!(quick["pause_after_planning"], false);
        let standard = config_override(
            FactoryDepth::Standard,
            FactoryAutonomy::AskBeforeShip,
            None,
            None,
        );
        assert!(
            standard.get("review_fix_iterations").is_none(),
            "the preset's own"
        );
        let deep = config_override(
            FactoryDepth::Deep,
            FactoryAutonomy::AskBeforeShip,
            None,
            None,
        );
        assert_eq!(deep["review_fix_iterations"], 3);
        assert_eq!(deep["max_parallel_agents"], 4);
        assert!(deep.get("roles").is_none());
    }

    #[test]
    fn autonomy_maps_to_the_plan_pause_and_delegated_questions() {
        let every = config_override(
            FactoryDepth::Quick,
            FactoryAutonomy::AskEveryGate,
            None,
            None,
        );
        assert_eq!(every["pause_after_planning"], true);
        assert_eq!(every["delegate_questions_to_ai"], false);
        let hands = config_override(FactoryDepth::Deep, FactoryAutonomy::HandsOff, None, None);
        assert_eq!(hands["pause_after_planning"], false);
        assert_eq!(hands["delegate_questions_to_ai"], true);
    }

    #[test]
    fn a_lead_override_sets_the_planner_role_and_kind_picks_the_preset() {
        let c = config_override(
            FactoryDepth::Standard,
            FactoryAutonomy::AskBeforeShip,
            Some("claude"),
            Some(" "),
        );
        assert_eq!(
            c["roles"]["planner"],
            json!({"provider": "claude", "model": null})
        );
        assert_eq!(preset_for(FactoryKind::Bug), "bug-hunt-fix");
        assert_eq!(
            preset_for(FactoryKind::Performance),
            "performance-optimization"
        );
        assert_eq!(preset_for(FactoryKind::Chore), "feature-implementation");
    }
}
