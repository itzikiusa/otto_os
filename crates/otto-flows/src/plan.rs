//! What a run will use: the flow with every setting over it resolved, once,
//! for a start, a Factory preview and a Factory item that waits.

use std::path::Path;

use otto_core::{Error, Id, Result};
use serde_json::{Map, Value};

use crate::api::Reach;
use crate::presets;
use crate::service::FlowsService;
use crate::types::*;

/// How a depth changes the numbers below it.
#[derive(Debug, Clone, Default)]
pub enum Depth {
    #[default]
    AsIs,
    /// At least these: a flow that asks for more keeps its own.
    Floor(Value),
    /// At most these. Of a list, what the flow has of it (else its first).
    Ceiling(Value),
}

impl Depth {
    /// The layer it is over `config`.
    pub fn over(&self, config: &FlowPresetConfig) -> Result<Value> {
        let (limits, raise) = match self {
            Self::AsIs => return Ok(Value::Object(Map::new())),
            Self::Floor(limits) => (limits, true),
            Self::Ceiling(limits) => (limits, false),
        };
        let below = serde_json::to_value(config)?;
        let mut patch = limits.clone();
        for (key, limit) in patch.as_object_mut().into_iter().flatten() {
            let own = &below[key.as_str()];
            if let (Some(n), Some(m)) = (limit.as_u64(), own.as_u64()) {
                *limit = Value::from(if raise { n.max(m) } else { n.min(m) });
            } else if let (Some(keep), Some(has)) = (limit.as_array(), own.as_array()) {
                let mut kept: Vec<_> = has.iter().filter(|v| keep.contains(v)).cloned().collect();
                if kept.is_empty() {
                    kept.extend(has.first().cloned());
                }
                *limit = Value::Array(if raise { has.clone() } else { kept });
            }
        }
        Ok(patch)
    }
}

/// Settings laid over a flow, in this order; the later one wins, key by key.
/// Each is a partial [`FlowPresetConfig`] object (`{}` = nothing).
#[derive(Debug, Clone)]
pub struct Layers {
    /// The workspace's default models and budgets.
    pub workspace: Value,
    pub depth: Depth,
    /// The workspace's cap on agents at once: lowers the flow's and the
    /// depth's number, never one the item sets itself.
    pub max_parallel_agents: Option<usize>,
    pub autonomy: Value,
    /// The item's lead (provider and model).
    pub lead: Value,
    /// What the item itself sets; an unknown key is refused.
    pub item: Value,
    /// An agent wrote `item`: the workspace's cap on agents and its budgets
    /// hold over it too, so it can only ask for less.
    pub capped: bool,
}

impl Default for Layers {
    fn default() -> Self {
        let none = || Value::Object(Map::new());
        Self {
            workspace: none(),
            depth: Depth::AsIs,
            max_parallel_agents: None,
            autonomy: none(),
            lead: none(),
            item: none(),
            capped: false,
        }
    }
}

/// The workspace's limits over what an agent asked for: a larger number, and
/// "no limit" (0 or none), become the workspace's own.
fn cap(config: &mut FlowPresetConfig, layers: &Layers) {
    if let Some(cap) = layers.max_parallel_agents {
        config.max_parallel_agents = config.max_parallel_agents.min(cap.max(1));
    }
    for (key, own) in [
        ("run_budget_secs", &mut config.run_budget_secs),
        ("run_budget_tokens", &mut config.run_budget_tokens),
    ] {
        let limit = layers.workspace.get(key).and_then(Value::as_u64);
        if let Some(limit) = limit.filter(|n| *n > 0)
            && own.is_none_or(|n| n == 0 || n > limit)
        {
            *own = Some(limit);
        }
    }
}

/// How a start's settings lie over its flow.
#[derive(Debug, Clone)]
pub enum Settings {
    /// The start route's one `config_override`.
    Override(Option<Value>),
    Layers(Box<Layers>),
}

