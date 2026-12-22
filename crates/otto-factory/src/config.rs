//! What an item and its workspace set over the flow behind it, one layer per
//! source. otto-flows' `plan` folds the layers, for a preview and for a start
//! alike.

use otto_flows::plan::Layers;
use serde_json::{Value, json};

use crate::types::{FactoryAutonomy, FactoryDepth, FactoryKind, FactorySettings};

/// Otto's own flow for an item of `kind`.
pub fn preset_for(kind: FactoryKind) -> &'static str {
    match kind {
        FactoryKind::Bug => "bug-hunt-fix",
        FactoryKind::Performance => "performance-optimization",
        // A chore is a small feature-shaped change; the refactor preset's
        // Record step would replay behaviour a chore rarely needs.
        FactoryKind::Feature | FactoryKind::Chore => "feature-implementation",
    }
}

/// What a depth sets over the flow.
///
/// * `quick`: no review-fix rounds, one agent and one worktree, the
///   correctness lens only, two verify-fix rounds.
/// * `standard`: the flow as it is.
/// * `deep`: three review-fix rounds, four verify-fix rounds, up to four
///   agents, two discovery passes.
pub fn depth_patch(depth: FactoryDepth) -> Value {
    match depth {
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
    }
}

/// `ask_every_gate` pauses after planning for the person's approval;
/// `hands_off` lets the lead answer its own questions. Neither opens a pull
/// request (Factory never does by itself in slice 1).
pub fn autonomy_patch(autonomy: FactoryAutonomy) -> Value {
    json!({
        "pause_after_planning": autonomy == FactoryAutonomy::AskEveryGate,
        "delegate_questions_to_ai": autonomy == FactoryAutonomy::HandsOff,
    })
}

/// The lead the item names: the planner role runs the conductor, the planner
/// and the scanner. A provider without a model means its own default model.
pub fn lead_patch(provider: Option<&str>, model: Option<&str>) -> Value {
    let clean = |v: Option<&str>| {
        v.map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string)
    };
    match (clean(provider), clean(model)) {
        (None, None) => json!({}),
        (Some(provider), model) => {
            json!({"roles": {"planner": {"provider": provider, "model": model}}})
        }
        (None, Some(model)) => json!({"roles": {"planner": {"model": model}}}),
    }
}

/// What the workspace's settings put over every flow.
pub fn workspace_patch(settings: &FactorySettings) -> Value {
    let mut patch = json!({});
    let roles: serde_json::Map<_, _> = (settings.roles.iter())
        .filter_map(|(role, pick)| {
            // Only what is picked: the rest stays the flow's.
            let pick = pick.as_ref()?;
            let set: serde_json::Map<_, _> = [
                ("provider", &pick.provider),
                ("model", &pick.model),
                ("effort", &pick.effort),
            ]
            .into_iter()
            .filter_map(|(key, v)| Some((key.to_string(), json!(v.as_ref()?))))
            .collect();
            (!set.is_empty()).then(|| (role.clone(), Value::Object(set)))
        })
        .collect();
    if !roles.is_empty() {
        patch["roles"] = Value::Object(roles);
    }
    if let Some(secs) = settings.run_budget_secs {
        patch["run_budget_secs"] = json!(secs);
    }
    if let Some(tokens) = settings.run_budget_tokens {
        patch["run_budget_tokens"] = json!(tokens);
    }
    patch
}

/// What an item sets, whether it is stored or still being described.
#[derive(Debug, Clone)]
pub struct Choices {
    pub kind: FactoryKind,
    pub depth: FactoryDepth,
    pub autonomy: FactoryAutonomy,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub flow_id: Option<String>,
    pub config: Option<Value>,
}

