//! The workspace's Factory settings and what is in force right now.

use otto_core::{Error, Id, Result};
use otto_flows::factory_hooks as hooks;
use otto_flows::types::{FlowPreset, FlowRoleAssignment};
use serde_json::json;

use crate::config::Choices;
use crate::place::Asker;
use crate::plan::{ROLES, assigned};
use crate::service::Factory;
use crate::types::*;

impl Factory {
    pub async fn settings_view(&self, wid: &Id) -> Result<FactorySettingsView> {
        let settings = self.store.settings(wid).await?;
        let root = otto_state::WorkspacesRepo::new(self.ctx.pool())
            .get(wid)
            .await?
            .root_path;
        let now = hooks::limits_now(self.flows(), wid, &root).await;
        let limits = FactoryLimits {
            running_items: self.store.holding(wid).await.ok().map(u64::from),
            max_running_items: Some(settings.max_running_items.into()),
            queued_items: (self.store.waiting(wid).await.ok()).map(|w| w.len() as u64),
            open_agents: now.open_agents,
            max_linked_open: now.max_linked_open,
            heavy_slots: Some(now.heavy_slots),
            free_disk_gb: now.free_disk_gb,
            min_free_disk_gb: Some(otto_flows::types::FlowPresetConfig::default().min_free_disk_gb),
            ram_percent: now.ram_percent,
        };
        let flow_roles = self.flow_roles(wid, &settings).await;
        Ok(FactorySettingsView {
            flow_roles,
            settings,
            defaults: FactorySettings::default(),
            limits,
        })
    }

    /// What each role runs with in the flows of the four kinds when the
    /// workspace names nothing for it.
    async fn flow_roles(&self, wid: &Id, settings: &FactorySettings) -> Vec<FlowRoleView> {
        let mut own = settings.clone();
        own.roles.clear();
        let mut flows: Vec<(FlowPreset, Vec<FactoryKind>)> = Vec::new();
        for kind in [
            FactoryKind::Feature,
            FactoryKind::Bug,
            FactoryKind::Performance,
            FactoryKind::Chore,
        ] {
            let choices = Choices {
                kind,
                depth: own.depth,
                autonomy: own.autonomy,
                provider: None,
                model: None,
                flow_id: None,
                config: None,
                by_agent: false,
            };
            let Ok((flow, _)) = self.flow_of(wid, &own, &choices).await else {
                continue;
            };
            match flows.iter_mut().find(|(f, _)| f.id == flow.id) {
                Some((_, kinds)) => kinds.push(kind),
                None => flows.push((flow, vec![kind])),
            }
        }
        let mut out = Vec::new();
        for (role, label) in ROLES {
            let mut rows: Vec<RoleInFlow> = Vec::new();
            for (flow, kinds) in &flows {
                let used = role == "planner"
                    || (flow.config.steps.iter().filter(|s| s.enabled))
                        .any(|s| hooks::step_roles(s.kind).contains(&role));
                if !used {
                    continue;
                }
                let roles = &flow.config.roles;
                // Checks go to the skeptic's model unless they have their own.
                let named = assigned(roles, role) != &FlowRoleAssignment::default();
                let from = if role == "verifier" && !named {
                    "skeptic"
                } else {
                    role
                };
                let pick = hooks::pick(self.flows(), wid, assigned(roles, from)).await;
                rows.push(RoleInFlow {
                    flow_id: flow.id.clone(),
                    flow_name: flow.name.clone(),
                    kinds: kinds.clone(),
                    provider: pick.assignment.provider.unwrap_or_default(),
                    provider_name: pick.provider_name,
                    model: pick.assignment.model,
                    model_label: pick.model_label,
                    effort: pick.assignment.effort,
                });
            }
            let same = |a: &RoleInFlow, b: &RoleInFlow| {
                (&a.provider, &a.model, &a.effort) == (&b.provider, &b.model, &b.effort)
            };
            out.push(FlowRoleView {
                role: role.into(),
                label: label.into(),
                varies: rows.windows(2).any(|w| !same(&w[0], &w[1])),
                flows: rows,
            });
        }
        out
    }

    /// Check and save the workspace's settings, then start what they allow.
    pub async fn save_settings(
        &self,
        who: Asker<'_>,
        wid: &Id,
        mut s: FactorySettings,
    ) -> Result<()> {
        if !(1..=20).contains(&s.max_running_items) {
            return Err(Error::Invalid("run 1 to 20 items at once".into()));
        }
        if s.max_parallel_agents
            .is_some_and(|n| !(1..=32).contains(&n))
        {
            return Err(Error::Invalid("run 1 to 32 agents at once".into()));
        }
        // The names of the roles and the ranges of the budgets are the
        // flow settings' own.
        hooks::check_settings(&crate::config::workspace_patch(&s))?;
        let names: serde_json::Map<_, _> = (s.roles.keys())
            .map(|role| (role.clone(), json!({})))
            .collect();
        hooks::check_settings(&json!({ "roles": names }))?;
        let by = &mut s.flow_by_kind;
        for flow in [
            &mut by.feature,
            &mut by.bug,
            &mut by.performance,
            &mut by.chore,
        ] {
            *flow = self.flow_id(wid, flow.take()).await?;
        }
        s.base_branch = (s.base_branch.map(|b| b.trim().to_string())).filter(|b| !b.is_empty());
        let before = self.store.settings(wid).await?;
        // Saved ones stay, even when a disk is away right now.
        if s.scan_roots != before.scan_roots {
            s.scan_roots = self.scan_roots(who, &s.scan_roots).await?;
        }
        self.store.save_settings(wid, &s, &who.user.id).await?;
        // The reasons and limits the waiting items show may have changed.
        self.announce_queue(wid).await;
        self.pump_soon(wid);
        Ok(())
    }

    pub async fn earlier_runs(&self, wid: &Id) -> Result<Vec<EarlierRun>> {
        let runs = hooks::runs_without_item(self.flows(), wid, 200).await?;
        Ok((runs.into_iter())
            .map(|r| EarlierRun {
                run_id: r.id,
                title: r.title,
                flow_name: r.preset_name,
                status: r.status,
                created_at: r.created_at,
                finished_at: r.finished_at,
                root_session_id: r.root_session_id,
            })
            .collect())
    }
}
