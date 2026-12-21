//! Pass 5 `FlowsService` methods for insights, scoped replanning, direction
//! change preview, verdict contestation, criterion deferrals, minimal repros,
//! line attribution, replay command versioning, and sanitized read-only reports.

use std::collections::HashSet;
use std::path::Path;

use chrono::Utc;
use otto_core::{Error, Id, Result, new_id};

use crate::engine::RepoCheckpoint;
use crate::insights::*;
use crate::service::{FlowsService, checkpoint, ensure_open};
use crate::types::*;

impl FlowsService {
    /// Resolve the current integrated checkpoint revision stamp for `run_id`,
    /// preferring the latest landed integration tree and falling back to the
    /// starting repository baseline stamp.
    pub async fn checkpoint_revision(&self, run_id: &str) -> Result<Option<String>> {
        let journal = self.integration_journal(run_id).await?;
        if let Some(rev) = journal.iter().rev().find_map(|r| {
            (r.state == TaskIntegrationState::Landed)
                .then(|| {
                    r.post_tree
                        .clone()
                        .or_else(|| Some(r.worker_end_tree.clone()))
                })
                .flatten()
        }) {
            return Ok(Some(rev));
        }
        let repo: RepoCheckpoint = self
            .store
            .checkpoint(run_id, "repo")
            .await?
            .map(serde_json::from_value)
            .transpose()?
            .unwrap_or_default();
        Ok(repo.baseline())
    }

    async fn load_checkpoint_vec<T: serde::de::DeserializeOwned>(
        &self,
        run_id: &str,
        key: &str,
    ) -> Result<Vec<T>> {
        Ok(self
            .store
            .checkpoint(run_id, key)
            .await?
            .map(serde_json::from_value)
            .transpose()?
            .unwrap_or_default())
    }

