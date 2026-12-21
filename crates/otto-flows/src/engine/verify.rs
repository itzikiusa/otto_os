//! The checklist loop of a Verify stage: verify open checks with evidence
//! the daemon observed, send failures to fixers, triage the checks that stay
//! stuck and wait for the person's decision.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use otto_core::{Id, Result};
use serde_json::json;

use super::agents::{Call, wait_for_human};
use super::moonshot;
use super::review::{command_folder, command_matches_any_evidence_in, fix_title};
use super::tasks::{MAX_TASK_FIXES, REVERT_CHECK};
use super::{GateCheck, Stage, TaskDraft, at};
use crate::executor::ObservedCommand;
use crate::service::{checkpoint, record_evidence};
use crate::token_opt::{clip, context_file, is_owned, tree};
use crate::types::*;

/// Where a verifier writes evidence files, inside its folder.
pub(crate) const EVIDENCE_DIR: &str = ".otto-flow-evidence";
const MAX_FILE_BYTES: u64 = 5 * 1024 * 1024;
const MAX_HTML_BYTES: u64 = 2 * 1024 * 1024;
const MAX_FILES: usize = 10;
const BATCH: usize = 12;
const IMAGES: &[&str] = &["png", "jpg", "jpeg", "gif", "webp"];
const TEXTS: &[&str] = &["json", "txt", "log", "md", "csv"];

/// Where one verification runs and how it is recorded.
pub(super) struct Scope {
    /// The checkpoint name of this verification: the round, or the task's.
    tag: String,
    /// The evidence round; 0 is a task's own verification before integration,
    /// which counts no attempt.
    round: u32,
    /// The tree to check out; `None` is the repository's current tree.
    stamp: Option<String>,
    /// The checks' commands must fail on `stamp` (the task's change reverted);
    /// recorded as evidence only.
    revert: bool,
}

/// What one verification established for one check.
struct Verdict {
    passed: bool,
    kind: EvidenceKind,
    summary: String,
    command: Option<String>,
    exit_code: Option<i32>,
    output_tail: String,
    value: Option<f64>,
    api: Option<ApiCheckRun>,
}

