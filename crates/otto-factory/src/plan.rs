//! What an item runs with: its flow and settings resolved (the start's own
//! path, `otto_flows::plan`), and the preview "How it will run" reads.

use otto_core::{Error, Id, Result};
use otto_flows::factory_hooks::{self as hooks, StartBy};
use otto_flows::types::*;

use crate::config::{Choices, flow_for, preset_for};
use crate::place::{Asker, Place};
use crate::queue::links_of;
use crate::service::Factory;
use crate::store::{ItemRow, StartAs};
use crate::types::*;

/// The roles a flow's settings name, as people read them.
pub(crate) const ROLES: [(&str, &str); 11] = [
    ("planner", "Lead and planner"),
    ("collector", "Fact collector"),
    ("scanner", "Scanner"),
    ("plan_reviewer", "Plan reviewer"),
    ("implementer", "Builder"),
    ("task_reviewer", "Task reviewer"),
    ("lens_reviewer", "Reviewer"),
    ("skeptic", "Skeptic"),
    ("fixer", "Fixer"),
    ("verifier", "Verifier"),
    ("summarizer", "Summarizer"),
];

pub(crate) fn assigned<'a>(roles: &'a FlowRoles, role: &str) -> &'a FlowRoleAssignment {
    match role {
        "plan_reviewer" => &roles.plan_reviewer,
        "implementer" => &roles.implementer,
        "task_reviewer" => &roles.task_reviewer,
        "lens_reviewer" => &roles.lens_reviewer,
        "skeptic" => &roles.skeptic,
        "fixer" => &roles.fixer,
        "verifier" => &roles.verifier,
        "scanner" => &roles.scanner,
        "collector" => &roles.collector,
        "summarizer" => &roles.summarizer,
        _ => &roles.planner,
    }
}

/// The role whose pick `role` runs with in `roles`: its own, or the one an
/// empty pick takes.
fn taken<'a>(roles: &FlowRoles, role: &'a str) -> &'a str {
    if assigned(roles, role) != &FlowRoleAssignment::default() {
        return role;
    }
    match role {
        "verifier" => "skeptic",
        "scanner" | "collector" => "planner",
        role => role,
    }
}

pub(crate) fn flow_ref(flow: &FlowPreset) -> FlowRef {
    FlowRef {
        id: flow.id.clone(),
        name: flow.name.clone(),
        icon: flow.icon.clone(),
        builtin: flow.builtin,
        missing: false,
    }
}

/// What a stored item sets.
pub(crate) fn choices_of(item: &ItemRow) -> Choices {
    Choices {
        kind: item.kind,
        depth: item.depth,
        autonomy: item.autonomy,
        provider: item.provider.clone(),
        model: item.model.clone(),
        flow_id: item.flow_id.clone(),
        config: item.config.clone(),
        by_agent: item.extras.agent_config || !item.starts_for().human,
    }
}

/// Which source a role's pick comes from; the later layer wins.
fn source_of(
    role: &str,
    choices: &Choices,
    settings: &FactorySettings,
    flow: &FlowRoles,
) -> ValueSource {
    let layers = choices.layers(settings);
    let names = |patch: &serde_json::Value| {
        (patch["roles"][role].as_object()).is_some_and(|pick| pick.values().any(|v| !v.is_null()))
    };
    if names(&layers.item) || names(&layers.lead) {
        ValueSource::Item
    } else if names(&layers.workspace) {
        ValueSource::Workspace
    } else if *assigned(flow, role) != FlowRoleAssignment::default() {
        ValueSource::Flow
    } else {
        ValueSource::Default
    }
}

impl Factory {
    /// What `role` runs with, and whether that is the lighter model an empty
    /// collector takes.
    pub(crate) async fn role_pick(
        &self,
        wid: &Id,
        roles: &FlowRoles,
        role: &str,
    ) -> (hooks::Pick, bool) {
        let from = taken(roles, role);
        let light = if role == "collector" && from != role {
            hooks::light_collector(self.flows(), wid, roles).await
        } else {
            None
        };
        let asked = light.as_ref().unwrap_or(assigned(roles, from));
        let pick = hooks::pick(self.flows(), wid, asked).await;
        (pick, light.is_some())
    }

