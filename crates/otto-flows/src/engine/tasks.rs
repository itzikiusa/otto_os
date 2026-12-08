use std::path::{Path, PathBuf};

use chrono::Utc;
use futures_util::{StreamExt, stream};
use otto_core::{Error, Id, Result, new_id};
use serde_json::json;

use super::{Stage, TaskDraft, agents::Call};
use crate::service::{checkpoint, skills_passed};
use crate::token_opt::{
    apply_slice, clip, is_owned, normalize_owned_path, owned_path, prepare_worktree, slice_brief,
    task_owned_path, tree,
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
        let allow_empty_paths = self.run.config.read_only;
        let allow_external_paths = self.run.config.read_only;
        let path_rule = if allow_external_paths {
            "Every task needs precise, disjoint ownership (no trailing slash or leading './', e.g. 'crates/foo' or 'src/app.ts'; for read-only multi-repo scope outside this checkout, use '~/repo-name')."
        } else {
            "Every task needs precise, disjoint ownership with paths relative to this folder (no '~/' or absolute paths, no trailing slash or leading './', e.g. 'crates/foo' or 'src/app.ts')."
        };
        let base_prompt = format!(
            "PLANNING ONLY — DO NOT edit, create, or delete any files. Break the requested work into concrete tasks for downstream implementer agents. \
             Return tasks: [{{title,description,owned_files:[string]}}]. {path_rule} \
             A file or subtree can be assigned to only one task. Scope prerequisite and shared work to the same owner. \
             Only set tasks to [] if there is genuinely no remaining work to implement. Include test steps in each description.\n{previous}\nVerified findings: {}",
            clip(&json!(findings).to_string(), 10000),
        );
        let mut drafts = None;
        let mut repair_error: Option<String> = None;
        for attempt in 0..2 {
            let call_key = if attempt == 0 {
                "task-list"
            } else {
                "task-list-repair"
            };
            let prompt = if let Some(err) = repair_error.as_deref() {
                let extra = if allow_external_paths {
                    "paths have no trailing '/' or '..' or '.git'"
                } else {
                    "every path is relative to this folder (no '~/' or absolute paths, no trailing '/' or '..' or '.git'; if external-repo findings have no in-repo edits, omit them or set tasks to [])"
                };
                format!(
                    "{base_prompt}\n\nVALIDATION CORRECTION: Your previous task list was rejected ({err}). Fix every task so titles are non-empty, {extra}, and no two tasks own overlapping files or subtrees. Return ONLY the corrected JSON object."
                )
            } else {
                base_prompt.clone()
            };
            let Some(receipt) = self
                .call(Call::new(AgentRole::Planner, call_key, &prompt))
                .await?
            else {
                return Ok(None);
            };
            match valid_drafts(
                receipt.report.tasks,
                allow_empty_paths,
                allow_external_paths,
            ) {
                Ok(valid) => {
                    drafts = Some(valid);
                    break;
                }
                Err(err) => {
                    // Never leave a rejected task list cached in checkpoints so
                    // a retry or Continue runs fresh instead of replaying it.
                    self.mark(call_key, serde_json::Value::Null).await?;
                    if attempt == 0 {
                        repair_error = Some(err.public_message());
                        continue;
                    }
                    return Err(err);
                }
            }
        }
        let drafts = drafts.unwrap_or_default();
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
            context: String::new(),
            check_ids: Vec::new(),
            bet: None,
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
        // Claim the task only while the run is running, so siblings never
        // show as in progress behind a pause or an open question.
        let started = self
            .service
            .store
            .change(&self.run.id, |snap, _| {
                if !self.live(snap) || snap.run.status != RunStatus::Running {
                    return Ok(None);
                }
                let task = snap
                    .tasks
                    .iter_mut()
                    .find(|task| &task.id == id)
                    .ok_or_else(|| Error::NotFound("flow task".into()))?;
                let go = !matches!(
                    task.status,
                    TaskStatus::Skipped | TaskStatus::Done | TaskStatus::ReadyForReview
                );
                if go {
                    task.status = TaskStatus::InProgress;
                    task.updated_at = Utc::now();
                }
                Ok(Some((task.clone(), go)))
            })
            .await?;
        let Some((task, go)) = started else {
            return Ok(false);
        };
        if !go {
            return Ok(true);
        }
        let key = format!("task-{}-{}", task.id, task.fix_attempts);
        let (worktree, cwd, baseline) = self.checkout(&task, &key).await?;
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
        let heavy = self.run.preset_id == "test-coverage";
        let Some(receipt) = self
            .call(
                Call::new(role, &key, &prompt)
                    .task(id, cwd.as_deref())
                    .write()
                    .heavy(heavy),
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
        let enforce = self.run.config.enforce_skill_evals;
        let repair_key = format!("{key}-skills");
        if !skills_passed(&checks, enforce) {
            // One repair turn in the same thread, which still holds the work.
            let repair = format!(
                "{}\nSKILL CHECK CORRECTION: required skill evidence is missing or failed. Run the checks now and return skill_checks with one entry per skill (kind \"skill\"{}) for: {}. Each needs passed and a concrete detail.",
                slice_brief(self.run, &task),
                if enforce { " and kind \"eval\"" } else { "" },
                json!(task.required_skills),
            );
            let Some(fixed) = self
                .call(
                    Call::new(role, &repair_key, &repair)
                        .task(id, cwd.as_deref())
                        .write()
                        .heavy(heavy)
                        .continue_thread(receipt.session.clone()),
                )
                .await?
            else {
                return Ok(false);
            };
            merge_checks(&mut checks, fixed.report.skill_checks);
        }
        if !skills_passed(&checks, enforce) {
            // Invalidate the failed attempt's cached receipts so a subsequent
            // Continue/retry runs a fresh agent instead of replaying them.
            // Completed sibling tasks keep their checkpoints.
            self.mark(&key, serde_json::Value::Null).await?;
            self.mark(&repair_key, serde_json::Value::Null).await?;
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
        let _integrate = match self.repo.root.as_deref() {
            Some(root) => Some(self.service.integrate(root).await),
            None => None,
        };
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
            // staging area. Apply while holding the checkout's integration lock
            // so disjoint workers cannot race Git's worktree validation.
            if self.prior(&format!("{key}-integrated")).await?.is_none() {
                if let Some(expected) = &self.repo.head_ref
                    && crate::token_opt::head_ref(Path::new(root)).await? != *expected
                {
                    return Err(Error::Conflict(
                        "the caller's Git branch or HEAD changed during this flow".into(),
                    ));
                }
                let integrated = match apply_slice(
                    Path::new(root),
                    worker,
                    base,
                    &self.repo_paths(&task.owned_files),
                )
                .await
                {
                    Ok(integrated) => integrated,
                    Err(err) => {
                        // Only discard the worker's receipt & worktree when the worker
                        // itself violated ownership; preserve finished work for user-side
                        // checkout conflicts so Continue can retry integration after cleanup.
                        if err.public_message().contains("unowned path") {
                            self.mark(&key, serde_json::Value::Null).await?;
                            self.mark(&format!("{key}-checkout-ready"), serde_json::Value::Null)
                                .await?;
                            self.mark(&repair_key, serde_json::Value::Null).await?;
                            self.service.remove_checkout(Path::new(root), worker).await;
                            let note = format!(
                                "Previous integration failed: {}. Keep all edits strictly inside your owned_files.",
                                err.public_message()
                            );
                            let _ = self
                                .edit_task(id, |row| {
                                    row.review_notes = Some(note.clone());
                                })
                                .await;
                        }
                        return Err(err);
                    }
                };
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

    /// The task's worktree, the agent's folder inside it, and its base tree.
    async fn checkout(
        &self,
        task: &ThreadFlowTask,
        key: &str,
    ) -> Result<(Option<PathBuf>, Option<PathBuf>, Option<String>)> {
        let Some(root) = self.repo.root.as_deref() else {
            return Ok((None, None, None));
        };
        // Store the private tree identity before creating or touching the
        // worktree. On resume the same checkout is retained for the same
        // attempt. A new fix attempt gets fresh source.
        let path = self.service.worktrees.join(&self.run.id).join(key);
        let checkpoint_key = format!("{key}-base");
        let baseline = if let Some(value) = self.prior(&checkpoint_key).await? {
            serde_json::from_value(value)?
        } else {
            let _integrate = self.service.integrate(root).await;
            let base = tree(Path::new(root)).await?;
            self.mark(&checkpoint_key, json!(base)).await?;
            base
        };
        let ready = format!("{key}-checkout-ready");
        let ready_ok = self.prior(&ready).await?.is_some_and(|v| !v.is_null());
        // Half-done edits of an attempt that never reported would leak into
        // the retry: start it from the base again.
        let abandoned = ready_ok
            && path.is_dir()
            && self.prior(key).await?.is_none_or(|v| v.is_null())
            && tree(&path).await? != baseline;
        if abandoned {
            self.service.remove_checkout(Path::new(root), &path).await;
        }
        if abandoned || !ready_ok || !path.is_dir() {
            prepare_worktree(Path::new(root), &path, &baseline).await?;
            self.mark(&ready, json!(true)).await?;
        }
        self.edit_task(&task.id, |row| {
            row.worktree_path = Some(path.to_string_lossy().into_owned())
        })
        .await?;
        let cwd = self.subdir(&path);
        Ok((Some(path), Some(cwd), Some(baseline)))
    }

    async fn review_task(&self, id: &Id) -> Result<bool> {
        // Resume grants a fresh allowance from the attempts made so far.
        let fix_base: u32 = self
            .service
            .store
            .checkpoint(&self.run.id, &format!("fix-base:{id}"))
            .await?
            .map(serde_json::from_value)
            .transpose()?
            .unwrap_or(0);
        let max_fixes = fix_base.saturating_add(MAX_TASK_FIXES);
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
                if task.fix_attempts >= max_fixes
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
            let base_prompt = format!(
                "Review implementation against the task and skill eval evidence. Return approved: true only if requirements and validation are met. For rejection return approved: false and concrete fixes in summary.\n{}\nExisting checks and implementation report: {} {}",
                slice_brief(self.run, &task),
                json!(task.skill_checks),
                task.review_notes.as_deref().unwrap_or_default(),
            );
            let mut settled_review = None;
            for attempt in 0..2 {
                let call_key = if attempt == 0 {
                    key.clone()
                } else {
                    format!("{key}-repair")
                };
                let prompt = if attempt == 0 {
                    base_prompt.clone()
                } else {
                    format!(
                        "{base_prompt}\n\nVALIDATION CORRECTION: Your previous review omitted the boolean `approved` field. Return ONLY one JSON object with `approved` set to `true` or `false` and `summary`."
                    )
                };
                let Some(receipt) = self
                    .call(Call::new(AgentRole::TaskReviewer, &call_key, &prompt).task(id, None))
                    .await?
                else {
                    return Ok(false);
                };
                if let Some(approved) = receipt.report.approved {
                    settled_review = Some((approved, receipt.report.summary));
                    break;
                }
                self.mark(&call_key, serde_json::Value::Null).await?;
            }
            let Some((approved, summary)) = settled_review else {
                return Err(Error::Upstream(
                    "task review omitted approved verdict".into(),
                ));
            };
            let (reviewed, ()) = self
                .edit_task(id, |row| {
                    row.review_notes = Some(summary);
                    row.status =
                        if approved && skills_passed(row, self.run.config.enforce_skill_evals) {
                            TaskStatus::Done
                        } else {
                            TaskStatus::NeedsFixes
                        };
                    if !approved && task.fix_attempts < max_fixes {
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
            if task.fix_attempts >= max_fixes {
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

fn valid_drafts(
    mut drafts: Vec<TaskDraft>,
    allow_empty_paths: bool,
    allow_external_paths: bool,
) -> Result<Vec<TaskDraft>> {
    if drafts.len() > 100 {
        return Err(Error::Invalid(
            "a flow step can create at most 100 tasks".into(),
        ));
    }
    let mut prior: Vec<String> = Vec::new();
    for task in &mut drafts {
        let mut normalized = Vec::with_capacity(task.owned_files.len());
        for raw in &task.owned_files {
            let clean = normalize_owned_path(raw);
            if !normalized.contains(&clean) {
                normalized.push(clean);
            }
        }
        task.owned_files = normalized;
        if task.title.trim().is_empty() || (!allow_empty_paths && task.owned_files.is_empty()) {
            return Err(Error::Invalid(
                "each task needs a title and owned files".into(),
            ));
        }
        for path in &task.owned_files {
            let path_ok = if allow_external_paths {
                task_owned_path(path)
            } else {
                owned_path(path)
            };
            if !path_ok {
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
