use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use chrono::Utc;
use futures_util::{StreamExt, stream};
use otto_core::{Error, Id, Result};
use serde_json::json;

use super::{GateCheck, Stage, TaskDraft, Verification, agents::Call, sanitize_llm_finding};
use crate::service::{checkpoint, record_finding};
use crate::token_opt::{clip, delta_review, is_owned, owned_path, prepare_worktree, tree};
use crate::types::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GateOutcome {
    Cancelled,
    Passed,
    SkippedNoCheckout,
}

impl Stage<'_> {
    pub(super) async fn gate(&self, key: &str) -> Result<GateOutcome> {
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
            return Ok(GateOutcome::Passed);
        }
        let checkout: Option<PathBuf> =
            if let (Some(root), Some(stamp)) = (self.repo.root.as_deref(), stamp.as_deref()) {
                let path = self
                    .service
                    .worktrees
                    .join(&self.run.id)
                    .join(format!("gate-{stamp}"));
                // Always start each unverified gate attempt from a clean worktree of
                // `stamp` and never reuse a stale receipt from a discarded checkout.
                if path.is_dir() {
                    self.service.remove_checkout(Path::new(root), &path).await;
                }
                prepare_worktree(Path::new(root), &path, stamp).await?;
                Some(path)
            } else {
                None
            };
        // A read-only flow outside a Git checkout cannot spawn a shell-enabled
        // isolated worktree, so there is no executable build gate to run.
        if self.run.config.read_only && checkout.is_none() {
            return Ok(GateOutcome::SkippedNoCheckout);
        }
        let prompt = concat!(
            "BUILD & TEST GATE FOR THE CURRENT WORKING COPY ONLY. ",
            "Any implementation edits are already applied in this isolated worktree (staged or unstaged). ",
            "Do NOT re-reproduce the original bug against HEAD or prior commits, and do NOT modify source files. ",
            "Read repo build instructions, then run the relevant project build and tests locally ",
            "(and lint when the preset calls for it) against the CURRENT files in this worktree. ",
            "Run each verification command as its own separate command from the worktree root ",
            "(optional `cd ./<subdir> && <cmd>` and `2>&1` are fine; ",
            "do NOT chain multiple checks with '&&', ';', '||', or pipes '|') ",
            "so each check's real exit status is attested. ",
            "Use CARGO_INCREMENTAL=0 for Cargo. ",
            "Return checks: [{command,passed,evidence}] with each executed verification command verbatim, ",
            "its exit status, and concise output. Include at least one executed check on the current working copy. ",
            "Report failures of the current working copy as passed:false."
        );
        let gate_job = stamp
            .as_ref()
            .map_or_else(|| key.to_string(), |stamp| format!("{key}-{stamp}"));
        // Never reuse a cached worker receipt from a previously discarded gate checkout;
        // a validated pass already returned above via the `build-gate` tree checkpoint.
        self.mark(&gate_job, serde_json::Value::Null).await?;
        let mut call = Call::new(AgentRole::Scanner, &gate_job, prompt)
            .heavy(true)
            .gate(checkout.as_deref());
        if checkout.is_some() || !self.run.config.read_only {
            call = call.write();
        }
        let Some(result) = self.call(call).await? else {
            return Ok(GateOutcome::Cancelled);
        };
        let gate_root = checkout
            .as_deref()
            .unwrap_or_else(|| Path::new(&self.run.cwd));
        if let Some(reason) = validate_gate_checks(
            &result.report.checks,
            &result.completed_commands,
            Some(gate_root),
        ) {
            // Clear the cached gate receipt and discard the checkout so Continue / retry
            // runs fresh against a clean worktree of `stamp`.
            self.mark(&gate_job, serde_json::Value::Null).await?;
            if let (Some(root), Some(path)) = (self.repo.root.as_deref(), checkout.as_deref()) {
                self.service.remove_checkout(Path::new(root), path).await;
            }
            return Err(Error::Conflict(format!(
                "build/test gate did not pass with evidence. {}",
                clip(&reason, 2000)
            )));
        }
        if let (Some(checkout), Some(stamp)) = (&checkout, &stamp)
            && tree(checkout).await? != *stamp
        {
            // Clear the cached receipt and remove the dirty checkout so
            // Continue re-runs the gate in a fresh worktree of `stamp`.
            self.mark(&gate_job, serde_json::Value::Null).await?;
            if let Some(root) = self.repo.root.as_deref() {
                self.service
                    .remove_checkout(Path::new(root), checkout)
                    .await;
            }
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
        Ok(GateOutcome::Passed)
    }

    pub(super) async fn review_round(&self, round: u32, need_gate: bool) -> Result<bool> {
        let done_key = format!("review-{round}-recorded");
        if self.prior(&done_key).await?.is_some() {
            return Ok(true);
        }
        if need_gate
            && matches!(
                self.gate(&format!("gate-{round}")).await?,
                GateOutcome::Cancelled
            )
        {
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
                                if let Some(clean) = sanitize_llm_finding(finding) {
                                    record_finding(snap, clean)?;
                                }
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
            let base_prompt = format!(
                "Independently validate each claim against the implementation. Return verifications: [{{id,status,note}}]. \
                 For unverified claims use verified for a real issue or refuted for a false claim. \
                 For fixed or previously verified claims use reverified only if the issue is now resolved, or verified if it still stands. \
                 Include specific code evidence in each note. Provide every id exactly once.\n{}",
                json!(findings),
            );
            // Reuse the receipt only for the same batch and input states.
            use sha2::{Digest, Sha256};
            let batch = Sha256::digest(serde_json::to_vec(&findings)?);
            let batch: String = batch.iter().map(|byte| format!("{byte:02x}")).collect();
            let base_job = format!("{key}-{chunk}-{batch}");
            let mut repair_err: Option<String> = None;
            for attempt in 0..2 {
                let job = if attempt == 0 {
                    base_job.clone()
                } else {
                    format!("{base_job}-repair")
                };
                let prompt = if let Some(err) = repair_err.as_deref() {
                    format!(
                        "{base_prompt}\n\nVALIDATION CORRECTION: Your previous verification response was rejected ({err}). Return EVERY listed finding id exactly once with a valid status and non-empty code evidence in `note`."
                    )
                } else {
                    base_prompt.clone()
                };
                let Some(receipt) = self
                    .call(
                        Call::new(AgentRole::Skeptic, &job, &prompt)
                            .delta(round > 1 && self.run.config.delta_only_rereviews),
                    )
                    .await?
                else {
                    return Ok((findings, None));
                };
                match validate_verifications(&findings, receipt.report.verifications) {
                    Ok(validated) => return Ok((findings, Some(validated))),
                    Err(err) => {
                        self.mark(&job, serde_json::Value::Null).await?;
                        if attempt == 0 {
                            repair_err = Some(err.public_message());
                            continue;
                        }
                        return Err(err);
                    }
                }
            }
            unreachable!()
        }))
        .buffered(self.parallel_agents())
        .collect::<Vec<_>>()
        .await
        .into_iter()
        .collect::<Result<Vec<_>>>()?;
        if results.iter().any(|(_, r)| r.is_none()) {
            return Ok(false);
        }
        self.service
            .store
            .change(&self.run.id, |snap, _| {
                if !self.live(snap) {
                    return Ok(());
                }
                for (findings, validated) in results {
                    let Some(mut verified) = validated else {
                        continue;
                    };
                    for original in findings {
                        let Some(v) = verified.remove(&original.id) else {
                            continue;
                        };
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

fn validate_verifications(
    findings: &[ThreadFlowFinding],
    verifications: Vec<Verification>,
) -> Result<HashMap<Id, Verification>> {
    let count = verifications.len();
    let mut verified: HashMap<Id, Verification> = verifications
        .into_iter()
        .map(|r| (r.id.clone(), r))
        .collect();
    if verified.len() != count {
        return Err(Error::Upstream(
            "skeptic returned a duplicate finding id".into(),
        ));
    }
    let mut accepted = HashMap::with_capacity(findings.len());
    for original in findings {
        let v = verified
            .remove(&original.id)
            .ok_or_else(|| Error::Upstream(format!("skeptic omitted finding {}", original.id)))?;
        let allowed = match original.status {
            FindingStatus::Fixed | FindingStatus::Verified => {
                matches!(
                    v.status,
                    FindingStatus::Reverified | FindingStatus::Verified
                )
            }
            _ => matches!(v.status, FindingStatus::Verified | FindingStatus::Refuted),
        };
        if !allowed || v.note.trim().is_empty() {
            return Err(Error::Upstream(format!(
                "skeptic supplied no valid evidence for {}",
                original.id
            )));
        }
        accepted.insert(original.id.clone(), v);
    }
    if !verified.is_empty() {
        return Err(Error::Upstream(
            "skeptic returned an unknown finding id".into(),
        ));
    }
    Ok(accepted)
}

pub(crate) fn validate_gate_checks(
    checks: &[GateCheck],
    completed_commands: &[String],
    root: Option<&Path>,
) -> Option<String> {
    if checks.is_empty() {
        return Some("no executed checks were reported".into());
    }
    let mut problems = Vec::new();
    for check in checks {
        let cmd = check.command.trim();
        let ev = check.evidence.trim();
        if !check.passed {
            problems.push(format!("{cmd}: {ev}"));
        } else if cmd.is_empty() || ev.is_empty() {
            problems.push(format!("check '{cmd}' omitted command or evidence"));
        } else if !command_matches_any_evidence_in(cmd, completed_commands, root) {
            problems.push(format!(
                "check command '{cmd}' has no matching executed command"
            ));
        }
    }
    if problems.is_empty() {
        None
    } else {
        Some(problems.join("\n"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShellOp {
    And,
    Or,
    Pipe,
    Seq,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AttestedCommand {
    cd: Option<String>,
    env: Vec<String>,
    argv: Vec<String>,
}

const BENIGN_GATE_ENV_KEYS: &[&str] = &[
    "CARGO_INCREMENTAL",
    "RUST_BACKTRACE",
    "NO_COLOR",
    "CLICOLOR",
    "FORCE_COLOR",
    "CI",
    "TERM",
    "LANG",
    "LC_ALL",
];

fn is_benign_gate_env(kv: &str) -> bool {
    kv.split_once('=')
        .is_some_and(|(k, _)| BENIGN_GATE_ENV_KEYS.contains(&k))
}

#[cfg(test)]
pub(crate) fn command_matches_any_evidence(reported: &str, executed: &[String]) -> bool {
    command_matches_any_evidence_in(reported, executed, None)
}

pub(crate) fn command_matches_any_evidence_in(
    reported: &str,
    executed: &[String],
    root: Option<&Path>,
) -> bool {
    let rep_trimmed = reported.trim();
    if rep_trimmed.is_empty() {
        return false;
    }
    // Always run the same operator-safety attestation on both reported and
    // executed commands (no raw-string bypass for masked pipes or conditionals).
    let rep_cmds = attested_commands(rep_trimmed);
    if rep_cmds.is_empty() {
        return false;
    }
    if let Some(root) = root {
        let Ok(canon_root) = std::fs::canonicalize(root) else {
            return false;
        };
        for rep in &rep_cmds {
            if let Some(sub) = rep.cd.as_deref() {
                let Ok(canon_sub) = std::fs::canonicalize(root.join(sub)) else {
                    return false;
                };
                if !canon_sub.starts_with(&canon_root) {
                    return false;
                }
            }
        }
    }
    let exec_cmds: Vec<AttestedCommand> = executed
        .iter()
        .flat_map(|cmd| attested_commands(cmd))
        .collect();
    rep_cmds.iter().all(|rep| {
        exec_cmds.iter().any(|ex| {
            ex.argv == rep.argv
                && ex.cd == rep.cd
                && rep.env.iter().all(|kv| ex.env.contains(kv))
                && ex
                    .env
                    .iter()
                    .all(|kv| rep.env.contains(kv) || is_benign_gate_env(kv))
        })
    })
}

fn join_line_continuations(cmd: &str) -> String {
    let mut out = String::with_capacity(cmd.len());
    let mut chars = cmd.chars().peekable();
    let mut in_single = false;
    while let Some(ch) = chars.next() {
        if ch == '\'' {
            in_single = !in_single;
            out.push(ch);
            continue;
        }
        if !in_single && ch == '\\' {
            if chars.peek() == Some(&'\n') {
                chars.next();
                continue;
            }
            if chars.peek() == Some(&'\r') {
                let mut clone = chars.clone();
                clone.next();
                if clone.peek() == Some(&'\n') {
                    chars.next();
                    chars.next();
                    continue;
                }
            }
        }
        out.push(ch);
    }
    out
}

fn unwrap_shell_wrapper(cmd: &str) -> (Vec<String>, String) {
    let mut outer_env = Vec::new();
    let mut current = join_line_continuations(cmd.trim());
    for _ in 0..2 {
        // Never unwrap a shell `-c` wrapper if the outer command itself has
        // pipelines, conditionals, sequences, or trailing tokens (e.g.
        // `/bin/zsh -lc 'cargo test' | tail -5` or `... || true`).
        let outer_ops = split_shell_ops(&current);
        if outer_ops.len() != 1 || outer_ops[0].1.is_some() {
            break;
        }
        let tokens = shell_tokens(&current);
        let mut idx = 0;
        let mut step_env = Vec::new();
        while idx < tokens.len() {
            if tokens[idx] == "env" {
                idx += 1;
                continue;
            }
            if is_env_assignment(&tokens[idx]) {
                step_env.push(tokens[idx].clone());
                idx += 1;
                continue;
            }
            break;
        }
        if idx + 3 == tokens.len() {
            let bin = Path::new(&tokens[idx])
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(&tokens[idx]);
            if matches!(bin, "sh" | "bash" | "zsh" | "dash")
                && matches!(
                    tokens[idx + 1].as_str(),
                    "-c" | "-lc" | "-cl" | "-ec" | "-ce"
                )
            {
                outer_env.extend(step_env);
                current = join_line_continuations(tokens[idx + 2].trim());
                continue;
            }
        }
        break;
    }
    (outer_env, current)
}

fn push_op_segment(
    out: &mut Vec<(String, Option<ShellOp>, bool)>,
    buf: &mut String,
    op: Option<ShellOp>,
) {
    let raw = buf.trim();
    let closes_subshell = raw.ends_with(')');
    let mut seg = raw;
    while seg.starts_with('(') && seg.ends_with(')') && seg.len() > 2 {
        seg = seg[1..seg.len() - 1].trim();
    }
    let open = seg.chars().filter(|&c| c == '(').count();
    let close = seg.chars().filter(|&c| c == ')').count();
    if open > close {
        seg = seg.trim_start_matches('(').trim();
    } else if close > open {
        seg = seg.trim_end_matches(')').trim();
    }
    if !seg.is_empty() {
        out.push((seg.to_string(), op, closes_subshell));
    } else if let Some(last) = out.last_mut()
        && last.1.is_none()
    {
        last.1 = op;
        last.2 |= closes_subshell;
    }
    buf.clear();
}

fn split_shell_ops(cmd: &str) -> Vec<(String, Option<ShellOp>, bool)> {
    let mut out = Vec::new();
    let mut buf = String::new();
    let mut chars = cmd.chars().peekable();
    let mut quote: Option<char> = None;
    while let Some(ch) = chars.next() {
        match quote {
            Some('\'') => {
                if ch == '\'' {
                    quote = None;
                }
                buf.push(ch);
            }
            Some('"') => {
                if ch == '\\' {
                    buf.push(ch);
                    if let Some(next) = chars.next() {
                        buf.push(next);
                    }
                } else {
                    if ch == '"' {
                        quote = None;
                    }
                    buf.push(ch);
                }
            }
            None => match ch {
                '\'' | '"' => {
                    quote = Some(ch);
                    buf.push(ch);
                }
                '\\' => {
                    buf.push(ch);
                    if let Some(next) = chars.next() {
                        buf.push(next);
                    }
                }
                ';' | '\n' => {
                    push_op_segment(&mut out, &mut buf, Some(ShellOp::Seq));
                }
                '|' => {
                    let op = if chars.peek() == Some(&'|') {
                        chars.next();
                        ShellOp::Or
                    } else {
                        ShellOp::Pipe
                    };
                    push_op_segment(&mut out, &mut buf, Some(op));
                }
                '&' if chars.peek() == Some(&'&') => {
                    chars.next();
                    push_op_segment(&mut out, &mut buf, Some(ShellOp::And));
                }
                _ => buf.push(ch),
            },
            _ => unreachable!(),
        }
    }
    push_op_segment(&mut out, &mut buf, None);
    out
}

fn is_shell_control_keyword(word: &str) -> bool {
    matches!(
        word,
        "!" | "if"
            | "then"
            | "elif"
            | "else"
            | "fi"
            | "while"
            | "until"
            | "for"
            | "case"
            | "exit"
            | "exec"
            | "return"
            | "eval"
            | "source"
            | "."
            | "trap"
            | "builtin"
    )
}

/// Extracts the single simple command whose exit-0 completion is strictly
/// attested by the enclosing shell command exiting 0: a single invocation
/// (optionally preceded only by `cd <dir> &&`). Any multi-command chain,
/// `|`, `;`, `\n`, `||`, or shell control/negation keyword disqualifies it.
fn attested_commands(cmd: &str) -> Vec<AttestedCommand> {
    let (outer_env, unwrapped) = unwrap_shell_wrapper(cmd);
    let segments = split_shell_ops(&unwrapped);
    if segments.is_empty()
        || segments
            .iter()
            .any(|(_, op, _)| matches!(op, Some(ShellOp::Pipe | ShellOp::Seq | ShellOp::Or)))
    {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut cd: Option<String> = None;

    for (seg, _, closes_subshell) in &segments {
        let Some((mut env, argv)) = parse_simple_command(seg) else {
            return Vec::new();
        };
        if argv.is_empty() || is_shell_control_keyword(&argv[0]) {
            return Vec::new();
        }
        if argv[0] == "cd" {
            // Only a leading `cd ./<subdir> && <cmd>` strictly inside the checkout is permitted;
            // requiring the explicit `./` prefix ensures POSIX shells never consult `CDPATH`.
            if !out.is_empty() || cd.is_some() || *closes_subshell || argv.len() != 2 {
                return Vec::new();
            }
            let raw_dir = argv[1].trim();
            if raw_dir == "." || raw_dir == "./" {
                continue;
            }
            if !raw_dir.starts_with("./") {
                return Vec::new();
            }
            let clean_dir = crate::token_opt::normalize_owned_path(raw_dir);
            if clean_dir.starts_with('-') || !owned_path(&clean_dir) {
                return Vec::new();
            }
            cd = Some(clean_dir);
            continue;
        }
        // Exactly one non-`cd` command per shell invocation: no earlier command
        // (including `command exit 0 && ...`) can terminate the shell early.
        if !out.is_empty() {
            return Vec::new();
        }
        for kv in &outer_env {
            if !env.contains(kv) {
                env.push(kv.clone());
            }
        }
        out.push(AttestedCommand {
            cd: cd.clone(),
            env,
            argv,
        });
    }
    out
}

fn shell_tokens(seg: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut in_token = false;
    let mut quote: Option<char> = None;
    let mut chars = seg.chars().peekable();
    while let Some(ch) = chars.next() {
        match quote {
            Some('\'') => {
                if ch == '\'' {
                    quote = None;
                } else {
                    cur.push(ch);
                }
            }
            Some('"') => {
                if ch == '\\' {
                    if let Some(next) = chars.next() {
                        cur.push(next);
                    }
                } else if ch == '"' {
                    quote = None;
                } else {
                    cur.push(ch);
                }
            }
            None => match ch {
                '\'' | '"' => {
                    quote = Some(ch);
                    in_token = true;
                }
                '\\' => {
                    in_token = true;
                    if let Some(next) = chars.next() {
                        cur.push(next);
                    }
                }
                c if c.is_ascii_whitespace() => {
                    if in_token {
                        tokens.push(std::mem::take(&mut cur));
                        in_token = false;
                    }
                }
                _ => {
                    in_token = true;
                    cur.push(ch);
                }
            },
            _ => unreachable!(),
        }
    }
    if in_token {
        tokens.push(cur);
    }
    tokens
}

fn is_env_assignment(tok: &str) -> bool {
    let Some((name, _)) = tok.split_once('=') else {
        return false;
    };
    !name.is_empty()
        && name
            .bytes()
            .enumerate()
            .all(|(i, b)| b == b'_' || b.is_ascii_alphabetic() || (i > 0 && b.is_ascii_digit()))
}

fn is_redirection_op(tok: &str) -> bool {
    matches!(
        tok,
        ">" | ">>" | "1>" | "1>>" | "2>" | "2>>" | "&>" | "&>>" | "<"
    )
}

fn is_attached_redirection(tok: &str) -> bool {
    tok.starts_with('>')
        || tok.starts_with("1>")
        || tok.starts_with("2>")
        || tok.starts_with("&>")
        || tok.starts_with("<")
}

fn parse_simple_command(seg: &str) -> Option<(Vec<String>, Vec<String>)> {
    let raw = shell_tokens(seg);
    if raw.is_empty() {
        return None;
    }
    let mut env = Vec::new();
    let mut argv = Vec::new();
    let mut i = 0;
    while i < raw.len() {
        let tok = &raw[i];
        if is_redirection_op(tok) {
            i += 2;
            continue;
        }
        if is_attached_redirection(tok) {
            i += 1;
            continue;
        }
        if argv.is_empty() {
            if tok == "env" {
                i += 1;
                continue;
            }
            if is_env_assignment(tok) {
                env.push(tok.clone());
                i += 1;
                continue;
            }
        }
        argv.push(tok.clone());
        i += 1;
    }
    if argv.is_empty() {
        None
    } else {
        Some((env, argv))
    }
}