    /// Compute the full Pass 5 insights payload for `run_id`.
    pub async fn insights(&self, run_id: &str) -> Result<FlowInsightsReport> {
        let snap = self.store.snapshot(run_id).await?;
        let journal = self.integration_journal(run_id).await?;
        let semantic_conflicts = self.semantic_conflicts(run_id).await?;
        let revision = self.checkpoint_revision(run_id).await?;

        let critical_path = compute_critical_path(&snap.tasks, revision.clone());
        let disk_estimate: Option<DiskProvisionEstimate> = self
            .store
            .checkpoint(run_id, DISK_ESTIMATE_KEY)
            .await?
            .map(serde_json::from_value)
            .transpose()?;
        let retry_stagger: Option<RetryStaggerSchedule> = self
            .store
            .checkpoint(run_id, RETRY_STAGGER_KEY)
            .await?
            .map(serde_json::from_value)
            .transpose()?;

        let repo_cp: RepoCheckpoint = self
            .store
            .checkpoint(run_id, "repo")
            .await?
            .map(serde_json::from_value)
            .transpose()?
            .unwrap_or_default();
        let has_git_worktree_support = if !repo_cp.repos.is_empty() {
            true
        } else {
            crate::token_opt::git_root(Path::new(&snap.run.cwd))
                .await
                .ok()
                .flatten()
                .is_some()
        };

        let heavy = self.heavy_status();
        let staggered_waiting = retry_stagger.as_ref().map_or(0, |s| s.slots.len());
        let capacity = explain_unused_capacity_with_context(
            &snap,
            Some(&heavy),
            disk_estimate.as_ref(),
            staggered_waiting,
            has_git_worktree_support,
        );
        let findings_partition = partition_findings_by_evidence(&snap.findings);
        let checklist_provenance: Vec<ChecklistProvenanceEntry> = self
            .load_checkpoint_vec(run_id, CHECKLIST_PROVENANCE_KEY)
            .await?;
        let cause_clusters = group_duplicate_leads_by_cause(&snap.findings);
        let verdict_contestations: Vec<VerdictContestation> = self
            .load_checkpoint_vec(run_id, VERDICT_CONTESTATIONS_KEY)
            .await?;
        let mut completed_rounds = snap
            .run
            .review_scores
            .iter()
            .map(|s| s.round)
            .max()
            .unwrap_or(0)
            .max(snap.run.current_iteration);
        for probe in 1..=completed_rounds.saturating_add(3).max(5) {
            if self
                .store
                .checkpoint(run_id, &format!("review:{probe}:recorded"))
                .await?
                .is_some()
            {
                completed_rounds = completed_rounds.max(probe);
            }
        }
        let pass_marginal_yield =
            compute_pass_marginal_yield_with_rounds(&snap.findings, completed_rounds);
        let baseline_resources: Option<ResourceUsagePoint> = self
            .store
            .checkpoint(run_id, RESOURCE_BASELINE_KEY)
            .await?
            .map(serde_json::from_value)
            .transpose()?;
        let after_resources: Option<ResourceUsagePoint> = self
            .store
            .checkpoint(run_id, RESOURCE_AFTER_KEY)
            .await?
            .map(serde_json::from_value)
            .transpose()?;
        let speedup_resources =
            compare_speedup_and_resources(&snap, baseline_resources, after_resources);
        let minimal_repros: Vec<MinimalReproBundle> =
            self.load_checkpoint_vec(run_id, MINIMAL_REPROS_KEY).await?;
        let line_attribution = attribute_merged_lines(&snap, &journal, None, None);
        let deferred_criteria: Vec<CriterionDeferral> = self
            .load_checkpoint_vec(run_id, DEFERRED_CRITERIA_KEY)
            .await?;
        let scheduler_queue: Option<SchedulerQueueMetrics> = self
            .store
            .checkpoint(run_id, SCHEDULER_QUEUE_KEY)
            .await?
            .map(serde_json::from_value)
            .transpose()?;
        let time_breakdown = compute_time_breakdown_with_queue(&snap, scheduler_queue.as_ref());
        let verification_retry_costs = compute_verification_retry_costs(&snap);
        let file_blocks: Vec<FileBlockEvent> =
            self.load_checkpoint_vec(run_id, FILE_BLOCKS_KEY).await?;
        let task_split_suggestions =
            suggest_task_splits(&snap.tasks, &semantic_conflicts, &file_blocks);
        let superseded_plans: Vec<PlanRevision> = self
            .load_checkpoint_vec(run_id, SUPERSEDED_PLANS_KEY)
            .await?;
        let replay_command_versions: Vec<ReplayCommandVersion> = self
            .load_checkpoint_vec(run_id, REPLAY_COMMAND_VERSIONS_KEY)
            .await?;
        let startup_variance: Vec<StartupVarianceReport> = self
            .load_checkpoint_vec(run_id, STARTUP_VARIANCE_KEY)
            .await?;
        let replay_exclusions: Vec<ReplayExclusionImpact> = self
            .load_checkpoint_vec(run_id, REPLAY_EXCLUSIONS_KEY)
            .await?;
        let branch_coverage: Vec<CheckBranchCoverageReport> = self
            .load_checkpoint_vec(run_id, BRANCH_COVERAGE_KEY)
            .await?;

        Ok(FlowInsightsReport {
            run_id: snap.run.id,
            checkpoint_revision: revision,
            critical_path,
            disk_estimate,
            capacity,
            findings_partition,
            checklist_provenance,
            cause_clusters,
            verdict_contestations,
            pass_marginal_yield,
            speedup_resources,
            minimal_repros,
            line_attribution,
            deferred_criteria,
            time_breakdown,
            verification_retry_costs,
            task_split_suggestions,
            superseded_plans,
            replay_command_versions,
            retry_stagger,
            startup_variance,
            replay_exclusions,
            branch_coverage,
        })
    }

    /// OT-06.08: Record an explicit provenance link tracing a user clarification
    /// question/answer to a checklist item mutation.
    pub async fn record_clarification_provenance(
        &self,
        run_id: &str,
        entry: ChecklistProvenanceEntry,
    ) -> Result<ChecklistProvenanceEntry> {
        let mut entries: Vec<ChecklistProvenanceEntry> = self
            .load_checkpoint_vec(run_id, CHECKLIST_PROVENANCE_KEY)
            .await?;
        entries.push(entry.clone());
        self.store
            .change(run_id, |_snap, out| {
                checkpoint(out, CHECKLIST_PROVENANCE_KEY, &entries);
                Ok(())
            })
            .await?;
        Ok(entry)
    }

