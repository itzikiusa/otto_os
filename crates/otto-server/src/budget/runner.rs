//! Admission at the actual provider selection, including each retry. The
//! runner owns neither the server context nor a second accounting stream.
use chrono::{DateTime, Utc};
use otto_agent_run::step::{StepEvent, StepOutcome, StepRunner, StepTurn};
use otto_core::workflows::{HoldKind, RunHold};
use otto_core::{cancel_signal::CancelSignal, Id, Result};
use otto_state::{DbPool, WorkflowsRepo};
use otto_usage::{
    task_budget::{task_cost, Reservation},
    UsageEngine,
};
use std::sync::Arc;
use tokio::sync::mpsc::{self, UnboundedSender};

pub(crate) fn wrap(
    pool: DbPool,
    usage: Arc<UsageEngine>,
    inner: Arc<dyn StepRunner>,
) -> Arc<dyn StepRunner> {
    Arc::new(BudgetRunner { pool, usage, inner })
}

/// A task that cannot afford the next launch remains resumable. The driver's
/// normal pause/settle path retains completed checkpoints and publishes the
/// reason. A concurrent cancellation wins the conditional update.
pub(crate) async fn pause_task(pool: &DbPool, run: &str, node: &str, reason: &str) -> Result<()> {
    let root = node.split_once('#').map_or(node, |(id, _)| id);
    let hold = RunHold {
        kind: HoldKind::Paused,
        reason: otto_core::agent_runtime::clip(reason, 300),
        since: Utc::now(),
        by: None,
        node_ids: vec![root.to_owned()],
        iteration: None,
    };
    WorkflowsRepo::new(pool.clone())
        .request_pause(&run.to_owned(), &hold)
        .await?;
    Ok(())
}

/// A workflow review may fall back to PTY per provider. No such worker
/// publishes structured settlement data, so refuse before fan-out.
pub(crate) async fn review_support(
    ctx: &crate::state::ServerCtx,
    run: &str,
    node: &str,
    cfg: &otto_core::api::ReviewConfig,
) -> Result<()> {
    let policy = super::read_config(&ctx.pool).await?.unwrap_or_default();
    if !policy.enforce || !policy.block_on_exceed || policy.task.is_none() {
        return Ok(());
    }
    let settings = otto_state::SettingsRepo::new(ctx.pool.clone());
    let supported = otto_review::thread_run::uses_threads(cfg.runner.as_deref(), &settings).await
        && cfg
            .agents
            .iter()
            .flat_map(otto_review::engine::effective_providers)
            .chain([cfg.summarizer.provider.clone()])
            .all(|p| {
                ctx.agent_runtime
                    .resolve_runtime_provider(p.trim())
                    .is_some()
            });
    if !supported {
        let reason = "Task budget paused. All reviewers need structured usage.";
        pause_task(&ctx.pool, run, node, reason).await?;
        return Err(otto_core::Error::Invalid(reason.into()));
    }
    Ok(())
}

struct BudgetRunner {
    pool: DbPool,
    usage: Arc<UsageEngine>,
    inner: Arc<dyn StepRunner>,
}

impl BudgetRunner {
    async fn admit(
        &self,
        t: &StepTurn,
        resume: Option<(&str, u32)>,
    ) -> Result<Option<Reservation>> {
        let config =
            super::admit_spend(&self.pool, &self.usage, &t.workspace_id, &t.provider).await?;
        let Some(config) = config else {
            return Ok(None);
        };
        // These are engine-created step references. Never accept the identity
        // of a task from user prompt text or from arbitrary session metadata.
        // A stand-alone Git review has no workflow task. It still gets the
        // workspace and selected-provider checks above, including summaries.
        let run_id = t.meta["run_id"].as_str();
        if run_id.is_none()
            && matches!(
                t.meta["source"].as_str(),
                Some("review" | "review_summarizer")
            )
        {
            return Ok(None);
        }
        let task = run_id.filter(|id| !id.is_empty()).ok_or_else(|| {
            otto_core::Error::Invalid("Task budget paused. This step has no run identifier.".into())
        })?;
        let result = Reservation::acquire(
            &self.pool,
            config,
            &t.workspace_id,
            task,
            t.model.as_deref(),
            resume,
        )
        .await;
        if let (Err(otto_core::Error::Invalid(reason)), Some(node)) =
            (&result, t.meta["node_id"].as_str())
        {
            if t.meta["source"] == "workflow" || t.meta["work"]["kind"] == "workflow_run" {
                pause_task(&self.pool, task, node, reason).await?;
            }
        }
        result.map(Some)
    }
}

#[async_trait::async_trait]
impl StepRunner for BudgetRunner {
    async fn run(
        &self,
        t: StepTurn,
        ev: UnboundedSender<StepEvent>,
        cancel: CancelSignal,
    ) -> Result<StepOutcome> {
        let Some(reservation) = self.admit(&t, None).await? else {
            return self.inner.run(t, ev, cancel).await;
        };
        let model = t.model.clone();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let run = self.inner.run(t, tx, cancel.clone());
        tokio::pin!(run);
        let mut started = false;
        let mut forward = async |event: StepEvent| -> Result<()> {
            if let StepEvent::Started {
                thread_id,
                start_ordinal,
            } = &event
            {
                started = true;
                reservation.started(thread_id, *start_ordinal).await?;
            }
            if ev.send(event).is_err() {
                cancel.cancel();
            }
            Ok(())
        };
        let result = loop {
            tokio::select! {
                biased;
                Some(event) = rx.recv() => forward(event).await?,
                result = &mut run => break result,
            }
        };
        while let Ok(event) = rx.try_recv() {
            forward(event).await?;
        }
        let out = result?;
        let paid = if !started && out.error.is_some() && out.turns == 0 {
            Some(0.) // refused before the first prompt
        } else {
            task_cost(
                out.model.as_deref().or(model.as_deref()),
                &out.usage,
                &out.sub_threads,
            )
        };
        reservation.settle(paid).await?;
        Ok(out)
    }

    async fn resume(
        &self,
        thread_id: &Id,
        start_ordinal: u32,
        t: &StepTurn,
        ev: UnboundedSender<StepEvent>,
        cancel: CancelSignal,
    ) -> Result<StepOutcome> {
        let reservation = self.admit(t, Some((thread_id, start_ordinal))).await?;
        let out = self
            .inner
            .resume(thread_id, start_ordinal, t, ev, cancel)
            .await?;
        if let Some(reservation) = reservation {
            reservation
                .settle(task_cost(
                    out.model.as_deref().or(t.model.as_deref()),
                    &out.usage,
                    &out.sub_threads,
                ))
                .await?;
        }
        Ok(out)
    }

    async fn close(&self, id: &Id, until: DateTime<Utc>) {
        self.inner.close(id, until).await;
    }

    async fn set_retain_until(&self, ids: &[Id], until: DateTime<Utc>) {
        self.inner.set_retain_until(ids, until).await;
    }

    async fn release_process(&self, id: &Id) {
        self.inner.release_process(id).await;
    }

    async fn delete(&self, id: &Id) {
        self.inner.delete(id).await;
    }
}
