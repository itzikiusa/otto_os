//! The checklist loop of a Verify stage: verify open checks with evidence
//! the daemon observed, send failures to fixers, triage the checks that stay
//! stuck and wait for the person's decision.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;

use chrono::{DateTime, Utc};
use otto_core::{Id, Result, cancel_signal::CancelSignal};
use serde_json::json;
use tokio::sync::mpsc;

use super::agents::{Call, wait_for_human};
use super::check_runner::{Job, Pass, Ran, asked_again_key, check_cwd, installs, ran_tree_key};
use super::moonshot;
use super::old_errors::{OLD_ERRORS, compare};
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
    /// A task's own verification: its base tree, and the files it owns. A
    /// failure with only errors the base has, in other files, waits for Verify.
    base: Option<(String, Vec<String>)>,
    /// Asked while other repositories are still built: only what Otto's own
    /// run settles is recorded, the rest waits for Verify.
    early: bool,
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
    /// Otto ran the command itself.
    otto: Option<OttoRun>,
    /// It failed the same way on the run's starting tree (Otto's baseline run).
    preexisting: bool,
    /// Every error was on the task's base, in files that are not the task's.
    not_the_tasks: bool,
}

/// A check as it was sent, what was found, its evidence files and who looked.
type Found = (ThreadFlowCheck, Verdict, Vec<String>, Option<Id>);

/// How what one verification finds is recorded.
struct Records<'a> {
    scope: &'a Scope,
    /// The tree it looks at.
    stamp: Option<&'a str>,
    /// The run has not changed anything yet.
    untouched: bool,
}

