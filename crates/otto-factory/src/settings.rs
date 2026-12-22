//! The workspace's Factory settings and what is in force right now.

use otto_core::{Error, Id, Result};
use otto_flows::factory_hooks as hooks;
use serde_json::json;

use crate::place::Asker;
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
        Ok(FactorySettingsView {
            settings,
            defaults: FactorySettings::default(),
            limits,
        })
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
