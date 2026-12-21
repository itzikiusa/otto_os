use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

use chrono::Utc;
use futures_util::{StreamExt, stream::FuturesUnordered};
use otto_core::{Error, Id, Result, new_id};
use serde_json::{Value, json};

use super::agents::{Call, wait_for_human};
use super::integration;
use super::{
    CheckDraft, PlannedTask, QuestionDraft, Report, Stage, StageChoice, StageChoices, TaskDraft, at,
};
use crate::service::{checkpoint, skills_passed};
use crate::token_opt::{
    apply_patch, clip, context_file, diff_stat, git, is_owned, normalize_owned_path, owned_path,
    prepare_worktree, slice_brief, stat_in, task_owned_path, tree,
};
use crate::types::*;

pub(super) const MAX_TASK_FIXES: u32 = 2;
/// The coverage turn's mark on a check whose test must fail with the change reverted.
pub(super) const REVERT_CHECK: &str = "Revert check: confirm it fails with the change reverted.";
/// The most checks a run holds (the store refuses more).
const MAX_CHECKS: usize = 200;
const PAUSE_QUESTION: &str = "Review the checklist, then continue";
/// How the blueprint covers the change with checks.
/// An api check's requests, as the blueprint and the coverage turn write them.
const API_REQUESTS: &str = "requests: for an api check, [{name, method, url on {{base_url}}, headers, body, assertions: [{kind: status|json_path|duration_ms, path, op: eq|ne|contains|lt|gt, value: a literal, never a {{var}}}], extract: [{path, var}]: a saved var fills {{var}} in a later request's url, headers and body only}]";
const COVERAGE: &str = "Derive the checks; do not pick a few. There is no target number: a small change has few checks and a twenty-task change has dozens. Write: \
     at least one check for every requirement and constraint stated in the request, quoting the requirement in the check's detail; \
     for every task, the behaviour it adds or changes in the normal case, each error path, and the edge cases of its inputs (empty, large, duplicate, concurrent, unauthorised, malformed, where they apply); \
     regressions: the existing behaviour around every file the tasks touch that must not change, tied to the existing tests when they cover it and to a new command when they do not; \
     the general set found in the repository: build, the test suites, lint, types, formatting, each as its own check; \
     one check per rule of every selected skill that applies to the change; \
     for a user-facing change, each state of the surface (loading, empty, failure, loaded), narrow width, and the visible check; \
     for an API change, each response field and status, compatibility with existing clients, and the request-based check; \
     for performance work, the metric, and guardrails for correctness and for the other paths that share the changed code. \
     Keep each check one statement and cheap to run: many checks may share one command (a test suite run once verifies every check that names it), and checks that share a command name the same command verbatim.";
/// A standing check the plan links but cannot change: the preset's, or the
/// Record step's replay checks.
fn standing(check: &ThreadFlowCheck) -> bool {
    matches!(check.source.as_str(), "preset" | "record")
}

