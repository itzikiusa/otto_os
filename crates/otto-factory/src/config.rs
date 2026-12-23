//! What an item and its workspace set over the flow behind it, one layer per
//! source. otto-flows' `plan` folds the layers, for a preview and for a start
//! alike.

use otto_flows::plan::{Depth, Layers};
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

/// What a depth sets over the flow. Quick only lowers and Deep only raises: a
/// flow that asks for less, or for more, keeps its own number. Each also is
/// the run's engine depth, which fills every budget nobody named (a named one
/// stands) and gives Quick its shape: one planner, no plan reviewers.
///
/// * `quick`: at most no review-fix rounds, one agent and one worktree, two
///   verify-fix rounds, and the correctness lens only (the flow's first lens
///   when it has no such one).
/// * `standard`: the flow as it is.
/// * `deep`: at least three review-fix rounds, four verify-fix rounds, four
///   agents and worktrees, two discovery passes.
pub fn depth_patch(depth: FactoryDepth) -> Depth {
    match depth {
        FactoryDepth::Quick => Depth::Ceiling(json!({
            "depth": "quick",
            "review_fix_iterations": 0,
            "verify_fix_rounds": 2,
            "max_parallel_agents": 1,
            "max_worktrees": 1,
            "review_lenses": ["correctness"],
        })),
        FactoryDepth::Standard => Depth::Floor(json!({"depth": "standard"})),
        FactoryDepth::Deep => Depth::Floor(json!({
            "depth": "deep",
            "review_fix_iterations": 3,
            "verify_fix_rounds": 4,
            "max_parallel_agents": 4,
            "max_worktrees": 4,
            "discovery_passes": 2,
        })),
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
    /// An agent wrote `config`, or the item starts for one: the workspace's
    /// limits hold over it.
    pub by_agent: bool,
}

impl Choices {
    /// Everything over the flow, in the order it applies.
    pub fn layers(&self, settings: &FactorySettings) -> Layers {
        // Otto runs an item's command checks itself: what a pull request says
        // passed is what Otto saw. An item that sets it to false keeps that.
        let mut workspace = workspace_patch(settings);
        workspace["checks_run_by_daemon"] = json!(true);
        // The person picks one repository; the plan finds the others.
        workspace["planner_picks_repos"] = json!(true);
        Layers {
            workspace,
            depth: depth_patch(self.depth),
            max_parallel_agents: settings.max_parallel_agents,
            autonomy: autonomy_patch(self.autonomy),
            lead: lead_patch(self.provider.as_deref(), self.model.as_deref()),
            item: self.config.clone().unwrap_or_else(|| json!({})),
            capped: self.by_agent,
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
    fn otto_runs_an_items_commands_and_its_plan_finds_repositories_unless_the_item_says_no() {
        let flow = (otto_flows::presets::builtins().into_iter())
            .find(|p| p.id == preset_for(FactoryKind::Feature))
            .unwrap()
            .config;
        let runs = |config: Option<Value>| {
            let choices = Choices {
                kind: FactoryKind::Feature,
                depth: FactoryDepth::Quick,
                autonomy: FactoryAutonomy::AskEveryGate,
                provider: None,
                model: None,
                flow_id: None,
                config,
                by_agent: false,
            };
            let layers = choices.layers(&FactorySettings::default());
            let config = otto_flows::plan::fold(&flow, &layers).unwrap();
            (config.checks_run_by_daemon, config.planner_picks_repos)
        };
        assert!(!flow.planner_picks_repos, "off outside the Factory");
        assert_eq!(runs(None), (true, true));
        let no = |key: &str| runs(Some(json!({ key: false })));
        assert_eq!(no("checks_run_by_daemon"), (false, true));
        assert_eq!(no("planner_picks_repos"), (true, false));
    }

    #[test]
    fn quick_only_lowers_and_deep_only_raises() {
        // (agents, worktrees, review-fix, verify-fix, discovery, lenses)
        let run = |own: &Value, depth| {
            let flow = otto_flows::types::FlowPresetConfig {
                max_parallel_agents: own[0].as_u64().unwrap() as usize,
                max_worktrees: own[1].as_u64().unwrap() as usize,
                review_fix_iterations: own[2].as_u64().unwrap() as u32,
                verify_fix_rounds: own[3].as_u64().unwrap() as u32,
                discovery_passes: own[4].as_u64().unwrap() as u32,
                review_lenses: serde_json::from_value(own[5].clone()).unwrap(),
                ..Default::default()
            };
            let patch = depth_patch(depth).over(&flow).unwrap();
            let at = |key: &str, n: usize| patch.get(key).unwrap_or(&own[n]).clone();
            json!([
                at("max_parallel_agents", 0),
                at("max_worktrees", 1),
                at("review_fix_iterations", 2),
                at("verify_fix_rounds", 3),
                at("discovery_passes", 4),
                at("review_lenses", 5)
            ])
        };
        let usual = json!([3, 3, 2, 3, 1, ["security", "correctness"]]);
        let small = json!([1, 1, 0, 1, 1, ["security"]]);
        let big = json!([8, 8, 6, 6, 3, ["correctness"]]);
        use FactoryDepth::*;
        for (own, quick, deep) in [
            (
                &usual,
                json!([1, 1, 0, 2, 1, ["correctness"]]),
                json!([4, 4, 3, 4, 2, ["security", "correctness"]]),
            ),
            (&small, small.clone(), json!([4, 4, 3, 4, 2, ["security"]])),
            (&big, json!([1, 1, 0, 2, 3, ["correctness"]]), big.clone()),
        ] {
            assert_eq!(run(own, Quick), quick);
            assert_eq!(&run(own, Standard), own, "the flow's own");
            assert_eq!(run(own, Deep), deep);
        }
    }

    #[test]
    fn a_depth_fills_the_budgets_nobody_named() {
        use otto_flows::factory_hooks::budgets;
        let flow = (otto_flows::presets::builtins().into_iter())
            .find(|p| p.id == "feature-implementation")
            .unwrap()
            .config;
        let run = |depth, settings: &FactorySettings, config: Value| {
            let choices = Choices {
                kind: FactoryKind::Feature,
                depth,
                autonomy: FactoryAutonomy::AskBeforeShip,
                provider: None,
                model: None,
                flow_id: None,
                config: Some(config),
                by_agent: false,
            };
            budgets(&otto_flows::plan::fold(&flow, &choices.layers(settings)).unwrap())
        };
        let none = FactorySettings::default();
        let capped = FactorySettings {
            run_budget_secs: Some(7200),
            ..FactorySettings::default()
        };
        for (depth, secs, tokens) in [
            (FactoryDepth::Quick, 3600, 5_000_000),
            (FactoryDepth::Standard, 10_800, 20_000_000),
            (FactoryDepth::Deep, 28_800, 60_000_000),
        ] {
            assert_eq!(run(depth, &none, json!({})), (Some(secs), Some(tokens)));
            // A limit somebody set is neither raised nor lowered.
            assert_eq!(run(depth, &capped, json!({})), (Some(7200), Some(tokens)));
            let own = json!({"run_budget_tokens": 9_000_000});
            assert_eq!(run(depth, &none, own), (Some(secs), Some(9_000_000)));
        }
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