impl Stage<'_> {
    /// Verify the checklist until every check passed or was decided by the
    /// person; `review` gives each fix task a per-task review. `None` when
    /// the run stopped.
    pub(super) async fn verify_checks(&self, review: bool) -> Result<Option<String>> {
        let mut round: u32 = match self.prior("verify-round").await? {
            Some(value) => serde_json::from_value(value)?,
            None => 1,
        };
        // A pass or failure of a task's own verification is not final: the
        // integrated tree is verified again.
        self.service
            .store
            .change(&self.run.id, |snap, _| {
                for c in snap.checks.iter_mut().filter(|c| {
                    c.kind != CheckKind::Human
                        && matches!(c.status, CheckStatus::Passed | CheckStatus::Failed)
                        && c.evidence.last().is_some_and(|e| e.round == 0)
                }) {
                    c.status = CheckStatus::Pending;
                    c.updated_at = Utc::now();
                }
                Ok(())
            })
            .await?;
        loop {
            let snap = self.service.store.snapshot(&self.run.id).await?;
            if !self.live(&snap) {
                return Ok(None);
            }
            // OT-06.28: run public (non-held-out) checks first, and reserve
            // independent held-out behavioral checks for the final integrated
            // revision once public checks have settled.
            let pending_public: Vec<_> = snap
                .checks
                .iter()
                .filter(|c| {
                    !c.held_out && c.kind != CheckKind::Human && c.status == CheckStatus::Pending
                })
                .cloned()
                .collect();
            let has_open_public = snap.checks.iter().any(|c| {
                !c.held_out
                    && c.kind != CheckKind::Human
                    && matches!(c.status, CheckStatus::Pending | CheckStatus::Failed)
            });
            let pending: Vec<_> = if !pending_public.is_empty() {
                pending_public
            } else if !has_open_public {
                snap.checks
                    .iter()
                    .filter(|c| {
                        c.held_out && c.kind != CheckKind::Human && c.status == CheckStatus::Pending
                    })
                    .cloned()
                    .collect()
            } else {
                Vec::new()
            };
            if !pending.is_empty() {
                // Checks added or reopened after this round was recorded get a new one.
                if self
                    .prior(&format!("verify-{round}-recorded"))
                    .await?
                    .is_some()
                {
                    round = self.next_round(round).await?;
                } else if !Box::pin(self.verify_integrated(round, pending, &snap)).await? {
                    return Ok(None);
                }
                continue;
            }
            // A Moonshot target that misses goes back to the planner, not to a fixer.
            let explore = self
                .run
                .config
                .explore_on_miss
                .then(|| moonshot::target(&snap).map(|c| c.id.clone()))
                .flatten();
            let (mut fixable, mut stuck) = (Vec::new(), Vec::new());
            for c in snap
                .checks
                .iter()
                .filter(|c| c.status == CheckStatus::Failed)
            {
                let left = c.attempts < c.rounds_allowed
                    && !(explore.as_ref() == Some(&c.id)
                        && moonshot::flat(c, self.run.config.min_gain_pct));
                if !self.run.config.read_only && (c.kind == CheckKind::Human || left) {
                    fixable.push(c.clone());
                } else {
                    stuck.push(c.clone());
                }
            }
            if !stuck.is_empty() {
                if !Box::pin(self.triage(round, stuck)).await? {
                    return Ok(None);
                }
                continue;
            }
            if !fixable.is_empty() {
                // Other failures are fixed first; the target explores on its own.
                let is_target = |c: &ThreadFlowCheck| explore.as_ref() == Some(&c.id);
                let done = if fixable.len() == 1 && is_target(&fixable[0]) {
                    Box::pin(self.explore(round, fixable.remove(0))).await?
                } else {
                    fixable.retain(|c| !is_target(c));
                    Box::pin(self.fix_checks(round, fixable, review)).await?
                };
                if !done {
                    return Ok(None);
                }
                round = self
                    .prior("verify-round")
                    .await?
                    .map_or(Ok(round), serde_json::from_value)?;
                continue;
            }
            if snap
                .checks
                .iter()
                .any(|c| c.status == CheckStatus::NeedsDecision)
            {
                if !Box::pin(self.wait_for_decisions(&snap)).await? {
                    return Ok(None);
                }
                continue;
            }
            // Before settling, verify every non-human Passed check has evidence
            // cryptographically bound to the current integrated revision, check
            // inputs, and replay baseline. Any stale, mismatched, or tampered
            // evidence is invalidated back to Pending for re-verification.
            let current_revision = self.stamp().await?;
            let current_replay_baseline = self.replay_baseline_fingerprint().await?;
            let current_held_out_baseline = self.held_out_baseline_fingerprint().await?;
            let has_passed_replay = snap.checks.iter().any(|c| {
                !c.held_out
                    && c.kind != CheckKind::Human
                    && c.status == CheckStatus::Passed
                    && is_replay_check(c)
            });
            let replay_baseline_ok = if has_passed_replay {
                match &current_replay_baseline {
                    Some(fp) => self.verify_replay_baseline(fp).await.is_ok(),
                    None => false,
                }
            } else {
                true
            };
            let has_passed_held_out_replay = snap.checks.iter().any(|c| {
                c.held_out
                    && c.kind != CheckKind::Human
                    && c.status == CheckStatus::Passed
                    && is_replay_check(c)
            });
            let held_out_baseline_ok = if has_passed_held_out_replay {
                match &current_held_out_baseline {
                    Some(fp) => self.verify_held_out_baseline(fp).await.is_ok(),
                    None => false,
                }
            } else {
                true
            };
            let stale_ids: Vec<Id> = snap
                .checks
                .iter()
                .filter(|c| c.kind != CheckKind::Human && c.status == CheckStatus::Passed)
                .filter(|c| {
                    let expected_baseline = if c.held_out {
                        current_held_out_baseline.as_ref()
                    } else {
                        current_replay_baseline.as_ref()
                    };
                    if let Err(reason) =
                        validate_evidence_binding(c, current_revision.as_deref(), expected_baseline)
                    {
                        tracing::info!(
                            run_id = %self.run.id,
                            check_id = %c.id,
                            %reason,
                            "invalidating stale verification evidence"
                        );
                        return true;
                    }
                    if is_replay_check(c)
                        && ((c.held_out && !held_out_baseline_ok)
                            || (!c.held_out && !replay_baseline_ok))
                    {
                        tracing::info!(
                            run_id = %self.run.id,
                            check_id = %c.id,
                            "invalidating replay verification evidence after baseline change"
                        );
                        return true;
                    }
                    false
                })
                .map(|c| c.id.clone())
                .collect();
            if !stale_ids.is_empty() {
                let had_fixed = self.prior("verify-fixed").await?.is_some();
                let next = round + 1;
                self.service
                    .store
                    .change(&self.run.id, |snap, out| {
                        if self.live(snap) {
                            let now = Utc::now();
                            for c in &mut snap.checks {
                                if stale_ids.contains(&c.id) && c.status == CheckStatus::Passed {
                                    c.status = CheckStatus::Pending;
                                    // Fresh rounds, as a recheck grants.
                                    c.rounds_allowed = c
                                        .rounds_allowed
                                        .max(c.attempts + self.run.config.verify_fix_rounds);
                                    c.updated_at = now;
                                }
                            }
                            if had_fixed {
                                checkpoint(out, &self.key("verify-regression"), true);
                            }
                            checkpoint(out, &self.key("verify-round"), next);
                        }
                        Ok(())
                    })
                    .await?;
                round = next;
                continue;
            }
            // Fallback regression pass for non-Git folders where no tree revision exists.
            if let Some(fixed) = self.prior("verify-fixed").await?
                && self.prior("verify-regression").await?.is_none()
            {
                let fixed: DateTime<Utc> = serde_json::from_value(fixed)?;
                let next = round + 1;
                self.service
                    .store
                    .change(&self.run.id, |snap, out| {
                        if self.live(snap) {
                            for c in &mut snap.checks {
                                if c.kind != CheckKind::Human
                                    && c.status == CheckStatus::Passed
                                    && c.evidence.last().is_none_or(|e| e.at < fixed)
                                {
                                    c.status = CheckStatus::Pending;
                                    // Fresh rounds, as a recheck grants.
                                    c.rounds_allowed = c
                                        .rounds_allowed
                                        .max(c.attempts + self.run.config.verify_fix_rounds);
                                    c.updated_at = Utc::now();
                                }
                            }
                            checkpoint(out, &self.key("verify-regression"), true);
                            checkpoint(out, &self.key("verify-round"), next);
                        }
                        Ok(())
                    })
                    .await?;
                round = next;
                continue;
            }
            return Ok(Some(checklist_summary(&snap.checks)));
        }
    }

    pub(super) async fn next_round(&self, round: u32) -> Result<u32> {
        self.mark("verify-round", json!(round + 1)).await?;
        Ok(round + 1)
    }

    /// The verifier's provider: `roles.verifier`, else the skeptic's.
    fn verifier(&self) -> FlowRoleAssignment {
        let roles = &self.run.config.roles;
        if roles.verifier == FlowRoleAssignment::default() {
            roles.skeptic.clone()
        } else {
            roles.verifier.clone()
        }
    }

    /// Independent local batches can run in parallel. Every batch sees the
    /// same integrated tree and publishes evidence as soon as it finishes.
    /// Shared commands then reuse one checkout without competing benchmarks.
    /// Task checks already occupy a worker slot and never fan out again.
    async fn verify_integrated(
        &self,
        round: u32,
        pending: Vec<ThreadFlowCheck>,
        snap: &FlowRunSnapshot,
    ) -> Result<bool> {
        let scope = Scope::round(round);
        let width = self
            .linked_parallel_agents()
            .await
            .min(self.run.config.max_worktrees);
        if width <= 1 || self.repo.repos.is_empty() || pending.len() <= BATCH {
            return self.verify_round(&scope, pending, snap).await;
        }
        let mut local = Vec::new();
        let mut shared = Vec::new();
        for (heavy, group) in batches(&pending, true) {
            if heavy {
                shared.extend(group);
            } else {
                local.push(group);
            }
        }
        if local.len() < 2 {
            return self.verify_round(&scope, pending, snap).await;
        }
        let Some(stamp) = self.stamp().await? else {
            return self.verify_round(&scope, pending, snap).await;
        };
        let verify = |mut batch: Vec<ThreadFlowCheck>| {
            let stamp = &stamp;
            async move {
                let Some(latest) = self.when_runnable().await? else {
                    return Ok(false);
                };
                batch.retain(|sent| {
                    latest.checks.iter().any(|c| {
                        c.id == sent.id
                            && c.updated_at == sent.updated_at
                            && c.status == CheckStatus::Pending
                    })
                });
                if batch.is_empty() {
                    return Ok(true);
                }
                let scope = Scope {
                    tag: format!("{round}-{}-{}", super::stamp_tag(stamp), digest(&batch)?),
                    stamp: Some(stamp.clone()),
                    ..Scope::round(round)
                };
                self.verify_round(&scope, batch, snap).await
            }
        };
        if !super::scheduling::run(local.into_iter().map(verify), width).await?
            || (!shared.is_empty() && !verify(shared).await?)
        {
            return Ok(false);
        }
        self.mark(&format!("verify-{round}-recorded"), json!(true))
            .await?;
        Ok(true)
    }

    /// One verification of `pending` in a detached checkout of the current
    /// tree, recorded once: a result for a check edited meanwhile is dropped.
    async fn verify_round(
        &self,
        scope: &Scope,
        pending: Vec<ThreadFlowCheck>,
        snap: &FlowRunSnapshot,
    ) -> Result<bool> {
        let tag = &scope.tag;
        let stamp = match &scope.stamp {
            Some(stamp) => Some(stamp.clone()),
            None => self.stamp().await?,
        };
        let checkout = if let Some(stamp) = stamp.as_deref() {
            let path = self
                .service
                .worktrees
                .join(&self.run.id)
                .join(format!("verify-{}-{tag}", self.step.step_order));
            // Kept across a restart: a saved receipt's evidence files live here.
            self.ready_checkout(&path, self.workspace(&path, stamp))
                .await?;
            Some(path)
        } else {
            None
        };
        let cwd = checkout.as_deref().map(|path| self.subdir(path));
        let started: DateTime<Utc> = match self.prior(&format!("verify-{tag}-started")).await? {
            Some(value) => serde_json::from_value(value)?,
            None => {
                let now = Utc::now();
                self.mark(&format!("verify-{tag}-started"), json!(now))
                    .await?;
                now
            }
        };
        let untouched = scope.round > 0 && self.untouched(stamp.as_deref()).await?;
        let builders: HashSet<&Id> = snap
            .tasks
            .iter()
            .filter_map(|t| t.assigned_session_id.as_ref())
            .chain(
                snap.agents
                    .iter()
                    .filter(|a| matches!(a.role, AgentRole::Implementer | AgentRole::Fixer))
                    .filter_map(|a| a.session_id.as_ref()),
            )
            .collect();
        let folder = cwd.clone().unwrap_or_else(|| PathBuf::from(&self.run.cwd));
        let replay_baseline = self.replay_baseline_fingerprint().await?;
        let held_out_baseline = self.held_out_baseline_fingerprint().await?;
        let mut verdicts = Vec::new();
        let mut pending = pending;
        if scope.round == 0 {
            // Held-out checks are strictly reserved for the final integrated
            // revision and must never run on pre-integration worker worktrees.
            pending.retain(|c| !c.held_out);
        }
        if scope.revert {
            filter_revert_inapplicable_checks(
                &mut pending,
                &folder,
                stamp.as_deref(),
                replay_baseline.as_ref(),
                &mut verdicts,
            );
        }
        for (chunk, (shared, batch)) in batches(&pending, checkout.is_some()).iter().enumerate() {
            // A long queue can outlive a person's edits. Leave changed rows
            // for the next verification round instead of running stale commands.
            let live;
            let batch = if chunk == 0 {
                batch
            } else {
                let latest = self.service.store.snapshot(&self.run.id).await?;
                if !self.live(&latest) {
                    return Ok(false);
                }
                live = batch
                    .iter()
                    .filter(|sent| {
                        latest.checks.iter().any(|c| {
                            c.id == sent.id
                                && c.updated_at == sent.updated_at
                                && (scope.revert || c.status == CheckStatus::Pending)
                        })
                    })
                    .cloned()
                    .collect::<Vec<_>>();
                if live.is_empty() {
                    continue;
                }
                &live
            };
            let key = format!("verifier-{tag}-{chunk}-{}", digest(batch)?);
            // An api check's service listens on a port the daemon chose free
            // for this turn, and the tool runs only against it: never a
            // person's dev server or an earlier round's service.
            let apis: Vec<&ThreadFlowCheck> =
                batch.iter().filter(|c| !c.requests.is_empty()).collect();
            let port = if apis.is_empty() {
                None
            } else {
                let port = std::net::TcpListener::bind("127.0.0.1:0")
                    .and_then(|l| l.local_addr())
                    .map_err(|e| otto_core::Error::Internal(format!("no free port: {e}")))?
                    .port();
                self.service
                    .store
                    .change(&self.run.id, |_, out| {
                        for c in &apis {
                            checkpoint(out, &crate::api_checks::api_port_key(&c.id), port);
                        }
                        Ok(())
                    })
                    .await?;
                Some(port)
            };
            // OT-06.18: Remove any stale coverage artifacts under each check's
            // evidence folder before running this round so a retry without fresh
            // coverage can never inherit an older round's LCOV file.
            for c in batch {
                let cdir = folder.join(EVIDENCE_DIR).join(&c.id);
                for name in ["coverage.lcov", "lcov.info"] {
                    let _ = tokio::fs::remove_file(cdir.join(name)).await;
                }
            }
            let prompt = verifier_prompt(batch, port);
            let mut call = Call::new(AgentRole::Skeptic, &key, &prompt)
                .assignment(self.verifier())
                .heavy(*shared)
                .gate(cwd.as_deref());
            if checkout.is_some() || !self.run.config.read_only {
                call = call.write();
            }
            let Some(receipt) = self.call(call).await? else {
                return Ok(false);
            };
            let own_thread = receipt
                .session
                .as_ref()
                .is_some_and(|s| builders.contains(s));
            for check in batch {
                let reply = receipt.report.checks.iter().find(|r| r.id == check.id);
                let attempt = if scope.round == 0 {
                    0
                } else {
                    check.attempts + 1
                };
                // A task's own verification runs more than once at round 0:
                // each run keeps its files in a folder of its own.
                let sub = (scope.round == 0).then(|| folder_of(&scope.tag));
                let files = match reply {
                    Some(reply) if !reply.files.is_empty() => {
                        let sub = sub.as_deref();
                        self.copy_evidence(&folder, &check.id, attempt, sub, &reply.files, started)
                            .await
                    }
                    _ => Vec::new(),
                };
                let mut verdict = if check.requests.is_empty() {
                    judge(
                        check,
                        reply,
                        &receipt.commands,
                        cwd.as_deref(),
                        checkout.as_deref(),
                        own_thread,
                        &files,
                    )
                } else {
                    // Only the daemon's own run, asked for by this round's thread.
                    let key = crate::api_checks::api_run_key(&check.id);
                    let run = self.service.store.checkpoint(&self.run.id, &key).await?;
                    let run = run
                        .and_then(|v| serde_json::from_value::<ApiCheckRun>(v).ok())
                        .filter(|r| Some(&r.session_id) == receipt.session.as_ref())
                        .filter(|r| r.at >= started);
                    judge_api(run)
                };
                // Replay checks must prove the locked recording manifest, cases
                // file, starting baseline tree, and observed command digest all
                // still match before a pass can be accepted.
                let check_baseline = if check.held_out {
                    held_out_baseline.as_ref()
                } else {
                    replay_baseline.as_ref()
                };
                if verdict.passed && is_replay_check(check) {
                    match check_baseline {
                        None => {
                            verdict.passed = false;
                            verdict.summary =
                                "Replay baseline fingerprint is missing; cannot accept replay evidence."
                                    .into();
                        }
                        Some(expected) => {
                            let baseline_check = if check.held_out {
                                self.verify_held_out_baseline(expected).await
                            } else {
                                self.verify_replay_baseline(expected).await
                            };
                            if let Err(why) = baseline_check {
                                verdict.passed = false;
                                verdict.summary =
                                    format!("The replay baseline is no longer valid: {why}.");
                            } else {
                                let observed_digest =
                                    replay_digest_in_command(verdict.command.as_deref());
                                if observed_digest.as_deref()
                                    != Some(expected.manifest_digest.as_str())
                                {
                                    verdict.passed = false;
                                    verdict.summary = format!(
                                        "The observed replay command digest ({}) does not match the locked replay baseline ({}).",
                                        observed_digest.as_deref().unwrap_or("<missing>"),
                                        expected.manifest_digest
                                    );
                                }
                            }
                        }
                    }
                }
                // Agents can write the original's checkout the speedup is timed
                // against: a slowed-down original would pass any change.
                if verdict.passed
                    && ((check.source == "record" && check.kind == CheckKind::Metric)
                        || (check.held_out && self.original_exists()))
                    && self.original_changed().await
                {
                    verdict.passed = false;
                    verdict.value = None;
                    verdict.summary = "The checkout of the original was modified: its tracked files differ from the starting tree (or it is gone), so the speedup against it proves nothing.".into();
                }
                let binding = build_evidence_binding(check, stamp.as_deref(), check_baseline);
                verdicts.push((
                    check.clone(),
                    verdict,
                    files,
                    receipt.session.clone(),
                    binding,
                ));
            }
        }
        // Reject stale passing evidence if the integrated tree moved while
        // this verification round was running.
        if scope.round > 0 && scope.stamp.is_none() && stamp.is_some() {
            let integrated_now = self.stamp().await?;
            if integrated_now != stamp {
                let verified_rev = stamp.as_deref().unwrap_or("<none>");
                let current_rev = integrated_now.as_deref().unwrap_or("<none>");
                for (_, verdict, _, _, _) in &mut verdicts {
                    if verdict.passed {
                        verdict.passed = false;
                        verdict.summary = format!(
                            "Integrated tree changed during verification (verified {verified_rev}, current {current_rev}); evidence is stale and must be re-run."
                        );
                    }
                }
            }
        }
        let recorded = self
            .service
            .store
            .change(&self.run.id, |snap, out| {
                if !self.live(snap) {
                    return Ok((false, Vec::new(), Vec::new()));
                }
                let now = Utc::now();
                let mut repro_targets: Vec<(Id, u32)> = Vec::new();
                let mut diagnostics_inputs: Vec<(
                    ThreadFlowCheck,
                    bool,
                    String,
                    Option<String>,
                )> = Vec::new();
                for (sent, verdict, files, session, binding) in verdicts {
                    let Some(c) = snap.checks.iter_mut().find(|c| {
                        c.id == sent.id
                            && c.updated_at == sent.updated_at
                            && (scope.revert || c.status == CheckStatus::Pending)
                    }) else {
                        continue;
                    };
                    c.updated_at = now;
                    if scope.revert {
                        let mut e = evidence(verdict, 0, files, session, now, Some(binding));
                        let fails = e.exit_code.filter(|_| !e.passed);
                        e.summary = match fails {
                            Some(code) => format!("Fails without the change: yes (exit {code})."),
                            None if e.passed => "Fails without the change: no. The command passes with the task's change reverted, so it does not test the change.".into(),
                            None => format!("Fails without the change: not confirmed. {}", e.summary),
                        };
                        e.passed = fails.is_some();
                        record_evidence(c, e);
                        continue;
                    }
                    if scope.round > 0 {
                        c.attempts += 1;
                    }
                    if let (Some(value), Some(metric)) = (verdict.value, c.metric.as_mut()) {
                        // OT-06.31: Only retain `metric.best` across measurements
                        // bound to the same command version (`inputs_digest`).
                        let has_same_version_value = c.evidence.iter().any(|e| {
                            e.value.is_some()
                                && e.binding
                                    .as_ref()
                                    .is_none_or(|b| b.inputs_digest == binding.inputs_digest)
                        });
                        let prior_best = if has_same_version_value {
                            metric.best
                        } else {
                            None
                        };
                        metric.best = Some(match (prior_best, metric.direction) {
                            (Some(best), MetricDirection::Lower) => best.min(value),
                            (Some(best), MetricDirection::Higher) => best.max(value),
                            (None, _) => value,
                        });
                    }
                    c.status = if verdict.passed {
                        CheckStatus::Passed
                    } else if untouched && c.kind == CheckKind::Command {
                        c.preexisting = true;
                        if c.task_ids.is_empty() {
                            CheckStatus::NeedsDecision
                        } else {
                            CheckStatus::Failed
                        }
                    } else {
                        CheckStatus::Failed
                    };
                    let round = if scope.round == 0 { 0 } else { c.attempts };
                    let diag_output = verdict.output_tail.clone();
                    let diag_passed = verdict.passed;
                    let diag_rev = binding.revision.clone();
                    let mut e = evidence(verdict, round, files, session, now, Some(binding));
                    if c.preexisting && !e.passed {
                        e.summary = format!(
                            "Already failed before the flow changed anything. {}",
                            e.summary
                        );
                    }
                    if scope.round > 0 && !e.passed {
                        repro_targets.push((c.id.clone(), round));
                    }
                    if scope.round > 0 {
                        diagnostics_inputs.push((c.clone(), diag_passed, diag_output, diag_rev));
                    }
                    record_evidence(c, e);
                }
                checkpoint(out, &self.key(&format!("verify-{tag}-recorded")), true);
                Ok((true, repro_targets, diagnostics_inputs))
            })
            .await?;
        let (recorded, failed_repro_targets, diagnostics_inputs) = recorded;
        // OT-06.14, OT-06.15, OT-06.16, OT-06.18: Capture real startup variance,
        // replay exclusion impacts, post-verification resource snapshots, and
        // changed-branch coverage from this verification round before cleanup.
        if recorded && !diagnostics_inputs.is_empty() {
            self.capture_verification_diagnostics(&folder, &diagnostics_inputs, started)
                .await;
        }
        // OT-06.17: Best-effort minimal reproduction capture for failing rounds.
        if recorded && !failed_repro_targets.is_empty() {
            for (cid, round) in failed_repro_targets {
                let _ = self
                    .service
                    .save_minimal_reproduction(&self.run.id, &cid, Some(round))
                    .await;
            }
        }
        if recorded && let Some(path) = checkout.as_deref() {
            self.remove_workspace(path).await;
        } else if recorded && checkout.is_none() {
            // No checkout to remove: the verifier wrote into the flow folder.
            let _ = tokio::fs::remove_dir_all(folder.join(EVIDENCE_DIR)).await;
        }
        Ok(recorded)
    }

    /// Verify the checks linked to this task alone in a scratch copy of its
    /// worktree, before it is integrated. A failure goes back to the builder's
    /// thread `session` with the evidence, up to `MAX_TASK_FIXES` times.
    /// `Some(true)` when they all pass (then high-priority checks the coverage
    /// turn flagged are run with the change reverted), `Some(false)` when the
    /// attempts ran out, `None` when the run stopped.
    pub(super) async fn task_checks(
        &self,
        task: &ThreadFlowTask,
        key: &str,
        role: AgentRole,
        checkout: Option<&Path>,
        base: Option<&str>,
        session: Option<Id>,
    ) -> Result<Option<bool>> {
        let own = |c: &ThreadFlowCheck| {
            !c.held_out
                && c.kind != CheckKind::Human
                && c.task_ids == std::slice::from_ref(&task.id)
        };
        let rel = self
            .repo
            .holding(&task.owned_files)
            .map_or("", |(rel, _)| rel);
        let worker = checkout.map(|path| at(path, rel));
        let cwd = checkout.map(|path| self.task_cwd(path, rel));
        // An attempt discarded for writing outside its files leaves its
        // checks' records behind: a later attempt keeps its own.
        let generation = self.prior(&format!("{key}-generation")).await?;
        let stem = match generation.and_then(|v| v.as_u64()) {
            Some(generation) => format!("{key}-{generation}"),
            None => key.to_string(),
        };
        for n in 0..=MAX_TASK_FIXES {
            let tag = format!("{stem}-checks-{n}");
            // The rows sent, kept so a restart sends the same ones.
            let sent: Vec<ThreadFlowCheck> = match self.prior(&format!("{tag}-sent")).await? {
                Some(value) => serde_json::from_value(value)?,
                None => {
                    self.service
                        .store
                        .change(&self.run.id, |snap, out| {
                            if !self.live(snap) {
                                return Ok(Vec::new());
                            }
                            let now = Utc::now();
                            let mut sent = Vec::new();
                            for c in snap.checks.iter_mut().filter(|c| {
                                own(c)
                                    && matches!(
                                        c.status,
                                        CheckStatus::Pending
                                            | CheckStatus::Passed
                                            | CheckStatus::Failed
                                    )
                            }) {
                                c.status = CheckStatus::Pending;
                                c.updated_at = now;
                                sent.push(c.clone());
                            }
                            checkpoint(out, &self.key(&format!("{tag}-sent")), &sent);
                            Ok(sent)
                        })
                        .await?
                }
            };
            if sent.is_empty() {
                return Ok(Some(true));
            }
            let failed: Vec<Id> = match self.prior(&format!("{tag}-failed")).await? {
                Some(value) => serde_json::from_value(value)?,
                None => {
                    if self
                        .prior(&format!("verify-{tag}-recorded"))
                        .await?
                        .is_none()
                    {
                        let stamp = match worker.as_deref() {
                            Some(worker) => Some(self.stamp_with(rel, tree(worker).await?).await?),
                            None => None,
                        };
                        let scope = Scope {
                            tag: tag.clone(),
                            round: 0,
                            stamp,
                            revert: false,
                        };
                        let snap = self.service.store.snapshot(&self.run.id).await?;
                        if !Box::pin(self.verify_round(&scope, sent.clone(), &snap)).await? {
                            return Ok(None);
                        }
                    }
                    let snap = self.service.store.snapshot(&self.run.id).await?;
                    let failed: Vec<Id> = (snap.checks.iter())
                        .filter(|c| {
                            c.status == CheckStatus::Failed && sent.iter().any(|s| s.id == c.id)
                        })
                        .map(|c| c.id.clone())
                        .collect();
                    self.mark(&format!("{tag}-failed"), json!(failed)).await?;
                    failed
                }
            };
            if failed.is_empty() {
                let base = match base {
                    Some(base) => Some(self.stamp_with(rel, base.to_string()).await?),
                    None => None,
                };
                return Ok(Box::pin(self.revert_checks(&tag, &sent, base.as_deref()))
                    .await?
                    .then_some(true));
            }
            if n == MAX_TASK_FIXES {
                break;
            }
            let snap = self.service.store.snapshot(&self.run.id).await?;
            let failing: Vec<_> = (snap.checks.iter())
                .filter(|c| failed.contains(&c.id))
                .collect();
            let titles: Vec<_> = failing.iter().map(|c| c.title.as_str()).collect();
            let note = format!("Its own checks failed: {}.", titles.join("; "));
            self.edit_task(&task.id, |row| {
                row.status = TaskStatus::NeedsFixes;
                row.review_notes = Some(note);
            })
            .await?;
            let briefs: Vec<_> = failing.into_iter().map(fix_brief).collect();
            let prompt = format!(
                "YOUR TASK'S OWN CHECKS FAILED when verified on a copy of your working folder. Fix your change inside your owned files so they pass, then report as before.\n\n{}",
                briefs.join("\n\n")
            );
            let fix_key = format!("{tag}-fix");
            let call = Call::new(role, &fix_key, &prompt)
                .task(&task.id, cwd.as_deref())
                .write()
                .continue_thread(session.clone());
            if self.call(call).await?.is_none() {
                return Ok(None);
            }
            // The person may have skipped the task during the fix turn.
            let (row, ()) = self
                .edit_task(&task.id, |row| {
                    if row.status == TaskStatus::NeedsFixes {
                        row.status = TaskStatus::InProgress;
                    }
                })
                .await?;
            if row.status == TaskStatus::Skipped {
                return Ok(Some(false));
            }
        }
        Ok(Some(false))
    }

    /// Run the passed high-priority command checks the coverage turn flagged
    /// on the task's base tree (its change reverted) and record whether they
    /// fail there. False when the run stopped.
    async fn revert_checks(
        &self,
        tag: &str,
        sent: &[ThreadFlowCheck],
        base: Option<&str>,
    ) -> Result<bool> {
        let tag = format!("{tag}-revert");
        let Some(base) = base else {
            return Ok(true);
        };
        if self
            .prior(&format!("verify-{tag}-recorded"))
            .await?
            .is_some()
        {
            return Ok(true);
        }
        let snap = self.service.store.snapshot(&self.run.id).await?;
        let flagged: Vec<_> = (snap.checks.iter())
            .filter(|c| {
                sent.iter().any(|s| s.id == c.id)
                    && c.status == CheckStatus::Passed
                    && c.kind == CheckKind::Command
                    && c.priority == CheckPriority::High
                    && c.how.contains(REVERT_CHECK)
            })
            .cloned()
            .collect();
        if flagged.is_empty() {
            return Ok(true);
        }
        let scope = Scope {
            tag,
            round: 0,
            stamp: Some(base.to_string()),
            revert: true,
        };
        Box::pin(self.verify_round(&scope, flagged, &snap)).await
    }

    /// Measure `check` with the verifier in `checkout`, a detached checkout
    /// removed once the reply is saved: the value the daemon read from the
    /// command it observed. `None` when the run stopped.
    pub(super) async fn measure(
        &self,
        key: &str,
        checkout: &Path,
        check: &ThreadFlowCheck,
    ) -> Result<Option<Option<f64>>> {
        let cwd = self.subdir(checkout);
        let prompt = verifier_prompt(std::slice::from_ref(check), None);
        let call = Call::new(AgentRole::Skeptic, key, &prompt)
            .assignment(self.verifier())
            .heavy(super::scheduling::shared(check, true))
            .gate(Some(&cwd))
            .write();
        let Some(receipt) = self.call(call).await? else {
            return Ok(None);
        };
        let reply = receipt.report.checks.iter().find(|r| r.id == check.id);
        let verdict = judge(
            check,
            reply,
            &receipt.commands,
            Some(&cwd),
            Some(checkout),
            false,
            &[],
        );
        if !self.repo.repos.is_empty() {
            self.remove_workspace(checkout).await;
        }
        Ok(Some(verdict.value))
    }

    /// Copy the named evidence files of one check into the evidence store:
    /// regular files directly in the check's evidence folder, written in this
    /// round, of an accepted type, at most 5 MB each (HTML 2 MB) and ten per round.
    /// With `sub` they go to that folder of the round and are named `sub/name`.
    async fn copy_evidence(
        &self,
        folder: &Path,
        check: &str,
        round: u32,
        sub: Option<&str>,
        names: &[String],
        since: DateTime<Utc>,
    ) -> Vec<String> {
        let source = folder.join(EVIDENCE_DIR).join(check);
        let (Ok(base), Ok(source)) = (
            tokio::fs::canonicalize(folder).await,
            tokio::fs::canonicalize(&source).await,
        ) else {
            return Vec::new();
        };
        if !source.starts_with(&base) {
            return Vec::new();
        }
        let mut target = self.service.evidence_dir(&self.run.id, check, round);
        if let Some(sub) = sub {
            target.push(sub);
        }
        let _ = tokio::fs::remove_dir_all(&target).await;
        let prefix = format!("{EVIDENCE_DIR}/{check}/");
        let mut copied = Vec::new();
        for raw in names.iter().take(MAX_FILES) {
            let name = raw.trim().trim_start_matches("./");
            let name = name.strip_prefix(&prefix).unwrap_or(name);
            if otto_core::paths::safe_component(name).is_none()
                || evidence_type(name).is_none()
                || copied.iter().any(|c| c == name)
            {
                continue;
            }
            let path = source.join(name);
            let Ok(meta) = tokio::fs::symlink_metadata(&path).await else {
                continue;
            };
            let fresh = meta
                .modified()
                .is_ok_and(|at| DateTime::<Utc>::from(at) >= since);
            let max = if is_html(name) {
                MAX_HTML_BYTES
            } else {
                MAX_FILE_BYTES
            };
            if !meta.is_file() || meta.len() > max || !fresh {
                continue;
            }
            if tokio::fs::create_dir_all(&target).await.is_ok()
                && tokio::fs::copy(&path, target.join(name)).await.is_ok()
            {
                copied.push(name.to_string());
            }
        }
        match sub {
            Some(sub) => copied.iter().map(|name| format!("{sub}/{name}")).collect(),
            None => copied,
        }
    }

    /// Ask why each stuck check still fails, then hand them to the person.
    pub(super) async fn triage(&self, round: u32, stuck: Vec<ThreadFlowCheck>) -> Result<bool> {
        let rows: Vec<_> = stuck
            .iter()
            .map(|c| {
                json!({"id": c.id, "title": c.title, "detail": c.detail, "kind": c.kind,
                "priority": c.priority, "command": c.command, "expect": c.expect,
                "attempts": c.attempts, "evidence": c.evidence.last()})
            })
            .collect();
        // A Moonshot target stops with the ledger and the next bets.
        let snap = self.service.store.snapshot(&self.run.id).await?;
        let target = self
            .run
            .config
            .explore_on_miss
            .then(|| moonshot::target(&snap))
            .flatten()
            .filter(|t| stuck.iter().any(|c| c.id == t.id))
            .map(|t| t.id.clone());
        let bets = target.as_ref().map(|id| format!(
            "The metric target {id} missed through its explore rounds: in to_fix give the next bets with their costs. Ledger of bets: {}\n",
            clip(&json!(moonshot::ledger(&snap)).to_string(), 12_000)
        )).unwrap_or_default();
        let rows = context_file(
            Path::new(&self.run.cwd),
            &self.run.id,
            &format!("triage-{round}.json"),
            &rows,
            "id",
        )
        .await?;
        let prompt = format!(
            "These checks still fail after their fix rounds. Do NOT edit files. For each, read the code and the evidence and say why it still fails, what it would take to make it pass, the effort (small, medium or large) and the risk of that fix. The person decides from this whether to fix, skip or drop it. Return triage: [{{id, why, to_fix, effort, risk}}] with one entry per id.\n{bets}Checks: {rows}",
        );
        let key = format!("triage-{round}-{}", digest(&stuck)?);
        let Some(receipt) = self
            .call(Call::new(AgentRole::Skeptic, &key, &prompt).assignment(self.verifier()))
            .await?
        else {
            return Ok(false);
        };
        self.service
            .store
            .change(&self.run.id, |snap, _| {
                if !self.live(snap) {
                    return Ok(false);
                }
                for sent in &stuck {
                    let Some(c) = snap
                        .checks
                        .iter_mut()
                        .find(|c| c.id == sent.id && c.updated_at == sent.updated_at)
                    else {
                        continue;
                    };
                    let reached = if target.as_ref() == Some(&c.id) {
                        format!("{} ", moonshot::reached(c))
                    } else {
                        String::new()
                    };
                    c.triage = receipt
                        .report
                        .triage
                        .iter()
                        .find(|t| t.id == c.id)
                        .map(|t| CheckTriage {
                            why: format!("{reached}{}", t.why),
                            to_fix: t.to_fix.clone(),
                            effort: serde_json::from_value(json!(
                                t.effort.trim().to_ascii_lowercase()
                            ))
                            .unwrap_or(CheckEffort::Medium),
                            risk: t.risk.clone(),
                        });
                    c.status = CheckStatus::NeedsDecision;
                    c.updated_at = Utc::now();
                }
                Ok(true)
            })
            .await
    }

    /// Turn failed checks into fix tasks batched by the files of their linked
    /// tasks, build them one at a time, and send the checks back to
    /// verification. A fix round that changed nothing sends its checks to
    /// triage instead.
    async fn fix_checks(
        &self,
        round: u32,
        fixable: Vec<ThreadFlowCheck>,
        review: bool,
    ) -> Result<bool> {
        let key = format!("check-fixes-{round}");
        let tasks: Vec<Id> = if let Some(prior) = self.prior(&key).await? {
            serde_json::from_value(prior)?
        } else {
            let before = self.stamp().await?;
            self.service
                .store
                .change(&self.run.id, |snap, out| {
                    if !self.live(snap) {
                        return Ok(Vec::new());
                    }
                    // Checks are batched by the files of their build tasks,
                    // one batch per repository they concern.
                    let mut groups: BTreeMap<(String, Vec<String>), Vec<Id>> = BTreeMap::new();
                    for c in &fixable {
                        let linked: Vec<_> = (snap.tasks.iter())
                            .filter(|t| c.task_ids.contains(&t.id))
                            .collect();
                        // The repository the command `cd`s into is one too:
                        // an unlinked check is not handed to every repository.
                        let folder: Vec<String> = c
                            .command
                            .as_deref()
                            .and_then(command_folder)
                            .into_iter()
                            .collect();
                        let owners = self.fix_owners(
                            (linked.iter().map(|t| t.owned_files.as_slice()))
                                .chain([folder.as_slice()]),
                        );
                        for owner in owners {
                            let mut files: Vec<String> = (linked.iter())
                                .flat_map(|t| t.owned_files.iter())
                                .filter(|f| {
                                    *f != "."
                                        && (owner == "."
                                            || is_owned(f, std::slice::from_ref(&owner)))
                                })
                                .cloned()
                                .collect();
                            files.sort();
                            files.dedup();
                            groups.entry((owner, files)).or_default().push(c.id.clone());
                        }
                    }
                    let mut tasks = Vec::new();
                    for ((owner, files), ids) in groups {
                        let description = ids
                            .iter()
                            .filter_map(|id| snap.checks.iter().find(|c| &c.id == id))
                            .map(fix_brief)
                            .collect::<Vec<_>>()
                            .join("\n\n");
                        let task = self.task(
                            snap.tasks.len() + 1,
                            TaskDraft {
                                title: fix_title("Fix failing checks", &files.join(", ")),
                                description,
                                owned_files: vec![owner],
                                ..TaskDraft::default()
                            },
                        );
                        for c in snap.checks.iter_mut().filter(|c| ids.contains(&c.id)) {
                            c.task_ids.push(task.id.clone());
                        }
                        tasks.push(task.id.clone());
                        snap.tasks.push(task);
                    }
                    checkpoint(out, &self.key(&format!("{key}-tree")), &before);
                    checkpoint(out, &self.key(&key), &tasks);
                    Ok(tasks)
                })
                .await?
        };
        if tasks.is_empty() {
            return Ok(false);
        }
        let rows: Vec<_> = self
            .service
            .store
            .snapshot(&self.run.id)
            .await?
            .tasks
            .into_iter()
            .filter(|t| tasks.contains(&t.id))
            .collect();
        if !Box::pin(self.fix_batch(rows, review)).await? {
            return Ok(false);
        }
        let before = self.prior(&format!("{key}-tree")).await?;
        let unchanged = match self.stamp().await? {
            Some(now) => before == Some(json!(now)),
            None => false,
        };
        let agent_checks: Vec<_> = fixable
            .iter()
            .filter(|c| c.kind != CheckKind::Human)
            .cloned()
            .collect();
        if unchanged
            && !agent_checks.is_empty()
            && !Box::pin(self.triage(round, agent_checks)).await?
        {
            return Ok(false);
        }
        let next = round + 1;
        self.service
            .store
            .change(&self.run.id, |snap, out| {
                if !self.live(snap) {
                    return Ok(false);
                }
                let now = Utc::now();
                for c in snap.checks.iter_mut().filter(|c| {
                    c.status == CheckStatus::Failed && fixable.iter().any(|f| f.id == c.id)
                }) {
                    // A human check goes back to the person; the rest to the verifier.
                    if c.kind == CheckKind::Human {
                        c.decision = None;
                    }
                    c.status = CheckStatus::Pending;
                    c.updated_at = now;
                }
                if !unchanged {
                    checkpoint(out, &self.key("verify-fixed"), now);
                }
                checkpoint(out, &self.key("verify-round"), next);
                Ok(true)
            })
            .await
    }

    /// Hold the run for the checks that need the person; false when it stopped.
    async fn wait_for_decisions(&self, snap: &FlowRunSnapshot) -> Result<bool> {
        let titles: Vec<_> = snap
            .checks
            .iter()
            .filter(|c| c.status == CheckStatus::NeedsDecision)
            .map(|c| c.title.clone())
            .collect();
        let waiting = self
            .service
            .store
            .change(&self.run.id, |snap, _| {
                let open = snap
                    .checks
                    .iter()
                    .any(|c| c.status == CheckStatus::NeedsDecision);
                if self.live(snap) && snap.run.status == RunStatus::Running && open {
                    wait_for_human(snap, &self.step.id, None);
                    return Ok(true);
                }
                Ok(false)
            })
            .await?;
        let intro = format!(
            "❓ Thread Flow needs your decision on {} check(s) that still fail ({}): fix, skip or mark not relevant.",
            titles.len(),
            self.spec.title
        );
        self.hold(if waiting { &titles } else { &[] }, &intro).await
    }

    /// Tell the person which checks the run waits on, then wait until it
    /// runs again; false when it stopped.
    async fn hold(&self, titles: &[String], intro: &str) -> Result<bool> {
        if !titles.is_empty() {
            let list: Vec<_> = titles
                .iter()
                .map(|t| format!("• {}", clip(t, 200)))
                .collect();
            let message = format!("{intro}\n{}", list.join("\n"));
            self.service.notify_root(self.run, &message).await;
        }
        Ok(Box::pin(self.when_runnable()).await?.is_some())
    }

    /// OT-06.02: run a joint contract verification on `joint_checkout` (staged
    /// with previously landed tasks + `incoming_task`) BEFORE releasing the
    /// integration hold onto the live checkout.
    pub(super) async fn verify_joint_semantic_contract(
        &self,
        incoming_task: &ThreadFlowTask,
        overlaps: &[SemanticOverlap],
        joint_checkout: &Path,
        key: &str,
    ) -> Result<Option<(bool, String)>> {
        let snap = self.service.store.snapshot(&self.run.id).await?;
        let cwd = self.subdir(joint_checkout);
        let colliding_ids: HashSet<&Id> = overlaps
            .iter()
            .flat_map(|o| [&o.task_a, &o.task_b])
            .collect();
        let joint_checks: Vec<ThreadFlowCheck> = snap
            .checks
            .iter()
            .filter(|c| {
                !c.held_out
                    && matches!(c.kind, CheckKind::Command | CheckKind::Api)
                    && c.command
                        .as_deref()
                        .is_some_and(|cmd| !cmd.trim().is_empty())
                    && (c.task_ids.is_empty()
                        || c.task_ids.len() > 1
                        || c.task_ids
                            .iter()
                            .filter(|id| colliding_ids.contains(id))
                            .count()
                            >= 2)
            })
            .cloned()
            .collect();
        let overlap_desc = overlaps
            .iter()
            .map(|o| {
                json!({
                    "landed_task": {"id": o.task_a, "title": o.task_a_title, "files": o.files_a},
                    "incoming_task": {"id": o.task_b, "title": o.task_b_title, "files": o.files_b},
                    "shared_symbols": o.symbols,
                })
            })
            .collect::<Vec<_>>();
        let checks_json = joint_checks
            .iter()
            .map(|c| {
                json!({
                    "id": c.id,
                    "title": c.title,
                    "command": c.command,
                    "expect": c.expect,
                })
            })
            .collect::<Vec<_>>();
        let prompt = format!(
            "JOINT SEMANTIC CONTRACT VERIFICATION (OT-06.02). Two workers edited disjoint files that share contract symbols. Verify that the combined working copy compiles and satisfies the joint contract before integration is released. Do NOT edit source files.\nOverlapping tasks: {}\nRun each command verbatim if present, otherwise run the repository's contract/build test.\nJoint Checks: {}\nReturn {{summary, approved: bool, checks: [{{id, passed, command, evidence}}]}}.",
            json!(overlap_desc),
            json!(checks_json),
        );
        let call = Call::new(AgentRole::Skeptic, key, &prompt)
            .assignment(self.verifier())
            .task(&incoming_task.id, Some(&cwd))
            .gate(Some(&cwd))
            .heavy(true)
            .write();
        let Some(receipt) = self.call(call).await? else {
            return Ok(None);
        };
        if !joint_checks.is_empty() {
            let mut failures = Vec::new();
            for check in &joint_checks {
                let reply = receipt.report.checks.iter().find(|r| r.id == check.id);
                let verdict = judge(
                    check,
                    reply,
                    &receipt.commands,
                    Some(&cwd),
                    Some(joint_checkout),
                    false,
                    &[],
                );
                if !verdict.passed {
                    failures.push(format!("{} ({})", check.title, verdict.summary));
                }
            }
            if failures.is_empty() && receipt.report.approved != Some(false) {
                return Ok(Some((
                    true,
                    if receipt.report.summary.trim().is_empty() {
                        "Joint contract checks passed.".into()
                    } else {
                        receipt.report.summary
                    },
                )));
            }
            let detail = if failures.is_empty() {
                receipt.report.summary
            } else {
                format!("{} {}", failures.join("; "), receipt.report.summary.trim())
                    .trim()
                    .to_string()
            };
            return Ok(Some((false, detail)));
        }
        // OT-06.02: When no named joint check is configured, require at least
        // one observed passing contract/build/test command on the staged
        // combined tree (and no failing commands); trivial inspection commands
        // such as `pwd`, `ls`, `cat`, or `git status` must NEVER release
        // integration.
        let all_passed = !receipt.commands.is_empty() && receipt.commands.iter().all(|c| c.passed);
        let has_contract_or_build = receipt
            .commands
            .iter()
            .any(|c| c.passed && is_contract_or_build_command(&c.command));
        let commands_ok = all_passed && has_contract_or_build;
        let passed = match receipt.report.approved {
            Some(false) => false,
            Some(true) | None => commands_ok,
        };
        let detail = if !passed && !has_contract_or_build {
            "Joint contract verification produced no observed passing build or contract command on the staged combined tree; holding integration until verified with observed contract/build evidence.".into()
        } else if receipt.report.summary.trim().is_empty() {
            if passed {
                "Joint contract verification passed.".into()
            } else {
                "Joint contract verification failed.".into()
            }
        } else {
            receipt.report.summary
        };
        Ok(Some((passed, detail)))
    }

    /// OT-06.14, OT-06.15, OT-06.16, OT-06.18: Persist real performance
    /// variance, replay exclusion impacts, post-verification resource snapshots,
    /// and changed-branch coverage collected during a verification round.
    async fn capture_verification_diagnostics(
        &self,
        folder: &Path,
        entries: &[(ThreadFlowCheck, bool, String, Option<String>)],
        round_started: DateTime<Utc>,
    ) {
        let mut variance_reports: Vec<crate::insights::StartupVarianceReport> = self
            .service
            .store
            .checkpoint(&self.run.id, crate::insights::STARTUP_VARIANCE_KEY)
            .await
            .ok()
            .flatten()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        let mut exclusion_reports: Vec<crate::insights::ReplayExclusionImpact> = self
            .service
            .store
            .checkpoint(&self.run.id, crate::insights::REPLAY_EXCLUSIONS_KEY)
            .await
            .ok()
            .flatten()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        let mut coverage_reports: Vec<crate::insights::CheckBranchCoverageReport> = self
            .service
            .store
            .checkpoint(&self.run.id, crate::insights::BRANCH_COVERAGE_KEY)
            .await
            .ok()
            .flatten()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();

        let mut variance_changed = false;
        let mut exclusions_changed = false;
        let mut coverage_changed = false;
        let mut saw_metric_check = false;

        for (check, passed, output_tail, revision) in entries {
            if check.kind == CheckKind::Metric {
                saw_metric_check = true;
            }
            // OT-06.14: Extract real benchmark sample timings from output.
            let samples = crate::insights::extract_benchmark_samples_ms(output_tail);
            if samples.len() >= 2 {
                let metric_name = check
                    .metric
                    .as_ref()
                    .map(|m| m.name.clone())
                    .unwrap_or_else(|| check.title.clone());
                let report = crate::insights::analyze_startup_variance(&metric_name, &samples);
                variance_reports.retain(|r| r.metric_name != report.metric_name);
                variance_reports.push(report);
                variance_changed = true;
            }

            // OT-06.15: Collect real included and excluded replay timings and
            // reasons — from command output when emitted directly, or directly
            // from the `record` preset's manifest + baseline/candidate rounds.
            let target_speedup = check.metric.as_ref().and_then(|m| {
                let base = m.baseline?;
                if base > 0.0 && m.target > 0.0 {
                    Some(match m.direction {
                        MetricDirection::Lower => base / m.target,
                        MetricDirection::Higher => m.target / base,
                    })
                } else {
                    None
                }
            });
            if let Some(impact) = self
                .collect_replay_exclusion_impact(folder, check, output_tail, target_speedup)
                .await
            {
                exclusion_reports.push(impact);
                exclusions_changed = true;
            }

            // OT-06.18: For passing checks, collect executed line coverage
            // strictly from this check's own output or fresh artifacts scoped
            // to `(check.id, revision)` under `.otto-flow-evidence/<check.id>/`.
            // Shared folder-level `coverage.lcov` / `lcov.info` files are NEVER
            // read across checks, preventing cross-check contamination and stale
            // artifact carryover on retry.
            if *passed {
                let mut executed = crate::insights::parse_executed_lines(output_tail);
                let check_dir = folder.join(EVIDENCE_DIR).join(&check.id);
                let rev_tag: Option<String> = revision.as_deref().map(|r| {
                    r.chars()
                        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                        .take(32)
                        .collect::<String>()
                });
                let mut candidates = Vec::new();
                if let Some(tag) = rev_tag.as_deref().filter(|s| !s.is_empty()) {
                    candidates.push(check_dir.join(format!("coverage-{tag}.lcov")));
                    candidates.push(check_dir.join(format!("lcov-{tag}.info")));
                }
                candidates.push(check_dir.join("coverage.lcov"));
                candidates.push(check_dir.join("lcov.info"));
                for candidate in candidates {
                    let Ok(meta) = tokio::fs::symlink_metadata(&candidate).await else {
                        continue;
                    };
                    if !meta.file_type().is_file() {
                        continue;
                    }
                    let fresh = meta
                        .modified()
                        .is_ok_and(|at| DateTime::<Utc>::from(at) >= round_started);
                    if !fresh {
                        continue;
                    }
                    if let Ok(raw) = tokio::fs::read_to_string(&candidate).await {
                        for (file, lines) in crate::insights::parse_executed_lines(&raw) {
                            executed.entry(file).or_default().extend(lines);
                        }
                    }
                }
                if executed.is_empty() {
                    // Retry passed without fresh coverage: drop any stale report
                    // for this check bound to a different revision.
                    let before_len = coverage_reports.len();
                    coverage_reports.retain(|r| r.check_id != check.id || r.revision == *revision);
                    if coverage_reports.len() != before_len {
                        coverage_changed = true;
                    }
                } else if let Some(one) = self.repo.one() {
                    let root = Path::new(&one.root);
                    let rev_tree = revision
                        .as_deref()
                        .and_then(|s| super::split_stamp(s).remove(""))
                        .or_else(|| revision.clone());
                    let target_tree = match rev_tree {
                        Some(t) if !t.is_empty() => t,
                        _ => crate::token_opt::tree(root).await.unwrap_or_default(),
                    };
                    if !target_tree.is_empty()
                        && let Ok(diff_bytes) = crate::token_opt::git(
                            root,
                            &[
                                "diff",
                                "--no-ext-diff",
                                "--no-textconv",
                                "--no-renames",
                                "-U0",
                                &one.baseline,
                                &target_tree,
                            ],
                        )
                        .await
                    {
                        let diff_text = String::from_utf8_lossy(&diff_bytes);
                        let cov =
                            crate::insights::measure_changed_branch_coverage(&diff_text, &executed);
                        coverage_reports.retain(|r| r.check_id != check.id);
                        coverage_reports.push(crate::insights::CheckBranchCoverageReport {
                            check_id: check.id.clone(),
                            check_title: check.title.clone(),
                            revision: revision.clone(),
                            coverage: cov,
                        });
                        coverage_changed = true;
                    }
                }
            }
        }

        // OT-06.16: Capture comparable post-verification resource usage when a
        // metric check ran (and seed baseline if unset).
        let after_point = if saw_metric_check {
            let run_snap = self.service.store.run(&self.run.id).await.ok();
            let sampled =
                crate::watchdog::sample(&self.run.cwd, &self.service.worktrees, &self.run.config)
                    .await
                    .ok();
            let tokens = run_snap.as_ref().map_or(0, |r| {
                r.metrics.tokens_in.saturating_add(r.metrics.tokens_out)
            });
            sampled
                .or_else(|| run_snap.and_then(|r| r.metrics.resources))
                .map(|r| crate::insights::ResourceUsagePoint {
                    ram_used_pct: r.ram_used_pct,
                    cpu_load_pct: r.cpu_load_pct,
                    free_disk_gb: r.free_disk_gb,
                    tokens_total: tokens,
                })
        } else {
            None
        };
        let need_baseline = after_point.is_some()
            && self
                .service
                .store
                .checkpoint(&self.run.id, crate::insights::RESOURCE_BASELINE_KEY)
                .await
                .ok()
                .flatten()
                .is_none();

        if variance_changed || exclusions_changed || coverage_changed || after_point.is_some() {
            let _ = self
                .service
                .store
                .change(&self.run.id, |s, out| {
                    if !self.live(s) {
                        return Ok(());
                    }
                    if variance_changed {
                        checkpoint(
                            out,
                            crate::insights::STARTUP_VARIANCE_KEY,
                            &variance_reports,
                        );
                    }
                    if exclusions_changed {
                        checkpoint(
                            out,
                            crate::insights::REPLAY_EXCLUSIONS_KEY,
                            &exclusion_reports,
                        );
                    }
                    if coverage_changed {
                        checkpoint(out, crate::insights::BRANCH_COVERAGE_KEY, &coverage_reports);
                    }
                    if let Some(point) = &after_point {
                        if need_baseline {
                            checkpoint(out, crate::insights::RESOURCE_BASELINE_KEY, point);
                        }
                        checkpoint(out, crate::insights::RESOURCE_AFTER_KEY, point);
                    }
                    Ok(())
                })
                .await;
        }
    }

    /// Summary's precondition: no check pending, and every human check
    /// answered. False when the run stopped.
    pub(super) async fn checklist_settled(&self) -> Result<bool> {
        loop {
            let snap = self.service.store.snapshot(&self.run.id).await?;
            if snap.checks.is_empty() {
                return Ok(true);
            }
            if Box::pin(self.verify_checks(false)).await?.is_none() {
                return Ok(false);
            }
            let titles = self
                .service
                .store
                .change(&self.run.id, |snap, _| {
                    let open: Vec<String> = snap
                        .checks
                        .iter()
                        .filter(|c| c.kind == CheckKind::Human && c.status == CheckStatus::Pending)
                        .map(|c| c.title.clone())
                        .collect();
                    if !open.is_empty() && self.live(snap) && snap.run.status == RunStatus::Running
                    {
                        wait_for_human(snap, &self.step.id, None);
                    }
                    Ok(open)
                })
                .await?;
            if titles.is_empty() {
                return Ok(true);
            }
            let intro = "❓ Thread Flow waits for your verdict on these checks before its summary:";
            if !self.hold(&titles, intro).await? {
                return Ok(false);
            }
        }
    }
}