/// The owner's verification ladder, strongest rung first.
const LADDER: &str = "Walk the verification ladder from the top: for everything that must hold, write the check on the highest rung the repository supports or can cheaply gain in this change, and set method to that rung. \
     shape: types that make illegal states unrepresentable, deep modules and clear boundaries, codemods that edit the syntax tree, deleting dead code and legacy APIs (usually tasks, not checks). \
     static: type checking, custom lint rules, formatters, architecture, import-boundary and dependency rules, dead-code and unused-export detection. \
     test: integration and end-to-end tests over unit tests, snapshot and golden tests, property-based tests and fuzzing, model-based, differential and contract tests, mutation testing. \
     formal: model checking, proof assistants, SMT solvers, design by contract; only where the repository already uses them or the problem is a protocol or invariant examples cannot cover. \
     runtime: assertions and invariants, deterministic simulation, record and replay, tracing. \
     loop: CI gates, hermetic builds, fast test loops, evals. \
     judgment: rules, skills, prompts and code review, only for what no tool above can decide; say why in why_judgment. \
     A task may add the means of verification (a property test, a lint rule, a contract test) when the change warrants it. Use the verification inventory from the prior phases.";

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
        let mut previous = self.prior_summaries().await?;
        let snap = self.service.store.snapshot(&self.run.id).await?;
        previous.push_str(&super::discovery::inventory(&snap).await?);
        let findings = snap
            .findings
            .iter()
            // Performance claims and their verdicts are already in the full inventory.
            .filter(|f| {
                f.status == FindingStatus::Verified && f.lens != super::discovery::CANDIDATE
            })
            .collect::<Vec<_>>();
        let allow_empty_paths = self.run.config.read_only;
        let allow_external_paths = self.run.config.read_only;
        let path_rule = if allow_external_paths {
            "Every task needs precise, disjoint ownership (no trailing slash or leading './', e.g. 'crates/foo' or 'src/app.ts'; for read-only multi-repo scope outside this checkout, use '~/repo-name')."
        } else {
            "Every task needs precise, disjoint ownership with paths relative to this folder (no '~/' or absolute paths, no trailing slash or leading './', e.g. 'crates/foo' or 'src/app.ts')."
        };
        let repos: Vec<String> = match self.repo.multi() {
            true => self.repo.repos.keys().cloned().collect(),
            false => Vec::new(),
        };
        let path_rule = if repos.is_empty() {
            path_rule.to_string()
        } else {
            format!(
                "{path_rule} This folder holds several repositories side by side: {}. Each task works in exactly one: set repo on the task to its folder, and every owned file lies under it (e.g. '{}/src'). Files in this folder outside them are read-only. Name the checks that span services; they run with every repository side by side.",
                repos.join(", "),
                repos[0]
            )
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
        let presets: Vec<_> = (snap.checks.iter())
            .filter(|c| standing(c) && !c.held_out)
            .map(|c| json!({"id": c.id, "title": c.title, "kind": c.kind, "command": c.command, "source": c.source}))
            .collect();
        let preset_rule = if presets.is_empty() {
            String::new()
        } else {
            format!(
                "Preset checks: the run already has these standing checks; do not repeat them in checklist, and you cannot change or drop them. In preset_checks, link each to the tasks it concerns (one with source record always applies: link it, never set it aside), or set relevant to false with the reason when it does not apply to this change: {}\n",
                clip(&json!(presets).to_string(), 20_000)
            )
        };
        let base_prompt = format!(
            "PLANNING ONLY — DO NOT edit, create, or delete any files. Write the blueprint for this run: its goal, the tasks for downstream implementer agents, the verification checklist, and the stages the run needs. Return one JSON object: \
             {{summary, goal: one sentence stating the outcome, \
             tasks: [{{key: optional short slug for dependency references, title, description (what to do and how to test it), owned_files: [string], depends_on: [optional prerequisite task keys or 0-based task indexes that must integrate before this task starts], read_first: [files to read before editing], notes: the part of the plan this task implements (decisions, interfaces, pitfalls), checks: [0-based indexes into checklist that this task must make pass], group: the service the task belongs to, or its feature slice when the work is in one service}}], \
             checklist: [{{title: what must be true, detail: how to judge it, kind: command|api|ui|metric|inspect|human, priority: high|medium|low, command: one command whose exit code is the verdict (no pipes or chaining), how: the procedure, expect: the expected fields or look, skill: the skill it comes from, metric: {{name, baseline, target, unit, direction: lower|higher}}, {API_REQUESTS}, method: shape|static|test|formal|runtime|loop|judgment, why_judgment: for a judgment check, why no tool can decide it}}], \
             preset_checks: [{{id, tasks: [0-based task indexes], relevant: bool, reason}}], \
             stages: {{build: {{run: bool, reason}}, task_review: {{run: bool, reason}}, review: {{run: bool, reason}}, lenses: [string]}}}}.\n\
             {path_rule} A file or subtree can be assigned to only one task. Independent tasks run in parallel immediately. Use depends_on only when a task must start from another task's integrated changes (for example a consumer depending on a schema edit); cycles and unknown task references are rejected. Each task's own checks are verified on its worktree before it is merged; a check that needs several tasks' work is listed in the checks of every one of them (it is then verified after they are merged). Only set tasks to [] if there is genuinely no work to implement.\n\
             Write the checklist (at most 200 checks) from these sources:\n\
             1. The acceptance criteria in the request.\n\
             2. Proper behaviour in general: the repository builds and its existing tests and linters pass. Find the commands in the repository (manifests, AGENTS.md, scripts); never assume them.\n\
             Check required tool versions against the baseline inventory. Fresh workers do not inherit shell exports. When a non-default interpreter is required, put the observed absolute executable or environment prefix directly in the command. Never invent a path or alter the test selection. Use a repository-provided heavy.sh for shared builds only when appropriate, never for all work.\n\
             3. Each selected skill ({skills}): what that skill says a correct result must satisfy. Set skill to its name.\n\
             4. When the change has a user-facing or API surface, at least one visible check: ui, with what to capture and, in how, which page and state to show, what the repository can run to capture it (Playwright, its end-to-end harness, a CLI capture) and, for a web page, how to save a self-contained HTML snapshot of it (the page's DOM in that state with inline CSS and images as data URIs), or human with the steps to look when nothing can capture it; or api, preferably as requests on {{{{base_url}}}}, each with at least one assertion such as its status (a request without one is refused; the daemon runs them through its API client) and, in how, how to start the service locally on a given port; else a command that sends the request and exits non-zero when a field is wrong.\n\
             5. For performance work, metric checks with the measured baseline, target and a measuring command printing OTTO_METRIC <name>=<number> on its own line per metric. Use one identical command for every metric from the same workload (e.g. search p50, p95 and allocations). It will run once. Keep full builds and cross-task benchmarks on the integrated tree. Prefer targeted commands for each isolated task.\n\
             Kinds: command (a command exits 0), api (a request returns the stated fields), ui (a behaviour shown by captured images or an HTML snapshot), metric (a measured number meets a target), inspect (an independent agent confirms it by reading the code and cites file and line), human (only the person can judge). Priority says how much a failing check is worth fixing; every check is still verified.\n\
             Apply one test to every check: would this check fail if the work were broken? Rewrite or drop any check that would not.\n\
             {COVERAGE}\n{LADDER}\n\
             {preset_rule}{moonshot}Stages: build is false when nothing needs changing; task_review is true when the tasks are risky enough to deserve a review each; review is false only for trivial changes. Give a one-line reason for each stage you drop. lenses lists the review lenses that apply to this change, chosen from: {}.\n{previous}\nVerified findings: {}",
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
                preset_checks,
                ..
            } = receipt.report;
            let problem = self.checklist_problem(&checklist);
            match valid_drafts(tasks, allow_empty_paths, allow_external_paths, &repos) {
                Ok(tasks) if problem.is_none() || attempt == 1 => {
                    blueprint = Some((
                        tasks,
                        checklist,
                        goal,
                        stages.unwrap_or_default(),
                        preset_checks,
                    ));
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
                            first = Some((
                                tasks,
                                checklist,
                                goal,
                                stages.unwrap_or_default(),
                                preset_checks,
                            ));
                        }
                    }
                }
            }
        }
        let (tasks, checklist, goal, stages, preset_links) = blueprint.unwrap_or_default();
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
        let Some((checklist, extra_links)) = self.coverage(&tasks, checklist, &preset_rule).await?
        else {
            return Ok(None);
        };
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
                let mut ids = Vec::with_capacity(task_count);
                let mut raw_deps: Vec<Vec<usize>> = Vec::with_capacity(task_count);
                for planned in tasks {
                    let dep_indices: Vec<usize> = planned
                        .task
                        .depends_on
                        .iter()
                        .filter_map(|i| i.trim().parse::<usize>().ok())
                        .collect();
                    let mut task = self.task(s.tasks.len() + 1, planned.task);
                    task.context = task_context(&planned.read_first, &planned.notes);
                    task.bet = planned.bet.as_ref().map(super::moonshot::bet_draft);
                    // Over several repositories a task's group is its repository.
                    if !self.repo.multi() && !planned.group.trim().is_empty() {
                        task.group = planned.group.trim().to_string();
                    }
                    ids.push(task.id.clone());
                    raw_deps.push(dep_indices);
                    for index in planned.checks.iter().filter_map(|i| i.trim().parse::<usize>().ok()) {
                        // A link to a check that does not exist is dropped.
                        if let Some(link) = links.get_mut(index) {
                            link.push(task.id.clone());
                        }
                    }
                    s.tasks.push(task);
                }
                let start = s.tasks.len() - ids.len();
                for (offset, dep_indices) in raw_deps.into_iter().enumerate() {
                    let task = &mut s.tasks[start + offset];
                    task.depends_on = dep_indices
                        .into_iter()
                        .filter_map(|dep_idx| ids.get(dep_idx).cloned())
                        .collect();
                }
                validate_task_graph(&s.tasks)?;
                // The coverage turn's links, by task index.
                for (link, extra) in links.iter_mut().zip(extra_links) {
                    for id in extra.iter().filter_map(|t| ids.get(*t)) {
                        if !link.contains(id) {
                            link.push(id.clone());
                        }
                    }
                }
                // The plan links a preset check and may find it not relevant;
                // nothing else about it changes.
                let mut not_relevant = 0;
                for word in &preset_links {
                    let Some(check) = (s.checks.iter_mut())
                        .find(|c| c.id == word.id.trim() && standing(c))
                    else {
                        continue;
                    };
                    check.task_ids = (word.tasks.iter())
                        .filter_map(|t| ids.get(t.trim().parse::<usize>().ok()?).cloned())
                        .collect();
                    check.task_ids.dedup();
                    if word.relevant == Some(false)
                        && check.status == CheckStatus::Pending
                        && check.source != "record"
                    {
                        let reason = word.reason.trim();
                        check.status = CheckStatus::NotRelevant;
                        check.decision = Some(CheckDecision {
                            decision: CheckDecisionKind::NotRelevant,
                            note: if reason.is_empty() { "The plan found it does not apply to this change." } else { reason }.into(),
                            by: "plan".into(),
                            at: now,
                        });
                        not_relevant += 1;
                    }
                    check.updated_at = now;
                }
                // Every builder runs the replay the plan did not assign, except
                // on a port, whose early tasks cannot answer the cases yet.
                let port = s.run.preset_id == crate::presets::PORT_PRESET;
                for check in (s.checks.iter_mut()).filter(|c| {
                    !port
                        && !c.held_out
                        && c.source == "record"
                        && c.kind == CheckKind::Command
                        && c.task_ids.is_empty()
                }) {
                    check.task_ids.clone_from(&ids);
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
                use std::fmt::Write as _;
                let mut summary = String::with_capacity(192);
                let _ = write!(summary, "{task_count} tasks and {added} checks recorded.");
                if let Some(goal) = goal.filter(|g| !g.trim().is_empty()) {
                    let trimmed = goal.trim();
                    let _ = write!(summary, "\nGoal: {trimmed}");
                    s.run.goal = Some(trimmed.to_string());
                }
                if refused > 0 {
                    let _ = write!(
                        summary,
                        "\n{refused} checks over the limit of {MAX_CHECKS} were refused."
                    );
                }
                if dropped > 0 {
                    let _ = write!(
                        summary,
                        "\n{dropped} metric checks without a measuring command or a numeric target were dropped."
                    );
                }
                if not_relevant > 0 {
                    let _ = write!(
                        summary,
                        "\n{not_relevant} preset checks are not relevant to this change."
                    );
                }
                if added == 0 && s.checks.is_empty() {
                    summary.push_str("\nThe plan returned no checks, so Verify runs the build gate.");
                }
                let dropped = self.choose_stages(s, &stages, now);
                if !dropped.is_empty() {
                    summary.push_str("\nNot needed: ");
                    for (i, d) in dropped.iter().enumerate() {
                        if i > 0 {
                            summary.push_str("; ");
                        }
                        summary.push_str(d);
                    }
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
        // A planner cannot declare its own discoveries verified. Retain
        // each enabled independent review phase when candidates are open.
        let discoveries = s.findings.iter().any(|f| {
            f.lens == super::discovery::CANDIDATE
                && matches!(
                    f.status,
                    FindingStatus::Unverified | FindingStatus::Verified
                )
                && f.duplicate_of.is_none()
        });
        let review = (stages.review.run == Some(false) && !discoveries)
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
        let requests: Vec<CheckRequest> = draft
            .requests
            .filter(|_| kind == CheckKind::Api)
            .and_then(|r| serde_json::from_value(r).ok())
            .unwrap_or_default();
        if draft.title.trim().is_empty()
            || (kind == CheckKind::Metric && (metric.is_none() || command.is_none()))
        {
            return None;
        }
        // Without a command an agent reads the code instead.
        let kind = match kind {
            CheckKind::Command if command.is_none() => CheckKind::Inspect,
            CheckKind::Api if command.is_none() && requests.is_empty() => CheckKind::Inspect,
            kind => kind,
        };
        let method = serde_json::from_value(word(&draft.method))
            .unwrap_or_else(|_| CheckMethod::for_kind(kind));
        let mut detail = draft.detail;
        if method == CheckMethod::Judgment {
            // Kept with a note when the plan did not say why no tool decides it.
            let why = draft.why_judgment.trim();
            let why = if why.is_empty() {
                "not stated by the plan"
            } else {
                why
            };
            detail = format!("{}\nWhy judgment: {why}", detail.trim())
                .trim()
                .to_string();
        }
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
            detail,
            kind,
            method,
            held_out: draft.held_out,
            priority,
            command,
            how: draft.how,
            expect: draft.expect,
            metric,
            requests,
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
        // Requests that do not hold together are not a plan to verify.
        .filter(|c| crate::service::check_fields(c, true).is_ok())
    }

    /// One coverage turn on the accepted blueprint, by the plan reviewer's
    /// assignment (else the planner's): missing checks are added, unfalsifiable
    /// ones replaced, and checks a revert would not fail are flagged in `how`.
    /// Returns the checklist and, per check, the task indexes the turn linked.
    async fn coverage(
        &self,
        tasks: &[PlannedTask],
        mut checklist: Vec<CheckDraft>,
        presets: &str,
    ) -> Result<Option<(Vec<CheckDraft>, Vec<Vec<usize>>)>> {
        let roles = &self.run.config.roles;
        let assignment = if roles.plan_reviewer == FlowRoleAssignment::default() {
            roles.planner.clone()
        } else {
            roles.plan_reviewer.clone()
        };
        let rows: Vec<_> = (tasks.iter().enumerate())
            .map(|(i, t)| json!({"index": i, "title": t.task.title, "description": t.task.description, "owned_files": t.task.owned_files, "checks": t.checks}))
            .collect();
        let checks: Vec<_> = (checklist.iter().enumerate())
            .map(|(i, c)| json!({"index": i, "title": c.title, "detail": c.detail, "kind": c.kind, "priority": c.priority, "method": c.method, "command": c.command, "how": c.how, "expect": c.expect, "requests": c.requests}))
            .collect();
        let cwd = Path::new(&self.run.cwd);
        let rows = context_file(cwd, &self.run.id, "coverage-tasks.json", &rows, "index").await?;
        let checks = context_file(
            cwd,
            &self.run.id,
            "coverage-checklist.json",
            &checks,
            "index",
        )
        .await?;
        let prompt = format!(
            "PLANNING ONLY — DO NOT edit, create, or delete any files. CHECKLIST COVERAGE REVIEW: read the request, the blueprint's tasks and its checklist below, and return ONLY what is missing or unfalsifiable as one JSON object: \
             {{summary, checklist: [{{title, detail, kind, priority, command: one command whose exit code is the verdict, never one that starts a service, how, expect, skill, metric, {API_REQUESTS}, method, why_judgment, tasks: [0-based task indexes it concerns], replaces: the index of the existing check it replaces}}], revert: [indexes of high-priority test checks whose test would still pass with the change reverted]}}.\n\
             Add a check for each case the rules below call for that the checklist misses. Replace a check that would still pass if the work were broken, and a judgment check a tool could decide, with one that fails. Return an empty checklist when nothing is missing; never repeat a check that is there.\n\
             {COVERAGE}\n{LADDER}\n{presets}Tasks: {rows}\nChecklist: {checks}",
        );
        let call = Call::new(AgentRole::PlanReviewer, "task-list-coverage", &prompt)
            .assignment(assignment);
        let Some(receipt) = self.call(call).await? else {
            return Ok(None);
        };
        let index = |v: &str| v.trim().parse::<usize>().ok();
        for i in receipt.report.revert.iter().filter_map(|v| index(v)) {
            if let Some(c) = checklist.get_mut(i) {
                c.how = format!("{} {REVERT_CHECK}", c.how.trim())
                    .trim()
                    .to_string();
            }
        }
        let mut links = vec![Vec::new(); checklist.len()];
        let mut replaced = std::collections::HashSet::new();
        for mut draft in receipt.report.checklist {
            // The command rule: no metric without its measure, no command check without its command.
            let declared = draft.kind.trim().to_ascii_lowercase();
            if !self.check(draft.clone(), Vec::new(), 0).is_some_and(|b| {
                b.kind != CheckKind::Inspect || !matches!(declared.as_str(), "command" | "api")
            }) {
                continue;
            }
            let linked: Vec<usize> = (draft.tasks.iter())
                .filter_map(|t| index(t))
                .filter(|t| *t < tasks.len())
                .collect();
            let slot = (draft.replaces.take())
                .and_then(|v| {
                    v.as_u64()
                        .map(|n| n as usize)
                        .or_else(|| v.as_str().and_then(index))
                })
                .filter(|i| *i < links.len() && replaced.insert(*i));
            match slot {
                Some(i) => {
                    checklist[i] = draft;
                    links[i].extend(linked);
                }
                None => {
                    checklist.push(draft);
                    links.push(linked);
                }
            }
        }
        Ok(Some((checklist, links)))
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
                    Some(b)
                        if matches!(b.kind, CheckKind::Command | CheckKind::Metric | CheckKind::Api)
                            && b.command.as_deref().is_some_and(|c| !super::review::attestable(c)) =>
                    {
                        "one command Otto can attest (no pipe, newline, heredoc, ; or ||, and && only after one leading cd <dir>)"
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
        // With several repositories a task is grouped by its own by default.
        let group = (self.repo.holding(&draft.owned_files))
            .filter(|_| self.repo.multi())
            .map(|(rel, _)| rel.to_string())
            .unwrap_or_default();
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
            group,
            depends_on: Vec::new(),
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
        // Reject cycles and unknown prerequisite IDs before launching any worker.
        validate_task_graph(&snap.tasks)?;
        // OT-06.03: reconstruct any interrupted per-task integration boundaries
        // before launching or resuming workers so landed tasks are never
        // applied twice and local edits stay preserved.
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
        self.reconcile_interrupted_integrations(reviews_later || review_here)
            .await?;
        let snap = self.service.store.snapshot(&self.run.id).await?;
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
        validate_task_graph(&snap.tasks)?;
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

    /// Dependency-aware dynamic DAG scheduler: runs independent tasks immediately
    /// up to the concurrency bound and releases dependent tasks only after all of
    /// their prerequisites have integrated onto the base checkout.
    pub(super) async fn task_batch(
        &self,
        tasks: Vec<ThreadFlowTask>,
        review: bool,
        reviews_later: bool,
    ) -> Result<bool> {
        if tasks.is_empty() {
            return Ok(true);
        }
        let all_tasks = self.service.store.snapshot(&self.run.id).await?.tasks;
        validate_task_graph(&all_tasks)?;

        let is_satisfied = |status: TaskStatus| {
            if review {
                matches!(status, TaskStatus::Done | TaskStatus::Skipped)
            } else {
                matches!(
                    status,
                    TaskStatus::Done | TaskStatus::ReadyForReview | TaskStatus::Skipped
                )
            }
        };

        let batch_ids: HashSet<Id> = tasks.iter().map(|t| t.id.clone()).collect();
        let mut completed: HashSet<Id> = all_tasks
            .iter()
            .filter(|t| !batch_ids.contains(&t.id) && is_satisfied(t.status))
            .map(|t| t.id.clone())
            .collect();

        let mut ready = VecDeque::new();
        let mut ready_since: HashMap<Id, std::time::Instant> = HashMap::new();
        let mut waiting = Vec::new();
        let now_instant = std::time::Instant::now();
        for task in tasks {
            if task.depends_on.iter().all(|dep| completed.contains(dep)) {
                ready_since.insert(task.id.clone(), now_instant);
                ready.push_back(task);
            } else {
                waiting.push(task);
            }
        }

        let worktrees = if !self.repo.repos.is_empty() {
            self.run.config.max_worktrees
        } else {
            1
        };
        for repo in self.repo.repos.values() {
            repo.check_branch().await?;
        }
        let concurrent = self
            .linked_parallel_agents()
            .await
            .min(worktrees.max(1))
            .max(1);
        let mut in_flight = FuturesUnordered::new();
        let mut all_done = true;
        let mut first_error: Option<Error> = None;
        let mut initial_wave = true;

        loop {
            while all_done && first_error.is_none() && in_flight.len() < concurrent {
                let Some(task) = ready.pop_front() else {
                    break;
                };
                let id = task.id.clone();
                if let Some(enqueued_at) = ready_since.remove(&id)
                    && !initial_wave
                {
                    let waited_ms = enqueued_at.elapsed().as_millis().min(u64::MAX as u128) as u64;
                    if waited_ms > 0 {
                        let _ = self.record_scheduler_queue_wait(&id, waited_ms).await;
                    }
                }
                in_flight.push(async move {
                    let outcome = if review {
                        Box::pin(self.review_task(&id)).await
                    } else {
                        Box::pin(self.run_task(&id, false, reviews_later)).await
                    };
                    (id, outcome)
                });
            }
            initial_wave = false;

            let Some((finished_id, outcome)) = in_flight.next().await else {
                if let Some(err) = first_error {
                    return Err(err);
                }
                if !all_done {
                    return Ok(false);
                }
                if !waiting.is_empty() {
                    let blocked: Vec<&str> = waiting.iter().map(|t| t.title.as_str()).collect();
                    return Err(Error::Conflict(format!(
                        "dependent tasks cannot start because prerequisites did not integrate: {}",
                        blocked.join(", ")
                    )));
                }
                return Ok(true);
            };

            match outcome {
                Ok(true) => {
                    let latest = self.service.store.snapshot(&self.run.id).await?;
                    let finished_task = latest.tasks.iter().find(|t| t.id == finished_id);
                    let integrated = finished_task.is_some_and(|t| is_satisfied(t.status));
                    // Moonshot bets finish `run_task` after measurement while
                    // staying `InProgress` until `settle_bets` keeps or discards them.
                    let measured_bet = !review
                        && self.measures_bets()
                        && finished_task.is_some_and(|t| t.bet.is_some());
                    if integrated {
                        completed.insert(finished_id);
                        let released_at = std::time::Instant::now();
                        let mut still_waiting = Vec::with_capacity(waiting.len());
                        for task in waiting.drain(..) {
                            if task.depends_on.iter().all(|dep| completed.contains(dep)) {
                                ready_since.insert(task.id.clone(), released_at);
                                ready.push_back(task);
                            } else {
                                still_waiting.push(task);
                            }
                        }
                        waiting = still_waiting;
                    } else if !measured_bet {
                        all_done = false;
                    }
                }
                Ok(false) => {
                    all_done = false;
                }
                Err(err) => {
                    if first_error.is_none() {
                        first_error = Some(err);
                    }
                }
            }
        }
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
        let repo = self.repo.holding(&task.owned_files);
        let rel = repo.map_or("", |(rel, _)| rel);
        let (worktree, cwd, baseline) = self.checkout(&task, &key).await?;
        // The task's repository worktree inside its checkout.
        let worker = worktree.as_deref().map(|path| at(path, rel));
        let role = if fix {
            AgentRole::Fixer
        } else {
            AgentRole::Implementer
        };
        let Some((receipt, skill_checks)) = self
            .run_task_worker(&task, &flow_checks, &key, role, cwd.as_deref())
            .await?
        else {
            return Ok(false);
        };
        // A bet is measured now and integrated later, only if it wins.
        if task.bet.is_some()
            && self.measures_bets()
            && let (Some((_, repo)), Some(worker)) = (repo, worker.as_deref())
        {
            let Some(measured) = self
                .measure_bet(&key, Path::new(&repo.root), worker)
                .await?
            else {
                return Ok(false);
            };
            self.edit_task(id, |row| {
                row.skill_checks = skill_checks;
                row.review_notes = Some(receipt.report.summary);
                if let Some(bet) = row.bet.as_mut() {
                    bet.measured = measured;
                }
            })
            .await?;
            return Ok(true);
        }
        // The task's own checks are verified before it is integrated; the
        // per-task review runs only after they pass.
        let review_later = if fix {
            review_later
        } else {
            let verified = self.task_checks(
                &task,
                &key,
                role,
                worktree.as_deref(),
                baseline.as_deref(),
                receipt.session.clone(),
            );
            match Box::pin(verified).await? {
                None => return Ok(false),
                Some(passed) => review_later && passed,
            }
        };
        if let (Some((_, repo)), Some(path), Some(worker), Some(base)) = (
            repo,
            worktree.as_deref(),
            worker.as_deref(),
            baseline.as_deref(),
        ) {
            let root = repo.root.as_str();
            let owned_repo_paths = self.repo_paths(rel, &task.owned_files);
            let mut effective_base = base.to_string();
            // A private index and atomic git apply preserve the user's existing
            // staging area. Apply while holding the checkout's integration lock
            // so disjoint workers cannot race Git's worktree validation.
            if self.prior(&format!("{key}-integrated")).await?.is_none() {
                let mut integrate_guard = Some(self.service.integrate(root).await);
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
                let max_semantic_fixes = if fix {
                    0
                } else {
                    self.run.config.verify_fix_rounds.min(MAX_TASK_FIXES)
                };
                let mut semantic_round: u32 = 0;
                loop {
                    if integrate_guard.is_none() {
                        integrate_guard = Some(self.service.integrate(root).await);
                    }
                    repo.check_branch().await?;
                    let (worker_end, changed_paths) = match integration::inspect_worker_slice(
                        worker,
                        &effective_base,
                        &owned_repo_paths,
                    )
                    .await
                    {
                        Ok(slice) => slice,
                        Err(err) => {
                            if err.public_message().contains("unowned path") {
                                self.discard_unowned_attempt(id, &key, path, &err).await?;
                            }
                            return Err(err);
                        }
                    };
                    let journal = self.load_integration_journal().await?;
                    // Collect all direct and transitive declared prerequisites
                    // of this task so explicitly dependent consumers built on
                    // integrated prerequisites do not trigger sibling conflicts.
                    let mut incoming_prereqs: HashSet<Id> = HashSet::new();
                    let mut stack: Vec<Id> = task.depends_on.clone();
                    while let Some(dep_id) = stack.pop() {
                        if incoming_prereqs.insert(dep_id.clone())
                            && let Some(dep_task) = latest.tasks.iter().find(|t| t.id == dep_id)
                        {
                            stack.extend(dep_task.depends_on.iter().cloned());
                        }
                    }
                    // OT-06.02: detect cross-task semantic contract overlaps
                    // across disjoint files and hold integration until a joint
                    // contract check passes on a staged combined tree.
                    let overlaps = integration::detect_semantic_overlaps(
                        Path::new(root),
                        worker,
                        rel,
                        &journal,
                        &task.id,
                        &task.title,
                        &incoming_prereqs,
                        &effective_base,
                        &worker_end,
                        &changed_paths,
                    )
                    .await?;
                    if !overlaps.is_empty() {
                        let current_tree = tree(Path::new(root)).await?;
                        let staging_path = self
                            .service
                            .worktrees
                            .join(&self.run.id)
                            .join(format!("semantic-{key}-{semantic_round}"));
                        let joint_tree = integration::stage_joint_tree(
                            Path::new(root),
                            &staging_path,
                            &current_tree,
                            worker,
                            &effective_base,
                            &worker_end,
                            &changed_paths,
                        )
                        .await?;
                        // OT-06.02: Key the joint verification receipt by the
                        // staged combined tree and check inputs so if a third
                        // task lands while the repo lock is released, re-checking
                        // runs fresh against the latest combined tree instead of
                        // reusing a stale receipt.
                        let snap_for_key = self.service.store.snapshot(&self.run.id).await?;
                        let check_inputs: Vec<String> = snap_for_key
                            .checks
                            .iter()
                            .filter(|c| {
                                !c.held_out
                                    && matches!(c.kind, CheckKind::Command | CheckKind::Metric)
                                    && !matches!(
                                        c.status,
                                        CheckStatus::NotRelevant | CheckStatus::Skipped
                                    )
                            })
                            .map(|c| format!("{}:{}", c.id, super::check_inputs_digest(c)))
                            .collect();
                        let joint_fingerprint = crate::insights::sha256_str(&format!(
                            "{joint_tree}|{}|{}",
                            json!(&overlaps),
                            check_inputs.join(",")
                        ));
                        // Release repo lock during the async joint verification turn.
                        drop(integrate_guard.take());
                        let verify_key = format!(
                            "{key}-semantic-{semantic_round}-{}",
                            &joint_fingerprint[..16]
                        );
                        let verdict = self
                            .verify_joint_semantic_contract(
                                &task,
                                &overlaps,
                                &staging_path,
                                &verify_key,
                            )
                            .await;
                        self.remove_checkout(Path::new(root), &staging_path).await;
                        let Some((passed, detail)) = verdict? else {
                            return Ok(false);
                        };
                        self.record_semantic_conflict_report(SemanticConflictReport {
                            incoming_task_id: task.id.clone(),
                            incoming_task_title: task.title.clone(),
                            overlaps: overlaps.clone(),
                            passed,
                            summary: detail.clone(),
                            at: Utc::now(),
                        })
                        .await?;
                        if !passed {
                            let attribution = integration::format_semantic_conflict_attribution(
                                &overlaps, &detail,
                            );
                            if semantic_round < max_semantic_fixes {
                                // Rebase the worker's worktree onto the current
                                // integrated tree + its own edits so the worker can
                                // see the colliding task's contract and fix it.
                                let mut own_diff = vec![
                                    "diff",
                                    "--binary",
                                    "--full-index",
                                    "--no-ext-diff",
                                    "--no-textconv",
                                    "--no-renames",
                                    &effective_base,
                                    &worker_end,
                                    "--",
                                ];
                                own_diff.extend(changed_paths.iter().map(String::as_str));
                                let own_patch = git(worker, &own_diff).await?;
                                prepare_worktree(Path::new(root), worker, &current_tree).await?;
                                if !own_patch.is_empty() {
                                    apply_patch(worker, &[], own_patch).await?;
                                }
                                effective_base = current_tree;
                                self.mark(&format!("{key}-base"), json!(&effective_base))
                                    .await?;
                                self.edit_task(id, |row| {
                                    row.status = TaskStatus::NeedsFixes;
                                    row.review_notes = Some(attribution.clone());
                                })
                                .await?;
                                let fix_prompt = format!(
                                    "{attribution}\nYour worktree has been updated with the integrated changes from the colliding task(s). Update ONLY your owned files ({}) so the joint contract passes, then return your JSON report.",
                                    json!(task.owned_files)
                                );
                                let fix_key = format!("{key}-semantic-fix-{semantic_round}");
                                let call = Call::new(role, &fix_key, &fix_prompt)
                                    .task(id, cwd.as_deref())
                                    .write()
                                    .continue_thread(receipt.session.clone());
                                if self.call(call).await?.is_none() {
                                    return Ok(false);
                                }
                                let (row, ()) = self
                                    .edit_task(id, |row| {
                                        if row.status == TaskStatus::NeedsFixes {
                                            row.status = TaskStatus::InProgress;
                                        }
                                    })
                                    .await?;
                                if row.status == TaskStatus::Skipped {
                                    return Ok(true);
                                }
                                semantic_round += 1;
                                continue;
                            }
                            let mut held_record = integration::plan_integration_record(
                                Path::new(root),
                                worker,
                                0,
                                task.id.clone(),
                                task.title.clone(),
                                self.step.step_key.clone(),
                                key.clone(),
                                rel.to_string(),
                                effective_base.clone(),
                                worker_end.clone(),
                                changed_paths.clone(),
                            )
                            .await?;
                            held_record.state = TaskIntegrationState::Held;
                            self.append_integration_record(held_record).await?;
                            self.record_file_blocks(&task, &changed_paths, &attribution)
                                .await?;
                            self.edit_task(id, |row| {
                                row.status = TaskStatus::NeedsFixes;
                                row.review_notes = Some(attribution.clone());
                            })
                            .await?;
                            return Err(Error::Conflict(attribution));
                        }
                        // Re-acquire integration lock; if another task landed
                        // while we verified, re-check against the newer tree.
                        integrate_guard = Some(self.service.integrate(root).await);
                        if tree(Path::new(root)).await? != current_tree {
                            continue;
                        }
                    }
                    // OT-06.03: Two-phase per-task integration boundary journal,
                    // serialized per run across simultaneous multi-repo writes.
                    let planned_record = integration::plan_integration_record(
                        Path::new(root),
                        worker,
                        0,
                        task.id.clone(),
                        task.title.clone(),
                        self.step.step_key.clone(),
                        key.clone(),
                        rel.to_string(),
                        effective_base.clone(),
                        worker_end.clone(),
                        changed_paths.clone(),
                    )
                    .await?;
                    let mut record = self.append_integration_record(planned_record).await?;
                    let post_tree =
                        integration::apply_journaled_slice(Path::new(root), worker, &record)
                            .await?;
                    record.post_tree = Some(post_tree);
                    record.state = TaskIntegrationState::Landed;
                    record.updated_at = Utc::now();
                    self.upsert_integration_record(record).await?;
                    self.integrated(&key, rel, &effective_base, (worker_end, changed_paths))
                        .await?;
                    break;
                }
            }
        } else {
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
        }
        self.edit_task(id, |row| {
            row.skill_checks = skill_checks;
            row.status = if review_later {
                TaskStatus::ReadyForReview
            } else {
                TaskStatus::Done
            };
            row.review_notes = Some(receipt.report.summary);
        })
        .await?;
        if let Some(path) = worktree.as_deref() {
            self.remove_workspace(path).await;
        }
        Ok(true)
    }

    /// Run the assigned worker and the optional skill correction on the same
    /// thread. Only return the original receipt once all skill checks pass.
    async fn run_task_worker(
        &self,
        task: &ThreadFlowTask,
        flow_checks: &[ThreadFlowCheck],
        key: &str,
        role: AgentRole,
        cwd: Option<&Path>,
    ) -> Result<Option<(super::Receipt, Vec<SkillCheckResult>)>> {
        let id = &task.id;
        let mut prompt = slice_brief(self.run, task, flow_checks);
        if let Some(notes) = &task.review_notes {
            use std::fmt::Write as _;
            let _ = write!(prompt, "\nReview changes requested: {}", clip(notes, 4000));
        }
        prompt.push_str("\nReturn skill_checks including concrete evidence for every required skill and its evaluation (if enabled). Use only the listed ownership.");
        let Some(receipt) = self
            .call(Call::new(role, key, &prompt).task(id, cwd).write())
            .await?
        else {
            return Ok(None);
        };
        let latest = self.service.store.snapshot(&self.run.id).await?;
        if !self.live(&latest) {
            return Ok(None);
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
                slice_brief(self.run, task, flow_checks),
                if enforce { " and kind \"eval\"" } else { "" },
                json!(task.required_skills),
            );
            let Some(fixed) = self
                .call(
                    Call::new(role, &repair_key, &repair)
                        .task(id, cwd)
                        .write()
                        .continue_thread(receipt.session.clone()),
                )
                .await?
            else {
                return Ok(None);
            };
            merge_checks(&mut checks, fixed.report.skill_checks);
        }
        if !skills_passed(&checks, enforce) {
            // Invalidate the failed attempt's cached receipts so a subsequent
            // Continue/retry runs a fresh agent instead of replaying them.
            // Completed sibling tasks keep their checkpoints.
            self.mark(key, serde_json::Value::Null).await?;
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
        Ok(Some((receipt, checks.skill_checks)))
    }

    /// A retry after an ownership violation needs a clean checkout and fresh
    /// worker, skill correction and task check receipts.
    async fn discard_unowned_attempt(
        &self,
        id: &Id,
        key: &str,
        path: &Path,
        err: &Error,
    ) -> Result<()> {
        let generation = self.prior(&format!("{key}-generation")).await?;
        let generation = generation.and_then(|v| v.as_u64()).unwrap_or(0);
        self.mark(&format!("{key}-generation"), json!(generation + 1))
            .await?;
        self.mark(key, serde_json::Value::Null).await?;
        self.mark(&format!("{key}-checkout-ready"), serde_json::Value::Null)
            .await?;
        self.mark(&format!("{key}-skills"), serde_json::Value::Null)
            .await?;
        self.remove_workspace(path).await;
        let note = format!(
            "Previous integration failed: {}. Keep all edits strictly inside your owned_files.",
            err.public_message()
        );
        let _ = self
            .edit_task(id, |row| {
                row.review_notes = Some(note.clone());
            })
            .await;
        Ok(())
    }

    async fn record_file_blocks(
        &self,
        task: &ThreadFlowTask,
        changed_paths: &[String],
        attribution: &str,
    ) -> Result<()> {
        // OT-06.23: Record file block events so repeated hotspot
        // blockers generate task-split suggestions.
        let mut blocks: Vec<crate::insights::FileBlockEvent> = self
            .service
            .store
            .checkpoint(&self.run.id, crate::insights::FILE_BLOCKS_KEY)
            .await?
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        for f in changed_paths {
            blocks.push(crate::insights::FileBlockEvent {
                file: f.clone(),
                task_id: task.id.clone(),
                task_title: task.title.clone(),
                reason: attribution.to_owned(),
                at: Utc::now(),
            });
        }
        let _ = self
            .service
            .store
            .change(&self.run.id, |s, out| {
                if self.live(s) {
                    checkpoint(out, crate::insights::FILE_BLOCKS_KEY, &blocks);
                }
                Ok(())
            })
            .await;
        Ok(())
    }

    /// The task's worktree, the agent's folder inside it, and its base tree.
    async fn checkout(
        &self,
        task: &ThreadFlowTask,
        key: &str,
    ) -> Result<(Option<PathBuf>, Option<PathBuf>, Option<String>)> {
        let Some((rel, repo)) = self.repo.holding(&task.owned_files) else {
            return Ok((None, None, None));
        };
        let root = repo.root.as_str();
        // OT-06.05: Estimate peak disk usage before provisioning a new worktree
        // and persist the estimate for operator visibility and capacity checks.
        {
            let root_path = PathBuf::from(root);
            let planned = self.run.config.max_worktrees.max(1);
            let min_free = self.run.config.min_free_disk_gb;
            let sampled_free = match self
                .service
                .store
                .snapshot(&self.run.id)
                .await
                .ok()
                .and_then(|s| s.run.metrics.resources.map(|r| r.free_disk_gb))
            {
                Some(gb) => gb,
                None => crate::watchdog::sample(root, &self.service.worktrees, &self.run.config)
                    .await
                    .map_or(min_free + 10.0, |r| r.free_disk_gb),
            };
            let repo_bytes = tokio::task::spawn_blocking(move || {
                crate::insights::measure_repo_working_bytes(&root_path)
            })
            .await
            .unwrap_or(0);
            let estimate = crate::insights::estimate_worktree_disk_usage(
                repo_bytes,
                planned,
                sampled_free,
                min_free,
            );
            let _ = self
                .service
                .store
                .change(&self.run.id, |s, out| {
                    if self.live(s) {
                        checkpoint(out, crate::insights::DISK_ESTIMATE_KEY, &estimate);
                    }
                    Ok(())
                })
                .await;
        }
        // Store the private tree identity before creating or touching the
        // worktree. On resume the same checkout is retained for the same
        // attempt. A new fix attempt gets fresh source. With several
        // repositories the worktree sits at the repository's folder.
        let path = self.service.worktrees.join(&self.run.id).join(key);
        let worker = at(&path, rel);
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
            && worker.is_dir()
            && self.prior(key).await?.is_none_or(|v| v.is_null())
            && tree(&worker).await? != baseline;
        if abandoned {
            self.remove_workspace(&path).await;
        }
        if abandoned || !ready_ok || !worker.is_dir() {
            prepare_worktree(Path::new(root), &worker, &baseline).await?;
            self.mark(&ready, json!(true)).await?;
        }
        self.edit_task(&task.id, |row| {
            row.worktree_path = Some(path.to_string_lossy().into_owned())
        })
        .await?;
        let cwd = self.task_cwd(&path, rel);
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
            let rel = self
                .repo
                .holding(&task.owned_files)
                .map_or("", |(rel, _)| rel);
            // Kept by the step that built it: Build, or this one for a fix.
            let mut changed = String::new();
            for step in self.service.store.snapshot(&self.run.id).await?.steps {
                let read = |job: &str| {
                    let key = format!("{}:{attempt}-{job}", step.id);
                    async move { self.service.store.checkpoint(&self.run.id, &key).await }
                };
                if let (Some(Value::String(base)), Some(Value::String(end))) =
                    (read("base").await?, read("integrated").await?)
                {
                    let stat = diff_stat(&at(Path::new(&self.run.cwd), rel), &base, &end).await?;
                    changed = stat_in(rel, &stat);
                    break;
                }
            }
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

    async fn remove_checkout(&self, root: &Path, path: &Path) {
        if path.is_dir() {
            self.service.remove_checkout(root, path).await;
        }
    }

    /// OT-06.03: Reconcile any interrupted (`InFlight`) per-task integrations
    /// left by a crash or pause before resuming, promoting already-landed
    /// patches without applying them twice and rolling back partial writes
    /// strictly inside the interrupted task's files while preserving local edits.
    async fn reconcile_interrupted_integrations(&self, review_later: bool) -> Result<()> {
        let _journal_guard = self.service.journal_locks.lock(&self.run.id).await;
        let mut journal = self.load_integration_journal().await?;
        if journal.is_empty() {
            return Ok(());
        }
        let mut recovered_records = Vec::new();
        let mut reset_records = Vec::new();
        let mut diverged_paths = Vec::new();
        for (rel, repo) in &self.repo.repos {
            let _lock = self.service.integrate(&repo.root).await;
            let report = integration::reconstruct_repo_integrations(
                Path::new(&repo.root),
                rel,
                &mut journal,
            )
            .await?;
            if report.needs_reconciliation {
                for p in report.diverged_paths {
                    let full = if rel.is_empty() {
                        p
                    } else {
                        format!("{rel}/{p}")
                    };
                    if !diverged_paths.contains(&full) {
                        diverged_paths.push(full);
                    }
                }
            }
            for task_id in &report.recovered_already_applied {
                if let Some(rec) = journal
                    .iter()
                    .rev()
                    .find(|r| r.repo_rel == *rel && &r.task_id == task_id)
                    .cloned()
                {
                    recovered_records.push(rec);
                }
            }
            for task_id in &report.rolled_back_partial {
                if let Some(rec) = journal
                    .iter()
                    .rev()
                    .find(|r| r.repo_rel == *rel && &r.task_id == task_id)
                    .cloned()
                {
                    reset_records.push(rec);
                }
            }
        }
        self.service
            .store
            .change(&self.run.id, |snap, out| {
                if self.live(snap) {
                    checkpoint(out, super::INTEGRATION_JOURNAL, &journal);
                }
                Ok(())
            })
            .await?;
        drop(_journal_guard);
        for rec in recovered_records {
            self.integrated(
                &rec.attempt_key,
                &rec.repo_rel,
                &rec.worker_base_tree,
                (rec.worker_end_tree.clone(), rec.paths.clone()),
            )
            .await?;
            let _ = self
                .edit_task(&rec.task_id, |row| {
                    if !matches!(row.status, TaskStatus::Done | TaskStatus::Skipped) {
                        row.status = if review_later {
                            TaskStatus::ReadyForReview
                        } else {
                            TaskStatus::Done
                        };
                    }
                })
                .await;
        }
        for rec in reset_records {
            self.mark(&format!("{}-integrated", rec.attempt_key), Value::Null)
                .await?;
            let _ = self
                .edit_task(&rec.task_id, |row| {
                    if row.status == TaskStatus::InProgress {
                        row.status = TaskStatus::Pending;
                    }
                })
                .await;
        }
        if !diverged_paths.is_empty() {
            return Err(Error::Conflict(format!(
                "Interrupted integration recovery preserved local edits on diverged path(s) and stopped for reconciliation: {}",
                diverged_paths.join(", ")
            )));
        }
        Ok(())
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

/// `repos`: the repositories' folders when the flow folder holds several;
/// each task then works in one of them, named or found from its files.
pub(super) fn valid_drafts(
    mut drafts: Vec<PlannedTask>,
    allow_empty_paths: bool,
    allow_external_paths: bool,
    repos: &[String],
) -> Result<Vec<PlannedTask>> {
    if drafts.len() > 100 {
        return Err(Error::Invalid(
            "a flow step can create at most 100 tasks".into(),
        ));
    }
    let mut prior: Vec<String> = Vec::new();
    for planned in &mut drafts {
        let task = &mut planned.task;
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
        if repos.is_empty() {
            continue;
        }
        let inside = |repo: &String| {
            (task.owned_files.iter()).all(|f| is_owned(f, std::slice::from_ref(repo)))
        };
        let named = planned.repo.trim().trim_end_matches('/').to_string();
        let repo = if named.is_empty() {
            repos
                .iter()
                .find(|r| inside(r))
                .cloned()
                .unwrap_or_default()
        } else {
            named
        };
        if !repos.contains(&repo) {
            return Err(Error::Invalid(format!(
                "task '{}' needs repo, one of: {}",
                task.title.trim(),
                repos.join(", ")
            )));
        }
        if !inside(&repo) {
            return Err(Error::Invalid(format!(
                "task '{}' owns files outside its repository '{repo}': a task works in one repository",
                task.title.trim()
            )));
        }
        planned.repo = repo;
    }
    resolve_and_validate_draft_deps(&mut drafts)?;
    Ok(drafts)
}

/// Resolve planner `depends_on` entries (by `key`, 0-based index, or unique
/// title) into canonical 0-based index strings, rejecting unknown references,
/// self-dependencies, and dependency cycles before launch.
fn resolve_and_validate_draft_deps(drafts: &mut [PlannedTask]) -> Result<()> {
    let mut by_key: HashMap<String, usize> = HashMap::new();
    let mut by_title: HashMap<String, Option<usize>> = HashMap::new();
    for (idx, planned) in drafts.iter().enumerate() {
        let key = planned.task.key.trim();
        if !key.is_empty() && by_key.insert(key.to_string(), idx).is_some() {
            return Err(Error::Invalid(format!("duplicate task key '{key}'")));
        }
        let title = planned.task.title.trim().to_string();
        by_title
            .entry(title)
            .and_modify(|slot| *slot = None)
            .or_insert(Some(idx));
    }

    let mut edges: Vec<Vec<usize>> = vec![Vec::new(); drafts.len()];
    for (idx, planned) in drafts.iter().enumerate() {
        let mut resolved = Vec::new();
        for raw in &planned.task.depends_on {
            let token = raw.trim();
            if token.is_empty() {
                continue;
            }
            let dep_idx = if let Some(&k) = by_key.get(token) {
                k
            } else if let Some(i) = token.parse::<usize>().ok().filter(|&i| i < drafts.len()) {
                i
            } else {
                match by_title.get(token) {
                    Some(Some(i)) => *i,
                    Some(None) => {
                        return Err(Error::Invalid(format!(
                            "task '{}' depends on ambiguous task title '{token}'; reference a key or index",
                            planned.task.title.trim()
                        )));
                    }
                    None => {
                        return Err(Error::Invalid(format!(
                            "task '{}' depends on unknown task '{token}'",
                            planned.task.title.trim()
                        )));
                    }
                }
            };
            if dep_idx == idx {
                return Err(Error::Invalid(format!(
                    "task '{}' cannot depend on itself",
                    planned.task.title.trim()
                )));
            }
            if !resolved.contains(&dep_idx) {
                resolved.push(dep_idx);
            }
        }
        edges[idx] = resolved;
    }

    topological_order(drafts.len(), &edges, |i| {
        let key = drafts[i].task.key.trim();
        if key.is_empty() {
            drafts[i].task.title.trim().to_string()
        } else {
            key.to_string()
        }
    })?;

    for (planned, deps) in drafts.iter_mut().zip(edges) {
        planned.task.depends_on = deps.into_iter().map(|i| i.to_string()).collect();
    }
    Ok(())
}

/// Validate a persisted task dependency graph before launch.
/// Rejects unknown prerequisite IDs, self-dependencies, and cycles via Kahn's
/// topological sort, returning a deterministic topological ordering of task IDs.
pub(crate) fn validate_task_graph(tasks: &[ThreadFlowTask]) -> Result<Vec<Id>> {
    let mut by_id: HashMap<&str, usize> = HashMap::with_capacity(tasks.len());
    for (idx, task) in tasks.iter().enumerate() {
        if by_id.insert(task.id.as_str(), idx).is_some() {
            return Err(Error::Invalid(format!("duplicate task id '{}'", task.id)));
        }
    }
    let mut prereqs: Vec<Vec<usize>> = vec![Vec::new(); tasks.len()];
    for (idx, task) in tasks.iter().enumerate() {
        for dep_id in &task.depends_on {
            if dep_id == &task.id {
                return Err(Error::Invalid(format!(
                    "task '{}' cannot depend on itself",
                    task.title
                )));
            }
            let Some(&dep_idx) = by_id.get(dep_id.as_str()) else {
                return Err(Error::Invalid(format!(
                    "task '{}' depends on unknown task '{dep_id}'",
                    task.title
                )));
            };
            if !prereqs[idx].contains(&dep_idx) {
                prereqs[idx].push(dep_idx);
            }
        }
    }
    let order = topological_order(tasks.len(), &prereqs, |i| tasks[i].title.clone())?;
    Ok(order.into_iter().map(|i| tasks[i].id.clone()).collect())
}

/// Compute a deterministic topological ordering from `prereqs[node] = [prerequisites]`,
/// or return `Error::Invalid` naming a cycle when one exists.
fn topological_order(
    len: usize,
    prereqs: &[Vec<usize>],
    label: impl Fn(usize) -> String,
) -> Result<Vec<usize>> {
    let mut dependents: Vec<Vec<usize>> = vec![Vec::new(); len];
    let mut in_degree: Vec<usize> = vec![0; len];
    for (node, deps) in prereqs.iter().enumerate() {
        in_degree[node] = deps.len();
        for &dep in deps {
            dependents[dep].push(node);
        }
    }
    let mut ready: BTreeSet<usize> = (0..len).filter(|&i| in_degree[i] == 0).collect();
    let mut order = Vec::with_capacity(len);
    while let Some(u) = ready.pop_first() {
        order.push(u);
        for &v in &dependents[u] {
            in_degree[v] -= 1;
            if in_degree[v] == 0 {
                ready.insert(v);
            }
        }
    }
    if order.len() != len {
        let cycle = trace_cycle(prereqs, &in_degree)
            .into_iter()
            .map(label)
            .collect::<Vec<_>>()
            .join(" -> ");
        return Err(Error::Invalid(format!(
            "task dependency cycle detected: {cycle}"
        )));
    }
    Ok(order)
}

/// Trace one concrete cycle among nodes still blocked after Kahn's pass.
fn trace_cycle(prereqs: &[Vec<usize>], in_degree: &[usize]) -> Vec<usize> {
    let n = prereqs.len();
    let mut state = vec![0u8; n]; // 0 = unvisited, 1 = on stack, 2 = done
    let mut stack = Vec::new();

    fn dfs(
        u: usize,
        prereqs: &[Vec<usize>],
        in_degree: &[usize],
        state: &mut [u8],
        stack: &mut Vec<usize>,
    ) -> Option<Vec<usize>> {
        state[u] = 1;
        stack.push(u);
        for &v in &prereqs[u] {
            if in_degree[v] == 0 {
                continue;
            }
            if state[v] == 1 {
                let pos = stack.iter().position(|&x| x == v).unwrap_or(0);
                let mut cycle = stack[pos..].to_vec();
                cycle.push(v);
                return Some(cycle);
            }
            if state[v] == 0
                && let Some(cycle) = dfs(v, prereqs, in_degree, state, stack)
            {
                return Some(cycle);
            }
        }
        stack.pop();
        state[u] = 2;
        None
    }

    for i in 0..n {
        if in_degree[i] > 0
            && state[i] == 0
            && let Some(cycle) = dfs(i, prereqs, in_degree, &mut state, &mut stack)
        {
            return cycle;
        }
    }
    (0..n).filter(|&i| in_degree[i] > 0).collect()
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

#[cfg(test)]
mod dependency_tests {
    use super::{valid_drafts, validate_task_graph};
    use crate::engine::{PlannedTask, TaskDraft};
    use crate::types::{TaskStatus, ThreadFlowTask};
    use chrono::Utc;

    fn draft(key: &str, title: &str, file: &str, deps: &[&str]) -> PlannedTask {
        PlannedTask {
            task: TaskDraft {
                key: key.into(),
                title: title.into(),
                description: format!("work on {file}"),
                owned_files: vec![file.into()],
                depends_on: deps.iter().map(|s| (*s).into()).collect(),
            },
            ..PlannedTask::default()
        }
    }

    fn task(id: &str, seq: usize, title: &str, deps: &[&str]) -> ThreadFlowTask {
        let now = Utc::now();
        ThreadFlowTask {
            id: id.into(),
            run_id: "run-1".into(),
            seq,
            title: title.into(),
            description: String::new(),
            owned_files: vec![format!("{id}.rs")],
            status: TaskStatus::Pending,
            assigned_provider: None,
            assigned_model: None,
            assigned_session_id: None,
            worktree_path: None,
            required_skills: Vec::new(),
            skill_checks: Vec::new(),
            review_notes: None,
            fix_attempts: 0,
            tokens_used: 0,
            created_at: now,
            updated_at: now,
            context: String::new(),
            bet: None,
            group: String::new(),
            depends_on: deps.iter().map(|s| (*s).into()).collect(),
        }
    }

    #[test]
    fn valid_drafts_resolves_keys_indexes_and_titles_and_rejects_cycles() {
        // Schema, consumer depending on schema by key, and independent docs.
        let drafts = vec![
            draft("schema", "Edit schema", "schema.sql", &[]),
            draft("consumer", "Update consumer", "consumer.rs", &["schema"]),
            draft("docs", "Update docs", "docs.md", &[]),
        ];
        let valid = valid_drafts(drafts, false, false, &[]).unwrap();
        assert!(valid[0].task.depends_on.is_empty());
        assert_eq!(valid[1].task.depends_on, vec!["0"]);
        assert!(valid[2].task.depends_on.is_empty());

        // 2-node cycle rejected before launch.
        let cycle_2 = vec![
            draft("a", "Task A", "a.rs", &["b"]),
            draft("b", "Task B", "b.rs", &["a"]),
        ];
        let err = valid_drafts(cycle_2, false, false, &[]).unwrap_err();
        assert!(
            err.public_message().contains("cycle"),
            "{}",
            err.public_message()
        );

        // 3-node cycle rejected before launch.
        let cycle_3 = vec![
            draft("a", "Task A", "a.rs", &["c"]),
            draft("b", "Task B", "b.rs", &["a"]),
            draft("c", "Task C", "c.rs", &["b"]),
        ];
        let err = valid_drafts(cycle_3, false, false, &[]).unwrap_err();
        assert!(
            err.public_message().contains("cycle"),
            "{}",
            err.public_message()
        );

        // Self-dependency rejected.
        let self_dep = vec![draft("a", "Task A", "a.rs", &["a"])];
        let err = valid_drafts(self_dep, false, false, &[]).unwrap_err();
        assert!(
            err.public_message().contains("itself"),
            "{}",
            err.public_message()
        );

        // Unknown dependency rejected.
        let unknown = vec![draft("a", "Task A", "a.rs", &["missing"])];
        let err = valid_drafts(unknown, false, false, &[]).unwrap_err();
        assert!(
            err.public_message().contains("unknown task"),
            "{}",
            err.public_message()
        );
    }

    #[test]
    fn validate_task_graph_orders_dag_and_rejects_cycles_and_unknown_ids() {
        let tasks = vec![
            task("t-consumer", 1, "Consumer", &["t-schema"]),
            task("t-schema", 2, "Schema", &[]),
            task("t-docs", 3, "Docs", &[]),
        ];
        let order = validate_task_graph(&tasks).unwrap();
        let pos = |id: &str| order.iter().position(|x| x == id).unwrap();
        assert!(pos("t-schema") < pos("t-consumer"));
        assert_eq!(order.len(), 3);

        // Cycle rejected.
        let cyclic = vec![
            task("t-1", 1, "Schema", &["t-2"]),
            task("t-2", 2, "Consumer", &["t-1"]),
        ];
        let err = validate_task_graph(&cyclic).unwrap_err();
        assert!(
            err.public_message().contains("cycle"),
            "{}",
            err.public_message()
        );

        // Unknown prerequisite ID rejected.
        let bad = vec![task("t-1", 1, "Consumer", &["t-ghost"])];
        let err = validate_task_graph(&bad).unwrap_err();
        assert!(
            err.public_message().contains("unknown task"),
            "{}",
            err.public_message()
        );
    }
}