    /// The flow the item runs: its own pick, the workspace's for its kind,
    /// else Otto's; with a warning when the workspace's was deleted.
    pub(crate) async fn flow_of(
        &self,
        wid: &Id,
        settings: &FactorySettings,
        choices: &Choices,
    ) -> Result<(FlowPreset, Option<String>)> {
        let flows = self.flows();
        if let Some(id) = &choices.flow_id {
            return match hooks::flow(flows, wid, id).await {
                Err(Error::NotFound(_)) => Err(Error::Conflict(
                    "the flow picked for this item was deleted; pick another".into(),
                )),
                flow => Ok((flow?, None)),
            };
        }
        let otto = preset_for(choices.kind);
        let Some(id) = flow_for(settings, choices.kind) else {
            return Ok((hooks::flow(flows, wid, otto).await?, None));
        };
        match hooks::flow(flows, wid, id).await {
            Err(Error::NotFound(_)) => {
                let flow = hooks::flow(flows, wid, otto).await?;
                let warning = format!(
                    "The workspace's flow for {} items was deleted; {} runs instead",
                    choices.kind.as_str(),
                    flow.name
                );
                Ok((flow, Some(warning)))
            }
            flow => Ok((flow?, None)),
        }
    }

    /// The flow and settings a start would run now.
    pub(crate) async fn effective(
        &self,
        wid: &Id,
        settings: &FactorySettings,
        choices: &Choices,
        who: &StartAs,
        picked: Option<&str>,
    ) -> Result<(FlowPreset, FlowPresetConfig, Option<String>)> {
        let (flow, warning) = self.flow_of(wid, settings, choices).await?;
        let by = StartBy {
            person: who.person,
            human: who.human,
            picked: picked.map(str::to_string),
            ..StartBy::default()
        };
        let layers = choices.layers(settings);
        let (flow, config) = hooks::plan(self.flows(), wid, &flow.id, &layers, &by).await?;
        Ok((flow, config, warning))
    }

    /// The settings and warnings of a create that has not been made.
    pub async fn preview(
        &self,
        who: Asker<'_>,
        wid: &Id,
        req: CreateFactoryItemReq,
    ) -> Result<FactoryPreview> {
        let settings = self.store.settings(wid).await?;
        let place = self
            .place(who, wid, req.repo_id.as_deref(), req.path.as_deref())
            .await?;
        let mut choices = self.choices(who, wid, &settings, &req).await?;
        choices.config = choices.config.filter(|c| !c.is_null());
        let picked = place.as_ref().and_then(|p| p.picked.clone());
        let as_who = StartAs {
            user: who.user.id.clone(),
            person: who.person,
            human: who.human,
        };
        let (flow, config, warning) = self
            .effective(wid, &settings, &choices, &as_who, picked.as_deref())
            .await?;
        if let Some(place) = &place {
            let start = start_req(&req, place);
            hooks::check_start(self.flows(), &start, &config).await?;
        }
        let mut warnings: Vec<String> = warning.into_iter().collect();
        if let Some(place) = place.as_ref().filter(|p| p.folder.is_none()) {
            let asked = req.base_branch.as_deref();
            let base = crate::base::of_create(&place.cwd, &place.name, asked, &settings).await?;
            warnings.extend(base.note);
        }
        warnings.extend(place.as_ref().and_then(|p| place_warning(p, &config)));
        if let (Some(cap), true) = (
            settings.max_parallel_agents,
            (choices.config.as_ref()).is_some_and(|c| c.get("max_parallel_agents").is_some()),
        ) && config.max_parallel_agents > cap
        {
            warnings.push(format!(
                "{} agents at once is over the workspace's limit of {cap}; this item's own number is used",
                config.max_parallel_agents
            ));
        }
        let steps: Vec<PreviewStep> = (config.steps.iter().filter(|s| s.enabled))
            .map(|s| PreviewStep {
                key: s.key.clone(),
                title: s.title.clone(),
                kind: s.kind,
                roles: (hooks::step_roles(s).iter().map(|r| r.to_string())).collect(),
            })
            .collect();
        let mut team = Vec::new();
        for (role, label) in ROLES {
            // The lead conducts every run, whatever its steps.
            if role != "planner" && !steps.iter().any(|s| s.roles.iter().any(|r| r == role)) {
                continue;
            }
            let from = taken(&config.roles, role);
            let (pick, light) = self.role_pick(wid, &config.roles, role).await;
            if let Some(problem) = pick.problem {
                let warning = format!("{label}: {}", otto_flows::plain_reason(&problem));
                if !warnings.contains(&warning) {
                    warnings.push(warning);
                }
            }
            team.push(TeamRow {
                role: role.into(),
                label: label.into(),
                provider: pick.assignment.provider.unwrap_or_default(),
                provider_name: pick.provider_name,
                model: pick.assignment.model,
                model_label: pick.model_label,
                effort: pick.assignment.effort,
                source: if light {
                    ValueSource::Default
                } else {
                    source_of(from, &choices, &settings, &flow.config.roles)
                },
            });
        }
        let limits = self.preview_limits(&config, place.as_ref()).await;
        let view = self.queue_view(wid).await?;
        let ahead = view.positions.len() as u32;
        let (starts, queue_reason) = if req.start == Some(false) {
            let reason = "It waits until you start it".to_string();
            (Starts::Queued, Some(reason))
        } else if view.starts_now() && view.running + ahead < view.max {
            (Starts::Now, None)
        } else {
            (Starts::Queued, Some(view.reason(ahead + 1)))
        };
        Ok(FactoryPreview {
            flow: flow_ref(&flow),
            config,
            steps,
            team,
            limits,
            starts,
            queue_reason,
            running: view.running,
            max_running: view.max,
            warnings,
        })
    }