    /// OT-06.09 + OT-06.24: Perform a scoped replan after a dependency task is
    /// withdrawn. Withdraws the dependency (marking it `Skipped`), resets and
    /// re-wires ONLY its transitive dependents (adding any replacement tasks),
    /// preserves all unaffected tasks & checkpoint revisions untouched, validates
    /// DAG acyclicity, and archives the superseded plan revision.
    pub async fn scoped_replan(
        &self,
        run_id: &str,
        req: ScopedReplanReq,
    ) -> Result<ScopedReplanResult> {
        let reason = req.reason.trim().to_string();
        if reason.is_empty() {
            return Err(Error::Invalid(
                "a scoped replan requires a non-empty withdrawal reason".into(),
            ));
        }
        let revision = self.checkpoint_revision(run_id).await?;
        let mut superseded: Vec<PlanRevision> = self
            .load_checkpoint_vec(run_id, SUPERSEDED_PLANS_KEY)
            .await?;

        let result = self
            .store
            .change(run_id, |snap, out| {
                ensure_open(snap)?;
                if !snap.tasks.iter().any(|t| t.id == req.withdrawn_task_id) {
                    return Err(Error::NotFound(format!(
                        "task '{}' not found in flow",
                        req.withdrawn_task_id
                    )));
                }
                // Archive superseded plan revision (OT-06.24).
                let next_version = superseded.iter().map(|p| p.version).max().unwrap_or(0) + 1;
                let archived = snapshot_plan_revision(
                    snap,
                    next_version,
                    format!("Dependency '{}' withdrawn: {reason}", req.withdrawn_task_id),
                    revision.clone(),
                );
                superseded.push(archived);

                let affected: HashSet<Id> =
                    transitive_dependents(&snap.tasks, &req.withdrawn_task_id)
                        .into_iter()
                        .collect();
                let now = Utc::now();
                let mut preserved_task_ids = Vec::new();
                let mut affected_task_ids = Vec::new();

                for task in &mut snap.tasks {
                    if task.id == req.withdrawn_task_id {
                        task.status = TaskStatus::Skipped;
                        task.review_notes = Some(format!("Withdrawn: {reason}"));
                        task.updated_at = now;
                    } else if affected.contains(&task.id) {
                        // Detach withdrawn dependency so the replanned dependent can
                        // be re-wired cleanly without losing unrelated prerequisites.
                        // OT-06.09: Advance `fix_attempts` and clear prior worker
                        // session/worktree so resume allocates a fresh attempt key,
                        // fresh worktree cut after replacements land, and never
                        // reuses stale receipts, base checkpoints, or integration markers.
                        task.depends_on.retain(|d| d != &req.withdrawn_task_id);
                        if !matches!(task.status, TaskStatus::Skipped) {
                            task.status = TaskStatus::Pending;
                            task.fix_attempts = task.fix_attempts.saturating_add(1);
                            task.assigned_session_id = None;
                            task.worktree_path = None;
                        }
                        task.review_notes = Some(format!(
                            "Scoped replan after '{}' withdrawn: {reason}",
                            req.withdrawn_task_id
                        ));
                        task.updated_at = now;
                        affected_task_ids.push(task.id.clone());
                    } else {
                        preserved_task_ids.push(task.id.clone());
                    }
                }

                // Append replacement tasks and re-wire direct affected tasks if requested.
                let mut added_task_ids = Vec::new();
                let first_seq = snap.tasks.iter().map(|t| t.seq).max().unwrap_or(0) + 1;
                for (next_seq, spec) in (first_seq..).zip(&req.replacement_tasks) {
                    if spec.title.trim().is_empty() {
                        return Err(Error::Invalid(
                            "replacement task title must be non-empty".into(),
                        ));
                    }
                    let id = new_id();
                    let dep_ids: Vec<Id> = spec
                        .depends_on
                        .iter()
                        .filter(|d| *d != &req.withdrawn_task_id)
                        .cloned()
                        .collect();
                    snap.tasks.push(ThreadFlowTask {
                        id: id.clone(),
                        run_id: snap.run.id.clone(),
                        seq: next_seq,
                        title: spec.title.trim().to_string(),
                        description: spec.description.clone(),
                        owned_files: spec.owned_files.clone(),
                        status: TaskStatus::Pending,
                        assigned_provider: None,
                        assigned_model: None,
                        assigned_session_id: None,
                        worktree_path: None,
                        required_skills: snap.run.skills.clone(),
                        skill_checks: Vec::new(),
                        review_notes: Some(format!("Replacement from scoped replan: {reason}")),
                        fix_attempts: 0,
                        tokens_used: 0,
                        created_at: now,
                        updated_at: now,
                        context: String::new(),
                        bet: None,
                        group: spec.group.clone(),
                        depends_on: dep_ids,
                    });
                    added_task_ids.push(id);
                }

                // Re-wire affected dependents onto newly added replacement tasks
                // when replacements were supplied.
                if !added_task_ids.is_empty() {
                    for task in &mut snap.tasks {
                        if affected.contains(&task.id) {
                            for rep_id in &added_task_ids {
                                if !task.depends_on.contains(rep_id) {
                                    task.depends_on.push(rep_id.clone());
                                }
                            }
                        }
                    }
                }

                crate::engine::validate_task_graph(&snap.tasks)?;

                // OT-06.09: Invalidate checks tied to the withdrawn or affected
                // tasks while keeping unrelated checks' passing evidence intact.
                for check in &mut snap.checks {
                    let touches_replan = check
                        .task_ids
                        .iter()
                        .any(|tid| tid == &req.withdrawn_task_id || affected.contains(tid));
                    if touches_replan && check.status == CheckStatus::Passed {
                        check.status = CheckStatus::Pending;
                        check.triage = None;
                        check.decision = None;
                        check.updated_at = now;
                    }
                }
                // Reopen the Implement step (and any later completed step) if
                // replacements or affected dependents need to run on resume.
                if !affected_task_ids.is_empty() || !added_task_ids.is_empty() {
                    let impl_order = snap
                        .run
                        .config
                        .steps
                        .iter()
                        .zip(&snap.steps)
                        .find(|(spec, _)| spec.kind == StepKind::Implement)
                        .map(|(_, st)| st.step_order);
                    if let Some(order) = impl_order {
                        for st in &mut snap.steps {
                            if st.step_order >= order && st.status == StepStatus::Completed {
                                st.status = StepStatus::Pending;
                                st.finished_at = None;
                            }
                        }
                    }
                }
                checkpoint(out, SUPERSEDED_PLANS_KEY, &superseded);

                Ok(ScopedReplanResult {
                    withdrawn_task_id: req.withdrawn_task_id.clone(),
                    reason,
                    affected_task_ids,
                    preserved_task_ids,
                    added_task_ids,
                    superseded_plan_version: next_version,
                    checkpoint_revision: revision.clone(),
                })
            })
            .await?;

        Ok(result)
    }

