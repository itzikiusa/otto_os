//! Checks of the whole change that need not wait for Verify. In a run over
//! several repositories, the command checks of one whose tasks are all done
//! are run while the others are still built. Verify keeps what is still true.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};

use chrono::Utc;
use otto_core::{Id, Result};
use serde_json::{Value, json};
use tokio::sync::Notify;

use super::check_runner::ran_tree_key;
use super::old_errors::OLD_ERRORS;
use super::verify::{Scope, otto_runs};
use super::{Stage, split_stamp};
use crate::service::checkpoint;
use crate::types::*;

/// The checkpoint holding the trees check `id` was verified on during Build;
/// null once Verify looked at it.
pub(super) fn early_key(id: &str) -> String {
    format!("early-check-{id}")
}

fn finished(task: &ThreadFlowTask) -> bool {
    matches!(task.status, TaskStatus::Done | TaskStatus::Skipped)
}

/// Its last result, if any, is only its own task's.
fn unverified(c: &ThreadFlowCheck) -> bool {
    match c.status {
        CheckStatus::Pending => true,
        CheckStatus::Passed | CheckStatus::Failed => {
            c.evidence.last().is_some_and(|e| e.round == 0)
        }
        _ => false,
    }
}

impl Stage<'_> {
    /// Drive `tasks` and, beside them, verify what they finished. A task
    /// that ends tells `ended`.
    pub(super) async fn beside_build(
        &self,
        ended: &Notify,
        tasks: impl Future<Output = Result<bool>>,
    ) -> Result<bool> {
        if !self.repo.multi()
            || !self.tracks_runs()
            || !self.run.config.checks_run_by_daemon
            || self.service.check_host().is_none()
        {
            return tasks.await;
        }
        let over = AtomicBool::new(false);
        let tasks = async {
            let out = tasks.await;
            over.store(true, Ordering::Release);
            ended.notify_one();
            out
        };
        let checks = async {
            let mut tried = HashSet::new();
            while !over.load(Ordering::Acquire) {
                match otto_core::heap(|| self.early_round(&mut tried)).await {
                    Ok(true) => continue,
                    Ok(false) => {}
                    // Verify runs them all the same.
                    Err(error) => {
                        tracing::warn!(run_id = %self.run.id, %error, "checking finished repositories during Build");
                    }
                }
                ended.notified().await;
            }
        };
        tokio::join!(tasks, checks).0
    }

    /// Verify the checks whose repositories are finished; false when there is
    /// none. Each is `tried` once: what Otto cannot decide waits for Verify.
    async fn early_round(&self, tried: &mut HashSet<Id>) -> Result<bool> {
        let ready: Vec<ThreadFlowCheck> = (self.service.store)
            .change(&self.run.id, |snap, _| {
                if !self.live(snap) || snap.run.status != RunStatus::Running {
                    return Ok(Vec::new());
                }
                // What the lead may still change is not verified yet.
                let Some(held) = self.repos_held(&snap.run) else {
                    return Ok(Vec::new());
                };
                let mut busy = BTreeSet::new();
                for task in snap.tasks.iter().filter(|t| !finished(t)) {
                    let Some((rel, _)) = self.repo.holding(&task.owned_files) else {
                        return Ok(Vec::new());
                    };
                    busy.insert(rel.to_string());
                }
                // With nothing left to build, Verify is next.
                if busy.is_empty() {
                    return Ok(Vec::new());
                }
                busy.extend(held);
                let now = Utc::now();
                let mut ready = Vec::new();
                for c in &mut snap.checks {
                    if tried.contains(&c.id)
                        || !otto_runs(c)
                        || c.source == OLD_ERRORS
                        || !unverified(c)
                        || (snap.tasks.iter())
                            .any(|t| c.task_ids.contains(&t.id) && t.status != TaskStatus::Done)
                        || self
                            .check_repos(c, &snap.tasks)
                            .is_none_or(|on| !on.is_disjoint(&busy))
                    {
                        continue;
                    }
                    c.status = CheckStatus::Pending;
                    c.updated_at = now;
                    ready.push(c.clone());
                }
                Ok(ready)
            })
            .await?;
        if ready.is_empty() {
            return Ok(false);
        }
        tried.extend(ready.iter().map(|c| c.id.clone()));
        let snap = self.service.store.snapshot(&self.run.id).await?;
        let scope = Scope::early(&ready)?;
        otto_core::heap(|| self.verify_round(&scope, ready, &snap)).await
    }

    /// The repositories the result of check `c` depends on: those of its
    /// tasks and those its command names. `None` when that is not known.
    pub(super) fn check_repos(
        &self,
        c: &ThreadFlowCheck,
        tasks: &[ThreadFlowTask],
    ) -> Option<BTreeSet<String>> {
        let command = c.command.as_deref().unwrap_or_default();
        // A name inside another word only makes it wait for that one too.
        let mut on: BTreeSet<String> = (self.repo.repos.keys())
            .filter(|rel| command.contains(rel.as_str()))
            .cloned()
            .collect();
        if on.is_empty() {
            return None;
        }
        for task in tasks.iter().filter(|t| c.task_ids.contains(&t.id)) {
            on.insert(self.repo.holding(&task.owned_files)?.0.to_string());
        }
        Some(on)
    }

    /// At the start of Verify: a result from Build stands when nothing in the
    /// check's repositories changed since. Any other check starts again, and
    /// what it spent then does not count.
    pub(super) async fn settle_early(&self) -> Result<()> {
        let snap = self.service.store.snapshot(&self.run.id).await?;
        let mut early: HashMap<Id, Value> = HashMap::new();
        for c in &snap.checks {
            let key = early_key(&c.id);
            if let Some(then) = self.service.store.checkpoint(&self.run.id, &key).await?
                && !then.is_null()
            {
                early.insert(c.id.clone(), then);
            }
        }
        let now = match early.is_empty() {
            true => HashMap::new(),
            false => split_stamp(&self.stamp().await?.unwrap_or_default())
                .into_iter()
                .collect(),
        };
        (self.service.store)
            .change(&self.run.id, |snap, out| {
                if !self.live(snap) {
                    return Ok(());
                }
                for c in snap.checks.iter_mut().filter(|c| {
                    c.kind != CheckKind::Human
                        && matches!(c.status, CheckStatus::Passed | CheckStatus::Failed)
                }) {
                    let then = early.get(&c.id).and_then(Value::as_str);
                    let stands = then.is_some_and(|then| {
                        let then = split_stamp(then);
                        (self.check_repos(c, &snap.tasks))
                            .is_some_and(|on| on.iter().all(|rel| then.get(rel) == now.get(rel)))
                    });
                    if stands {
                        if c.status == CheckStatus::Passed {
                            checkpoint(out, &self.key(&ran_tree_key(&c.id)), then);
                        }
                    } else if then.is_some() || unverified(c) {
                        // A pass or failure of a task's own verification is not
                        // final: the integrated tree is verified again.
                        if then.is_some() {
                            c.rounds_allowed += 1;
                        }
                        c.status = CheckStatus::Pending;
                        c.updated_at = Utc::now();
                    }
                }
                for id in early.keys() {
                    checkpoint(out, &early_key(id), json!(null));
                }
                Ok(())
            })
            .await
    }
}
