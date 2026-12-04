use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use chrono::Utc;
use futures_util::{StreamExt, stream};
use otto_core::{Error, Id, Result};
use serde_json::json;

use super::{Stage, TaskDraft, agents::Call};
use crate::service::{checkpoint, record_finding};
use crate::token_opt::{clip, delta_review, is_owned, owned_path, prepare_worktree, tree};
use crate::types::*;

impl Stage<'_> {
    pub(super) async fn gate(&self, key: &str) -> Result<bool> {
        let stamp = if let Some(root) = self.repo.root.as_deref() {
            Some(tree(Path::new(root)).await?)
        } else {
            None
        };
        let existing = self
            .service
            .store
            .checkpoint(&self.run.id, "build-gate")
            .await?;
        if stamp.is_some() && existing == Some(json!(stamp)) {
            return Ok(true);
        }
        let checkout: Option<PathBuf> =
            if let (Some(root), Some(stamp)) = (self.repo.root.as_deref(), stamp.as_deref()) {
                let path = self
                    .service
                    .worktrees
                    .join(&self.run.id)
                    .join(format!("gate-{stamp}"));
                if !path.is_dir() {
                    prepare_worktree(Path::new(root), &path, stamp).await?;
                }
                Some(path)
            } else {
                None
            };
        let prompt = concat!(
            "Read repo build instructions. Run the relevant project build and tests locally, ",
            "and lint when the preset calls for it. Use CARGO_INCREMENTAL=0 for Cargo. ",
            "Do not change source to pass the gate. Return checks: [{command,passed,evidence}] ",
            "with the executed command verbatim, exit status and concise output. ",
            "Include at least one executed check. Report failures as passed:false."
        );
        let gate_job = stamp
            .as_ref()
            .map_or_else(|| key.to_string(), |stamp| format!("{key}-{stamp}"));
        let mut call = Call::new(AgentRole::Scanner, &gate_job, prompt)
            .heavy(true)
            .gate(checkout.as_deref());
        if checkout.is_some() || !self.run.config.read_only {
            call = call.write();
        }
        let Some(result) = self.call(call).await? else {
            return Ok(false);
        };
        if result.report.checks.is_empty()
            || result.report.checks.iter().any(|check| {
                !check.passed
                    || check.command.trim().is_empty()
                    || check.evidence.trim().is_empty()
                    || !result
                        .completed_commands
                        .iter()
                        .any(|command| command.trim() == check.command.trim())
            })
        {
            let evidence = result
                .report
                .checks
                .iter()
                .filter(|c| !c.passed)
                .map(|c| format!("{}: {}", c.command, c.evidence))
                .collect::<Vec<_>>()
                .join("\n");
            return Err(Error::Conflict(format!(
                "build/test gate did not pass with evidence. {}",
                clip(&evidence, 2000)
            )));
        }
        if let (Some(checkout), Some(stamp)) = (&checkout, &stamp)
            && tree(checkout).await? != *stamp
        {
            return Err(Error::Conflict(
                "build gate changed source in its isolated checkout".into(),
            ));
        }
        self.service
            .store
            .change(&self.run.id, |snap, out| {
                if self.live(snap) {
                    checkpoint(out, "build-gate", stamp);
                }
                Ok(())
            })
            .await?;
        if let (Some(root), Some(path)) = (self.repo.root.as_deref(), checkout.as_deref()) {
            self.service.remove_checkout(Path::new(root), path).await;
        }
        Ok(true)
    }

    pub(super) async fn review_round(&self, round: u32, need_gate: bool) -> Result<bool> {
        let done_key = format!("review-{round}-recorded");
        if self.prior(&done_key).await?.is_some() {
            return Ok(true);
        }
        if need_gate && !self.gate(&format!("gate-{round}")).await? {
            return Ok(false);
        }
        let tree_key = format!("review:{round}:tree");
        let mut scope =
            "Review the integrated repository and the user's requested scope.".to_string();
        let mut saved = 0;
        let mut review_tree = None;
        if let (Some(root), Some(base)) = (self.repo.root.as_deref(), self.repo.baseline.as_deref())
        {
            let root = Path::new(root);
            let current = tree(root).await?;
            if need_gate
                && self
                    .service
                    .store
                    .checkpoint(&self.run.id, "build-gate")
                    .await?
                    != Some(json!(current))
            {
                return Err(Error::Conflict(
                    "the checkout changed after the build gate".into(),
                ));
            }
            if self.run.config.delta_only_rereviews && round > 1 {
                let prior = self
                    .service
                    .store
                    .checkpoint(&self.run.id, &format!("review:{}:tree", round - 1))
                    .await?;
                let prior = prior
                    .as_ref()
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| {
                        Error::Conflict(
                            "the preceding review has no source checkpoint for delta review".into(),
                        )
                    })?;
                (scope, saved) = delta_review(root, prior, &current, base).await?;
            }
            review_tree = Some(current);
        } else if self.run.config.delta_only_rereviews && round > 1 {
            return Err(Error::Conflict(
                "delta re-review requires a Git checkout".into(),
            ));
        }
        let checkpoint_tree = self.prior(&format!("review-{round}-source")).await?;
        if let Some(previous) = checkpoint_tree {
            if previous != json!(review_tree) {
                return Err(Error::Conflict(
                    "the checkout changed since this review started".into(),
                ));
            }
        } else {
            self.mark(&format!("review-{round}-source"), json!(review_tree))
                .await?;
        }
        self.service
            .store
            .change(&self.run.id, |snap, _| {
                if self.live(snap) {
                    snap.run.current_iteration = round;
                    if let Some(step) = snap.steps.iter_mut().find(|s| s.id == self.step.id) {
                        step.iteration = round;
                    }
                }
                Ok(())
            })
            .await?;
        let delta_only = self.run.config.delta_only_rereviews && round > 1;
        let lens_count = self.run.config.review_lenses.len() as u64;
        let receipts = stream::iter(self.run.config.review_lenses.clone().into_iter().map(|lens| {
            let scope = &scope;
            async move {
                let prompt = format!(
                    "Review only the {lens} lens. {scope}\nReturn findings: [{{severity, title, file_path, line_start, symbol, claim, evidence, lens}}].                      Severity is blocker, major, minor or note. Include concrete evidence or return an empty array.",
                );
                let key = format!("lens-{round}-{lens}");
                self.call(Call::new(AgentRole::LensReviewer, &key, &prompt).lens(&lens).delta(delta_only)).await
                    .map(|receipt| (lens, receipt))
            }
        })).buffered(self.parallel_agents()).collect::<Vec<_>>().await
            .into_iter().collect::<Result<Vec<_>>>()?;
        if receipts.iter().any(|(_, r)| r.is_none()) {
            return Ok(false);
        }
        if let (Some(root), Some(expected)) = (&self.repo.root, &review_tree)
            && tree(Path::new(root)).await? != *expected
        {
            return Err(Error::Conflict("the checkout changed during review".into()));
        }
        self.service
            .store
            .change(&self.run.id, |snap, out| {
                if self.live(snap) {
                    for (lens, receipt) in receipts {
                        if let Some(r) = receipt {
                            for mut finding in r.report.findings {
                                finding.lens.clone_from(&lens);
                                finding.round = Some(round);
                                finding.reviewer_session_id = r.session.clone();
                                record_finding(snap, finding)?;
                            }
                        }
                    }
                    if let Some(tree) = review_tree {
                        checkpoint(out, &tree_key, tree);
                    }
                    let m = &mut snap.run.metrics;
                    m.tokens_saved_estimate = m
                        .tokens_saved_estimate
                        .saturating_add(saved.saturating_mul(lens_count));
                    checkpoint(out, &format!("review:{round}:recorded"), true);
                    checkpoint(out, &self.key(&done_key), true);
                }
                Ok(())
            })
            .await?;
        Ok(true)
    }

    pub(super) async fn verify(&self, round: u32, key: &str) -> Result<bool> {
        let snap = self.service.store.snapshot(&self.run.id).await?;
        let hardening_review = self.spec.key == "verify_audit";
        let candidates: Vec<_> = snap
            .findings
            .into_iter()
            .filter(|f| {
                f.round <= round
                    && f.duplicate_of.is_none()
                    && (matches!(f.status, FindingStatus::Unverified | FindingStatus::Fixed)
                        || (hardening_review
                            && f.round < round
                            && f.status == FindingStatus::Verified))
            })
            .collect();
        let batches: Vec<_> = candidates.chunks(12).map(<[_]>::to_vec).collect();
        let results = stream::iter(batches.into_iter().enumerate().map(|(chunk, findings)| async move {
            let prompt = format!(
                "Independently validate each claim against the implementation. Return verifications: [{{id,status,note}}].                  For unverified claims use verified for a real issue or refuted for a false claim.                  For fixed or previously verified claims use reverified only if the issue is now resolved, or verified if it still stands.                  Include specific code evidence in each note. Provide every id exactly once.\n{}",
                json!(findings),
            );
            // Reuse the receipt only for the same batch and input states.
            use sha2::{Digest, Sha256};
            let batch = Sha256::digest(serde_json::to_vec(&findings)?);
            let batch: String = batch.iter().map(|byte| format!("{byte:02x}")).collect();
            let job = format!("{key}-{chunk}-{batch}");
            self.call(Call::new(AgentRole::Skeptic, &job, &prompt).delta(round > 1 && self.run.config.delta_only_rereviews)).await.map(|r| (findings, r))
        })).buffered(self.parallel_agents()).collect::<Vec<_>>().await
            .into_iter().collect::<Result<Vec<_>>>()?;
        if results.iter().any(|(_, r)| r.is_none()) {
            return Ok(false);
        }
        self.service
            .store
            .change(&self.run.id, |snap, _| {
                if !self.live(snap) {
                    return Ok(());
                }
                for (findings, result) in results {
                    let Some(result) = result else { continue };
                    let count = result.report.verifications.len();
                    let mut verified: HashMap<_, _> = result
                        .report
                        .verifications
                        .into_iter()
                        .map(|r| (r.id.clone(), r))
                        .collect();
                    if verified.len() != count {
                        return Err(Error::Upstream(
                            "skeptic returned a duplicate finding id".into(),
                        ));
                    }
                    for original in findings {
                        let v = verified.remove(&original.id).ok_or_else(|| {
                            Error::Upstream(format!("skeptic omitted finding {}", original.id))
                        })?;
                        let allowed = match original.status {
                            FindingStatus::Fixed | FindingStatus::Verified => matches!(
                                v.status,
                                FindingStatus::Reverified | FindingStatus::Verified
                            ),
                            _ => {
                                matches!(v.status, FindingStatus::Verified | FindingStatus::Refuted)
                            }
                        };
                        if !allowed || v.note.trim().is_empty() {
                            return Err(Error::Upstream(format!(
                                "skeptic supplied no valid evidence for {}",
                                original.id
                            )));
                        }
                        if let Some(f) = snap
                            .findings
                            .iter_mut()
                            .find(|f| f.id == original.id && f.status == original.status)
                        {
                            f.status = v.status;
                            f.verifier_note = Some(v.note);
                            f.updated_at = Utc::now();
                        }
                    }
                    if !verified.is_empty() {
                        return Err(Error::Upstream(
                            "skeptic returned an unknown finding id".into(),
                        ));
                    }
                }
                Ok(())
            })
            .await?;
        Ok(true)
    }

    pub(super) async fn fix_loop(&self) -> Result<Option<String>> {
        let mut round = if let Some(value) = self.prior("fix-start-round").await? {
            serde_json::from_value(value)?
        } else {
            let round = self
                .service
                .store
                .run(&self.run.id)
                .await?
                .current_iteration
                .max(1);
            self.mark("fix-start-round", json!(round)).await?;
            round
        };
        let prior_steps = self.service.store.snapshot(&self.run.id).await?.steps;
        let has_review = self
            .service
            .store
            .checkpoint(&self.run.id, &format!("review:{round}:recorded"))
            .await?
            .is_some()
            || prior_steps.iter().take(self.step.step_order).any(|step| {
                step.status == StepStatus::Completed
                    && step.iteration == round
                    && self.run.config.steps[step.step_order].kind == StepKind::FullReview
            });
        if !has_review
            && !self
                .review_round(round, self.run.config.require_build_gate_before_review)
                .await?
        {
            return Ok(None);
        }
        if !self.verify(round, &format!("pre-fix-{round}")).await? {
            return Ok(None);
        }
        if self.run.config.read_only {
            return Ok(Some(format!("Verified review round {round}.")));
        }
        for _ in 0..self.run.config.review_fix_iterations {
            let tasks = self.split_fixes(round).await?;
            if tasks.is_empty() {
                break;
            }
            let snap = self.service.store.snapshot(&self.run.id).await?;
            let tasks = snap
                .tasks
                .into_iter()
                .filter(|t| tasks.contains(&t.id))
                .collect();
            if !self.fix_batch(tasks).await? {
                return Ok(None);
            }
            if !self.record_fixed(round).await? {
                return Ok(None);
            }
            round += 1;
            if !self
                .review_round(round, self.run.config.require_build_gate_before_review)
                .await?
                || !self.verify(round, &format!("verify-{round}")).await?
            {
                return Ok(None);
            }
        }
        Ok(Some(format!("Finished on verified review round {round}.")))
    }

    async fn split_fixes(&self, round: u32) -> Result<Vec<Id>> {
        let key = format!("fix-tasks-{round}");
        if let Some(prior) = self.prior(&key).await? {
            return Ok(serde_json::from_value(prior)?);
        }
        self.service
            .store
            .change(&self.run.id, |snap, out| {
                if !self.live(snap) {
                    return Ok(Vec::new());
                }
                let mut by_path: BTreeMap<String, Vec<usize>> = BTreeMap::new();
                for (index, f) in snap.findings.iter().enumerate() {
                    if f.status == FindingStatus::Verified
                        && f.round <= round
                        && owned_path(&f.file_path)
                    {
                        by_path.entry(f.file_path.clone()).or_default().push(index);
                    }
                }
                let groups = merge_overlaps(by_path);
                let mut tasks = Vec::new();
                for (path, indexes) in groups {
                    let description = indexes
                        .iter()
                        .map(|&index| {
                            let f = &snap.findings[index];
                            format!(
                                "{}: {}\nEvidence: {}\nSkeptic: {}",
                                f.title,
                                f.claim,
                                f.evidence,
                                f.verifier_note.as_deref().unwrap_or_default()
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n\n");
                    let task = self.task(
                        snap.tasks.len() + 1,
                        TaskDraft {
                            title: format!("Fix verified findings in {path}"),
                            description,
                            owned_files: vec![path],
                        },
                    );
                    for index in indexes {
                        let f = &mut snap.findings[index];
                        f.status = FindingStatus::Assigned;
                        f.assigned_task_id = Some(task.id.clone());
                        f.updated_at = Utc::now();
                    }
                    tasks.push(task.id.clone());
                    snap.tasks.push(task);
                }
                checkpoint(out, &self.key(&key), &tasks);
                Ok(tasks)
            })
            .await
    }

    async fn fix_batch(&self, tasks: Vec<ThreadFlowTask>) -> Result<bool> {
        let capacity = if self.repo.root.is_some() && self.run.config.max_worktrees > 1 {
            self.run.config.max_worktrees.min(self.parallel_agents())
        } else {
            1
        };
        let results = stream::iter(
            tasks
                .into_iter()
                .map(|task| async move { self.run_task(&task.id, true, false).await }),
        )
        .buffer_unordered(capacity)
        .collect::<Vec<_>>()
        .await;
        Ok(results
            .into_iter()
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .all(|done| done))
    }

    async fn record_fixed(&self, round: u32) -> Result<bool> {
        self.service
            .store
            .change(&self.run.id, |snap, _| {
                if !self.live(snap) {
                    return Ok(false);
                }
                for f in &mut snap.findings {
                    if f.round <= round
                        && f.status == FindingStatus::Assigned
                        && let Some(task) = snap.tasks.iter().find(|t| {
                            Some(&t.id) == f.assigned_task_id.as_ref()
                                && t.status == TaskStatus::Done
                        })
                    {
                        f.status = FindingStatus::Fixed;
                        f.fixer_session_id.clone_from(&task.assigned_session_id);
                        f.updated_at = Utc::now();
                    }
                }
                Ok(true)
            })
            .await
    }
}

fn merge_overlaps(by_path: BTreeMap<String, Vec<usize>>) -> BTreeMap<String, Vec<usize>> {
    let mut groups: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (path, mut indexes) in by_path {
        if let Some((_, owner)) = groups
            .iter_mut()
            .find(|(p, _)| is_owned(&path, std::slice::from_ref(*p)))
        {
            owner.append(&mut indexes);
        } else {
            groups.insert(path, indexes);
        }
    }
    groups
}