/// `flow` with `layers` over it, checked like a saved flow.
pub fn fold(flow: &FlowPresetConfig, layers: &Layers) -> Result<FlowPresetConfig> {
    let base = presets::apply_override(flow, None)?;
    let mut config = presets::apply_layer(&base, &layers.workspace)?;
    config = presets::apply_layer(&config, &layers.depth.over(&config)?)?;
    if let Some(cap) = layers.max_parallel_agents {
        config.max_parallel_agents = config.max_parallel_agents.min(cap.max(1));
    }
    config = presets::apply_layer(&config, &layers.autonomy)?;
    config = presets::apply_layer(&config, &layers.lead)?;
    config = presets::apply_layer(&config, &layers.item)?;
    if let Some(key) = presets::unknown_key(&layers.item, &config)? {
        return Err(Error::Invalid(format!("unknown flow setting `{key}`")));
    }
    if layers.capped {
        cap(&mut config, layers);
    }
    presets::validate(&config)?;
    Ok(config)
}

/// The flow and the settings a run of it gets, before its models are looked
/// up. Every start and every preview goes through here.
pub(crate) async fn resolve(
    service: &FlowsService,
    workspace: &Id,
    flow: &str,
    settings: Settings,
    person: bool,
    reach: &Reach<'_>,
) -> Result<(FlowPreset, FlowPresetConfig)> {
    let preset = presets::resolve(&service.store, Some(workspace), flow).await?;
    let mut config = match settings {
        Settings::Override(patch) => presets::apply_override(&preset.config, patch)?,
        Settings::Layers(layers) => fold(&preset.config, &layers)?,
    };
    if preset.id == "pr-review-readonly" {
        config.read_only = true;
    }
    crate::security::admit(service, workspace, &preset.id, &mut config, person, reach).await?;
    Ok((preset, config))
}

/// A Moonshot measures one repository: refuse a folder that holds several.
pub(crate) async fn measurable(
    service: &FlowsService,
    cwd: &Path,
    config: &FlowPresetConfig,
) -> Result<()> {
    if (config.keep_only_measured_wins || config.explore_on_miss)
        && crate::token_opt::git_root(cwd).await?.is_none()
    {
        let roots = crate::token_opt::nested_roots(cwd, &service.worktrees).await?;
        if !roots.is_empty() {
            return Err(Error::Invalid(format!(
                "a Moonshot measures one repository; start it inside one of: {}",
                roots.join(", ")
            )));
        }
    }
    Ok(())
}

/// Every model pick a run looks up before it starts. An empty verifier,
/// scanner or collector takes another role's, so it is left out; an explicit
/// one goes through the same provider and catalog checks as every role.
pub(crate) fn picks(config: &mut FlowPresetConfig) -> Vec<&mut FlowRoleAssignment> {
    let roles = &mut config.roles;
    let inheriting = [
        &mut roles.verifier,
        &mut roles.scanner,
        &mut roles.collector,
    ]
    .into_iter()
    .filter(|role| **role != FlowRoleAssignment::default());
    [
        &mut roles.planner,
        &mut roles.plan_reviewer,
        &mut roles.implementer,
        &mut roles.task_reviewer,
        &mut roles.lens_reviewer,
        &mut roles.skeptic,
        &mut roles.fixer,
        &mut roles.summarizer,
    ]
    .into_iter()
    .chain(inheriting)
    .chain(&mut config.extra_planners)
    .collect()
}

/// Refuse an account in `config` that `owner` may not run under.
pub(crate) async fn check_accounts(
    service: &FlowsService,
    owner: &Id,
    config: &mut FlowPresetConfig,
) -> Result<()> {
    for role in picks(config) {
        service.executor.check_account(owner, role).await?;
    }
    Ok(())
}

/// The lighter model that collects facts when nobody picked one: the one of
/// `planner`'s provider, when it has one that a run may use.
pub(crate) async fn collector(
    service: &FlowsService,
    workspace: &str,
    planner: &FlowRoleAssignment,
) -> Option<FlowRoleAssignment> {
    let planner = service.executor.resolve(workspace, planner).await.ok()?;
    let light = FlowRoleAssignment {
        model: Some(
            service
                .executor
                .lighter(planner.provider.as_deref()?)
                .await?,
        ),
        provider: planner.provider,
        effort: None,
        account_id: planner.account_id,
    };
    service.executor.resolve(workspace, &light).await.ok()
}