    async fn preview_limits(
        &self,
        config: &FlowPresetConfig,
        place: Option<&Place>,
    ) -> PreviewLimits {
        let asked = config.max_parallel_agents;
        let mut effective = asked;
        let mut reasons = Vec::new();
        let mut lower = |to: usize, reason: String| {
            if to < asked {
                reasons.push(reason);
            }
            effective = effective.min(to);
        };
        let in_git = place.is_none_or(|p| p.folder.is_none() || !p.nested.is_empty());
        if config.max_total_tokens.is_some() {
            lower(
                1,
                "A token limit is set, so one agent works at a time".into(),
            );
        }
        if let Some(max) = hooks::linked_limit(self.flows()).await {
            lower(max, format!("A thread keeps at most {max} agents open"));
        }
        if !in_git {
            lower(
                1,
                "Without Git, one agent edits the folder at a time".into(),
            );
        } else if !config.read_only {
            let n = config.max_worktrees;
            let s = if n == 1 { "" } else { "s" };
            if n < asked {
                reasons.push(format!(
                    "Builders share {n} worktree{s}, so at most {n} build at once"
                ));
            }
        }
        let (run_budget_secs, run_budget_tokens) = hooks::budgets(config);
        PreviewLimits {
            parallel_agents: asked,
            effective_parallel_agents: effective,
            worktrees: if in_git { config.max_worktrees } else { 0 },
            review_fix_iterations: config.review_fix_iterations,
            verify_fix_rounds: config.verify_fix_rounds,
            run_budget_secs,
            run_budget_tokens,
            expected_secs: hooks::expected_secs(config),
            max_total_tokens: config.max_total_tokens,
            reasons,
        }
    }

    /// A create's choices, over the workspace's defaults for new items. The
    /// flow is stored by its id, whatever the caller called it.
    pub(crate) async fn choices(
        &self,
        who: Asker<'_>,
        wid: &Id,
        settings: &FactorySettings,
        req: &CreateFactoryItemReq,
    ) -> Result<Choices> {
        Ok(Choices {
            kind: req.kind.unwrap_or(FactoryKind::Feature),
            depth: req.depth.unwrap_or(settings.depth),
            autonomy: req.autonomy.unwrap_or(settings.autonomy),
            provider: req.provider.clone(),
            model: req.model.clone(),
            flow_id: self
                .flow_id(wid, req.setup.flow_id.clone().flatten())
                .await?,
            config: req.setup.config.clone().flatten(),
            by_agent: !who.human,
        })
    }

    pub(crate) async fn flow_id(&self, wid: &Id, id: Option<Id>) -> Result<Option<Id>> {
        let Some(id) = id.filter(|id| !id.trim().is_empty()) else {
            return Ok(None);
        };
        match hooks::flow(self.flows(), wid, id.trim()).await {
            Ok(flow) => Ok(Some(flow.id)),
            Err(Error::NotFound(_)) => Err(Error::Invalid(format!("no flow {id}"))),
            Err(e) => Err(e),
        }
    }
}

/// The start request a create would make, for the start's own checks.
pub(crate) fn start_req(req: &CreateFactoryItemReq, place: &Place) -> StartThreadFlowReq {
    let source = req.source.as_ref().and_then(|s| s.url.as_deref());
    let links = req.setup.links.clone().flatten().unwrap_or_default();
    StartThreadFlowReq {
        title: req.title.clone(),
        prompt: req.request.clone(),
        cwd: place.cwd.clone(),
        skills: req.setup.skills.clone().flatten().unwrap_or_default(),
        external_links: links_of(source, &links),
        instructions: req.setup.instructions.clone().flatten().unwrap_or_default(),
        ..StartThreadFlowReq::default()
    }
}

/// What working outside Git means, before the person starts it.
fn place_warning(place: &Place, config: &FlowPresetConfig) -> Option<String> {
    place.folder.as_ref()?;
    Some(if !place.nested.is_empty() {
        let n = place.nested.len();
        let s = if n == 1 { "y" } else { "ies" };
        format!(
            "This folder is not a Git repository but holds {n} repositor{s}; the run works on its own branch in each. Otto cannot open one pull request for it"
        )
    } else if config.read_only {
        "This folder is not in Git: the run reads it as it is and there is nothing to open a pull request in".into()
    } else {
        "This folder is not in Git: agents change your files directly, one at a time. There is no branch, no diff to review or undo, and no pull request".into()
    })
}