impl Scope {
    /// A round of the Verify stage on the current tree.
    fn round(round: u32) -> Self {
        Self {
            tag: round.to_string(),
            round,
            stamp: None,
            revert: false,
        }
    }
}

/// Why a check's latest verification evidence is no longer valid for the
/// current integrated revision, check inputs, or replay baseline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EvidenceInvalidation {
    NoPassingEvidence,
    PreIntegrationEvidence,
    MissingBinding,
    InputsMismatch {
        recorded: String,
        current: String,
    },
    RevisionMismatch {
        recorded: Option<String>,
        current: String,
    },
    ReplayBaselineMismatch {
        recorded: Option<Box<ReplayBaselineFingerprint>>,
        current: Option<Box<ReplayBaselineFingerprint>>,
    },
    ReplayCommandDigestMismatch {
        command_digest: Option<String>,
        baseline_digest: String,
    },
}

impl std::fmt::Display for EvidenceInvalidation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoPassingEvidence => write!(f, "no passing evidence recorded"),
            Self::PreIntegrationEvidence => {
                write!(f, "evidence was captured pre-integration (round 0)")
            }
            Self::MissingBinding => write!(f, "evidence lacks revision/input binding"),
            Self::InputsMismatch { recorded, current } => write!(
                f,
                "check inputs digest changed (recorded {recorded}, current {current})"
            ),
            Self::RevisionMismatch { recorded, current } => write!(
                f,
                "integrated revision changed (recorded {}, current {current})",
                recorded.as_deref().unwrap_or("<none>")
            ),
            Self::ReplayBaselineMismatch { recorded, current } => write!(
                f,
                "replay baseline fingerprint changed (recorded {recorded:?}, current {current:?})"
            ),
            Self::ReplayCommandDigestMismatch {
                command_digest,
                baseline_digest,
            } => write!(
                f,
                "replay command digest ({}) does not match baseline ({baseline_digest})",
                command_digest.as_deref().unwrap_or("<missing>")
            ),
        }
    }
}

