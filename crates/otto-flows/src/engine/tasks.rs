use std::path::{Path, PathBuf};

use chrono::Utc;
use futures_util::{StreamExt, stream};
use otto_core::{Error, Id, Result, new_id};
use serde_json::json;

use super::{Stage, TaskDraft, agents::Call};
use crate::service::{checkpoint, skills_passed};
use crate::token_opt::{
    apply_slice, clip, is_owned, owned_path, prepare_worktree, slice_brief, tree,
};
use crate::types::*;

const MAX_TASK_FIXES: u32 = 2;

impl Stage<'_> {
    pub(super) async fn make_tasks(&self) -> Result<Option<String>> {
        if let Some(value) = self.prior("task-board").await? {
            return Ok(Some(format!(
                "{} disjoint tasks recorded.",
                value.as_u64().unwrap_or_default()
            )));
        }
        let previous = self.prior_summaries().await?;
        let snap = self.service.store.snapshot(&self.run.id).await?;
        let findings = snap
            .findings
            .iter()
            .filter(|f| f.status == FindingStatus::Verified)
            .collect::<Vec<_>>();
        let prompt = format!(
            "Return tasks: [{{title,description,owned_files:[string]}}]. Every task needs precise repository-relative ownership.              A file or subtree can be assigned to only one task. Scope prerequisite and shared work to the same owner.              If there is no work, set tasks to []. Include test steps in each description.\n{previous}\nVerified findings: {}",
            clip(&json!(findings).to_string(), 10000),
        );
        let Some(receipt) = self
            .call(Call::new(AgentRole::Planner, "task-list", &prompt))
            .await?
        else {
            return Ok(None);
        };
        let drafts = valid_drafts(receipt.report.tasks)?;
        let count = drafts.len();
        self.service
            .store
            .change(&self.run.id, |s, out| {
                if self.live(s) {
                    for draft in drafts {
                        let task = self.task(s.tasks.len() + 1, draft);
                        s.tasks.push(task);
                    }
                    checkpoint(out, &self.key("task-board"), count);
                }
                Ok(())
            })
            .await?;
        Ok(Some(format!("{count} disjoint tasks recorded.")))
    }

    pub(super) fn task(&self, seq: usize, draft: TaskDraft) -> ThreadFlowTask {
        let now = Utc::now();
        let checks = self
            .run
            .skills
            .iter()
            .flat_map(|skill| {
                let record = |kind: &str| SkillCheckResult {
                    skill: skill.clone(),
                    kind: Some(kind.into()),
                    passed: None,
                    detail: None,
                };
                [
                    Some(record("skill")),
                    self.run.config.enforce_skill_evals.then(|| record("eval")),
                ]
                .into_iter()
                .flatten()
            })
            .collect();
        ThreadFlowTask {
            id: new_id(),
            run_id: self.run.id.clone(),
            seq,
            title: draft.title,
            description: draft.description,
            owned_files: draft.owned_files,
            status: TaskStatus::Pending,
            assigned_provider: None,
            assigned_model: None,
            assigned_session_id: None,
            worktree_path: None,
            required_skills: self.run.skills.clone(),
            skill_checks: checks,
            review_notes: None,
            fix_attempts: 0,
            tokens_used: 0,
            created_at: now,
            updated_at: now,
        }
    }

    pub(super) async fn implement(&self) -> Result<Option<String>> {
        let snap = self.service.store.snapshot(&self.run.id).await?;
        if self.run.config.read_only {
            self.service
                .store
                .change(&self.run.id, |snap, _| {
                    if self.live(snap) {
                        for task in &mut snap.tasks {
                            if task.status == TaskStatus::Pending {
                                task.status = TaskStatus::Skipped;
                                task.updated_at = Utc::now();
                            }
                        }
                    }
                    Ok(())
                })
                .await?;
            return Ok(Some(
                "Implementation skipped for this read-only flow.".into(),
            ));
        }
        let reviews_later = self
            .run
            .config
            .steps
            .iter()
            .skip(self.step.step_order + 1)
            .any(|s| s.enabled && s.kind == StepKind::TaskReview);
        let tasks = snap
            .tasks
            .into_iter()
            .filter(|t| {
                matches!(
                    t.status,
                    TaskStatus::Pending | TaskStatus::InProgress | TaskStatus::NeedsFixes
                )
            })
            .collect();
        let settled = self.task_batch(tasks, false, reviews_later).await?;
        Ok(settled.then(|| "Implementation tasks settled.".into()))
    }

    pub(super) async fn review_tasks(&self) -> Result<Option<String>> {
        let snap = self.service.store.snapshot(&self.run.id).await?;
        let tasks = snap
            .tasks
            .into_iter()
            .filter(|t| {
                matches!(
                    t.status,
                    TaskStatus::ReadyForReview | TaskStatus::InReview | TaskStatus::NeedsFixes
                ) || (t.status == TaskStatus::Pending && t.assigned_session_id.is_some())
            })
            .collect();
        let settled = self.task_batch(tasks, true, false).await?;
        Ok(settled.then(|| "Per-task reviews settled.".into()))
    }

    pub(super) async fn task_batch(
        &self,
        tasks: Vec<ThreadFlowTask>,
        review: bool,
        reviews_later: bool,
    ) -> Result<bool> {
        let worktrees = if self.repo.root.is_some() {
            self.run.config.max_worktrees
        } else {
            1
        };
        let concurrent = self.parallel_agents().min(worktrees.max(1));
        let results = stream::iter(tasks.into_iter().map(|task| async move {
            if review {
                self.review_task(&task.id).await
            } else {
                self.run_task(&task.id, false, reviews_later).await
            }
        }))
        .buffer_unordered(concurrent)
        .collect::<Vec<_>>()
        .await;
        Ok(results
            .into_iter()
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .all(|done| done))
    }

    pub(super) async fn run_task(&self, id: &Id, fix: bool, review_later: bool) -> Result<bool> {
        let (task, go) = self
            .edit_task(id, |task| {
                let go = !matches!(
                    task.status,
                    TaskStatus::Skipped | TaskStatus::Done | TaskStatus::ReadyForReview
                );
                if go {
                    task.status = TaskStatus::InProgress;
                }
                go
            })
            .await?;
        if !go {
            return Ok(true);
        }
        let snap = self.service.store.snapshot(&self.run.id).await?;
        if !self.live(&snap) || snap.run.status != RunStatus::Running {
            return Ok(false);
        }
        let key = format!("task-{}-{}", task.id, task.fix_attempts);
        let (worktree, baseline) = self.checkout(&task, &key).await?;
        let mut prompt = slice_brief(self.run, &task);
        if let Some(notes) = &task.review_notes {
            prompt.push_str(&format!(
                "\nReview changes requested: {}",
                clip(notes, 4000)
            ));
        }
        prompt.push_str("\nReturn skill_checks including concrete evidence for every required skill and its evaluation (if enabled). Use only the listed ownership.");
        let role = if fix {
            AgentRole::Fixer
        } else {
            AgentRole::Implementer
        };
        let Some(receipt) = self
            .call(
                Call::new(role, &key, &prompt)
                    .task(id, worktree.as_deref())
                    .write()
                    .heavy(self.run.preset_id == "test-coverage"),
            )
            .await?
        else {
            return Ok(false);
        };
        let latest = self.service.store.snapshot(&self.run.id).await?;
        if !self.live(&latest) {
            return Ok(false);
        }
        let current = latest
            .tasks
            .iter()
            .find(|t| t.id == *id)
            .ok_or_else(|| Error::NotFound("flow task".into()))?;
        let mut checks = current.clone();
        checks.skill_checks.clear();
        merge_checks(&mut checks, receipt.report.skill_checks.clone());
        if !skills_passed(&checks, self.run.config.enforce_skill_evals) {
            // Invalidate the failed attempt's cached receipt so a subsequent
            // Continue/retry runs a fresh agent instead of replaying this
            // rejected receipt. Completed sibling tasks keep their checkpoints.
            self.mark(&key, serde_json::Value::Null).await?;
            self.edit_task(id, |row| {
                row.skill_checks = checks.skill_checks;
                row.status = TaskStatus::NeedsFixes;
                row.review_notes =
                    Some("Required skill or evaluation evidence is missing or failed.".into());
            })
            .await?;
            return Err(Error::Conflict(format!(
                "task {} did not pass its required skill checks",
                task.seq
            )));
        }
        let _integrate = self.service.integration.lock().await;
        let latest = self.service.store.snapshot(&self.run.id).await?;
        if !self.live(&latest) {
            return Ok(false);
        }
        if latest
            .tasks
            .iter()
            .any(|t| t.id == *id && t.status == TaskStatus::Skipped)
        {
            return Ok(true);
        }
        if let (Some(root), Some(worker), Some(base)) = (
            self.repo.root.as_deref(),
            worktree.as_deref(),
            baseline.as_deref(),
        ) {
            // A private index and atomic git apply preserve the user's existing
            // staging area. Apply while holding the per-service integration lock
            // so disjoint workers cannot race Git's worktree validation.
            if self.prior(&format!("{key}-integrated")).await?.is_none() {
                if let Some(expected) = &self.repo.head_ref
                    && crate::token_opt::head_ref(Path::new(root)).await? != *expected
                {
                    return Err(Error::Conflict(
                        "the caller's Git branch or HEAD changed during this flow".into(),
                    ));
                }
                let integrated = apply_slice(
                    Path::new(root),
                    worker,
                    base,
                    &task.owned_files,
                    self.repo
                        .clean_head
                        .as_deref()
                        .zip(self.repo.baseline.as_deref()),
                )
                .await?;
                self.mark(&format!("{key}-integrated"), json!(integrated))
                    .await?;
            }
        }
        self.edit_task(id, |row| {
            row.skill_checks = checks.skill_checks;
            row.status = if review_later {
                TaskStatus::ReadyForReview
            } else {
                TaskStatus::Done
            };
            row.review_notes = Some(receipt.report.summary);
        })
        .await?;
        if let (Some(root), Some(path)) = (self.repo.root.as_deref(), worktree.as_deref()) {
            self.service.remove_checkout(Path::new(root), path).await;
        }
        Ok(true)
    }

    async fn checkout(
        &self,
        task: &ThreadFlowTask,
        key: &str,
    ) -> Result<(Option<PathBuf>, Option<String>)> {
        let Some(root) = self.repo.root.as_deref() else {
            return Ok((None, None));
        };
        // Store the private tree identity before creating or touching the
        // worktree. On resume the same checkout is retained for the same
        // attempt. A new fix attempt gets fresh source.
        let path = self.service.worktrees.join(&self.run.id).join(key);
        let checkpoint_key = format!("{key}-base");
        let baseline = if let Some(value) = self.prior(&checkpoint_key).await? {
            serde_json::from_value(value)?
        } else {
            let _integrate = self.service.integration.lock().await;
            let base = tree(Path::new(root)).await?;
            self.mark(&checkpoint_key, json!(base)).await?;
            base
        };
        let ready = format!("{key}-checkout-ready");
        if self.prior(&ready).await?.is_none() || !path.is_dir() {
            prepare_worktree(Path::new(root), &path, &baseline).await?;
            self.mark(&ready, json!(true)).await?;
        }
        self.edit_task(&task.id, |row| {
            row.worktree_path = Some(path.to_string_lossy().into_owned())
        })
        .await?;
        Ok((Some(path), Some(baseline)))
    }

    async fn review_task(&self, id: &Id) -> Result<bool> {
        loop {
            let (task, _) = self
                .edit_task(id, |row| {
                    if matches!(row.status, TaskStatus::ReadyForReview | TaskStatus::Pending) {
                        row.status = TaskStatus::InReview;
                    }
                })
                .await?;
            if matches!(task.status, TaskStatus::Done | TaskStatus::Skipped) {
                return Ok(true);
            }
            if task.status == TaskStatus::NeedsFixes {
                if task.fix_attempts >= MAX_TASK_FIXES
                    && self
                        .prior(&format!("review-{}-{}", task.id, task.fix_attempts))
                        .await?
                        .is_some()
                {
                    return Err(Error::Conflict(format!(
                        "task {} still needs fixes after {MAX_TASK_FIXES} attempts",
                        task.seq
                    )));
                }
                // The attempt number was persisted by the review below.
                if !self.run_task(id, true, true).await? {
                    return Ok(false);
                }
                continue;
            }
            let key = format!("review-{}-{}", task.id, task.fix_attempts);
            let prompt = format!(
                "Review implementation against the task and skill eval evidence. Return approved: true only if requirements and validation are met.                  For rejection return approved: false and concrete fixes in summary.\n{}\nExisting checks and implementation report: {} {}",
                slice_brief(self.run, &task),
                json!(task.skill_checks),
                task.review_notes.as_deref().unwrap_or_default(),
            );
            let Some(receipt) = self
                .call(Call::new(AgentRole::TaskReviewer, &key, &prompt).task(id, None))
                .await?
            else {
                return Ok(false);
            };
            let approved = receipt
                .report
                .approved
                .ok_or_else(|| Error::Upstream("task review omitted approved verdict".into()))?;
            let (reviewed, ()) = self
                .edit_task(id, |row| {
                    row.review_notes = Some(receipt.report.summary);
                    row.status =
                        if approved && skills_passed(row, self.run.config.enforce_skill_evals) {
                            TaskStatus::Done
                        } else {
                            TaskStatus::NeedsFixes
                        };
                    if !approved && task.fix_attempts < MAX_TASK_FIXES {
                        row.fix_attempts += 1;
                    }
                })
                .await?;
            if approved {
                if reviewed.status != TaskStatus::Done {
                    return Err(Error::Conflict(
                        "task review cannot approve missing skill checks".into(),
                    ));
                }
                return Ok(true);
            }
            if task.fix_attempts >= MAX_TASK_FIXES {
                return Err(Error::Conflict(format!(
                    "task {} still needs fixes after {MAX_TASK_FIXES} attempts",
                    task.seq
                )));
            }
        }
    }

    pub(super) async fn edit_task<T: Send>(
        &self,
        id: &Id,
        change: impl FnOnce(&mut ThreadFlowTask) -> T + Send,
    ) -> Result<(ThreadFlowTask, T)> {
        self.service
            .store
            .change(&self.run.id, |snap, _| {
                if !self.live(snap) {
                    return Err(Error::Conflict("flow step stopped".into()));
                }
                let task = snap
                    .tasks
                    .iter_mut()
                    .find(|task| &task.id == id)
                    .ok_or_else(|| Error::NotFound("flow task".into()))?;
                let result = change(task);
                task.updated_at = Utc::now();
                Ok((task.clone(), result))
            })
            .await
    }
}

