use std::path::{Path, PathBuf};

use chrono::Utc;
use futures_util::{StreamExt, stream};
use otto_core::{Error, Id, Result, new_id};
use serde_json::{Value, json};

use super::agents::{Call, wait_for_human};
use super::{
    CheckDraft, PlannedTask, QuestionDraft, Report, Stage, StageChoice, StageChoices, TaskDraft,
};
use crate::service::{checkpoint, skills_passed};
use crate::token_opt::{
    apply_slice, clip, diff_stat, is_owned, normalize_owned_path, owned_path, prepare_worktree,
    slice_brief, task_owned_path, tree,
};
use crate::types::*;

const MAX_TASK_FIXES: u32 = 2;
/// The most checks a run holds (the store refuses more).
const MAX_CHECKS: usize = 200;
const PAUSE_QUESTION: &str = "Review the checklist, then continue";

impl Stage<'_> {
    pub(super) async fn make_tasks(&self) -> Result<Option<String>> {
        if let Some(value) = self.prior("task-board").await? {
            let summary = value.as_str().map_or_else(
                || {
                    format!(
                        "{} disjoint tasks recorded.",
                        value.as_u64().unwrap_or_default()
                    )
                },
                str::to_string,
            );
            return self.after_planning(summary).await;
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
        let skills = if self.run.skills.is_empty() {
            "none selected".to_string()
        } else {
            self.run.skills.join(", ")
        };
        let moonshot = if self.run.config.keep_only_measured_wins {
            "MOONSHOT: the target is ONE metric check, first in the checklist, with its measuring command, target, unit and direction; give its baseline only when it was measured. If the repository has no harness that measures it, the first task writes the harness and has no bet. Every other task is a bet with bet: {hypothesis, expected (the multiplier you expect), cost, kill_if}, ranked best first, each owning disjoint files. Add guardrail checks: the existing tests stay green and the API contract holds.\n"
        } else {
            ""
        };
        let base_prompt = format!(
            "PLANNING ONLY — DO NOT edit, create, or delete any files. Write the blueprint for this run: its goal, the tasks for downstream implementer agents, the verification checklist, and the stages the run needs. Return one JSON object: \
             {{summary, goal: one sentence stating the outcome, \
             tasks: [{{title, description (what to do and how to test it), owned_files: [string], read_first: [files to read before editing], notes: the part of the plan this task implements (decisions, interfaces, pitfalls), checks: [0-based indexes into checklist that this task must make pass]}}], \
             checklist: [{{title: what must be true, detail: how to judge it, kind: command|api|ui|metric|inspect|human, priority: high|medium|low, command: one command whose exit code is the verdict (no pipes or chaining), how: the procedure, expect: the expected fields or look, skill: the skill it comes from, metric: {{name, baseline, target, unit, direction: lower|higher}}}}], \
             stages: {{build: {{run: bool, reason}}, task_review: {{run: bool, reason}}, review: {{run: bool, reason}}, lenses: [string]}}}}.\n\
             {path_rule} A file or subtree can be assigned to only one task. Scope prerequisite and shared work to the same owner. Only set tasks to [] if there is genuinely no work to implement.\n\
             Write the checklist (at most 200 checks) from these sources:\n\
             1. The acceptance criteria in the request.\n\
             2. Proper behaviour in general: the repository builds and its existing tests and linters pass. Find the commands in the repository (manifests, AGENTS.md, scripts); never assume them.\n\
             3. Each selected skill ({skills}): what that skill says a correct result must satisfy. Set skill to its name.\n\
             4. When the change has a user-facing or API surface, at least one visible check: ui, with what to capture and, in how, which page and state to show, what the repository can run to capture it (Playwright, its end-to-end harness, a CLI capture) and, for a web page, how to save a self-contained HTML snapshot of it (the page's DOM in that state with inline CSS and images as data URIs), or human with the steps to look when nothing can capture it; or api, with a command that sends the request and exits non-zero when a field is wrong (a script in the repository, or one command), and the fields to assert.\n\
             5. For performance work, metric checks with the measured baseline, the target and the command that measures them; that command prints a final line OTTO_METRIC <name>=<number>.\n\
             Kinds: command (a command exits 0), api (a request returns the stated fields), ui (a behaviour shown by captured images or an HTML snapshot), metric (a measured number meets a target), inspect (an independent agent confirms it by reading the code and cites file and line), human (only the person can judge). Priority says how much a failing check is worth fixing; every check is still verified.\n\
             Apply one test to every check: would this check fail if the work were broken? Rewrite or drop any check that would not.\n\
             {moonshot}Stages: build is false when nothing needs changing; task_review is true when the tasks are risky enough to deserve a review each; review is false only for trivial changes. Give a one-line reason for each stage you drop. lenses lists the review lenses that apply to this change, chosen from: {}.\n{previous}\nVerified findings: {}",
            self.run.config.review_lenses.join(", "),
            clip(&json!(findings).to_string(), 10000),
        );
        let mut blueprint = None;
        // The first reply, when only its checklist was wrong: the fallback
        // if the repair returns invalid tasks.
        let mut first = None;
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
                    "{base_prompt}\n\nVALIDATION CORRECTION: Your previous blueprint was rejected ({err}). Fix it so task titles are non-empty, {extra}, no two tasks own overlapping files or subtrees, and the checklist has at least one check with a title. Return ONLY the corrected JSON object."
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
            let Report {
                tasks,
                checklist,
                goal,
                stages,
                ..
            } = receipt.report;
            let problem = self.checklist_problem(&checklist);
            match valid_drafts(tasks, allow_empty_paths, allow_external_paths) {
                Ok(tasks) if problem.is_none() || attempt == 1 => {
                    blueprint = Some((tasks, checklist, goal, stages.unwrap_or_default()));
                    break;
                }
                outcome => {
                    // Never leave a rejected blueprint cached in checkpoints so
                    // a retry or Continue runs fresh instead of replaying it.
                    self.mark(call_key, serde_json::Value::Null).await?;
                    match outcome {
                        Err(err) if attempt == 1 => match first.take() {
                            Some(kept) => blueprint = Some(kept),
                            None => return Err(err),
                        },
                        Err(err) => repair_error = Some(err.public_message()),
                        Ok(tasks) => {
                            repair_error = problem;
                            first = Some((tasks, checklist, goal, stages.unwrap_or_default()));
                        }
                    }
                }
            }
        }
        let (tasks, checklist, goal, stages) = blueprint.unwrap_or_default();
        if self.run.config.explore_on_miss
            && !checklist.iter().any(|c| {
                self.check(c.clone(), Vec::new(), 0)
                    .is_some_and(|c| c.kind == CheckKind::Metric)
            })
        {
            // A Resume or Retry asks again instead of replaying this plan.
            for key in ["task-list", "task-list-repair"] {
                self.mark(key, Value::Null).await?;
            }
            return Err(Error::Invalid(
                "the plan has no metric check with a measuring command and a numeric target, so there is nothing to explore toward".into(),
            ));
        }
        let summary = self
            .service
            .store
            .change(&self.run.id, |s, out| {
                if !self.live(s) {
                    return Ok(None);
                }
                let now = Utc::now();
                let task_count = tasks.len();
                let mut links = vec![Vec::new(); checklist.len()];
                for planned in tasks {
                    let mut task = self.task(s.tasks.len() + 1, planned.task);
                    task.context = task_context(&planned.read_first, &planned.notes);
                    task.bet = planned.bet.as_ref().map(super::moonshot::bet_draft);
                    for index in planned.checks.iter().filter_map(|i| i.trim().parse::<usize>().ok()) {
                        // A link to a check that does not exist is dropped.
                        if let Some(link) = links.get_mut(index) {
                            link.push(task.id.clone());
                        }
                    }
                    s.tasks.push(task);
                }
                let (mut added, mut refused, mut dropped) = (0, 0, 0);
                for (draft, task_ids) in checklist.into_iter().zip(links) {
                    if draft.title.trim().is_empty() {
                        continue;
                    }
                    let seq = s.checks.iter().map(|c| c.seq).max().unwrap_or(0) + 1;
                    let Some(check) = self.check(draft, task_ids, seq) else {
                        dropped += 1;
                        continue;
                    };
                    if s.checks.len() >= MAX_CHECKS {
                        refused += 1;
                        continue;
                    }
                    s.checks.push(check);
                    added += 1;
                }
                let mut summary = format!("{task_count} tasks and {added} checks recorded.");
                if let Some(goal) = goal.filter(|g| !g.trim().is_empty()) {
                    summary.push_str(&format!("\nGoal: {}", goal.trim()));
                    s.run.goal = Some(goal.trim().to_string());
                }
                if refused > 0 {
                    summary.push_str(&format!(
                        "\n{refused} checks over the limit of {} were refused.",
                        MAX_CHECKS
                    ));
                }
                if dropped > 0 {
                    summary.push_str(&format!(
                        "\n{dropped} metric checks without a measuring command or a numeric target were dropped."
                    ));
                }
                if added == 0 {
                    summary.push_str("\nThe plan returned no checks, so Verify runs the build gate.");
                }
                let dropped = self.choose_stages(s, &stages, now);
                if !dropped.is_empty() {
                    summary.push_str(&format!("\nNot needed: {}", dropped.join("; ")));
                }
                checkpoint(out, "task-review", stages.task_review.run == Some(true));
                checkpoint(out, &self.key("task-board"), &summary);
                if s.run.config.pause_after_planning {
                    let question = self.question(
                        None,
                        QuestionDraft {
                            question: PAUSE_QUESTION.into(),
                            context: "Pause after planning is on. Check the goal, tasks and checklist; edit, add or mark checks not relevant, then answer to continue.".into(),
                            options: vec!["Continue".into()],
                        },
                    );
                    s.questions.push(question);
                    wait_for_human(s, &self.step.id, None);
                }
                Ok(Some(summary))
            })
            .await?;
        let Some(summary) = summary else {
            return Ok(None);
        };
        if self.run.config.pause_after_planning {
            self.notify_waiting(&[PAUSE_QUESTION]).await;
        }
        self.after_planning(summary).await
    }

    /// Hold the blueprint step while the person reviews the plan.
    async fn after_planning(&self, summary: String) -> Result<Option<String>> {
        Ok(self.when_runnable().await?.map(|_| summary))
    }

    /// Apply the blueprint's stage choices to the steps after this one: a
    /// dropped stage's steps are skipped with the reason. Returns what was dropped.
    fn choose_stages(
        &self,
        s: &mut FlowRunSnapshot,
        stages: &StageChoices,
        now: chrono::DateTime<Utc>,
    ) -> Vec<String> {
        let reason = |choice: &StageChoice, fallback: &str| {
            let given = choice.reason.trim();
            (if given.is_empty() { fallback } else { given }).to_string()
        };
        // A read-only flow never builds, whatever the plan says.
        let build = if s.run.config.read_only {
            Some("Read-only flow: nothing is built.".to_string())
        } else {
            (stages.build.run == Some(false))
                .then(|| reason(&stages.build, "The plan needs no code changes."))
        };
        let task_review = (stages.task_review.run == Some(false))
            .then(|| reason(&stages.task_review, "The plan needs no per-task review."));
        let review = (stages.review.run == Some(false))
            .then(|| reason(&stages.review, "The plan needs no review."));
        let mut dropped = Vec::new();
        for (step, spec) in s.steps.iter_mut().zip(&s.run.config.steps) {
            let why = match spec.kind {
                StepKind::Implement => &build,
                StepKind::TaskReview => &task_review,
                StepKind::FullReview | StepKind::VerifyFindings | StepKind::FixLoop => &review,
                _ => continue,
            };
            if let Some(why) = why
                && step.step_order > self.step.step_order
                && step.status == StepStatus::Pending
            {
                step.status = StepStatus::Skipped;
                step.output_summary = Some(why.clone());
                step.finished_at = Some(now);
                dropped.push(format!("{} ({why})", step.title));
            }
        }
        if build.is_some() {
            for task in &mut s.tasks {
                if task.status == TaskStatus::Pending {
                    task.status = TaskStatus::Skipped;
                    task.updated_at = now;
                }
            }
        }
        // The plan's lenses replace the preset's; unknown names are ignored.
        let lenses: Vec<String> = s
            .run
            .config
            .review_lenses
            .iter()
            .filter(|lens| {
                stages
                    .lenses
                    .iter()
                    .any(|l| l.trim().eq_ignore_ascii_case(lens))
            })
            .cloned()
            .collect();
        if !lenses.is_empty() {
            s.run.config.review_lenses = lenses;
        }
        dropped
    }

    /// A blueprint check as a pending row; `None` when it cannot be verified.
    fn check(&self, draft: CheckDraft, task_ids: Vec<Id>, seq: usize) -> Option<ThreadFlowCheck> {
        let word = |s: &str| json!(s.trim().to_ascii_lowercase());
        let kind = serde_json::from_value(word(&draft.kind)).unwrap_or(CheckKind::Inspect);
        let priority =
            serde_json::from_value(word(&draft.priority)).unwrap_or(CheckPriority::Medium);
        let metric = draft
            .metric
            .and_then(|m| serde_json::from_value::<CheckMetric>(m).ok());
        let command = draft.command.filter(|c| !c.trim().is_empty());
        if draft.title.trim().is_empty()
            || (kind == CheckKind::Metric && (metric.is_none() || command.is_none()))
        {
            return None;
        }
        // Without a command an agent reads the code instead.
        let kind = match kind {
            CheckKind::Command | CheckKind::Api if command.is_none() => CheckKind::Inspect,
            kind => kind,
        };
        let source = draft
            .skill
            .filter(|skill| self.run.skills.contains(skill))
            .map_or_else(|| "plan".to_string(), |skill| format!("skill:{skill}"));
        let now = Utc::now();
        Some(ThreadFlowCheck {
            id: new_id(),
            run_id: self.run.id.clone(),
            seq,
            title: draft.title.trim().to_string(),
            detail: draft.detail,
            kind,
            priority,
            command,
            how: draft.how,
            expect: draft.expect,
            metric,
            source,
            task_ids,
            status: CheckStatus::Pending,
            attempts: 0,
            // A Moonshot target explores in rounds of bets instead.
            rounds_allowed: if self.run.config.explore_on_miss && kind == CheckKind::Metric {
                self.run.config.explore_rounds
            } else {
                self.run.config.verify_fix_rounds
            },
            preexisting: false,
            evidence: Vec::new(),
            triage: None,
            decision: None,
            created_at: now,
            updated_at: now,
        })
    }

    /// Why the blueprint's checklist needs a repair turn, if it does.
    fn checklist_problem(&self, checklist: &[CheckDraft]) -> Option<String> {
        let titled: Vec<_> = checklist
            .iter()
            .filter(|c| !c.title.trim().is_empty())
            .collect();
        if titled.is_empty() {
            return Some("the checklist has no checks".into());
        }
        let mut problems: Vec<String> = titled
            .iter()
            .filter_map(|c| {
                let built = self.check((*c).clone(), Vec::new(), 0);
                let kind = c.kind.trim().to_ascii_lowercase();
                let missing = match built {
                    None => {
                        "a measuring command and a metric {name, target: number, unit, direction}"
                    }
                    Some(b)
                        if b.kind == CheckKind::Inspect
                            && matches!(kind.as_str(), "command" | "api") =>
                    {
                        "a command"
                    }
                    Some(_) => return None,
                };
                Some(format!(
                    "check '{}' ({kind}) lacks {missing}",
                    clip(c.title.trim(), 80)
                ))
            })
            .collect();
        if self.run.config.explore_on_miss
            && !titled
                .iter()
                .any(|c| c.kind.trim().eq_ignore_ascii_case("metric"))
        {
            problems.push("a Moonshot needs one metric check as its target".into());
        }
        (!problems.is_empty()).then(|| problems.join("; "))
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
            .zip(&snap.steps)
            .skip(self.step.step_order + 1)
            .any(|(s, row)| {
                s.enabled && s.kind == StepKind::TaskReview && row.status != StepStatus::Skipped
            });
        // Without a per-task review step, the blueprint can ask for one here.
        let review_here = !reviews_later
            && self
                .service
                .store
                .checkpoint(&self.run.id, "task-review")
                .await?
                == Some(json!(true));
        // Moonshot: the harness and other plain tasks first, then the bets.
        let (bets, tasks): (Vec<_>, Vec<_>) = snap
            .tasks
            .into_iter()
            .filter(|t| {
                matches!(
                    t.status,
                    TaskStatus::Pending | TaskStatus::InProgress | TaskStatus::NeedsFixes
                )
            })
            .partition(|t| t.bet.is_some() && self.measures_bets());
        if !self
            .task_batch(tasks, false, reviews_later || review_here)
            .await?
            || (!bets.is_empty() && !Box::pin(self.run_bets(bets)).await?)
        {
            return Ok(None);
        }
        if review_here && Box::pin(self.review_tasks()).await?.is_none() {
            return Ok(None);
        }
        Ok(Some("Implementation tasks settled.".into()))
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
                Box::pin(self.review_task(&task.id)).await
            } else {
                Box::pin(self.run_task(&task.id, false, reviews_later)).await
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
                Ok(Some((task.clone(), go, snap.checks.clone())))
            })
            .await?;
        let Some((task, go, flow_checks)) = started else {
            return Ok(false);
        };
        if !go {
            return Ok(true);
        }
        let key = format!("task-{}-{}", task.id, task.fix_attempts);
        let (worktree, cwd, baseline) = self.checkout(&task, &key).await?;
        let mut prompt = slice_brief(self.run, &task, &flow_checks);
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
                slice_brief(self.run, &task, &flow_checks),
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
        // A bet is measured now and integrated later, only if it wins.
        if task.bet.is_some()
            && self.measures_bets()
            && let (Some(root), Some(worker)) = (self.repo.root.as_deref(), worktree.as_deref())
        {
            let Some(measured) = self.measure_bet(&key, Path::new(root), worker).await? else {
                return Ok(false);
            };
            self.edit_task(id, |row| {
                row.skill_checks = checks.skill_checks;
                row.review_notes = Some(receipt.report.summary);
                if let Some(bet) = row.bet.as_mut() {
                    bet.measured = measured;
                }
            })
            .await?;
            return Ok(true);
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
                self.integrated(&key, base, integrated).await?;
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

    pub(super) async fn review_task(&self, id: &Id) -> Result<bool> {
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
            let checks = self.service.store.snapshot(&self.run.id).await?.checks;
            // What this attempt wrote into the checkout (a fix task may
            // change any file in the flow folder).
            let attempt = format!("task-{}-{}", task.id, task.fix_attempts);
            let changed = match (
                self.prior(&format!("{attempt}-base")).await?,
                self.prior(&format!("{attempt}-integrated")).await?,
            ) {
                (Some(Value::String(base)), Some(Value::String(end))) => {
                    diff_stat(Path::new(&self.run.cwd), &base, &end).await?
                }
                _ => String::new(),
            };
            let base_prompt = format!(
                "Review implementation against the task, its linked checks and the skill eval evidence. Return approved: true only if requirements and validation are met. For rejection return approved: false and concrete fixes in summary.\n{}\nFiles this attempt changed, the ones to review (git diff --stat):\n{changed}\nExisting checks and implementation report: {} {}",
                slice_brief(self.run, &task, &checks),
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

pub(super) fn valid_drafts(
    mut drafts: Vec<PlannedTask>,
    allow_empty_paths: bool,
    allow_external_paths: bool,
) -> Result<Vec<PlannedTask>> {
    if drafts.len() > 100 {
        return Err(Error::Invalid(
            "a flow step can create at most 100 tasks".into(),
        ));
    }
    let mut prior: Vec<String> = Vec::new();
    for task in drafts.iter_mut().map(|planned| &mut planned.task) {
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

/// What a worker should know beyond its task: the files to read first and
/// the blueprint's notes.
pub(super) fn task_context(read_first: &[String], notes: &str) -> String {
    let mut parts = Vec::new();
    if !read_first.is_empty() {
        parts.push(format!("Read first: {}", read_first.join(", ")));
    }
    if !notes.trim().is_empty() {
        parts.push(format!("Plan notes: {}", notes.trim()));
    }
    clip(&parts.join("\n"), 8_000).to_string()
}