/// Whether `check` replays a Record-step recording.
pub(crate) fn is_replay_check(check: &ThreadFlowCheck) -> bool {
    check.source == "record" || replay_digest_in_command(check.command.as_deref()).is_some()
}

/// Extract the `--digest <sha>` argument from a replay command, when present.
pub(crate) fn replay_digest_in_command(command: Option<&str>) -> Option<String> {
    let argv = super::review::command_argv(command?)?;
    argv.windows(2)
        .find_map(|w| (w[0] == "--digest" && !w[1].trim().is_empty()).then(|| w[1].clone()))
}

/// Canonical SHA-256 digest of a check's verification inputs (excluding mutable
/// run-time fields like `status`, `attempts`, `evidence`, `metric.best`).
pub(crate) fn check_inputs_digest(check: &ThreadFlowCheck) -> String {
    use sha2::{Digest, Sha256};
    let metric = check.metric.as_ref().map(|m| {
        json!({
            "name": m.name,
            "baseline": m.baseline,
            "target": m.target,
            "unit": m.unit,
            "direction": m.direction,
        })
    });
    let canonical = json!({
        "kind": check.kind,
        "method": check.method,
        "source": check.source,
        "held_out": check.held_out,
        "command": check.command.as_deref().map(str::trim),
        "how": check.how.trim(),
        "expect": check.expect.trim(),
        "metric": metric,
        "requests": check.requests,
    });
    let bytes = serde_json::to_vec(&canonical).unwrap_or_default();
    Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

type RecordedCheckVerdict = (
    ThreadFlowCheck,
    Verdict,
    Vec<String>,
    Option<Id>,
    EvidenceBinding,
);

/// Filter out revert-scope checks referencing a file added by the task itself
/// (which cannot fail meaningfully "without the change"), recording an explicit
/// `Not applicable` verdict for each skipped check.
fn filter_revert_inapplicable_checks(
    pending: &mut Vec<ThreadFlowCheck>,
    folder: &Path,
    stamp: Option<&str>,
    replay_baseline: Option<&ReplayBaselineFingerprint>,
    verdicts: &mut Vec<RecordedCheckVerdict>,
) {
    pending.retain(|c| {
        let command = c.command.as_deref().unwrap_or_default();
        let (dir, rest) = match command.split_once("&&") {
            Some((cd, rest)) if cd.trim_start().starts_with("cd ") => {
                (command_folder(command).unwrap_or_default(), rest)
            }
            _ => (String::new(), command),
        };
        let added = (rest.split_whitespace())
            .map(|t| t.split("::").next().unwrap_or(t))
            .find(|t| t.contains('/') && !t.starts_with('-') && !folder.join(&dir).join(t).exists());
        let Some(path) = added else {
            return true;
        };
        let summary = format!(
            "Not applicable: `{path}` does not exist without the change; the test was added by this task."
        );
        let verdict = Verdict {
            passed: false,
            kind: EvidenceKind::Command,
            summary,
            command: None,
            exit_code: None,
            output_tail: String::new(),
            value: None,
            api: None,
        };
        let binding = build_evidence_binding(c, stamp, replay_baseline);
        verdicts.push((c.clone(), verdict, Vec::new(), None, binding));
        false
    });
}

/// Construct the [`EvidenceBinding`] stamped onto newly recorded evidence.
pub(crate) fn build_evidence_binding(
    check: &ThreadFlowCheck,
    revision: Option<&str>,
    replay_baseline: Option<&ReplayBaselineFingerprint>,
) -> EvidenceBinding {
    EvidenceBinding {
        revision: revision.map(str::to_string),
        inputs_digest: check_inputs_digest(check),
        replay_baseline: is_replay_check(check)
            .then(|| replay_baseline.cloned())
            .flatten(),
    }
}

/// Validate that `check`'s latest passing evidence is cryptographically bound
/// to `current_revision`, the check's current verification inputs, and
/// `current_replay_baseline` (for replay checks).
pub(crate) fn validate_evidence_binding(
    check: &ThreadFlowCheck,
    current_revision: Option<&str>,
    current_replay_baseline: Option<&ReplayBaselineFingerprint>,
) -> std::result::Result<(), EvidenceInvalidation> {
    let Some(latest) = check.evidence.last().filter(|e| e.passed) else {
        return Err(EvidenceInvalidation::NoPassingEvidence);
    };
    if latest.round == 0 {
        return Err(EvidenceInvalidation::PreIntegrationEvidence);
    }
    let Some(binding) = &latest.binding else {
        return Err(EvidenceInvalidation::MissingBinding);
    };
    let expected_inputs = check_inputs_digest(check);
    if binding.inputs_digest != expected_inputs {
        return Err(EvidenceInvalidation::InputsMismatch {
            recorded: binding.inputs_digest.clone(),
            current: expected_inputs,
        });
    }
    if let Some(current_rev) = current_revision
        && binding.revision.as_deref() != Some(current_rev)
    {
        return Err(EvidenceInvalidation::RevisionMismatch {
            recorded: binding.revision.clone(),
            current: current_rev.to_string(),
        });
    }
    if is_replay_check(check) {
        let Some(expected_baseline) = current_replay_baseline else {
            return Err(EvidenceInvalidation::ReplayBaselineMismatch {
                recorded: binding.replay_baseline.clone().map(Box::new),
                current: None,
            });
        };
        if binding.replay_baseline.as_ref() != Some(expected_baseline) {
            return Err(EvidenceInvalidation::ReplayBaselineMismatch {
                recorded: binding.replay_baseline.clone().map(Box::new),
                current: Some(Box::new(expected_baseline.clone())),
            });
        }
        let cmd_digest =
            replay_digest_in_command(latest.command.as_deref().or(check.command.as_deref()));
        if cmd_digest.as_deref() != Some(expected_baseline.manifest_digest.as_str()) {
            return Err(EvidenceInvalidation::ReplayCommandDigestMismatch {
                command_digest: cmd_digest,
                baseline_digest: expected_baseline.manifest_digest.clone(),
            });
        }
    }
    Ok(())
}

/// The evidence entry of one verdict.
fn evidence(
    v: Verdict,
    round: u32,
    files: Vec<String>,
    session_id: Option<Id>,
    at: DateTime<Utc>,
    binding: Option<EvidenceBinding>,
) -> CheckEvidence {
    CheckEvidence {
        round,
        kind: v.kind,
        passed: v.passed,
        summary: v.summary,
        command: v.command,
        exit_code: v.exit_code,
        output_tail: v.output_tail,
        value: v.value,
        files,
        session_id,
        at,
        api: v.api,
        binding,
    }
}

/// Batches of at most `BATCH` checks, except that every check naming a
/// command joins the batch of that command, so one turn runs it once and its
/// result decides them all.
pub(super) fn batches(
    checks: &[ThreadFlowCheck],
    isolated: bool,
) -> Vec<(bool, Vec<ThreadFlowCheck>)> {
    let command = |c: &ThreadFlowCheck| {
        c.command
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let mut groups: Vec<Vec<ThreadFlowCheck>> = Vec::new();
    for c in checks {
        let named = command(c);
        match groups
            .iter_mut()
            .find(|g| named.is_some() && command(&g[0]) == named)
        {
            Some(group) => group.push(c.clone()),
            None => groups.push(vec![c.clone()]),
        }
    }
    // Run local batches first. A shared command is leased once even when
    // several checks name it, and never reserves the slot for local work.
    let mut groups = groups
        .into_iter()
        .map(|group| {
            (
                group.iter().any(|c| super::scheduling::shared(c, isolated)),
                group,
            )
        })
        .collect::<Vec<_>>();
    groups.sort_by_key(|(shared, _)| *shared);
    let mut out: Vec<(bool, Vec<ThreadFlowCheck>)> = Vec::new();
    for (shared, group) in groups {
        match out.last_mut() {
            Some((kind, batch)) if *kind == shared && batch.len() + group.len() <= BATCH => {
                batch.extend(group)
            }
            _ => out.push((shared, group)),
        }
    }
    out
}

/// A short folder name for one verification's evidence (its checkpoint tag).
fn folder_of(tag: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(tag)
        .iter()
        .take(4)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A short key for these checks as they are now: an edit gives a new one.
fn digest(checks: &[ThreadFlowCheck]) -> Result<String> {
    use sha2::{Digest, Sha256};
    let ids: Vec<_> = checks.iter().map(|c| (&c.id, c.updated_at)).collect();
    let hash = Sha256::digest(serde_json::to_vec(&ids)?);
    Ok(hash.iter().take(8).map(|b| format!("{b:02x}")).collect())
}

fn verifier_prompt(batch: &[ThreadFlowCheck], port: Option<u16>) -> String {
    let rows: Vec<_> = batch
        .iter()
        .map(|c| {
            json!({"id": c.id, "title": c.title, "detail": c.detail, "kind": c.kind,
            "command": c.command, "how": c.how, "expect": c.expect, "metric": c.metric,
            "requests": c.requests.iter().map(|r| format!("{} {}", r.method, r.url)).collect::<Vec<_>>(),
            "port": port.filter(|_| !c.requests.is_empty())})
        })
        .collect();
    format!(
        "VERIFY THESE CHECKS ON THE CURRENT WORKING COPY ONLY. Do NOT modify source files. Run each distinct command once, as its own command from your working directory (an optional leading `cd <folder> &&` is fine; no pipes, `;`, `&&` chains or `||`), so its exit code is attested.\n\
         - command: run its command exactly as given; the exit code is the verdict.\n\
         - api with requests: Otto runs the requests, not you. Start the service in your working directory as `how` says (in the background), listening on the check's `port` (Otto chose it free for this turn and runs the requests only there), wait until it answers, call otto_run_flow_api_check with the check id and base_url http://127.0.0.1:<port>, then stop the service. If it cannot start, say why in evidence.\n\
         - api without requests: run its command exactly as given; its exit code asserts the stated fields.\n\
         - metric: the measuring command prints one `OTTO_METRIC <name>=<number>` line per metric near the end. The measured value is read from the output, never from your reply.\n\
         - ui: capture what `how` describes with the repository's own tooling when it has any, and save the images under `{EVIDENCE_DIR}/<check id>/` in your working directory. Whenever the thing judged is a web page, also save there a self-contained HTML snapshot of the page in the state being judged (inline CSS, images as data URIs, no external requests, no script needed to render; at most 2 MB). List every file name in files.\n\
         - inspect: read the code and confirm or refute the statement; cite path:line in evidence.\n\
         Several checks may name the same command: run it once. Its exit code and each metric's own value decide the verdicts. A failed check (including an incompatible environment) is a result, not a request for permission. Report the exact failure and continue with independent checks. Never waive checks or change the command.\n\
         Return checks: [{{id, passed, command, evidence, files}}] with exactly one entry per check id; command is the command you ran for it.\n\
         Checks: {}",
        json!(rows)
    )
}

/// The pass rules per kind. Commands pass only on a command the daemon saw
/// this thread run (its exit code is the verdict); a metric reads its value
/// from that command's output; a ui check needs a copied image or HTML file; an inspect
/// check a file:line citation from a thread that did not build the change.
fn judge(
    check: &ThreadFlowCheck,
    reply: Option<&GateCheck>,
    observed: &[ObservedCommand],
    cwd: Option<&Path>,
    checkout: Option<&Path>,
    own_thread: bool,
    files: &[String],
) -> Verdict {
    let kind = match check.kind {
        CheckKind::Command => EvidenceKind::Command,
        CheckKind::Api => EvidenceKind::Http,
        CheckKind::Ui => EvidenceKind::Image,
        CheckKind::Metric => EvidenceKind::Metric,
        CheckKind::Inspect | CheckKind::Human => EvidenceKind::Note,
    };
    let fail = |summary: String| Verdict {
        passed: false,
        kind,
        summary,
        command: None,
        exit_code: None,
        output_tail: String::new(),
        value: None,
        api: None,
    };
    // A command decides these kinds; a reply without their row only lacks a note.
    let commanded = matches!(
        check.kind,
        CheckKind::Command | CheckKind::Api | CheckKind::Metric
    );
    let missing = GateCheck::default();
    let reply = match reply {
        Some(reply) => reply,
        None if commanded => &missing,
        None => return fail("The verifier returned no result for this check.".into()),
    };
    let note = clip(reply.evidence.trim(), 2_000).to_string();
    match check.kind {
        CheckKind::Command | CheckKind::Api | CheckKind::Metric => {
            // Only the check's own command counts, never one the verifier chose.
            let target = check.command.as_deref().unwrap_or_default().trim();
            if target.is_empty() {
                return fail("The check has no command to run.".into());
            }
            let Some(ran) = observed.iter().rev().find(|o| {
                command_matches_any_evidence_in(
                    target,
                    std::slice::from_ref(&o.command),
                    cwd,
                    checkout,
                )
            }) else {
                return fail(format!(
                    "No command this thread ran matches `{}`; a pass needs an observed command.",
                    clip(target, 300)
                ));
            };
            let mut verdict = Verdict {
                passed: ran.passed,
                kind,
                summary: String::new(),
                command: Some(ran.command.clone()),
                exit_code: ran.exit_code,
                output_tail: ran.output_tail.clone().unwrap_or_default(),
                value: None,
                api: None,
            };
            if ran.exit_code.is_none() && ran.output_tail.is_none() {
                verdict.passed = false;
                verdict.summary =
                    "The provider reported neither an exit code nor output for this command."
                        .into();
                return verdict;
            }
            if let Some(metric) = check
                .metric
                .as_ref()
                .filter(|_| check.kind == CheckKind::Metric)
            {
                // A failed command's output measures nothing.
                verdict.value =
                    metric_value(&verdict.output_tail, &metric.name).filter(|_| ran.passed);
                verdict.passed &= verdict.value.is_some_and(|value| match metric.direction {
                    MetricDirection::Lower => value <= metric.target,
                    MetricDirection::Higher => value >= metric.target,
                });
                verdict.summary = match verdict.value {
                    None if !ran.passed => "No measurement: the measuring command failed.".into(),
                    None => format!(
                        "No measurement: the output has no OTTO_METRIC {}=<number> line.",
                        metric.name
                    ),
                    Some(value) => format!(
                        "{} = {value}{} (target {}{})",
                        metric.name, metric.unit, metric.target, metric.unit
                    ),
                };
            } else {
                verdict.summary = match (verdict.passed, ran.exit_code) {
                    (true, _) => "The command passed.".into(),
                    (false, Some(code)) => format!("The command failed with exit {code}."),
                    (false, None) => "The command failed.".into(),
                };
            }
            verdict
        }
        _ if own_thread => {
            fail("Verified from the thread that built the change; that does not count.".into())
        }
        CheckKind::Ui => {
            let images = files.iter().filter(|f| is_image(f)).count();
            let pages = files.iter().filter(|f| is_html(f)).count();
            let passed = reply.passed && images + pages > 0;
            let summary = if images + pages == 0 {
                "No captured image or HTML snapshot was accepted as evidence.".into()
            } else if passed {
                format!("{images} image(s) and {pages} HTML snapshot(s) captured. {note}")
            } else {
                format!("The verifier found it not shown. {note}")
            };
            Verdict {
                passed,
                summary,
                ..fail(String::new())
            }
        }
        _ => {
            let cited = cites_line(&note);
            let summary = if !cited {
                format!("No file:line citation. {note}")
            } else {
                note
            };
            Verdict {
                passed: reply.passed && cited,
                summary,
                ..fail(String::new())
            }
        }
    }
}

/// An `api` check with requests passes only on the daemon's own API client
/// run of them in this round, when every step passed every assertion; what the
/// verifier says is not read.
fn judge_api(run: Option<ApiCheckRun>) -> Verdict {
    let summary = match &run {
        None => "No API client run of this check's requests was recorded for this round; \
                 the verifier must start the service and call otto_run_flow_api_check."
            .to_string(),
        Some(run) if run.passed => format!(
            "{} request(s) passed every assertion (API client run {}).",
            run.steps.len(),
            run.run_id
        ),
        Some(run) => {
            let failed: Vec<&str> = run
                .steps
                .iter()
                .filter(|s| !s.ok)
                .map(|s| s.name.as_str())
                .collect();
            if failed.is_empty() {
                format!("API client run {} did not complete.", run.run_id)
            } else {
                format!("Failed: {}.", failed.join(", "))
            }
        }
    };
    Verdict {
        passed: run.as_ref().is_some_and(|r| r.passed),
        kind: EvidenceKind::Http,
        summary,
        command: None,
        exit_code: None,
        output_tail: String::new(),
        value: None,
        api: run,
    }
}

/// The value of the last `OTTO_METRIC <name>=<number>` line, when finite.
pub(super) fn metric_value(output: &str, name: &str) -> Option<f64> {
    output
        .lines()
        .rev()
        .filter_map(|line| line.trim().strip_prefix("OTTO_METRIC ")?.split_once('='))
        .find(|(key, _)| key.trim() == name)
        .and_then(|(_, value)| value.trim().parse::<f64>().ok())
        .filter(|value| value.is_finite())
}

/// Whether a note cites a file and line, as `src/app.rs:42`.
fn cites_line(note: &str) -> bool {
    note.split(|c: char| c.is_whitespace() || "()[],`'\"".contains(c))
        .filter_map(|word| word.split_once(':'))
        .any(|(path, line)| {
            path.contains(['.', '/']) && line.starts_with(|c: char| c.is_ascii_digit())
        })
}

fn extension(name: &str) -> String {
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

fn is_image(name: &str) -> bool {
    IMAGES.contains(&extension(name).as_str())
}

fn is_html(name: &str) -> bool {
    matches!(extension(name).as_str(), "html" | "htm")
}

/// The content type an evidence file is stored and served with.
pub(crate) fn evidence_type(name: &str) -> Option<&'static str> {
    Some(match extension(name).as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "html" | "htm" => "text/html; charset=utf-8",
        "json" => "application/json",
        ext if TEXTS.contains(&ext) => "text/plain; charset=utf-8",
        _ => return None,
    })
}

/// A fix task's brief for one failed check, with its failing evidence.
pub(super) fn fix_brief(c: &ThreadFlowCheck) -> String {
    use std::fmt::Write as _;
    let mut brief = String::with_capacity(256);
    if c.held_out {
        // Never leak withheld fixture paths, private test cases, or exact
        // held-out commands into fixer prompts.
        let _ = write!(
            brief,
            "Make this independent held-out behavioral check pass: {}\n(Held-out fixture details are withheld; fix the underlying general behavior rather than hardcoding examples.)",
            c.title
        );
        if let Some(e) = c.evidence.last() {
            let _ = write!(
                brief,
                "\nFailing verdict (round {}): {}",
                e.round, e.summary
            );
        }
        return brief;
    }
    let _ = write!(brief, "Make this check pass: {}", c.title);
    for (label, text) in [
        ("How to judge", &c.detail),
        ("Expected", &c.expect),
        ("Procedure", &c.how),
    ] {
        if !text.trim().is_empty() {
            let _ = write!(brief, "\n{label}: {text}");
        }
    }
    if let Some(command) = &c.command {
        let _ = write!(brief, "\nCommand: {command}");
    }
    if let Some(e) = c.evidence.last() {
        let _ = write!(
            brief,
            "\nFailing evidence (round {}): {}",
            e.round, e.summary
        );
        if let Some(command) = &e.command {
            let _ = write!(brief, "\nRan: {command}");
            if let Some(code) = e.exit_code {
                let _ = write!(brief, " (exit {code})");
            }
        }
        if !e.output_tail.is_empty() {
            let _ = write!(brief, "\nOutput tail:\n{}", e.output_tail);
        }
    }
    brief
}

fn checklist_summary(checks: &[ThreadFlowCheck]) -> String {
    use std::fmt::Write as _;
    let (mut passed, mut skipped, mut not_relevant, mut pending) = (0usize, 0usize, 0usize, 0usize);
    for c in checks {
        match c.status {
            CheckStatus::Passed => passed += 1,
            CheckStatus::Skipped => skipped += 1,
            CheckStatus::NotRelevant => not_relevant += 1,
            CheckStatus::Pending => pending += 1,
            _ => {}
        }
    }
    let mut summary = String::with_capacity(96);
    let _ = write!(summary, "Checklist: {passed} of {} passed", checks.len());
    for (n, label) in [
        (skipped, "skipped"),
        (not_relevant, "not relevant"),
        (pending, "for you to judge"),
    ] {
        if n > 0 {
            let _ = write!(summary, ", {n} {label}");
        }
    }
    summary.push('.');
    summary
}

fn tokenize_shell_words(input: &str) -> Vec<String> {
    if let Some(argv) = super::review::command_argv(input) {
        return argv;
    }
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' && !in_single {
            if let Some(next) = chars.next() {
                cur.push(next);
            }
            continue;
        }
        if c == '\'' && !in_double {
            in_single = !in_single;
            continue;
        }
        if c == '"' && !in_single {
            in_double = !in_double;
            continue;
        }
        if c.is_whitespace() && !in_single && !in_double {
            if !cur.is_empty() {
                words.push(std::mem::take(&mut cur));
            }
            continue;
        }
        cur.push(c);
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    words
}

/// OT-06.02: True when `command` executes an actual build, typecheck, test, or
/// contract verification tool on the repository rather than a trivial inspection
/// or no-op command (`pwd`, `ls`, `cat`, `git status`, `echo`, `true`, etc.).
pub(crate) fn is_contract_or_build_command(command: &str) -> bool {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return false;
    }
    // Unwrap outer `sh -c '...'` / `bash -lc '...'` / `zsh -c '...'` wrappers.
    let argv = tokenize_shell_words(trimmed);
    let inner = if argv.len() >= 3
        && matches!(
            Path::new(&argv[0]).file_name().and_then(|s| s.to_str()),
            Some("sh" | "bash" | "zsh" | "dash")
        )
        && matches!(argv[1].as_str(), "-c" | "-lc" | "-cl" | "-ec" | "-ce")
    {
        argv[2].as_str()
    } else {
        trimmed
    };

    // Split compound commands (`&&`, `||`, `;`) and accept if at least one
    // subcommand runs a real contract/build/test tool.
    for part in split_shell_subcommands(inner) {
        if subcommand_is_contract_or_build(part) {
            return true;
        }
    }
    false
}