fn merge_checks(task: &mut ThreadFlowTask, checks: Vec<SkillCheckResult>) {
    for check in checks {
        if let Some(slot) = task.skill_checks.iter_mut().find(|c| {
            c.skill == check.skill
                && c.kind.as_deref().unwrap_or("skill") == check.kind.as_deref().unwrap_or("skill")
        }) {
            *slot = check;
        } else {
            task.skill_checks.push(check);
        }
    }
}

fn valid_drafts(drafts: Vec<TaskDraft>) -> Result<Vec<TaskDraft>> {
    if drafts.len() > 100 {
        return Err(Error::Invalid(
            "a flow step can create at most 100 tasks".into(),
        ));
    }
    let mut prior: Vec<String> = Vec::new();
    for task in &drafts {
        if task.title.trim().is_empty() || task.owned_files.is_empty() {
            return Err(Error::Invalid(
                "each task needs a title and owned files".into(),
            ));
        }
        for path in &task.owned_files {
            if !owned_path(path) {
                return Err(Error::Invalid(format!("invalid owned path '{path}'")));
            }
            if is_owned(path, &prior) || prior.iter().any(|p| is_owned(p, &task.owned_files)) {
                return Err(Error::Invalid(format!(
                    "task ownership overlaps at '{path}'"
                )));
            }
        }
        prior.extend(task.owned_files.iter().cloned());
    }
    Ok(drafts)
}