    /// OT-06.10: Dry-run preview of which completed tasks and checks a direction
    /// change would invalidate vs preserve.
    pub async fn preview_direction_change(
        &self,
        run_id: &str,
        req: DirectionChangePreviewReq,
    ) -> Result<DirectionChangePreview> {
        let snap = self.store.snapshot(run_id).await?;
        let revision = self.checkpoint_revision(run_id).await?;
        Ok(preview_direction_change(&snap, &req, revision))
    }

    /// OT-06.12: Let a reviewer contest an automated finding or check verdict
    /// with a concrete counterexample, reopening verification while preserving
    /// the prior automated verdict and checkpoint revision.
    pub async fn contest_verdict(
        &self,
        run_id: &str,
        reviewer_id: &str,
        req: ContestVerdictReq,
    ) -> Result<VerdictContestation> {
        let counterexample = req.counterexample.trim().to_string();
        if counterexample.is_empty() {
            return Err(Error::Invalid(
                "contesting an automated verdict requires a concrete counterexample".into(),
            ));
        }
        let revision = self.checkpoint_revision(run_id).await?;
        let mut history: Vec<VerdictContestation> = self
            .load_checkpoint_vec(run_id, VERDICT_CONTESTATIONS_KEY)
            .await?;

        let record = self
            .store
            .change(run_id, |snap, out| {
                ensure_open(snap)?;
                let now = Utc::now();
                let (prior_verdict, new_status) = match req.target_kind {
                    VerdictTargetKind::Finding => {
                        let f = snap
                            .findings
                            .iter_mut()
                            .find(|f| f.id == req.target_id)
                            .ok_or_else(|| Error::NotFound("flow finding".into()))?;
                        let prior = format!("{:?}", f.status).to_ascii_lowercase();
                        // OT-06.12: Clear `duplicate_of` when reopening a Deduped
                        // finding so it satisfies invariant checks and enters the
                        // next independent skeptic verification pass.
                        if let Some(prev_dup) = f.duplicate_of.take() {
                            f.meta.insert(
                                "contested_prior_duplicate_of".into(),
                                serde_json::json!(prev_dup),
                            );
                        }
                        f.status = FindingStatus::Unverified;
                        f.verifier_note = Some(format!(
                            "Contested by {reviewer_id}: {counterexample}{}",
                            if req.expected_outcome.trim().is_empty() {
                                String::new()
                            } else {
                                format!(" (expected: {})", req.expected_outcome.trim())
                            }
                        ));
                        f.updated_at = now;
                        (prior, "unverified".to_string())
                    }
                    VerdictTargetKind::Check => {
                        let c = snap
                            .checks
                            .iter_mut()
                            .find(|c| c.id == req.target_id)
                            .ok_or_else(|| Error::NotFound("flow check".into()))?;
                        let prior = format!("{:?}", c.status).to_ascii_lowercase();
                        c.status = CheckStatus::Pending;
                        c.decision = None;
                        c.triage = Some(CheckTriage {
                            why: format!("Automated verdict contested: {counterexample}"),
                            to_fix: if req.expected_outcome.trim().is_empty() {
                                "Re-verify against the provided counterexample.".into()
                            } else {
                                req.expected_outcome.trim().to_string()
                            },
                            effort: CheckEffort::Medium,
                            risk: "Automated verdict disagreed with reviewer counterexample."
                                .into(),
                        });
                        c.updated_at = now;
                        (prior, "pending".to_string())
                    }
                };

                let entry = VerdictContestation {
                    id: new_id(),
                    target_kind: req.target_kind,
                    target_id: req.target_id.clone(),
                    prior_verdict,
                    new_status,
                    reviewer_id: reviewer_id.into(),
                    counterexample,
                    expected_outcome: req.expected_outcome.trim().to_string(),
                    command_or_input: req
                        .command_or_input
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string),
                    checkpoint_revision: revision.clone(),
                    created_at: now,
                };
                history.push(entry.clone());
                checkpoint(out, VERDICT_CONTESTATIONS_KEY, &history);
                Ok(entry)
            })
            .await?;
        Ok(record)
    }

    /// OT-06.17: Save a minimal reproduction bundle from a failing verification
    /// run to disk under `<evidence>/<run_id>/repros/` and record it in
    /// checkpoint `minimal-repros`.
    pub async fn save_minimal_reproduction(
        &self,
        run_id: &str,
        check_id: &str,
        round: Option<u32>,
    ) -> Result<MinimalReproBundle> {
        let snap = self.store.snapshot(run_id).await?;
        let check = snap
            .checks
            .iter()
            .find(|c| c.id == check_id)
            .ok_or_else(|| Error::NotFound("flow check".into()))?;
        let revision = self.checkpoint_revision(run_id).await?;
        let target_round = round
            .or_else(|| {
                check
                    .evidence
                    .iter()
                    .rev()
                    .find(|e| !e.passed)
                    .map(|e| e.round)
            })
            .unwrap_or(1);
        let dir = self.evidence.join(run_id).join("repros");
        let file_path = dir.join(format!("{check_id}-r{target_round}.json"));
        let bundle = build_minimal_reproduction(
            run_id,
            check,
            round,
            revision,
            file_path.to_string_lossy().into_owned(),
        )?;

        tokio::fs::create_dir_all(&dir)
            .await
            .map_err(|e| Error::Internal(format!("creating repro dir: {e}")))?;
        let payload = serde_json::to_vec_pretty(&bundle)?;
        otto_core::fs_atomic::write_atomic_async(&file_path, &payload)
            .await
            .map_err(|e| Error::Internal(format!("writing minimal repro bundle: {e}")))?;
        let script_path = dir.join(format!("{check_id}-r{target_round}.sh"));
        otto_core::fs_atomic::write_atomic_async(&script_path, bundle.repro_script.as_bytes())
            .await
            .map_err(|e| Error::Internal(format!("writing minimal repro script: {e}")))?;

        let mut list: Vec<MinimalReproBundle> =
            self.load_checkpoint_vec(run_id, MINIMAL_REPROS_KEY).await?;
        list.retain(|item| !(item.check_id == bundle.check_id && item.round == bundle.round));
        list.push(bundle.clone());
        self.store
            .change(run_id, |_s, out| {
                checkpoint(out, MINIMAL_REPROS_KEY, &list);
                Ok(())
            })
            .await?;
        Ok(bundle)
    }

    /// OT-06.19: Link merged files / lines back to the worker session and task
    /// that integrated them. When `line` is supplied, resolves exact line
    /// ownership from landed Git hunks on the final tree (returning empty for
    /// untouched or nonexistent lines).
    pub async fn line_attribution(
        &self,
        run_id: &str,
        file: Option<&str>,
        line: Option<u32>,
    ) -> Result<Vec<LineAttribution>> {
        let snap = self.store.snapshot(run_id).await?;
        let journal = self.integration_journal(run_id).await?;
        let repo_cp: RepoCheckpoint = self
            .store
            .checkpoint(run_id, "repo")
            .await?
            .map(serde_json::from_value)
            .transpose()?
            .unwrap_or_default();
        let mut repo_roots: std::collections::BTreeMap<String, String> = repo_cp
            .repos
            .into_iter()
            .map(|(rel, r)| (rel, r.root))
            .collect();
        if repo_roots.is_empty() {
            repo_roots.insert(String::new(), snap.run.cwd.clone());
        }
        Ok(attribute_merged_lines_in_repo(&snap, &journal, &repo_roots, file, line).await)
    }

    /// OT-06.20: Defer a verification criterion with a mandatory explicit
    /// owner reason, transitioning the check to `Skipped` with an audit trail
    /// while preserving the checkpoint revision and resuming a `WaitingInput`
    /// run when no other blockers remain.
    pub async fn defer_check(
        self: &std::sync::Arc<Self>,
        run_id: &str,
        check_id: &str,
        owner_id: &str,
        req: DeferCheckReq,
    ) -> Result<CriterionDeferral> {
        let reason = req.reason.trim().to_string();
        if reason.is_empty() {
            return Err(Error::Invalid(
                "deferring a criterion requires an explicit non-empty reason".into(),
            ));
        }
        let revision = self.checkpoint_revision(run_id).await?;
        let mut deferrals: Vec<CriterionDeferral> = self
            .load_checkpoint_vec(run_id, DEFERRED_CRITERIA_KEY)
            .await?;

        let (deferral, resume) = self
            .store
            .change(run_id, |snap, out| {
                ensure_open(snap)?;
                let check = snap
                    .checks
                    .iter_mut()
                    .find(|c| c.id == check_id)
                    .ok_or_else(|| Error::NotFound("flow check".into()))?;
                let now = Utc::now();
                let followup = req
                    .followup_ref
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let note = match &followup {
                    Some(f) => format!("Deferred: {reason} (follow-up: {f})"),
                    None => format!("Deferred: {reason}"),
                };
                check.status = CheckStatus::Skipped;
                check.decision = Some(CheckDecision {
                    decision: CheckDecisionKind::Skip,
                    note,
                    by: owner_id.into(),
                    at: now,
                });
                check.updated_at = now;
                let entry = CriterionDeferral {
                    check_id: check.id.clone(),
                    check_title: check.title.clone(),
                    deferred_by: owner_id.into(),
                    reason,
                    followup_ref: followup,
                    checkpoint_revision: revision.clone(),
                    deferred_at: now,
                };
                deferrals.push(entry.clone());
                checkpoint(out, DEFERRED_CRITERIA_KEY, &deferrals);
                let should_resume = crate::service::resume_waiting(snap);
                Ok((entry, should_resume))
            })
            .await?;
        if resume {
            self.launch(run_id).await;
        }
        Ok(deferral)
    }

    /// OT-06.25: Produce a compact, read-only run report with all local
    /// usernames and home-directory handles removed.
    pub async fn sanitized_compact_report(&self, run_id: &str) -> Result<SanitizedCompactReport> {
        let snap = self.store.snapshot(run_id).await?;
        let revision = self.checkpoint_revision(run_id).await?;
        Ok(build_sanitized_readonly_report(&snap, revision, &[]))
    }

    /// OT-06.31: Version an edit to a replay command and invalidate any prior
    /// verification results produced by the old command.
    pub async fn edit_replay_command(
        &self,
        run_id: &str,
        check_id: &str,
        actor: &str,
        new_command: String,
        reason: String,
    ) -> Result<ReplayCommandVersion> {
        let trimmed = new_command.trim().to_string();
        if trimmed.is_empty() {
            return Err(Error::Invalid("replay command cannot be empty".into()));
        }
        let mut versions: Vec<ReplayCommandVersion> = self
            .load_checkpoint_vec(run_id, REPLAY_COMMAND_VERSIONS_KEY)
            .await?;

        let entry = self
            .store
            .change(run_id, |snap, out| {
                ensure_open(snap)?;
                let check = snap
                    .checks
                    .iter_mut()
                    .find(|c| c.id == check_id)
                    .ok_or_else(|| Error::NotFound("flow check".into()))?;
                let now = Utc::now();
                let next_ver = versions
                    .iter()
                    .filter(|v| v.check_id == check_id)
                    .map(|v| v.version)
                    .max()
                    .unwrap_or(0)
                    + 1;
                // Record baseline v1 if this is the first edit and an old command existed.
                if next_ver == 1
                    && let Some(old_cmd) = check
                        .command
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    && old_cmd != trimmed
                {
                    versions.push(ReplayCommandVersion {
                        check_id: check.id.clone(),
                        version: 1,
                        command: old_cmd.to_string(),
                        command_sha256: sha256_str(old_cmd),
                        edited_by: "record".into(),
                        reason: "Initial recorded replay command".into(),
                        invalidated_rounds: Vec::new(),
                        edited_at: check.created_at,
                    });
                }
                let final_ver = versions
                    .iter()
                    .filter(|v| v.check_id == check_id)
                    .map(|v| v.version)
                    .max()
                    .unwrap_or(0)
                    + 1;
                let invalidated_rounds: Vec<u32> = check.evidence.iter().map(|e| e.round).collect();
                check.command = Some(trimmed.clone());
                // Invalidate any result produced by the old command, including
                // version-scoped `metric.best` while preserving evidence history.
                if let Some(metric) = check.metric.as_mut() {
                    metric.best = None;
                }
                check.status = CheckStatus::Pending;
                check.triage = None;
                check.decision = None;
                check.updated_at = now;

                let rec = ReplayCommandVersion {
                    check_id: check.id.clone(),
                    version: final_ver,
                    command: trimmed.clone(),
                    command_sha256: sha256_str(&trimmed),
                    edited_by: actor.into(),
                    reason: if reason.trim().is_empty() {
                        "Replay command edited; prior results invalidated".into()
                    } else {
                        reason.trim().to_string()
                    },
                    invalidated_rounds,
                    edited_at: now,
                };
                versions.push(rec.clone());
                checkpoint(out, REPLAY_COMMAND_VERSIONS_KEY, &versions);
                Ok(rec)
            })
            .await?;
        Ok(entry)
    }

    /// OT-06.05: Compute a pre-provisioning worktree disk estimate on demand.
    pub async fn estimate_disk_before_worktrees(
        &self,
        run_id: &str,
        planned_worktrees: Option<usize>,
    ) -> Result<DiskProvisionEstimate> {
        let snap = self.store.snapshot(run_id).await?;
        let cwd = snap.run.cwd.clone();
        let planned = planned_worktrees
            .unwrap_or(snap.run.config.max_worktrees)
            .max(1);
        let min_free = snap.run.config.min_free_disk_gb;
        let free_gb = match snap.run.metrics.resources {
            Some(r) => r.free_disk_gb,
            None => crate::watchdog::sample(&cwd, &self.worktrees, &snap.run.config)
                .await
                .map_or(min_free + 10.0, |r| r.free_disk_gb),
        };
        let root_path = Path::new(&cwd).to_path_buf();
        let repo_bytes =
            tokio::task::spawn_blocking(move || measure_repo_working_bytes(&root_path))
                .await
                .unwrap_or(0);
        let estimate = estimate_worktree_disk_usage(repo_bytes, planned, free_gb, min_free);
        let _ = self
            .store
            .change(run_id, |_s, out| {
                checkpoint(out, DISK_ESTIMATE_KEY, &estimate);
                Ok(())
            })
            .await;
        Ok(estimate)
    }

    /// OT-06.14: Persist real benchmark sample timings and compute startup
    /// variance analysis so `insights()` surfaces cold-start warnings.
    pub async fn record_benchmark_samples(
        &self,
        run_id: &str,
        metric_name: &str,
        samples_ms: &[f64],
    ) -> Result<StartupVarianceReport> {
        let report = analyze_startup_variance(metric_name, samples_ms);
        let mut list: Vec<StartupVarianceReport> = self
            .load_checkpoint_vec(run_id, STARTUP_VARIANCE_KEY)
            .await?;
        list.retain(|r| r.metric_name != report.metric_name);
        list.push(report.clone());
        self.store
            .change(run_id, |_s, out| {
                checkpoint(out, STARTUP_VARIANCE_KEY, &list);
                Ok(())
            })
            .await?;
        Ok(report)
    }

    /// OT-06.15: Persist included and excluded replay observations with
    /// reasons and quantify the speedup delta and verdict change.
    pub async fn record_replay_observations(
        &self,
        run_id: &str,
        observations: &[ReplaySampleObservation],
        target_speedup: Option<f64>,
    ) -> Result<ReplayExclusionImpact> {
        let mut base = Vec::with_capacity(observations.len());
        let mut cand = Vec::with_capacity(observations.len());
        let mut excl = Vec::new();
        for (i, obs) in observations.iter().enumerate() {
            base.push(obs.baseline_ms);
            cand.push(obs.candidate_ms);
            if obs.excluded {
                excl.push((
                    i,
                    obs.reason
                        .clone()
                        .unwrap_or_else(|| "excluded sample".into()),
                ));
            }
        }
        let impact = quantify_replay_exclusions(&base, &cand, &excl, target_speedup);
        let mut list: Vec<ReplayExclusionImpact> = self
            .load_checkpoint_vec(run_id, REPLAY_EXCLUSIONS_KEY)
            .await?;
        list.push(impact.clone());
        self.store
            .change(run_id, |_s, out| {
                checkpoint(out, REPLAY_EXCLUSIONS_KEY, &list);
                Ok(())
            })
            .await?;
        Ok(impact)
    }

    /// OT-06.16: Persist comparable baseline and post-verification resource
    /// readings so `insights()` surfaces RAM/CPU/disk deltas and regression
    /// warnings alongside the speedup target.
    pub async fn record_resource_comparison_points(
        &self,
        run_id: &str,
        baseline: Option<ResourceUsagePoint>,
        after: Option<ResourceUsagePoint>,
    ) -> Result<()> {
        self.store
            .change(run_id, |_s, out| {
                if let Some(b) = &baseline {
                    checkpoint(out, RESOURCE_BASELINE_KEY, b);
                }
                if let Some(a) = &after {
                    checkpoint(out, RESOURCE_AFTER_KEY, a);
                }
                Ok(())
            })
            .await
    }
}
