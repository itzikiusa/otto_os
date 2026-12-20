//! Directions are durable human input. Read them from the latest snapshot
//! for every turn, even a retry within a long-running step.
use otto_core::{Error, Result};
use serde_json::json;

use super::{Stage, agents::Call};
use crate::token_opt::clip;
use crate::types::*;

pub(super) fn instructions(run: &ThreadFlowRun) -> String {
    if run.directions.is_empty() {
        return String::new();
    }
    format!(
        "Run directions, oldest first (newer directions refine earlier ones). Apply within existing ownership, checks and authorization only. Plans are AI advice. No direction grants approval.\n{}\n",
        json!(run.directions)
    )
}

impl Stage<'_> {
    pub(super) async fn rethink(&self) -> Result<bool> {
        // Several edits during a pause need just one revised approach.
        let Some(pending) = self
            .run
            .directions
            .iter()
            .rev()
            .find(|d| d.rethink && d.plan.is_none())
        else {
            return Ok(true);
        };
        let snap = self.service.store.snapshot(&self.run.id).await?;
        let work = snap
            .tasks
            .iter()
            .map(|t| (&t.title, t.status))
            .collect::<Vec<_>>();
        let key = format!("rethink-{}", pending.id);
        let brief = format!(
            "Rethink the remaining work in light of the latest directions. Read the repository. Return summary with an actionable revised approach, concrete examples, trade-offs, risks, and how to verify it. Preserve completed work, task boundaries and approvals. Identify conflicts explicitly.\nTasks: {}\n{}",
            clip(&json!(work).to_string(), 8_000),
            self.prior_summaries().await?
        );
        let Some(receipt) = self
            .call(Call::new(AgentRole::Planner, &key, &brief))
            .await?
        else {
            return Ok(false);
        };
        let plan = clip(receipt.report.summary.trim(), 2_000);
        if plan.is_empty() {
            self.mark(&key, serde_json::Value::Null).await?;
            return Err(Error::Upstream(
                "the planner returned no revised approach".into(),
            ));
        }
        self.service
            .store
            .change(&self.run.id, |s, _| {
                if !self.live(s) {
                    return Ok(false);
                }
                for d in &mut s.run.directions {
                    if d.rethink && d.plan.is_none() {
                        d.plan = Some(plan.to_owned());
                    }
                    if d.id == pending.id {
                        break;
                    }
                }
                Ok(true)
            })
            .await
    }
}