impl Choices {
    /// Everything over the flow, in the order it applies.
    pub fn layers(&self, settings: &FactorySettings) -> Layers {
        Layers {
            workspace: workspace_patch(settings),
            depth: depth_patch(self.depth),
            max_parallel_agents: settings.max_parallel_agents,
            autonomy: autonomy_patch(self.autonomy),
            lead: lead_patch(self.provider.as_deref(), self.model.as_deref()),
            item: self.config.clone().unwrap_or_else(|| json!({})),
        }
    }

    /// The settings the item itself set.
    pub fn changes(&self) -> Vec<String> {
        (self.config.as_ref().and_then(Value::as_object))
            .map(|config| config.keys().cloned().collect())
            .unwrap_or_default()
    }
}

/// The workspace's own flow for `kind`, if it chose one.
pub fn flow_for(settings: &FactorySettings, kind: FactoryKind) -> Option<&str> {
    let by = &settings.flow_by_kind;
    match kind {
        FactoryKind::Feature => &by.feature,
        FactoryKind::Bug => &by.bug,
        FactoryKind::Performance => &by.performance,
        FactoryKind::Chore => &by.chore,
    }
    .as_deref()
}

#[cfg(test)]
mod tests {
    use otto_flows::types::FlowRoleAssignment;

    use super::*;

    #[test]
    fn depth_sets_the_team_and_the_review_rounds() {
        let quick = depth_patch(FactoryDepth::Quick);
        assert_eq!(quick["review_fix_iterations"], 0);
        assert_eq!(quick["max_parallel_agents"], 1);
        assert_eq!(quick["review_lenses"], json!(["correctness"]));
        assert_eq!(
            depth_patch(FactoryDepth::Standard),
            json!({}),
            "the flow's own"
        );
        let deep = depth_patch(FactoryDepth::Deep);
        assert_eq!(deep["review_fix_iterations"], 3);
        assert_eq!(deep["max_parallel_agents"], 4);
    }

    #[test]
    fn autonomy_maps_to_the_plan_pause_and_delegated_questions() {
        let every = autonomy_patch(FactoryAutonomy::AskEveryGate);
        assert_eq!(every["pause_after_planning"], true);
        assert_eq!(every["delegate_questions_to_ai"], false);
        let hands = autonomy_patch(FactoryAutonomy::HandsOff);
        assert_eq!(hands["pause_after_planning"], false);
        assert_eq!(hands["delegate_questions_to_ai"], true);
    }

    #[test]
    fn a_lead_sets_the_planner_role_and_the_kind_picks_the_flow() {
        assert_eq!(
            lead_patch(Some("claude"), Some(" ")),
            json!({"roles": {"planner": {"provider": "claude", "model": null}}})
        );
        assert_eq!(
            lead_patch(None, Some("opus")),
            json!({"roles": {"planner": {"model": "opus"}}})
        );
        assert_eq!(lead_patch(None, None), json!({}));
        assert_eq!(preset_for(FactoryKind::Bug), "bug-hunt-fix");
        assert_eq!(
            preset_for(FactoryKind::Performance),
            "performance-optimization"
        );
        assert_eq!(preset_for(FactoryKind::Chore), "feature-implementation");
    }

    #[test]
    fn the_workspace_sets_only_what_it_names() {
        let mut settings = FactorySettings::default();
        assert_eq!(workspace_patch(&settings), json!({}));
        settings.roles.insert("fixer".into(), None);
        settings.roles.insert(
            "implementer".into(),
            Some(FlowRoleAssignment {
                provider: Some("codex".into()),
                ..FlowRoleAssignment::default()
            }),
        );
        settings.run_budget_secs = Some(0);
        assert_eq!(
            workspace_patch(&settings),
            json!({"roles": {"implementer": {"provider": "codex"}}, "run_budget_secs": 0})
        );
        assert_eq!(flow_for(&settings, FactoryKind::Bug), None);
        settings.flow_by_kind.bug = Some("mine".into());
        assert_eq!(flow_for(&settings, FactoryKind::Bug), Some("mine"));
    }
}