/// What Otto's own run of a check's command adds to its evidence.
struct OttoRun {
    duration_secs: f64,
    lock_wait_secs: f64,
    timed_out: bool,
    blocked: Option<String>,
    /// Why it was given up, and who decided that.
    given_up: Option<(String, Id)>,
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
        self.settle_early().await?;
        loop {
            let snap = self.service.store.snapshot(&self.run.id).await?;
            if !self.live(&snap) || super::plan_change::open(&snap.run) {
                return Ok(None);
            }
            let pending: Vec<_> = snap
                .checks
                .iter()
                .filter(|c| c.kind != CheckKind::Human && c.status == CheckStatus::Pending)
                .cloned()
                .collect();
            if !pending.is_empty() {
                // Checks added or reopened after this round was recorded get a new one.
                if self
                    .prior(&format!("verify-{round}-recorded"))
                    .await?
                    .is_some()
                {
                    round = self.next_round(round).await?;
                } else if !otto_core::heap(|| self.verify_integrated(round, pending, &snap)).await?
                {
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
                if !otto_core::heap(|| self.triage(round, stuck)).await? {
                    return Ok(None);
                }
                continue;
            }
            if !fixable.is_empty() {
                // Other failures are fixed first; the target explores on its own.
                let is_target = |c: &ThreadFlowCheck| explore.as_ref() == Some(&c.id);
                let done = if fixable.len() == 1 && is_target(&fixable[0]) {
                    otto_core::heap(|| self.explore(round, fixable.remove(0))).await?
                } else {
                    fixable.retain(|c| !is_target(c));
                    otto_core::heap(|| self.fix_checks(round, fixable, review)).await?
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
                if !otto_core::heap(|| self.wait_for_decisions(&snap)).await? {
                    return Ok(None);
                }
                continue;
            }
            // One regression pass over earlier passes once fixes changed the tree.
            if let Some(fixed) = self.prior("verify-fixed").await?
                && self.prior("verify-regression").await?.is_none()
            {
                let fixed: DateTime<Utc> = serde_json::from_value(fixed)?;
                // Otto's passes whose tasks' files no fix touched stand.
                let unaffected = self.unaffected_passes(&snap).await?;
                let next = round + 1;
                self.service
                    .store
                    .change(&self.run.id, |snap, out| {
                        if self.live(snap) {
                            for c in &mut snap.checks {
                                if c.kind != CheckKind::Human
                                    && c.status == CheckStatus::Passed
                                    && c.evidence.last().is_none_or(|e| e.at < fixed)
                                    && !unaffected.contains(&c.id)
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
    pub(super) fn verifier(&self) -> FlowRoleAssignment {
        let roles = &self.run.config.roles;
        if roles.verifier == FlowRoleAssignment::default() {
            roles.skeptic.clone()
        } else {
            roles.verifier.clone()
        }
    }

    /// Independent local batches can run in parallel. Every batch sees the
    /// same integrated tree and publishes evidence as soon as it finishes.
    /// Beside them Otto runs its commands in one checkout, and an agent the
    /// shared ones, still one heavy command at a time. What is timed comes
    /// last, with nothing beside it.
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
        if width <= 1 || self.repo.repos.is_empty() {
            return self.verify_round(&scope, pending, snap).await;
        }
        let runs = self.run.config.checks_run_by_daemon && self.service.check_host().is_some();
        let (own, judged): (Vec<_>, Vec<_>) =
            (pending.iter().cloned()).partition(|c| runs && otto_runs(c));
        let mut local = Vec::new();
        let mut shared = Vec::new();
        for (heavy, group) in batches(&judged, true) {
            if heavy {
                shared.extend(group);
            } else {
                local.push(group);
            }
        }
        let timed = (shared.iter()).any(|c| c.kind == CheckKind::Metric || c.source == "record");
        let (shared, last) = match timed {
            true => (Vec::new(), shared),
            false => (shared, Vec::new()),
        };
        // Without the lock nothing else keeps two heavy commands apart.
        let apart = self.run.config.use_heavy_lock
            || !own.iter().any(|c| super::scheduling::shared(c, true));
        let otto = !own.is_empty();
        let side = local.len() + usize::from(otto || !shared.is_empty());
        if side < 2 && !(apart && otto && !shared.is_empty()) {
            return self.verify_round(&scope, pending, snap).await;
        }
        let Some(stamp) = self.stamp().await? else {
            return self.verify_round(&scope, pending, snap).await;
        };
        // `name`: the only batch of its kind keeps its checkout over a restart.
        let verify = |name: Option<&'static str>, mut batch: Vec<ThreadFlowCheck>| {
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
                let name = match name {
                    Some(name) => name.to_string(),
                    None => digest(&batch)?,
                };
                let scope = Scope {
                    tag: format!("{round}-{}-{name}", super::stamp_tag(stamp)),
                    stamp: Some(stamp.clone()),
                    ..Scope::round(round)
                };
                otto_core::heap(|| self.verify_round(&scope, batch, snap)).await
            }
        };
        // The agent with the shared commands takes one of the places.
        let readers = width - usize::from(!shared.is_empty());
        let readers =
            super::scheduling::run(local.into_iter().map(|b| verify(None, b)), readers.max(1));
        let commands = async {
            if apart {
                let (own, shared) =
                    tokio::join!(verify(Some("otto"), own), verify(Some("shared"), shared));
                return Ok(own? && shared?);
            }
            Ok::<bool, otto_core::Error>(
                verify(Some("otto"), own).await? && verify(Some("shared"), shared).await?,
            )
        };
        let (readers, commands) = tokio::join!(readers, commands);
        if !(readers? && commands? && verify(Some("timed"), last).await?) {
            return Ok(false);
        }
        self.mark(&format!("verify-{round}-recorded"), json!(true))
            .await?;
        Ok(true)
    }

    /// One verification of `pending` in a detached checkout of the current
    /// tree. Each check is recorded as soon as it is decided, once: a result
    /// for a check edited meanwhile is dropped.
    pub(super) async fn verify_round(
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
        let folder = cwd
            .clone()
            .unwrap_or_else(|| check_cwd(&self.run.cwd, self.repo));
        let tree = stamp.as_deref();
        let records = Records {
            scope,
            stamp: tree,
            untouched,
        };
        let mut verdicts = Vec::new();
        let mut pending = pending;
        if scope.revert {
            // A command naming a file the change added cannot fail "without
            // the change" in a way that says anything about the test.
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
                    otto: None,
                    preexisting: false,
                    not_the_tasks: false,
                };
                verdicts.push((c.clone(), verdict, Vec::new(), None));
                false
            });
        }
        // Otto runs the command checks itself; only what it cannot decide
        // (no command, a judgement, a check it could not start) reaches the
        // verifier agent.
        if !self.record_found(&records, verdicts).await? {
            return Ok(false);
        }
        let otto = otto_core::heap(|| self.otto_checks(&mut pending, snap, &folder, &records));
        if !otto.await? {
            return Ok(false);
        }
        if scope.early {
            pending.clear();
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
            let mut verdicts = Vec::new();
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
                // Agents can write the original's checkout the speedup is timed
                // against: a slowed-down original would pass any change.
                if verdict.passed
                    && check.source == "record"
                    && check.kind == CheckKind::Metric
                    && self.original_changed().await
                {
                    verdict.passed = false;
                    verdict.value = None;
                    verdict.summary = "The checkout of the original was modified: its tracked files differ from the starting tree (or it is gone), so the speedup against it proves nothing.".into();
                }
                verdicts.push((check.clone(), verdict, files, receipt.session.clone()));
            }
            if !self.record_found(&records, verdicts).await? {
                return Ok(false);
            }
        }
        let recorded = self
            .service
            .store
            .change(&self.run.id, |snap, out| {
                if self.live(snap) {
                    checkpoint(out, &self.key(&format!("verify-{tag}-recorded")), true);
                }
                Ok(self.live(snap))
            })
            .await?;
        if recorded && let Some(path) = checkout.as_deref() {
            self.remove_workspace(path).await;
        } else if recorded && checkout.is_none() {
            // No checkout to remove: the verifier wrote into the flow folder.
            let _ = tokio::fs::remove_dir_all(folder.join(EVIDENCE_DIR)).await;
        }
        Ok(recorded)
    }

    /// Record what was found about checks that are still as they were sent.
    /// False when the run stopped.
    async fn record_found(&self, to: &Records<'_>, mut verdicts: Vec<Found>) -> Result<bool> {
        let Records {
            scope,
            stamp,
            untouched,
        } = *to;
        if scope.early {
            // Verify asks the person, and tells an old failure from a new one.
            verdicts.retain(|(_, v, ..)| {
                let blocked = v.otto.as_ref().is_some_and(|o| o.blocked.is_some());
                v.passed || !(blocked || v.preexisting || untouched)
            });
        }
        if verdicts.is_empty() {
            return Ok(true);
        }
        // Evidence keeps only the last rounds: Otto's own passes are marked.
        let mut passed_before = HashSet::new();
        for (c, verdict, ..) in &verdicts {
            if !verdict.passed && self.prior(&ran_tree_key(&c.id)).await?.is_some() {
                passed_before.insert(c.id.clone());
            }
        }
        (self.service.store)
            .change(&self.run.id, |snap, out| {
                if !self.live(snap) {
                    return Ok(false);
                }
                let now = Utc::now();
                for (sent, verdict, files, session) in verdicts {
                    let Some(c) = snap.checks.iter_mut().find(|c| {
                        c.id == sent.id
                            && c.updated_at == sent.updated_at
                            && (scope.revert || c.status == CheckStatus::Pending)
                    }) else {
                        continue;
                    };
                    c.updated_at = now;
                    if scope.revert {
                        let mut e = evidence(verdict, 0, files, session, now);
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
                        metric.best = Some(match (metric.best, metric.direction) {
                            (Some(best), MetricDirection::Lower) => best.min(value),
                            (Some(best), MetricDirection::Higher) => best.max(value),
                            (None, _) => value,
                        });
                    }
                    let preexisting = (untouched || verdict.preexisting)
                        && c.kind == CheckKind::Command
                        && !passed_before.contains(&c.id)
                        && !c.evidence.iter().any(|e| e.passed);
                    let blocked = verdict.otto.as_ref().and_then(|o| o.blocked.clone());
                    if verdict.passed
                        && verdict.otto.is_some()
                        && let Some(stamp) = stamp.filter(|_| self.tracks_runs())
                    {
                        checkpoint(out, &self.key(&ran_tree_key(&c.id)), stamp);
                    }
                    if scope.early {
                        checkpoint(out, &super::early::early_key(&c.id), stamp);
                    }
                    let given_up = verdict.otto.as_ref().and_then(|o| o.given_up.clone());
                    c.status = if verdict.passed {
                        CheckStatus::Passed
                    } else if let Some((why, by)) = given_up {
                        // Neither passed nor a fixer's problem.
                        c.decision = Some(CheckDecision {
                            decision: CheckDecisionKind::Skip,
                            note: format!("{NOT_VERIFIED}{why}"),
                            by,
                            at: now,
                        });
                        CheckStatus::Skipped
                    } else if let Some(needs) = blocked {
                        // Not a fixer's problem: the person decides.
                        c.triage = Some(CheckTriage {
                            why: format!("Otto could not run it in the sandbox: it needs {needs}."),
                            to_fix: "Run it where that is available and mark the result, or skip it or mark it not relevant.".into(),
                            effort: CheckEffort::Small,
                            risk: String::new(),
                        });
                        CheckStatus::NeedsDecision
                    } else if verdict.not_the_tasks {
                        // Verify looks at it again, with the whole change.
                        CheckStatus::Pending
                    } else if preexisting {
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
                    let mut e = evidence(verdict, round, files, session, now);
                    if preexisting && !e.passed {
                        e.summary = format!(
                            "Already failed before the flow changed anything. {}",
                            e.summary
                        );
                    }
                    record_evidence(c, e);
                }
                Ok(true)
            })
            .await
    }

    /// Otto's own run of the command checks in `pending` in `folder` (a
    /// checkout of Otto's when `to` has its tree). Each one it decided leaves
    /// `pending`, recorded as soon as its command ended: a slow or stuck
    /// command holds back only its own checks. False when the run stopped.
    async fn otto_checks(
        &self,
        pending: &mut Vec<ThreadFlowCheck>,
        snap: &FlowRunSnapshot,
        folder: &Path,
        to: &Records<'_>,
    ) -> Result<bool> {
        let (scope, stamp) = (to.scope, to.stamp);
        let heavy = |c: &ThreadFlowCheck| super::scheduling::shared(c, stamp.is_some());
        let own: Vec<ThreadFlowCheck> =
            (pending.iter()).filter(|c| otto_runs(c)).cloned().collect();
        let mut jobs: Vec<Job> = Vec::new();
        for c in &own {
            let asked = (self.service.store)
                .checkpoint(&self.run.id, &asked_again_key(&c.id))
                .await?;
            let since = asked.and_then(|at| serde_json::from_value(at).ok());
            let command = own_command(c);
            // Two checks may share a command: the later request counts for both.
            if let Some(job) = jobs.iter_mut().find(|job| job.command == command) {
                job.heavy |= heavy(c);
                job.since = job.since.max(since);
                continue;
            }
            jobs.push(Job {
                on: self.depends_on(command, &own, &snap.tasks, stamp),
                command: command.to_string(),
                heavy: heavy(c),
                since,
                setup: false,
            });
        }
        // What a new checkout lacks, also when the check of the install itself
        // is in another batch or passed already.
        for c in (snap.checks.iter()).filter(|c| {
            stamp.is_some()
                && matches!(c.status, CheckStatus::Pending | CheckStatus::Passed)
                && otto_runs(c)
                && installs(own_command(c))
        }) {
            let command = own_command(c);
            // An agent that starts the project itself needs it, whatever ran.
            let needed = (pending.iter())
                .any(|p| !scope.early && !otto_runs(p) && uses(p, command, &snap.tasks));
            let since = needed.then(Utc::now);
            match jobs.iter_mut().find(|job| job.command == command) {
                Some(job) => job.since = job.since.max(since),
                None => jobs.push(Job {
                    command: command.to_string(),
                    since,
                    setup: !needed,
                    ..Job::default()
                }),
            }
        }
        let (tx, mut ran) = mpsc::unbounded_channel::<Ran>();
        let (later, mut failed) = mpsc::unbounded_channel::<(ThreadFlowCheck, Ran)>();
        let over = CancelSignal::new();
        let run = async {
            let told = |ran: Ran| {
                let _ = tx.send(ran);
            };
            let pass = otto_core::heap(|| self.run_commands(folder, stamp, jobs, &told)).await;
            drop(tx);
            over.cancel();
            pass
        };
        let settle = async {
            let mut decided = HashSet::new();
            while let Some(r) = ran.recv().await {
                let mut found: Vec<Found> = Vec::new();
                for c in own.iter().filter(|c| own_command(c) == r.command) {
                    if let Some(why) = &r.not_run {
                        tracing::warn!(run_id = %self.run.id, check = %c.id, %why, "Otto could not run a check's command; its verifier will");
                        continue;
                    }
                    if r.needs_setup {
                        continue;
                    }
                    decided.insert(c.id.clone());
                    if compares(&r, to) {
                        let _ = later.send((c.clone(), r.clone()));
                    } else {
                        found.push((c.clone(), otto_verdict(&r), Vec::new(), None));
                    }
                }
                if !self.record_found(to, found).await? {
                    return Ok(None);
                }
            }
            drop(later);
            Ok::<Option<HashSet<Id>>, otto_core::Error>(Some(decided))
        };
        // One after the other: they share a checkout of the other tree.
        let on_base = (self.service.worktrees.join(&self.run.id))
            .join(format!("base-{}", folder_of(&scope.tag)));
        let compare = async {
            let mut base = BTreeMap::new();
            while let Some((c, r)) = failed.recv().await {
                // Still one heavy command at a time.
                if heavy(&c) && !self.run.config.use_heavy_lock {
                    over.cancelled().await;
                }
                let verdict =
                    otto_core::heap(|| self.compared_verdict(&c, &r, to, &on_base, &mut base));
                let Some(verdict) = verdict.await? else {
                    return Ok(false);
                };
                let found = vec![(c, verdict, Vec::new(), None)];
                if !self.record_found(to, found).await? {
                    return Ok(false);
                }
            }
            Ok::<bool, otto_core::Error>(true)
        };
        let (pass, decided, compared) = tokio::join!(
            otto_core::heap(|| run),
            otto_core::heap(|| settle),
            otto_core::heap(|| compare)
        );
        if on_base.exists() {
            self.remove_workspace(&on_base).await;
        }
        match pass? {
            Pass::Off => return Ok(true),
            Pass::Stopped => return Ok(false),
            Pass::Ran(_) => {}
        }
        let (Some(decided), true) = (decided?, compared?) else {
            return Ok(false);
        };
        pending.retain(|c| !decided.contains(&c.id));
        Ok(true)
    }

    /// The part of `stamp` the result of `command` depends on: the
    /// repositories of the checks in `own` that name it. `None` when that is
    /// not known or there is only one.
    fn depends_on(
        &self,
        command: &str,
        own: &[ThreadFlowCheck],
        tasks: &[ThreadFlowTask],
        stamp: Option<&str>,
    ) -> Option<String> {
        if !self.repo.multi() || !self.tracks_runs() {
            return None;
        }
        let trees = super::split_stamp(stamp?);
        let mut on = BTreeSet::new();
        for c in own.iter().filter(|c| own_command(c) == command) {
            on.extend(self.check_repos(c, tasks)?);
        }
        let part: Option<Vec<(&str, &str)>> = (on.iter())
            .map(|rel| Some((rel.as_str(), trees.get(rel)?.as_str())))
            .collect();
        Some(super::join_stamp(part?))
    }

    /// The verdict of `r`, a failure of check `c`, held against the same
    /// command on the starting tree, once for each command (so a failure from
    /// before the flow is not charged to the change), or on the task's base in
    /// `on_base`. `None` when the run stopped.
    async fn compared_verdict(
        &self,
        c: &ThreadFlowCheck,
        r: &Ran,
        to: &Records<'_>,
        on_base: &Path,
        base: &mut BTreeMap<String, Option<Ran>>,
    ) -> Result<Option<Verdict>> {
        use std::fmt::Write as _;
        let heavy = super::scheduling::shared(c, to.stamp.is_some());
        let mut verdict = otto_verdict(r);
        if to.baseline() {
            let before = match base.get(&r.command) {
                Some(before) => before,
                None => {
                    let before = otto_core::heap(|| self.on_base(&r.command, heavy)).await?;
                    base.entry(r.command.clone()).or_insert(before)
                }
            };
            // A check of what a task adds fails without it too: only the
            // same failure, in the command's own words, was there before.
            verdict.preexisting = before.as_ref().is_some_and(|b| r.fails_like(b))
                && (c.task_ids.is_empty() || !r.output_tail.trim().is_empty());
            let errors = match before {
                // Only this one asks which are new.
                Some(b) if c.source == OLD_ERRORS => match self.compared(r, b).await? {
                    Ok(errors) => errors,
                    Err(()) => return Ok(None),
                },
                Some(b) => compare(r, b),
                None => None,
            };
            if let Some(errors) = errors {
                let _ = write!(
                    verdict.summary,
                    " Against the starting tree: {}.",
                    errors.counts()
                );
                // This check asks for no new errors, not for none.
                verdict.passed = c.source == OLD_ERRORS && errors.new.is_empty();
            }
        } else if let Some((base, owned)) = &to.scope.base {
            let before = otto_core::heap(|| self.on_tree(base, on_base, &r.command, heavy)).await?;
            let mut errors = before.as_ref().and_then(|b| compare(r, b));
            if let (Some(b), Some(true)) = (&before, errors.as_ref().map(|e| e.elsewhere(owned))) {
                errors = match self.compared(r, b).await? {
                    Ok(errors) => errors,
                    Err(()) => return Ok(None),
                };
            }
            if let Some(errors) = errors {
                let _ = write!(
                    verdict.summary,
                    " Against the task's base: {}.",
                    errors.counts()
                );
                verdict.not_the_tasks = errors.new.is_empty() && errors.elsewhere(owned);
            }
        }
        Ok(Some(verdict))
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
            c.kind != CheckKind::Human && c.task_ids == std::slice::from_ref(&task.id)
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
                            base: match base {
                                // As the run's folder and as the repository names them.
                                Some(base) => Some((
                                    self.stamp_with(rel, base.to_string()).await?,
                                    (task.owned_files.iter().cloned())
                                        .chain(self.repo_paths(rel, &task.owned_files))
                                        .collect(),
                                )),
                                None => None,
                            },
                            early: false,
                        };
                        let snap = self.service.store.snapshot(&self.run.id).await?;
                        if !otto_core::heap(|| self.verify_round(&scope, sent.clone(), &snap))
                            .await?
                        {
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
                return Ok(
                    otto_core::heap(|| self.revert_checks(&tag, &sent, base.as_deref()))
                        .await?
                        .then_some(true),
                );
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
            base: None,
            early: false,
        };
        otto_core::heap(|| self.verify_round(&scope, flagged, &snap)).await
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
                    for ((owner, _), ids) in groups {
                        let description = ids
                            .iter()
                            .filter_map(|id| snap.checks.iter().find(|c| &c.id == id))
                            .map(fix_brief)
                            .collect::<Vec<_>>()
                            .join("\n\n");
                        let task = self.task(
                            snap.tasks.len() + 1,
                            TaskDraft {
                                title: fix_title("Fix the failing checks", &owner),
                                description,
                                owned_files: vec![owner],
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
        if !otto_core::heap(|| self.fix_batch(rows, review)).await? {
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
            && !otto_core::heap(|| self.triage(round, agent_checks)).await?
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
        Ok(otto_core::heap(|| self.when_runnable()).await?.is_some())
    }

    /// Summary's precondition: no check pending, and every human check
    /// answered. False when the run stopped.
    pub(super) async fn checklist_settled(&self) -> Result<bool> {
        loop {
            let snap = self.service.store.snapshot(&self.run.id).await?;
            if snap.checks.is_empty() {
                return Ok(true);
            }
            if otto_core::heap(|| self.verify_checks(false))
                .await?
                .is_none()
            {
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
            base: None,
            early: false,
        }
    }

    /// `checks` on the current tree, before Verify.
    pub(super) fn early(checks: &[ThreadFlowCheck]) -> Result<Self> {
        Ok(Self {
            tag: format!("early-{}", digest(checks)?),
            early: true,
            ..Self::round(1)
        })
    }
}

/// Whether Otto runs the command of `c` itself. A replay check runs
/// `ottod cases` against the recorded original: its verifier keeps it, and a
/// command an agent wrote after the plan, which the person who read the plan
/// did not see.
pub(super) fn otto_runs(c: &ThreadFlowCheck) -> bool {
    c.kind == CheckKind::Command
        && c.requests.is_empty()
        && !matches!(c.source.as_str(), "record" | BY_AGENT)
        && !c.command.as_deref().unwrap_or_default().trim().is_empty()
}

/// The command of `c` as Otto runs it.
fn own_command(c: &ThreadFlowCheck) -> &str {
    c.command.as_deref().unwrap_or_default().trim()
}

/// Whether who judges `c` may have to start the project `install` prepares.
fn uses(c: &ThreadFlowCheck, install: &str, tasks: &[ThreadFlowTask]) -> bool {
    if c.kind == CheckKind::Inspect {
        return false;
    }
    let Some(home) = command_folder(install) else {
        return true;
    };
    let home = std::slice::from_ref(&home);
    let there = |f: &String| is_owned(f, home) || is_owned(&home[0], std::slice::from_ref(f));
    let mut linked = tasks.iter().filter(|t| c.task_ids.contains(&t.id));
    c.task_ids.is_empty()
        || (c.command.as_deref().and_then(command_folder)).is_some_and(|f| there(&f))
        || linked.any(|t| t.owned_files.iter().any(there))
}

impl Records<'_> {
    /// Its failures are held against the tree the run started from.
    fn baseline(&self) -> bool {
        self.scope.round > 0 && !self.scope.revert && !self.untouched
    }
}

/// Whether the failure `r` is held against another tree first. One that was
/// given up, or could not run, says nothing to compare.
fn compares(r: &Ran, to: &Records<'_>) -> bool {
    if r.passed || r.given_up.is_some() || r.blocked.is_some() || r.timed_out {
        return false;
    }
    let lines = r.lines.as_ref().is_some_and(|l| !l.is_empty());
    to.baseline() || (to.scope.base.is_some() && lines)
}

/// The verdict of Otto's own run of a check's command.
fn otto_verdict(r: &Ran) -> Verdict {
    let again = if r.reused {
        ", earlier on this same code"
    } else {
        ""
    };
    let took = if r.duration_secs < 1.0 {
        format!("run by Otto in <1s{again}")
    } else {
        format!("run by Otto in {:.0} s{again}", r.duration_secs)
    };
    let summary = match (r.exit_code, &r.blocked) {
        _ if let Some(why) = &r.given_up => format!("{NOT_VERIFIED}{why} ({took})."),
        _ if r.passed => format!("The command passed ({took})."),
        (Some(code), Some(needs)) => format!(
            "Blocked: needs {needs}. The command exited {code} in Otto's sandboxed run ({took})."
        ),
        _ if r.timed_out => format!("The command timed out and Otto stopped it ({took})."),
        (Some(code), None) => format!("The command failed with exit {code} ({took})."),
        (None, _) => format!("The command failed ({took})."),
    };
    let summary = match &r.ran_as {
        Some(other) => format!("{summary} Ran in its place: `{}`.", clip(other, 500)),
        None => summary,
    };
    Verdict {
        passed: r.passed,
        kind: EvidenceKind::Command,
        summary,
        command: Some(r.command.clone()),
        exit_code: r.exit_code,
        output_tail: r.output_tail.clone(),
        value: None,
        api: None,
        otto: Some(OttoRun {
            duration_secs: r.duration_secs,
            lock_wait_secs: r.lock_wait_secs,
            timed_out: r.timed_out,
            blocked: r.blocked.clone(),
            given_up: (r.given_up.clone()).zip(r.given_up_by.clone()),
        }),
        preexisting: false,
        not_the_tasks: false,
    }
}

/// The evidence entry of one verdict.
fn evidence(
    v: Verdict,
    round: u32,
    files: Vec<String>,
    session_id: Option<Id>,
    at: DateTime<Utc>,
) -> CheckEvidence {
    let otto = v.otto.as_ref();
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
        run_by: if otto.is_some() {
            CheckRunBy::Otto
        } else {
            CheckRunBy::Agent
        },
        duration_secs: otto.map(|o| o.duration_secs),
        lock_wait_secs: otto.map(|o| o.lock_wait_secs),
        timed_out: otto.is_some_and(|o| o.timed_out),
        blocked: otto.and_then(|o| o.blocked.clone()),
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
        otto: None,
        preexisting: false,
        not_the_tasks: false,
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
                otto: None,
                preexisting: false,
                not_the_tasks: false,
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
        otto: None,
        preexisting: false,
        not_the_tasks: false,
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
        let by = match e.run_by {
            CheckRunBy::Otto => ", run by Otto in the sandbox",
            CheckRunBy::Agent => "",
        };
        let _ = write!(
            brief,
            "\nFailing evidence (round {}{by}): {}",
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

/// Every Verify line in `snap` counts the checks as they are now: a later
/// step (a review's fixes) may have reopened or broken some.
pub(crate) fn recount(snap: &mut FlowRunSnapshot) {
    let now = checklist_summary(&snap.checks);
    for step in &mut snap.steps {
        if step.status == StepStatus::Completed
            && (step.output_summary.as_deref()).is_some_and(|s| s.starts_with(CHECKLIST))
        {
            step.output_summary = Some(now.clone());
        }
    }
}

const CHECKLIST: &str = "Checklist: ";

fn checklist_summary(checks: &[ThreadFlowCheck]) -> String {
    use std::fmt::Write as _;
    let (mut passed, mut skipped, mut not_relevant, mut pending) = (0usize, 0usize, 0usize, 0usize);
    let (mut failed, mut again) = (0usize, 0usize);
    for c in checks {
        match c.status {
            CheckStatus::Passed => passed += 1,
            CheckStatus::Skipped => skipped += 1,
            CheckStatus::NotRelevant => not_relevant += 1,
            CheckStatus::Pending if c.kind == CheckKind::Human => pending += 1,
            CheckStatus::Pending => again += 1,
            CheckStatus::Failed | CheckStatus::NeedsDecision => failed += 1,
        }
    }
    let mut summary = String::with_capacity(96);
    // One that does not apply was not up for a pass.
    let asked = checks.len() - not_relevant;
    let _ = write!(summary, "{CHECKLIST}{passed} of {asked} passed");
    for (n, label) in [
        (failed, "failed"),
        (again, "to be checked again"),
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

#[cfg(test)]
mod tests {
    use super::{cites_line, judge, metric_value};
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
}
