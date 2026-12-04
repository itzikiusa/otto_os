use std::path::Path;
use std::sync::Arc;

use chrono::Utc;
use otto_core::{Error, Id, Result, cancel_signal::CancelSignal, new_id};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::service::{FlowsService, checkpoint, park};
use crate::token_opt::{build_context_digest, clip, git_root, tree};
use crate::types::*;
use crate::watchdog;

mod agents;
mod review;
mod tasks;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct Report {
    summary: String,
    tasks: Vec<TaskDraft>,
    questions: Vec<QuestionDraft>,
    findings: Vec<ReportFlowFindingReq>,
    skill_checks: Vec<SkillCheckResult>,
    approved: Option<bool>,
    checks: Vec<GateCheck>,
    verifications: Vec<Verification>,
    comparison: Vec<ComparisonMetric>,
    answer: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct TaskDraft {
    title: String,
    description: String,
    owned_files: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct QuestionDraft {
    question: String,
    #[serde(default)]
    context: String,
    #[serde(default)]
    options: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct GateCheck {
    command: String,
    passed: bool,
    evidence: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Verification {
    id: Id,
    status: FindingStatus,
    note: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Receipt {
    report: Report,
    session: Option<Id>,
    #[serde(default)]
    completed_commands: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct RepoCheckpoint {
    root: Option<String>,
    baseline: Option<String>,
    #[serde(default)]
    clean_head: Option<String>,
    #[serde(default)]
    head_ref: Option<String>,
}

pub(crate) async fn drive(
    service: &Arc<FlowsService>,
    id: &str,
    cancel: &CancelSignal,
) -> Result<()> {
    service
        .store
        .change(id, |snap, _| {
            if snap.run.status == RunStatus::Queued && !cancel.is_cancelled() {
                snap.run.status = RunStatus::Running;
            }
            Ok(())
        })
        .await?;
    let initial = service.store.snapshot(id).await?;
    if initial.run.status != RunStatus::Running || cancel.is_cancelled() {
        return Ok(());
    }
    // Step rows and specs are immutable after insertion. Validate their
    // alignment once before using the persisted order as an index.
    if initial.steps.len() != initial.run.config.steps.len()
        || initial
            .steps
            .iter()
            .zip(&initial.run.config.steps)
            .enumerate()
            .any(|(index, (row, spec))| row.step_order != index || row.step_key != spec.key)
    {
        return Err(Error::Conflict(
            "stored steps do not match the flow configuration".into(),
        ));
    }
    let resources =
        watchdog::sample(&initial.run.cwd, &service.worktrees, &initial.run.config).await?;
    let dispatch = service
        .store
        .change(id, |snap, _| {
            if snap.run.status != RunStatus::Running || cancel.is_cancelled() {
                return Ok(false);
            }
            snap.run.metrics.resources = Some(resources.clone());
            if resources.warning.is_some() {
                park(snap, RunStatus::Paused, resources.warning);
                return Ok(false);
            }
            Ok(true)
        })
        .await?;
    if !dispatch {
        return Ok(());
    }
    let repo = prepare(service, &initial.run, cancel).await?;
    for index in 0..initial.steps.len() {
        let snap = service.store.snapshot(id).await?;
        if snap.run.status != RunStatus::Running || cancel.is_cancelled() {
            return Ok(());
        }
        if matches!(
            snap.steps[index].status,
            StepStatus::Completed | StepStatus::Skipped
        ) {
            continue;
        }
        let resources =
            watchdog::sample(&snap.run.cwd, &service.worktrees, &snap.run.config).await?;
        let running = service
            .store
            .change(id, |s, _| {
                if s.run.status != RunStatus::Running || cancel.is_cancelled() {
                    return Ok(false);
                }
                s.run.metrics.resources = Some(resources.clone());
                if resources.warning.is_some() {
                    park(s, RunStatus::Paused, resources.warning);
                    return Ok(false);
                }
                let step = &mut s.steps[index];
                if step.status == StepStatus::Skipped {
                    return Ok(false);
                }
                step.status = StepStatus::Running;
                step.started_at.get_or_insert_with(Utc::now);
                s.run.current_step_id = Some(step.id.clone());
                Ok(true)
            })
            .await?;
        if !running {
            let latest = service.store.run(id).await?;
            if latest.status == RunStatus::Running && !cancel.is_cancelled() {
                continue;
            }
            return Ok(());
        }
        let stage = Stage {
            service,
            run: &snap.run,
            step: &snap.steps[index],
            spec: &snap.run.config.steps[index],
            repo: &repo,
            cancel,
        };
        let Some(summary) = stage.run().await? else {
            return Ok(());
        };
        service
            .store
            .change(id, |s, _| {
                if stage.live(s) && s.run.status == RunStatus::Running {
                    let step = &mut s.steps[index];
                    step.status = StepStatus::Completed;
                    step.output_summary = Some(summary);
                    step.finished_at = Some(Utc::now());
                }
                Ok(())
            })
            .await?;
    }
    service
        .store
        .change(id, |snap, _| {
            if snap.run.status == RunStatus::Running
                && !cancel.is_cancelled()
                && snap
                    .steps
                    .iter()
                    .all(|s| matches!(s.status, StepStatus::Completed | StepStatus::Skipped))
            {
                snap.run.status = RunStatus::Completed;
                snap.run.current_step_id = None;
                snap.run.finished_at = Some(Utc::now());
            }
            Ok(())
        })
        .await
}

async fn prepare(
    service: &FlowsService,
    run: &ThreadFlowRun,
    cancel: &CancelSignal,
) -> Result<RepoCheckpoint> {
    let cwd = tokio::fs::canonicalize(&run.cwd)
        .await
        .map_err(|e| Error::Conflict(format!("flow checkout is unavailable: {e}")))?;
    if cwd != Path::new(&run.cwd) {
        return Err(Error::Conflict(
            "the flow directory changed after admission".into(),
        ));
    }
    let root = git_root(&cwd).await?;
    if let Some(check) = service.store.checkpoint(&run.id, "repo").await? {
        let saved: RepoCheckpoint = serde_json::from_value(check)?;
        if saved.root != root {
            return Err(Error::Conflict(
                "the Git checkout root changed after admission".into(),
            ));
        }
        return Ok(saved);
    }
    let (clean_head, baseline, head_ref) = if let Some(root) = &root {
        let path = Path::new(root);
        let (head, snapshot, head_ref) = tokio::try_join!(
            crate::token_opt::head_tree(path),
            tree(path),
            crate::token_opt::head_ref(path)
        )?;
        (Some(head), Some(snapshot), Some(head_ref))
    } else {
        (None, None, None)
    };
    let digest = if run.config.shared_context_digest {
        Some(build_context_digest(&run.cwd, root.as_deref()).await?)
    } else {
        None
    };
    let repo = RepoCheckpoint {
        root,
        baseline,
        clean_head,
        head_ref,
    };
    service
        .store
        .change(&run.id, |snap, out| {
            if snap.run.status == RunStatus::Running && !cancel.is_cancelled() {
                snap.run.context_digest = digest;
                checkpoint(out, "repo", &repo);
            }
            Ok(())
        })
        .await?;
    Ok(repo)
}

struct Stage<'a> {
    service: &'a Arc<FlowsService>,
    run: &'a ThreadFlowRun,
    step: &'a ThreadFlowStep,
    spec: &'a FlowStepSpec,
    repo: &'a RepoCheckpoint,
    cancel: &'a CancelSignal,
}

impl Stage<'_> {
    fn live(&self, snap: &FlowRunSnapshot) -> bool {
        !self.cancel.is_cancelled()
            && matches!(
                snap.run.status,
                RunStatus::Running | RunStatus::WaitingInput
            )
            && snap.run.current_step_id.as_ref() == Some(&self.step.id)
            && snap.steps.iter().any(|s| {
                s.id == self.step.id
                    && matches!(s.status, StepStatus::Running | StepStatus::WaitingInput)
            })
    }

    fn parallel_agents(&self) -> usize {
        // Providers report complete usage at turn settlement. When a cap is
        // configured, keep at most one in-flight turn with unreported usage.
        if self.run.config.max_total_tokens.is_some() {
            1
        } else {
            self.run.config.max_parallel_agents
        }
    }

    fn key(&self, job: &str) -> String {
        format!("{}:{job}", self.step.id)
    }

    async fn run(&self) -> Result<Option<String>> {
        use StepKind::*;
        match self.spec.kind {
            Plan | Scan => self.plan_or_scan().await,
            PlanReview => self.one(AgentRole::PlanReviewer, "review-plan",
                "Review the plan or diagnosis against the actual repository. Give a corrected plan and evidence.").await,
            TaskList => self.make_tasks().await,
            Implement => self.implement().await,
            TaskReview => self.review_tasks().await,
            Summary => self.one(AgentRole::Summarizer, "summary",
                "Summarize the implemented changes, validations, risks, and pending items.").await,
            FullReview => {
                let round = if let Some(prior) = self.prior("full-review-round").await? {
                    serde_json::from_value(prior)?
                } else {
                    let latest = self.service.store.run(&self.run.id).await?.current_iteration;
                    let round = latest.saturating_add(1);
                    self.mark("full-review-round", json!(round)).await?;
                    round
                };
                if !self.review_round(round, self.run.config.require_build_gate_before_review).await? {
                    return Ok(None);
                }
                let has_skeptic_step = self.run.config.steps.iter().skip(self.step.step_order + 1)
                    .take_while(|s| !s.enabled || !matches!(s.kind, FullReview | FixLoop | FinalSummary))
                    .any(|s| s.enabled && s.kind == VerifyFindings);
                if !has_skeptic_step && !self.verify(round, &format!("verify-{round}")).await? {
                    return Ok(None);
                }
                Ok(Some(format!("Review round {round} recorded.")))
            }
            VerifyFindings => {
                let round = self.service.store.run(&self.run.id).await?.current_iteration.max(1);
                Ok(self.verify(round, &format!("verify-{round}")).await?.then(|| format!("Review round {round} verified.")))
            }
            FixLoop => self.fix_loop().await,
            FinalSummary => self.final_summary().await,
            VerifyGate => Ok(self.gate("gate").await?.then(|| "Build/test gate passed.".into())),
        }
    }

    async fn plan_or_scan(&self) -> Result<Option<String>> {
        use futures_util::{StreamExt, stream};
        let role = if self.spec.kind == StepKind::Plan {
            AgentRole::Planner
        } else {
            AgentRole::Scanner
        };
        let assignment = self.run.config.roles.get(role);
        let mut planners = vec![assignment.clone()];
        if self.spec.multi_model {
            planners.extend(self.run.config.extra_planners.iter().cloned());
        }
        let prompt = if self.spec.key == "security_scan" {
            "Perform defensive static source and configuration review only. Return findings with file_path, line_start, title, claim, evidence, lens and severity. Do not probe targets, develop exploits, reproduce attacks or perform intrusion."
        } else if self.run.config.capture_before_after {
            "Establish measured baselines and their commands, units and conditions. Cite supplied evidence. Include baseline evidence in the summary for the final comparison."
        } else {
            "Produce a concrete plan or diagnosis based on evidence in the repository. Describe risks and verification."
        };
        let replies = stream::iter(planners.into_iter().enumerate().map(
            |(n, assignment)| async move {
                let key = format!("planner-{n}");
                self.call(agents::Call::new(role, &key, prompt).assignment(assignment))
                    .await
            },
        ))
        .buffered(self.parallel_agents())
        .collect::<Vec<_>>()
        .await
        .into_iter()
        .collect::<Result<Vec<_>>>()?;
        if replies.iter().any(Option::is_none) {
            return Ok(None);
        }
        let replies: Vec<_> = replies.into_iter().flatten().collect();
        let mut summary = replies
            .iter()
            .map(|r| r.report.summary.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        if replies.len() > 1 {
            let prompt = format!(
                "Reconcile the plans below and produce a single evidence-based plan.\n{}",
                clip(&summary, 24_000)
            );
            let Some(receipt) = self
                .call(agents::Call::new(
                    AgentRole::Conductor,
                    "synthesis",
                    &prompt,
                ))
                .await?
            else {
                return Ok(None);
            };
            summary = receipt.report.summary;
        }
        if self.spec.key == "security_scan" {
            self.service
                .store
                .change(&self.run.id, |snap, out| {
                    if self.live(snap) {
                        if let Some(tree) = &self.repo.baseline {
                            checkpoint(out, "review:1:tree", tree);
                        }
                        for r in replies {
                            for mut f in r.report.findings {
                                f.lens = "security".into();
                                f.round = Some(1);
                                f.reviewer_session_id = r.session.clone();
                                crate::service::record_finding(snap, f)?;
                            }
                        }
                        snap.run.current_iteration = 1;
                    }
                    Ok(())
                })
                .await?;
        }
        Ok(Some(summary))
    }

    async fn one(&self, role: AgentRole, key: &str, instructions: &str) -> Result<Option<String>> {
        let brief = self.prior_summaries().await?;
        let prompt = format!("{instructions}\n{brief}");
        Ok(self
            .call(agents::Call::new(role, key, &prompt))
            .await?
            .map(|r| r.report.summary))
    }

    async fn prior_summaries(&self) -> Result<String> {
        let snap = self.service.store.snapshot(&self.run.id).await?;
        let mut reports = snap
            .steps
            .iter()
            .filter_map(|s| s.output_summary.as_ref().map(|v| (&s.title, v)))
            .map(|(title, summary)| format!("{title}: {}", clip(summary, 4000)))
            .collect::<Vec<_>>();
        reports.reverse();
        Ok(clip(&reports.join("\n"), 16_000).to_string())
    }

    async fn final_summary(&self) -> Result<Option<String>> {
        let previous = self.prior_summaries().await?;
        let snap = self.service.store.snapshot(&self.run.id).await?;
        let findings = snap.findings.iter().filter(|f| f.duplicate_of.is_none()).map(|f| json!({
            "title": f.title, "status": f.status, "severity": f.severity, "note": f.verifier_note,
        })).collect::<Vec<_>>();
        let perf = if self.run.config.capture_before_after {
            "Run the same baseline measurement commands in the same conditions when available, using the recorded process and evidence. Emit comparison rows {metric,baseline,after,delta,improved,unit}. Document where comparable measurements are unavailable."
        } else {
            ""
        };
        let prompt = format!(
            "Write a final summary in Markdown, including what was verified, what remains, and any limits. {perf}\nPrior phases:\n{previous}\nFindings:\n{}",
            clip(&json!(findings).to_string(), 8000),
        );
        let Some(receipt) = self
            .call(
                agents::Call::new(AgentRole::Summarizer, "final", &prompt)
                    .heavy(self.run.config.capture_before_after),
            )
            .await?
        else {
            return Ok(None);
        };
        let summary = receipt.report.summary;
        self.service
            .store
            .change(&self.run.id, |snap, _| {
                if self.live(snap) {
                    snap.run.summary_markdown = Some(summary.clone());
                    if self.run.config.capture_before_after {
                        snap.run.comparison = Some(receipt.report.comparison);
                    }
                }
                Ok(())
            })
            .await?;
        Ok(Some(summary))
    }

    async fn mark(&self, job: &str, value: Value) -> Result<()> {
        let key = self.key(job);
        self.service
            .store
            .change(&self.run.id, |snap, out| {
                if self.live(snap) {
                    checkpoint(out, &key, value);
                }
                Ok(())
            })
            .await
    }

    async fn prior(&self, job: &str) -> Result<Option<Value>> {
        self.service
            .store
            .checkpoint(&self.run.id, &self.key(job))
            .await
    }

    fn question(&self, task_id: Option<&Id>, draft: QuestionDraft) -> ThreadFlowQuestion {
        ThreadFlowQuestion {
            id: new_id(),
            run_id: self.run.id.clone(),
            task_id: task_id.cloned(),
            step_key: Some(self.step.step_key.clone()),
            question: draft.question,
            context: draft.context,
            options: draft.options,
            status: QuestionStatus::Open,
            answer: None,
            answered_by: None,
            blocking: true,
            created_at: Utc::now(),
            answered_at: None,
        }
    }
}

fn parse_report(text: &str) -> Result<Report> {
    if text.len() > 120 * 1024 {
        return Err(Error::PayloadTooLarge(
            "Thread Flow agent report exceeds 120 KiB".into(),
        ));
    }
    let trimmed = text.trim();
    let value: Value = serde_json::from_str(trimmed)
        .or_else(|error| {
            let Some((_, fenced)) = trimmed.split_once("```json") else {
                return Err(error);
            };
            let object = fenced
                .rsplit_once("```")
                .map_or(fenced, |(object, _)| object);
            serde_json::from_str(object.trim())
        })
        .map_err(|_| {
            Error::Upstream("the flow agent did not return the requested JSON report".into())
        })?;
    if !value.is_object() {
        return Err(Error::Upstream(
            "the flow agent report must be an object".into(),
        ));
    }
    serde_json::from_value(value)
        .map_err(|e| Error::Upstream(format!("invalid flow agent report: {e}")))
}

#[cfg(test)]
mod tests;
