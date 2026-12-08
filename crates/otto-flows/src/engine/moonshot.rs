//! Moonshot: each bet is built in its own worktree and measured there; bets
//! are integrated best first, a later one only when the number measured on
//! top of the integrated tree still gains; a missed target goes back to the
//! planner with the ledger of bets.

use std::path::{Path, PathBuf};

use futures_util::future::BoxFuture;
use otto_core::{Error, Id, Result};
use serde_json::{Value, json};

use super::Stage;
use super::agents::Call;
use super::tasks::{task_context, valid_drafts};
use crate::service::checkpoint;
use crate::token_opt::{apply_slice, head_ref, prepare_worktree, tree};
use crate::types::*;

/// The run's target: its first metric check still in play.
pub(super) fn target(snap: &FlowRunSnapshot) -> Option<&ThreadFlowCheck> {
    snap.checks
        .iter()
        .filter(|c| {
            c.metric.is_some()
                && !matches!(c.status, CheckStatus::NotRelevant | CheckStatus::Skipped)
        })
        .min_by_key(|c| c.seq)
}

/// How much `to` improves on `from`, in percent of `from`.
fn gain_pct(from: f64, to: f64, direction: MetricDirection) -> f64 {
    let delta = match direction {
        MetricDirection::Lower => from - to,
        MetricDirection::Higher => to - from,
    };
    delta / from.abs().max(f64::EPSILON) * 100.0
}

/// Whether `value` beats `best` by `min` percent; with no reference,
/// nothing does.
fn gains(best: Option<f64>, value: Option<f64>, direction: MetricDirection, min: f64) -> bool {
    match (best, value) {
        (Some(best), Some(value)) => gain_pct(best, value, direction) >= min,
        _ => false,
    }
}

/// How many times better than the baseline `value` is.
pub(crate) fn multiplier(metric: &CheckMetric, value: f64) -> Option<f64> {
    let baseline = metric.baseline?;
    let times = match metric.direction {
        MetricDirection::Lower => baseline / value,
        MetricDirection::Higher => value / baseline,
    };
    times.is_finite().then_some(times)
}

/// The last two verification rounds since the person's last decision each
/// gained less than `min` percent on the round before (the first on the
/// baseline).
pub(super) fn flat(check: &ThreadFlowCheck, min: f64) -> bool {
    let Some(metric) = &check.metric else {
        return false;
    };
    let since = check.decision.as_ref().map(|d| d.at);
    let fresh = check
        .evidence
        .iter()
        .filter(|e| e.value.is_some() && since.is_none_or(|at| e.at > at))
        .count();
    let values: Vec<f64> = metric
        .baseline
        .into_iter()
        .chain(check.evidence.iter().filter_map(|e| e.value))
        .collect();
    fresh >= 2
        && values.len() >= 3
        && values[values.len() - 3..]
            .windows(2)
            .all(|w| gain_pct(w[0], w[1], metric.direction) < min)
}

/// "Reached 1.8x of the baseline (best 33ms, target 10ms)."
pub(super) fn reached(check: &ThreadFlowCheck) -> String {
    let Some(m) = &check.metric else {
        return String::new();
    };
    match m.best {
        Some(best) => format!(
            "Reached {} of the baseline (best {best}{}, target {}{}).",
            multiplier(m, best).map_or("no multiplier".into(), |x| format!("{x:.2}x")),
            m.unit,
            m.target,
            m.unit
        ),
        None => "No measurement reached the target.".into(),
    }
}

/// The ledger: every bet with what it was expected and measured to do.
pub(super) fn ledger(snap: &FlowRunSnapshot) -> Vec<Value> {
    let metric = target(snap).and_then(|c| c.metric.as_ref());
    snap.tasks
        .iter()
        .filter_map(|t| {
            let bet = t.bet.as_ref()?;
            let times = metric.zip(bet.measured).and_then(|(m, v)| multiplier(m, v));
            Some(
                json!({"bet": t.title, "hypothesis": bet.hypothesis, "expected": bet.expected,
                "cost": bet.cost, "measured": bet.measured, "multiplier": times,
                "kept": bet.kept, "why": bet.note}),
            )
        })
        .collect()
}

/// A bet as the planner wrote it; numbers become text.
pub(super) fn bet_draft(value: &Value) -> TaskBet {
    let text = |key: &str| match &value[key] {
        Value::String(s) => s.trim().to_string(),
        Value::Null => String::new(),
        other => other.to_string(),
    };
    TaskBet {
        hypothesis: value
            .as_str()
            .map_or_else(|| text("hypothesis"), str::to_string),
        expected: text("expected"),
        cost: text("cost"),
        kill_if: text("kill_if"),
        ..TaskBet::default()
    }
}