/// The roles that work in a step, as the settings name them.
pub fn step_roles(step: &FlowStepSpec) -> &'static [&'static str] {
    use StepKind::*;
    match step.kind {
        Scan if step.key == crate::engine::FACTS_STEP => &["collector"],
        Scan => &["scanner"],
        Plan | TaskList => &["planner"],
        PlanReview => &["plan_reviewer"],
        Implement => &["implementer", "fixer"],
        VerifyGate => &["verifier"],
        TaskReview => &["task_reviewer"],
        Summary | FinalSummary => &["summarizer"],
        FullReview => &["lens_reviewer", "skeptic"],
        VerifyFindings => &["skeptic"],
        FixLoop => &["fixer", "lens_reviewer", "skeptic"],
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn flow() -> FlowPresetConfig {
        let mut config = presets::builtins()
            .into_iter()
            .find(|p| p.id == "feature-implementation")
            .unwrap()
            .config;
        config.max_parallel_agents = 6;
        config.max_worktrees = 6;
        config.review_fix_iterations = 5;
        config.roles.planner.provider = Some("flow".into());
        config.roles.fixer.provider = Some("flow".into());
        config
    }

    #[test]
    fn each_layer_wins_over_the_ones_below_it() {
        let role = |p: &str| json!({"roles": {"planner": {"provider": p}}});
        let mut layers = Layers::default();
        let planner = |layers: &Layers| fold(&flow(), layers).unwrap().roles.planner.provider;
        assert_eq!(planner(&layers).as_deref(), Some("flow"));
        layers.workspace = json!({"roles": {"planner": {"provider": "workspace"}},
            "run_budget_secs": 60, "review_fix_iterations": 1, "pause_after_planning": true});
        assert_eq!(planner(&layers).as_deref(), Some("workspace"));
        layers.depth =
            Depth::Floor(json!({"review_fix_iterations": 3, "pause_after_planning": false}));
        assert_eq!(fold(&flow(), &layers).unwrap().review_fix_iterations, 3);
        layers.autonomy = json!({"pause_after_planning": true, "delegate_questions_to_ai": true});
        let config = fold(&flow(), &layers).unwrap();
        assert!(config.pause_after_planning && config.delegate_questions_to_ai);
        layers.lead = role("lead");
        assert_eq!(planner(&layers).as_deref(), Some("lead"));
        layers.item = json!({"roles": {"planner": {"provider": "item"}},
            "review_fix_iterations": 9, "delegate_questions_to_ai": false});
        let config = fold(&flow(), &layers).unwrap();
        assert_eq!(config.roles.planner.provider.as_deref(), Some("item"));
        assert_eq!(config.review_fix_iterations, 9);
        assert!(!config.delegate_questions_to_ai);
        // What no layer names stays the flow's own.
        assert_eq!(config.roles.fixer.provider.as_deref(), Some("flow"));
        assert_eq!(config.run_budget_secs, Some(60));
    }

    #[test]
    fn a_floor_never_lowers_and_a_ceiling_never_raises() {
        let numbers = |depth: Depth| {
            let layers = Layers {
                depth,
                ..Layers::default()
            };
            let c = fold(&flow(), &layers).unwrap();
            (c.max_parallel_agents, c.verify_fix_rounds, c.review_lenses)
        };
        let own = flow().review_lenses;
        let want = json!({"max_parallel_agents": 4, "verify_fix_rounds": 4});
        // The flow asks for 6 agents and 3 rounds.
        assert_eq!(numbers(Depth::Floor(want.clone())), (6, 4, own.clone()));
        assert_eq!(numbers(Depth::Ceiling(want)), (4, 3, own.clone()));
        let one = |lens: &str| Depth::Ceiling(json!({"review_lenses": [lens]}));
        assert_eq!(numbers(one("correctness")).2, ["correctness"]);
        // A lens the flow does not have is not added.
        assert_eq!(numbers(one("nobody")).2, own[..1]);
    }

    #[test]
    fn another_model_without_an_effort_drops_the_old_models_effort() {
        let mut flow = flow();
        flow.roles.fixer = FlowRoleAssignment {
            provider: Some("claude".into()),
            model: Some("opus".into()),
            effort: Some("max".into()),
            account_id: None,
        };
        let fixer = |pick: Value| {
            let layers = Layers {
                workspace: json!({"roles": {"fixer": pick}}),
                ..Layers::default()
            };
            let fixer = fold(&flow, &layers).unwrap().roles.fixer;
            (fixer.model.unwrap_or_default(), fixer.effort)
        };
        let haiku = json!({"provider": "claude", "model": "haiku"});
        assert_eq!(fixer(haiku), ("haiku".into(), None));
        assert_eq!(fixer(json!({"model": "haiku"})), ("haiku".into(), None));
        let named = json!({"model": "haiku", "effort": "low"});
        assert_eq!(fixer(named), ("haiku".into(), Some("low".into())));
        let same = json!({"provider": "claude", "model": "opus"});
        assert_eq!(fixer(same), ("opus".into(), Some("max".into())));
    }

    #[test]
    fn the_workspace_cap_lowers_the_flow_and_the_depth_but_not_the_item() {
        let mut layers = Layers {
            max_parallel_agents: Some(2),
            ..Layers::default()
        };
        assert_eq!(fold(&flow(), &layers).unwrap().max_parallel_agents, 2);
        layers.depth = Depth::Floor(json!({"max_parallel_agents": 4}));
        assert_eq!(fold(&flow(), &layers).unwrap().max_parallel_agents, 2);
        layers.depth = Depth::Ceiling(json!({"max_parallel_agents": 1}));
        assert_eq!(fold(&flow(), &layers).unwrap().max_parallel_agents, 1);
        layers.item = json!({"max_parallel_agents": 5});
        assert_eq!(fold(&flow(), &layers).unwrap().max_parallel_agents, 5);
    }

    #[test]
    fn an_agents_item_only_asks_for_less_than_the_workspace() {
        let run = |workspace: Value, item: Value| {
            let layers = Layers {
                workspace,
                max_parallel_agents: Some(2),
                item,
                capped: true,
                ..Layers::default()
            };
            let c = fold(&flow(), &layers).unwrap();
            (
                c.max_parallel_agents,
                c.run_budget_secs,
                c.run_budget_tokens,
            )
        };
        let limits = json!({"run_budget_secs": 600, "run_budget_tokens": 1000});
        let more =
            json!({"max_parallel_agents": 9, "run_budget_secs": 601, "run_budget_tokens": 0});
        assert_eq!(run(limits.clone(), more), (2, Some(600), Some(1000)));
        let none = json!({"run_budget_secs": null, "run_budget_tokens": null});
        assert_eq!(run(limits.clone(), none), (2, Some(600), Some(1000)));
        let less =
            json!({"max_parallel_agents": 1, "run_budget_secs": 60, "run_budget_tokens": 10});
        assert_eq!(run(limits, less), (1, Some(60), Some(10)));
        // A workspace that says "no limit" sets none.
        let open = json!({"run_budget_secs": 0});
        let asked = json!({"run_budget_secs": 900, "run_budget_tokens": 7});
        assert_eq!(run(open, asked), (2, Some(900), Some(7)));
    }

    #[test]
    fn an_items_settings_are_checked_like_a_saved_flow() {
        let bad = |item: Value| {
            let layers = Layers {
                item,
                ..Layers::default()
            };
            match fold(&flow(), &layers) {
                Err(Error::Invalid(message)) => message,
                other => panic!("expected a 400, got {other:?}"),
            }
        };
        assert!(bad(json!({"max_paralel_agents": 2})).contains("max_paralel_agents"));
        assert!(bad(json!({"roles": {"boss": {"provider": "claude"}}})).contains("roles.boss"));
        bad(json!({"max_parallel_agents": 0}));
        bad(json!({"max_parallel_agents": "many"}));
        bad(json!({"steps": []}));
        bad(json!([1]));
    }
}