fn split_shell_subcommands(cmd: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let bytes = cmd.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' && !in_single {
            i += 2;
            continue;
        }
        if b == b'\'' && !in_double {
            in_single = !in_single;
            i += 1;
            continue;
        }
        if b == b'"' && !in_single {
            in_double = !in_double;
            i += 1;
            continue;
        }
        if !in_single && !in_double {
            let sep_len = if b == b';' || b == b'\n' {
                1
            } else if i + 1 < bytes.len()
                && ((b == b'&' && bytes[i + 1] == b'&') || (b == b'|' && bytes[i + 1] == b'|'))
            {
                2
            } else {
                0
            };
            if sep_len > 0 {
                let slice = cmd[start..i].trim();
                if !slice.is_empty() {
                    parts.push(slice);
                }
                i += sep_len;
                start = i;
                continue;
            }
        }
        i += 1;
    }
    let tail = cmd[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts
}

fn subcommand_is_contract_or_build(sub: &str) -> bool {
    let raw_argv = tokenize_shell_words(sub);
    // Strip leading env assignments (`FOO=1`) and benign wrappers (`env`, `timeout`, `time`, `nice`).
    let mut idx = 0usize;
    while idx < raw_argv.len() {
        let tok = raw_argv[idx].as_str();
        if tok.contains('=')
            && !tok.starts_with('-')
            && !tok.starts_with('/')
            && !tok.starts_with('.')
        {
            idx += 1;
            continue;
        }
        if matches!(tok, "env" | "time" | "nice" | "command") {
            idx += 1;
            continue;
        }
        if tok == "timeout" {
            idx += 2; // skip timeout + duration
            continue;
        }
        break;
    }
    let argv = &raw_argv[idx.min(raw_argv.len())..];
    let Some(first) = argv.first().map(String::as_str) else {
        return false;
    };
    let bin = Path::new(first)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(first);
    let second = argv.get(1).map(String::as_str).unwrap_or("");
    let third = argv.get(2).map(String::as_str).unwrap_or("");

    // Explicitly reject inspection / shell built-ins / no-op commands.
    if matches!(
        bin,
        "pwd"
            | "ls"
            | "ll"
            | "cat"
            | "head"
            | "tail"
            | "echo"
            | "printf"
            | "true"
            | "false"
            | "git"
            | "rg"
            | "grep"
            | "find"
            | "wc"
            | "stat"
            | "uname"
            | "whoami"
            | "printenv"
            | "date"
            | "which"
            | "type"
            | "sed"
            | "awk"
            | "tree"
            | "du"
            | "df"
            | "cd"
            | "sleep"
            | "test"
            | "["
    ) {
        return false;
    }

    match bin {
        "cargo" => matches!(
            second,
            "test" | "check" | "build" | "clippy" | "nextest" | "bench" | "run"
        ),
        "npm" | "pnpm" | "yarn" | "bun" => {
            if matches!(
                second,
                "test"
                    | "check"
                    | "build"
                    | "typecheck"
                    | "lint"
                    | "vitest"
                    | "jest"
                    | "playwright"
            ) {
                return true;
            }
            if second == "run" {
                let script = third.to_ascii_lowercase();
                return !script.is_empty()
                    && (script.contains("test")
                        || script.contains("check")
                        || script.contains("build")
                        || script.contains("lint")
                        || script.contains("type")
                        || script.contains("verify")
                        || script.contains("contract")
                        || script.contains("ci"));
            }
            false
        }
        "npx" | "pnpx" | "bunx" => matches!(
            second,
            "tsc"
                | "vitest"
                | "jest"
                | "mocha"
                | "playwright"
                | "svelte-check"
                | "eslint"
                | "vite"
                | "openapi-diff"
        ),
        "node" => argv.iter().skip(1).any(|a| {
            a == "--test"
                || a.ends_with(".test.ts")
                || a.ends_with(".test.js")
                || a.ends_with(".test.mjs")
        }),
        "go" => matches!(second, "test" | "build" | "vet" | "generate"),
        "python" | "python3" => {
            second == "-m" && matches!(third, "pytest" | "unittest" | "mypy" | "pyright" | "ruff")
        }
        "uv" => {
            second == "run" && matches!(third, "pytest" | "unittest" | "mypy" | "pyright" | "ruff")
        }
        "pytest" | "tsc" | "vitest" | "jest" | "mocha" | "svelte-check" | "mypy" | "pyright"
        | "ruff" | "rustc" | "make" | "cmake" | "ctest" | "ninja" | "bazel" | "buck2"
        | "gradle" | "gradlew" | "mvn" | "mvnw" | "xcodebuild" | "just" | "rspec" | "phpunit"
        | "pact" | "schemathesis" | "openapi-diff" => true,
        "dotnet" | "swift" | "zig" | "meson" | "dart" | "flutter" | "deno" | "mix" | "buf" => {
            matches!(
                second,
                "test" | "build" | "check" | "compile" | "analyze" | "lint" | "breaking"
            )
        }
        "ottod" => second == "cases" && third == "replay",
        _ => {
            let lower = bin.to_ascii_lowercase();
            (first.contains('/') || lower.ends_with(".sh"))
                && (lower.contains("check")
                    || lower.contains("test")
                    || lower.contains("build")
                    || lower.contains("verify")
                    || lower.contains("contract")
                    || lower.contains("ci"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{cites_line, is_contract_or_build_command, judge, metric_value};
    use crate::engine::GateCheck;
    use crate::executor::ObservedCommand;
    use crate::types::{CheckKind, ThreadFlowCheck};
    use serde_json::json;

    #[test]
    fn a_command_check_without_its_reply_row_is_decided_by_the_command() {
        let check: ThreadFlowCheck = serde_json::from_value(json!({"id":"c","run_id":"r",
            "seq":13,"title":"Tests pass","detail":"","kind":"command","priority":"medium",
            "command":"cargo test","how":"","expect":"","metric":null,"source":"plan",
            "task_ids":[],"status":"pending","attempts":1,"rounds_allowed":3,
            "preexisting":false,"evidence":[],"triage":null,"decision":null,
            "created_at":"2026-12-08T00:00:00Z","updated_at":"2026-12-08T00:00:00Z"}))
        .unwrap();
        let ran = |exit: i32| ObservedCommand {
            command: "cargo test".into(),
            exit_code: Some(exit),
            passed: exit == 0,
            output_tail: Some("ok".into()),
        };
        assert!(judge(&check, None, &[ran(0)], None, None, false, &[]).passed);
        assert!(!judge(&check, None, &[ran(1)], None, None, false, &[]).passed);
    }

    #[test]
    fn a_ui_check_from_the_builders_thread_does_not_pass() {
        let check: ThreadFlowCheck = serde_json::from_value(json!({"id":"c","run_id":"r",
            "seq":1,"title":"Shows the toggle","detail":"","kind":"ui","priority":"medium",
            "command":null,"how":"","expect":"","metric":null,"source":"plan","task_ids":[],
            "status":"pending","attempts":1,"rounds_allowed":3,"preexisting":false,
            "evidence":[],"triage":null,"decision":null,
            "created_at":"2026-12-08T00:00:00Z","updated_at":"2026-12-08T00:00:00Z"}))
        .unwrap();
        assert_eq!(check.kind, CheckKind::Ui);
        let reply = GateCheck {
            passed: true,
            ..Default::default()
        };
        let files = ["shot.png".to_string()];
        let verdict = |own| judge(&check, Some(&reply), &[], None, None, own, &files);
        assert!(verdict(false).passed);
        let own = verdict(true);
        assert!(
            !own.passed && own.summary.contains("built the change"),
            "{}",
            own.summary
        );
    }

    #[test]
    fn metrics_and_citations_are_read_strictly() {
        assert_eq!(
            metric_value("x\nOTTO_METRIC p95=41.5\nOTTO_METRIC p95=39\n", "p95"),
            Some(39.0)
        );
        assert_eq!(
            metric_value("OTTO_METRIC p95=12\nOTTO_METRIC p95=fast", "p95"),
            None
        );
        assert_eq!(metric_value("OTTO_METRIC p95=NaN", "p95"), None);
        assert_eq!(metric_value("OTTO_METRIC other=1", "p95"), None);
        assert!(cites_line("See src/app.rs:42 (the guard)."));
        assert!(!cites_line("Looks right to me at 10:30"));
    }

    #[test]
    fn evidence_binding_validates_revision_inputs_and_replay_baseline() {
        use super::{
            EvidenceInvalidation, build_evidence_binding, check_inputs_digest,
            replay_digest_in_command, validate_evidence_binding,
        };
        use crate::types::{
            CheckEvidence, CheckMetric, EvidenceKind, MetricDirection, ReplayBaselineFingerprint,
        };
        use chrono::Utc;

        let make_check = |source: &str, cmd: &str| -> ThreadFlowCheck {
            serde_json::from_value(json!({
                "id": "chk-1",
                "run_id": "run-1",
                "seq": 1,
                "title": "Tests pass",
                "detail": "unit suite",
                "kind": "command",
                "priority": "high",
                "command": cmd,
                "how": "run tests",
                "expect": "exit 0",
                "metric": null,
                "source": source,
                "task_ids": [],
                "status": "passed",
                "attempts": 1,
                "rounds_allowed": 3,
                "preexisting": false,
                "evidence": [],
                "triage": null,
                "decision": null,
                "created_at": "2026-12-08T00:00:00Z",
                "updated_at": "2026-12-08T00:00:00Z"
            }))
            .unwrap()
        };

        // 1. Bound evidence matches exact integrated revision and check inputs.
        let mut check = make_check("plan", "cargo test -p otto-flows");
        let binding = build_evidence_binding(&check, Some("tree-rev-a"), None);
        assert_eq!(binding.revision.as_deref(), Some("tree-rev-a"));
        assert_eq!(binding.inputs_digest, check_inputs_digest(&check));
        assert!(binding.replay_baseline.is_none());

        check.evidence.push(CheckEvidence {
            round: 1,
            kind: EvidenceKind::Command,
            passed: true,
            summary: "ok".into(),
            command: check.command.clone(),
            exit_code: Some(0),
            output_tail: "ok".into(),
            value: None,
            files: Vec::new(),
            session_id: Some("s-1".into()),
            at: Utc::now(),
            api: None,
            binding: Some(binding.clone()),
        });
        assert_eq!(
            validate_evidence_binding(&check, Some("tree-rev-a"), None),
            Ok(())
        );

        // 2. Stale revision is rejected.
        assert!(matches!(
            validate_evidence_binding(&check, Some("tree-rev-b"), None),
            Err(EvidenceInvalidation::RevisionMismatch { .. })
        ));

        // 3. Modified check inputs invalidate prior evidence.
        let mut edited = check.clone();
        edited.command = Some("cargo test --workspace".into());
        assert!(matches!(
            validate_evidence_binding(&edited, Some("tree-rev-a"), None),
            Err(EvidenceInvalidation::InputsMismatch { .. })
        ));

        // 4. Updating runtime metric.best does NOT falsely invalidate inputs_digest.
        let mut metric_check = make_check("plan", "bench p95");
        metric_check.kind = CheckKind::Metric;
        metric_check.metric = Some(CheckMetric {
            name: "p95".into(),
            baseline: Some(100.0),
            target: 50.0,
            unit: "ms".into(),
            direction: MetricDirection::Lower,
            best: None,
        });
        let digest_before = check_inputs_digest(&metric_check);
        metric_check.metric.as_mut().unwrap().best = Some(42.0);
        assert_eq!(digest_before, check_inputs_digest(&metric_check));
        metric_check.metric.as_mut().unwrap().target = 30.0;
        assert_ne!(digest_before, check_inputs_digest(&metric_check));

        // 5. Unbound evidence or round-0 pre-integration evidence is rejected.
        let mut unbound = check.clone();
        unbound.evidence[0].binding = None;
        assert_eq!(
            validate_evidence_binding(&unbound, Some("tree-rev-a"), None),
            Err(EvidenceInvalidation::MissingBinding)
        );
        let mut round_zero = check.clone();
        round_zero.evidence[0].round = 0;
        assert_eq!(
            validate_evidence_binding(&round_zero, Some("tree-rev-a"), None),
            Err(EvidenceInvalidation::PreIntegrationEvidence)
        );

        // 6. Replay checks bind and enforce manifest digest, cases digest, baseline revision, and --digest flag.
        let baseline = ReplayBaselineFingerprint {
            manifest_digest: "deadbeef".into(),
            baseline_revision: "base-tree-0".into(),
            cases_digest: Some("cafebabe".into()),
        };
        let replay_cmd = "'/usr/local/bin/ottod' cases replay --from '/tmp/rec' --digest deadbeef";
        assert_eq!(
            replay_digest_in_command(Some(replay_cmd)).as_deref(),
            Some("deadbeef")
        );
        let mut replay_check = make_check("record", replay_cmd);
        let replay_binding =
            build_evidence_binding(&replay_check, Some("tree-rev-a"), Some(&baseline));
        replay_check.evidence.push(CheckEvidence {
            round: 1,
            kind: EvidenceKind::Command,
            passed: true,
            summary: "matched".into(),
            command: Some(replay_cmd.into()),
            exit_code: Some(0),
            output_tail: "matched 3 of 3".into(),
            value: None,
            files: Vec::new(),
            session_id: Some("s-2".into()),
            at: Utc::now(),
            api: None,
            binding: Some(replay_binding),
        });
        assert_eq!(
            validate_evidence_binding(&replay_check, Some("tree-rev-a"), Some(&baseline)),
            Ok(())
        );
        // Modified baseline manifest digest or baseline revision rejects.
        let tampered_manifest = ReplayBaselineFingerprint {
            manifest_digest: "00000000".into(),
            ..baseline.clone()
        };
        assert!(matches!(
            validate_evidence_binding(&replay_check, Some("tree-rev-a"), Some(&tampered_manifest)),
            Err(EvidenceInvalidation::ReplayBaselineMismatch { .. })
        ));
        let tampered_cases = ReplayBaselineFingerprint {
            cases_digest: Some("ffffffff".into()),
            ..baseline.clone()
        };
        assert!(matches!(
            validate_evidence_binding(&replay_check, Some("tree-rev-a"), Some(&tampered_cases)),
            Err(EvidenceInvalidation::ReplayBaselineMismatch { .. })
        ));
        // Forged command --digest rejects even when baseline matches.
        let mut forged_cmd = replay_check.clone();
        forged_cmd.evidence[0].command =
            Some("'/usr/local/bin/ottod' cases replay --from '/tmp/rec' --digest wrong".into());
        assert!(matches!(
            validate_evidence_binding(&forged_cmd, Some("tree-rev-a"), Some(&baseline)),
            Err(EvidenceInvalidation::ReplayCommandDigestMismatch { .. })
        ));
    }

    #[test]
    fn ot_06_02_contract_or_build_command_filter_rejects_trivial_commands() {
        for trivial in [
            "pwd",
            "ls -la",
            "git status",
            "cat Cargo.toml",
            "echo ok",
            "true",
        ] {
            assert!(
                !is_contract_or_build_command(trivial),
                "trivial command `{trivial}` must NOT qualify as contract/build evidence"
            );
        }
        for valid in [
            "cargo test --lib",
            "cargo check --workspace",
            "npm run check",
            "sh -c 'cd ui && node --test unit/p5Agents.test.ts'",
            "./scripts/check.sh",
            "go test ./...",
            "pytest -q",
        ] {
            assert!(
                is_contract_or_build_command(valid),
                "real contract/build command `{valid}` must qualify"
            );
        }
    }
}