fn replan_prompt(target: &ThreadFlowCheck, ledger: &[Value]) -> String {
    format!(
        "MOONSHOT REPLAN — PLANNING ONLY, do NOT edit files. The target is still missed: {}. {}\nMetric: {}\nLedger of the bets so far (measured values in the metric's unit; kept bets are in the tree): {}\n\
         Return the next bets as tasks: [{{title, description, owned_files, read_first, notes, bet: {{hypothesis, expected (the multiplier you expect), cost, kill_if}}}}], ranked best first, each owning disjoint files. Learn from the ledger: do not repeat a discarded bet without a reason it would now win. Return tasks: [] when no bet is worth its cost.",
        target.title,
        reached(target),
        json!(target.metric),
        json!(ledger)
    )
}

impl Stage<'_> {
    /// Bets reach the checkout only measured.
    pub(super) fn measures_bets(&self) -> bool {
        self.run.config.keep_only_measured_wins && self.repo.one().is_some()
    }

    /// A detached checkout of `stamp` under the run's worktrees.
    async fn scratch(&self, root: &Path, name: &str, stamp: &str) -> Result<PathBuf> {
        let path = self.service.worktrees.join(&self.run.id).join(name);
        if !path.is_dir() {
            prepare_worktree(root, &path, stamp).await?;
        }
        Ok(path)
    }

    /// Measure the target before any bet when it has no number yet (after
    /// the harness task), then build `bets` and settle them. False when the
    /// run stopped.
    pub(super) async fn run_bets(&self, bets: Vec<ThreadFlowTask>) -> Result<bool> {
        let ids: Vec<Id> = bets.iter().map(|t| t.id.clone()).collect();
        Ok(Box::pin(self.measure_baseline()).await?
            && Box::pin(self.task_batch(bets, false, false)).await?
            && Box::pin(self.settle_bets(&ids)).await?)
    }

    async fn measure_baseline(&self) -> Result<bool> {
        let snap = self.service.store.snapshot(&self.run.id).await?;
        let (Some(root), Some(target)) = (self.repo.one().map(|r| r.root.as_str()), target(&snap))
        else {
            return Ok(true);
        };
        if target.metric.as_ref().is_some_and(|m| m.best.is_some()) {
            return Ok(true);
        }
        let root = Path::new(root);
        let name = format!("baseline-{}", self.step.step_order);
        let path = self.scratch(root, &name, &tree(root).await?).await?;
        let Some(value) = Box::pin(self.measure(&name, &path, target)).await? else {
            return Ok(false);
        };
        let id = target.id.clone();
        self.service
            .store
            .change(&self.run.id, |snap, _| {
                if !self.live(snap) {
                    return Ok(false);
                }
                // The daemon's own measurement replaces a number the plan stated.
                if let Some(m) = snap
                    .checks
                    .iter_mut()
                    .find(|c| c.id == id)
                    .and_then(|c| c.metric.as_mut())
                    && value.is_some()
                {
                    m.baseline = value;
                    m.best = value;
                }
                Ok(true)
            })
            .await
    }

    /// Measure a built bet in a checkout of its worktree's tree. `None` when
    /// the run stopped. Boxed here, so the caller's frame stays small.
    pub(super) fn measure_bet<'a>(
        &'a self,
        key: &'a str,
        root: &'a Path,
        worker: &'a Path,
    ) -> BoxFuture<'a, Result<Option<Option<f64>>>> {
        Box::pin(async move {
            let snap = self.service.store.snapshot(&self.run.id).await?;
            let Some(target) = target(&snap) else {
                return Ok(Some(None));
            };
            let name = format!("{key}-measure");
            let path = self.scratch(root, &name, &tree(worker).await?).await?;
            Box::pin(self.measure(&name, &path, target)).await
        })
    }

    /// Integrate measured bets best first. A bet that does not beat the best
    /// from before by the minimum gain is discarded with its number kept.
    /// After the first winner each is applied on top of the integrated tree
    /// in a scratch checkout, measured again, and kept only if that still
    /// gains on the best so far.
    async fn settle_bets(&self, ids: &[Id]) -> Result<bool> {
        let Some(one) = self.repo.one() else {
            return Ok(true);
        };
        let root_str = one.root.as_str();
        let root = Path::new(root_str);
        let snap = self.service.store.snapshot(&self.run.id).await?;
        let target = target(&snap).cloned();
        let metric = target.as_ref().and_then(|c| c.metric.clone());
        let direction = metric
            .as_ref()
            .map_or(MetricDirection::Lower, |m| m.direction);
        let unit = metric.as_ref().map(|m| m.unit.clone()).unwrap_or_default();
        let min = self.run.config.min_gain_pct;
        let start = metric.as_ref().and_then(|m| m.best.or(m.baseline));
        let mut best = start;
        let rank = |t: &ThreadFlowTask| {
            let v = t.bet.as_ref().and_then(|b| b.measured).unwrap_or(f64::NAN);
            match direction {
                MetricDirection::Lower => v,
                MetricDirection::Higher => -v,
            }
        };
        let mut bets: Vec<_> = snap
            .tasks
            .into_iter()
            .filter(|t| {
                ids.contains(&t.id)
                    && !matches!(t.status, TaskStatus::Done | TaskStatus::Skipped)
                    && t.bet.as_ref().is_some_and(|b| b.kept.is_none())
            })
            .collect();
        // Best first; a bet with no number (NaN) last.
        bets.sort_by(|a, b| rank(a).total_cmp(&rank(b)).then(a.seq.cmp(&b.seq)));
        let num =
            |v: Option<f64>| v.map_or_else(|| "no value".to_string(), |v| format!("{v}{unit}"));
        for bet in bets {
            let key = format!("task-{}-{}", bet.id, bet.fix_attempts);
            let worker = self.service.worktrees.join(&self.run.id).join(&key);
            let base: String =
                serde_json::from_value(self.prior(&format!("{key}-base")).await?.ok_or_else(
                    || Error::Conflict(format!("bet {} has no base tree", bet.seq)),
                )?)?;
            let paths = self.repo_paths("", &bet.owned_files);
            let alone = bet.bet.as_ref().and_then(|b| b.measured);
            let integrated = self.prior(&format!("{key}-integrated")).await?.is_some();
            let winner = integrated || gains(start, alone, direction, min);
            // Measured alone on the tree it would land on, or again on top of earlier wins.
            let direct = !winner || integrated || tree(root).await? == base;
            let combined = match &target {
                _ if direct => Ok(None),
                None => Err("no metric check to measure it against".to_string()),
                Some(target) => {
                    let name = format!("{key}-combined");
                    let path = self.scratch(root, &name, &tree(root).await?).await?;
                    match apply_slice(&path, &worker, &base, &paths).await {
                        Ok(_) => match Box::pin(self.measure(&name, &path, target)).await? {
                            Some(value) => Ok(Some(value)),
                            None => return Ok(false),
                        },
                        Err(err) => Err(err.public_message()),
                    }
                }
            };
            let value = match &combined {
                Ok(Some(value)) => *value,
                _ => alone,
            };
            let mut keep =
                integrated || (winner && combined.is_ok() && gains(best, value, direction, min));
            let mut refused = None;
            if keep && !integrated {
                let _integrate = self.service.integrate(root_str).await;
                if let Some(expected) = &one.head_ref
                    && head_ref(root).await? != *expected
                {
                    return Err(Error::Conflict(
                        "the caller's Git branch or HEAD changed during this flow".into(),
                    ));
                }
                // A bet that cannot land (say it wrote outside its files) is discarded.
                match apply_slice(root, &worker, &base, &paths).await {
                    Ok(integrated) => self.integrated(&key, "", &base, integrated).await?,
                    Err(err) => {
                        keep = false;
                        refused = Some(err.public_message());
                    }
                }
            }
            let note = match (&combined, keep) {
                _ if refused.is_some() => format!(
                    "Discarded: it could not be applied to the checkout ({}).",
                    refused.as_deref().unwrap_or_default()
                ),
                (Err(err), _) => {
                    format!("Discarded: it could not be combined with the earlier wins ({err}).")
                }
                (Ok(Some(_)), true) => format!(
                    "Kept: {} on top of the earlier wins, against the best {}.",
                    num(value),
                    num(best)
                ),
                (Ok(Some(_)), false) => format!(
                    "Discarded: {} alone, but {} on top of the earlier wins does not beat the best {} by {min}%.",
                    num(alone),
                    num(value),
                    num(best)
                ),
                (Ok(None), true) => format!("Kept: {} against the best {}.", num(value), num(best)),
                (Ok(None), false) if alone.is_none() => "Discarded: no measurement.".to_string(),
                (Ok(None), false) => format!(
                    "Discarded: {} does not beat {} by {min}%.",
                    num(alone),
                    num(start)
                ),
            };
            if keep {
                best = value.or(best);
            }
            let target_id = target.as_ref().map(|c| c.id.clone());
            let recorded = self
                .service
                .store
                .change(&self.run.id, |snap, _| {
                    if !self.live(snap) {
                        return Ok(false);
                    }
                    if let Some(task) = snap.tasks.iter_mut().find(|t| t.id == bet.id) {
                        if let Some(b) = task.bet.as_mut() {
                            b.kept = Some(keep);
                            b.note = note.clone();
                        }
                        task.status = if keep {
                            TaskStatus::Done
                        } else {
                            TaskStatus::Skipped
                        };
                        task.updated_at = chrono::Utc::now();
                    }
                    if keep
                        && let Some(m) = snap
                            .checks
                            .iter_mut()
                            .find(|c| Some(&c.id) == target_id.as_ref())
                            .and_then(|c| c.metric.as_mut())
                    {
                        m.best = best;
                    }
                    Ok(true)
                })
                .await?;
            if !recorded {
                return Ok(false);
            }
            self.service.remove_checkout(root, &worker).await;
        }
        Ok(true)
    }

    /// A missed target goes back to the planner with the ledger: its next
    /// bets are built and settled, and the target is verified again. With
    /// no bets left, the target goes to the person.
    pub(super) async fn explore(&self, round: u32, target: ThreadFlowCheck) -> Result<bool> {
        let key = format!("explore-{round}");
        let ids: Vec<Id> = if let Some(prior) = self.prior(&key).await? {
            serde_json::from_value(prior)?
        } else {
            let snap = self.service.store.snapshot(&self.run.id).await?;
            let prompt = replan_prompt(&target, &ledger(&snap));
            let plan_key = format!("{key}-plan");
            let Some(receipt) = self
                .call(Call::new(AgentRole::Planner, &plan_key, &prompt))
                .await?
            else {
                return Ok(false);
            };
            // Bets that overlap or name bad paths are not built.
            let drafts = valid_drafts(receipt.report.tasks, false, false, &[]).unwrap_or_default();
            let ids = self
                .service
                .store
                .change(&self.run.id, |s, out| {
                    if !self.live(s) {
                        return Ok(None);
                    }
                    let mut ids = Vec::new();
                    for planned in drafts {
                        let mut task = self.task(s.tasks.len() + 1, planned.task);
                        task.context = task_context(&planned.read_first, &planned.notes);
                        task.bet = Some(planned.bet.as_ref().map(bet_draft).unwrap_or_default());
                        ids.push(task.id.clone());
                        s.tasks.push(task);
                    }
                    checkpoint(out, &self.key(&key), &ids);
                    Ok(Some(ids))
                })
                .await?;
            let Some(ids) = ids else {
                return Ok(false);
            };
            ids
        };
        if ids.is_empty() {
            if !Box::pin(self.triage(round, vec![target])).await? {
                return Ok(false);
            }
            self.next_round(round).await?;
            return Ok(true);
        }
        let rows: Vec<_> = self
            .service
            .store
            .snapshot(&self.run.id)
            .await?
            .tasks
            .into_iter()
            .filter(|t| ids.contains(&t.id))
            .collect();
        if !Box::pin(self.run_bets(rows)).await? {
            return Ok(false);
        }
        let next = round + 1;
        self.service
            .store
            .change(&self.run.id, |snap, out| {
                if !self.live(snap) {
                    return Ok(false);
                }
                // A kept bet changed the tree: the guardrails are checked again.
                let won = snap.tasks.iter().any(|t| {
                    ids.contains(&t.id) && t.bet.as_ref().is_some_and(|b| b.kept == Some(true))
                });
                let now = chrono::Utc::now();
                for c in &mut snap.checks {
                    if (c.id == target.id && c.status == CheckStatus::Failed)
                        || (won && c.kind != CheckKind::Human && c.status == CheckStatus::Passed)
                    {
                        c.status = CheckStatus::Pending;
                        c.updated_at = now;
                    }
                }
                checkpoint(out, &self.key("verify-round"), next);
                Ok(true)
            })
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::gains;
    use crate::types::MetricDirection;

    #[test]
    fn with_no_reference_nothing_gains() {
        assert!(!gains(None, Some(1.0), MetricDirection::Lower, 5.0));
        assert!(!gains(Some(100.0), None, MetricDirection::Lower, 5.0));
        assert!(gains(Some(100.0), Some(90.0), MetricDirection::Lower, 5.0));
        assert!(!gains(Some(100.0), Some(97.0), MetricDirection::Lower, 5.0));
    }
}
