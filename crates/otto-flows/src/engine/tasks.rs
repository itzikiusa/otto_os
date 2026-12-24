use std::path::{Path, PathBuf};

use chrono::Utc;
use otto_core::{Error, Id, Result, new_id};
use serde_json::{Value, json};

use super::HashMap;
use super::agents::{Call, wait_for_human};
use super::blueprint::Blueprint;
use super::depth::{LinkedCheck, ONE_STEP, count, plain_title};
use super::{
    CheckDraft, PlannedTask, QuestionDraft, Stage, StageChoice, StageChoices, TaskDraft, at,
};
use crate::service::{checkpoint, skills_passed};
use crate::token_opt::{
    apply_slice, clip, context_file, delta_review, diff_stat, is_owned, normalize_owned_path,
    owned_path, prepare_worktree, slice_brief, stat_in, task_owned_path, tree,
};
use crate::types::*;

/// The blueprint this step accepted, with its planner's thread and words.
const ACCEPTED: &str = "accepted-blueprint";
const COVERAGE_TURN: &str = "task-list-coverage";

/// Everything a blueprint step keeps of the plan it is writing. Another plan
/// needs all of it asked again.
pub(super) fn plan_keys() -> impl Iterator<Item = String> {
    ["task-list", "task-list-repair", ACCEPTED, COVERAGE_TURN]
        .into_iter()
        .chain(super::gaps::TURNS)
        .map(str::to_string)
}
pub(crate) const MAX_TASK_FIXES: u32 = 2;
/// How a worker reports a skill check that fails for errors it did not make.
const OLD_ERRORS_RULE: &str = " When a check fails, run the one command that shows its errors on its own from your folder, and return it as command, exactly as you ran it, with passed false: Otto compares it with the commit your task started from, and only errors you added count. Never fix or hide errors that were there before in files that are not yours.";
/// The coverage turn's mark on a check whose test must fail with the change reverted.
pub(super) const REVERT_CHECK: &str = "Revert check: confirm it fails with the change reverted.";
/// The most checks a run holds (the store refuses more).
pub(super) const MAX_CHECKS: usize = 200;
/// How a worker names the commit Otto makes of its change.
pub(crate) const COMMIT_RULE: &str = " Return commit: the subject line for the commit Otto makes of your change, written as this repository writes them. Look at git log --format=%s -20 and at a commit rule it has (commitlint, a hook, AGENTS.md): emoji, type, scope, case and length. One line, about the change itself, with no mention of an AI or of Otto.";
/// The one form of a check's command that Otto takes.
pub(crate) const ONE_COMMAND: &str = "one command whose exit code is the verdict, in the form `cd <folder> && env NAME=value program args` (cd and env only when it needs them; one with export, a pipe, ;, ||, a newline or a second && is refused)";
/// How the blueprint asks for a mockup, and for a real screen.
pub(crate) const MOCKUPS: &str = "MOCKUPS: a mockup lets a person see how the feature will look, how it behaves and what its user goes through. It is there to understand the feature, not a first version of the screen. \
     Plan one self-contained HTML file for each product (a site, a back office), each a task of its own in a folder of its own, so that they are built at the same time. \
     It looks good and belongs to today's product: the description names the screen the feature lives on and how a person gets there, read_first names the few components, design tokens and pictures to borrow from, and when the product is in another repository, that repository. \
     It shows the whole page around the feature with real-looking content, the main path a user can click through and the few states that explain the feature, on desktop and phone. \
     How deep it goes follows the request. Only the backend is built: the behaviour and its user's steps, nothing more. The screen itself is built too: a little deeper, with every state that screen will have, so that it can be built from the mockup. \
     Either way it stays a small task, and leaves out what only the real screen needs: input validation, rare cases, clean code, a pixel-exact copy. No scripts, tests, comparison pictures or documents beside it, unless the person asked for them. \
     Give each mockup one check and no more, an inspect check: opened on desktop and phone, it looks like part of the product, and a newcomer understands the feature, its behaviour and its user's steps from it. A repository that changes only by a mockup gets no build, lint, type or test checks. \
     A task that builds a real screen starts from the current product in the same way, and covers all its states.";
/// How a plan becomes tasks: one builder for each repository, who sees the
/// whole of it and has its tests written before anybody reviews.
const ONE_TASK: &str = "TASKS: Plan one task for each repository, with its tests, including the test of the whole flow. \
     Split a repository only when the parts share no code, table or definition, or when the instructions or the inventory of this run ask for another split; a mockup stays a task of its own.";
/// What a task tells its builder, and what it leaves to the builder.
const TASK_TEXT: &str = "A task says what must be true for the user, which facts are known, and what is risky or still open. It contains no SQL, no code and no classification rules: the builder reads the code and decides those. \
     Answer each point of the plan review, in notes of the task it concerns: what the task does about it, or why nothing. List every rule of the plan and every correction of the plan review that you changed or dropped, with the reason, in notes. \
     Do not tell a task to run the full test suite or a full build: Otto runs them once for each repository; name the focused tests. Link the checks for the full test suite, the build, lint and types to no task.";
/// What a plan is asked before it becomes tasks: each answer is a point the
/// blueprint has to answer.
pub(super) const PLAN_QUESTIONS: &str = "(1) Which behaviour that the request asks for would have no proof when this plan is done? \
     (2) Which rule of the plan gives a wrong result for a case that is repeated, zero, empty, late, reordered or switched off? \
     (3) Where does each value that is stored or shown come from? Name the source of each one, and say where the plan has none or a wrong one.";
/// The answers to a file a task changed outside its list.
pub(crate) const ALLOW_FILES: &str = "Allow the change";
pub(crate) const RETRY_WITHOUT: &str = "Retry the task without it";
/// The most files outside its list a task gets without a person.
const MAX_WIDENED: usize = 10;
const PAUSE_QUESTION: &str = "Review the checklist, then continue";
/// An api check's requests, as the blueprint and the coverage turn write them.
const API_REQUESTS: &str = "requests: for an api check, [{name, method, url on {{base_url}}, headers, body, assertions: [{kind: status|json_path|duration_ms, path, op: eq|ne|contains|lt|gt, value: a literal, never a {{var}}}], extract: [{path, var}]: a saved var fills {{var}} in a later request's url, headers and body only}]";
/// How performance work is checked.
const METRICS: &str = "For performance work, metric checks with the measured baseline, target and a measuring command printing OTTO_METRIC <name>=<number> on its own line per metric. Use one identical command for every metric from the same workload (e.g. search p50, p95 and allocations). It will run once. Keep full builds and cross-task benchmarks on the integrated tree. Prefer targeted commands for each isolated task.";
/// What a check looks like, at every depth: a person approves the list.
const READABLE: &str = "A person reads and approves this list, so keep it short and plain: about 3 to 8 checks for each task's worth of request, each one a person understands from its title and command. \
     Prefer the repository's own test suite and a test the task adds, named by its command, over a long inline script (node -e, python -c, sh -c); a case a test in the suite covers needs no check of its own. \
     No mutation tests: never a check that edits, copies or breaks the code to see tests fail. \
     No check that a file is unchanged or keeps its text, unless the request says so.";
/// How the blueprint covers the change with checks.
const COVERAGE: &str = "Choose the checks that matter most: \
     what the request asks for, one check per requirement or constraint, quoting the requirement in the check's detail; \
     the error or edge case most likely to break in each task (the others belong in the tests the task writes); \
     the existing behaviour most at risk, through the existing tests that cover it; \
     the repository's own build, test suite, lint and types, where it has them; \
     a rule of a selected skill that the change could break; \
     for a user-facing change, the visible check; for an API change, the request-based check; \
     for performance work, the metric and one guardrail for correctness. \
     Keep each check one statement and cheap to run: checks that share a command name the same command verbatim, and it runs once.";
/// A standing check the plan links but cannot change: the preset's, or the
/// Record step's replay checks.
pub(super) fn standing(check: &ThreadFlowCheck) -> bool {
    matches!(check.source.as_str(), "preset" | "record")
}

/// The owner's verification ladder, strongest rung first.
const LADDER: &str = "Walk the verification ladder from the top: write each check on the highest rung the repository supports or can cheaply gain in this change, and set method to that rung. \
     shape: types that make illegal states unrepresentable, deep modules and clear boundaries, codemods that edit the syntax tree, deleting dead code and legacy APIs (usually tasks, not checks). \
     static: type checking, custom lint rules, formatters, architecture, import-boundary and dependency rules, dead-code and unused-export detection. \
     test: integration and end-to-end tests over unit tests, snapshot and golden tests, property-based tests and fuzzing, model-based, differential and contract tests. \
     formal: model checking, proof assistants, SMT solvers, design by contract; only where the repository already uses them or the problem is a protocol or invariant examples cannot cover. \
     runtime: assertions and invariants, deterministic simulation, record and replay, tracing. \
     loop: CI gates, hermetic builds, fast test loops, evals. \
     judgment: rules, skills, prompts and code review, only for what no tool above can decide; say why in why_judgment. \
     A task may add the means of verification (a property test, a lint rule, a contract test) when the change warrants it. Use the verification inventory from the prior phases.";

/// The approved checks fix task `id` must leave passing.
fn must_keep(id: &str, checks: &[ThreadFlowCheck]) -> String {
    let kept: Vec<String> = (checks.iter())
        .filter(|c| {
            !c.task_ids.iter().any(|t| t == id)
                && c.kind != CheckKind::Human
                && matches!(c.status, CheckStatus::Passed | CheckStatus::Pending)
        })
        .map(|c| match &c.command {
            Some(command) => format!("- {}: `{}`", clip(&c.title, 200), clip(command, 600)),
            None => format!("- {}", clip(&c.title, 200)),
        })
        .collect();
    if kept.is_empty() {
        return String::new();
    }
    format!(
        "\nA person approved these checks and they must still pass after your fix. If the fix cannot be made without breaking one, leave that part and say so in your summary; run the ones your change can affect:\n{}",
        clip(&kept.join("\n"), 16_000)
    )
}

impl Stage<'_> {
    pub(super) async fn make_tasks(&self) -> Result<Option<String>> {
        if let Some(value) = self.prior("task-board").await? {
            let summary = value.as_str().map_or_else(
                || {
                    format!(
                        "{} recorded.",
                        count(value.as_u64().unwrap_or_default() as usize, "disjoint task")
                    )
                },
                str::to_string,
            );
            return self.after_planning(summary).await;
        }
        let mut previous = self.prior_summaries().await?;
        let snap = self.service.store.snapshot(&self.run.id).await?;
        let mut since = super::discovery::inventory(&snap).await?;
        since.push_str(&super::plan_change::before_blueprint(&snap.run));
        previous.push_str(&since);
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
        let (repos, path_rule) = self.path_rule();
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
            .filter(|c| standing(c))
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
        let plan = self.plans_too(&snap);
        if let Some(step) = plan {
            // That step's line is for the person, not for the planner.
            previous = previous.replacen(&format!("{}: {ONE_STEP}", snap.steps[step].title), "", 1);
        }
        let quick = self.run.config.depth == FlowDepth::Quick;
        let (description, notes) = if quick {
            (
                "what to do and how to test it",
                "the part of the plan this task implements (decisions, interfaces, pitfalls)",
            )
        } else {
            (
                "what must be true for the user when it is done, and the focused tests that show it",
                "the facts that are known, what is risky or still open, each point of the plan review with its answer, and what of the plan was changed or dropped and why",
            )
        };
        let split = self.split_rule(&snap);
        let rules = self.checklist_rules(plan.is_some(), &skills);
        let gaps = self.gap_rules(&snap).await?;
        let head = format!(
            "PLANNING ONLY — DO NOT edit, create, or delete any files. Write the blueprint for this run: its goal, the tasks for downstream implementer agents, the verification checklist, and the stages the run needs. Return one JSON object: \
             {{summary, goal: one sentence stating the outcome, \
             tasks: [{{title (short, in the imperative: it becomes the commit subject), description ({description}), owned_files: [string], read_first: [files to read before editing], notes: {notes}, checks: [0-based indexes into checklist that this task must make pass], group: the service the task belongs to, or its feature slice when the work is in one service}}], \
             checklist: [{{title: what must be true, detail: how to judge it, kind: command|api|ui|metric|inspect|human, priority: high|medium|low, command: {ONE_COMMAND}, how: the procedure, expect: the expected fields or look, skill: the skill it comes from, metric: {{name, baseline, target, unit, direction: lower|higher}}, {API_REQUESTS}, method: shape|static|test|formal|runtime|loop|judgment, why_judgment: for a judgment check, why no tool can decide it, expected_minutes: how long the command takes, only when something in the repository or the fact sheet tells (it is no limit), expected_why: what tells}}], \
             preset_checks: [{{id, tasks: [0-based task indexes], relevant: bool, reason}}], \
             stages: {{build: {{run: bool, reason}}, task_review: {{run: bool, reason}}, review: {{run: bool, reason}}, lenses: [string]}}}}.\n\
             {path_rule} A file or subtree can be assigned to only one task. Scope prerequisite and shared work to the same owner. When there are several tasks, they run at the same time from the same starting point and each task's own checks are verified on its worktree before it is merged, so no task may depend on another task's work: a check that needs several tasks' work is listed in the checks of every one of them (it is then verified after they are merged). Only set tasks to [] if there is genuinely no work to implement.\n\
             {split}{MOCKUPS}\n\
             {rules}\n\
             {preset_rule}{moonshot}{gaps}Stages: build is false when nothing needs changing; task_review is true when the tasks are risky enough to deserve a review each; review is false only for trivial changes. Give a one-line reason for each stage you drop. lenses lists the review lenses that apply to this change, chosen from: {}.",
            self.run.config.review_lenses.join(", "),
        );
        let found = format!(
            "\nVerified findings: {}",
            clip(&json!(findings).to_string(), 10000)
        );
        // Where the plan was made nothing of it is told again, only what came
        // after it: its review, new facts and what was asked for since.
        let mut onward = self.onward(&snap).await?;
        if let Some(on) = &mut onward {
            let later = self.summaries_but(on.said.as_ref()).await?;
            on.prompt = format!(
                "Go on from your plan, above in this conversation: what you read for it still counts, read again only what you are not sure of. What follows was said after it, and counts where it differs.\n{head}\n{later}{since}{found}{}",
                on.prompt
            );
        }
        let base_prompt = format!("{head}\n{previous}{found}");
        let mut accepted = None;
        let mut planned = String::new();
        // What was rejected, with why; its tasks, when only the checklist was
        // wrong: the fallback if the repair returns invalid ones.
        let mut rejected: Option<(Blueprint, String, bool)> = None;
        let mut session = None;
        // Everything asked about an accepted plan belongs to that plan: a
        // stopped run goes on with it instead of asking for another.
        if let Some(saved) = self.kept(ACCEPTED).await? {
            (accepted, session, planned) = serde_json::from_value(saved)?;
        }
        let first = accepted.is_none();
        let valid = |tasks| valid_drafts(tasks, allow_empty_paths, allow_external_paths, &repos);
        for call_key in ["task-list", "task-list-repair"]
            .into_iter()
            .filter(|_| first)
        {
            let prompt = match &rejected {
                None => base_prompt.clone(),
                Some((draft, problems, _)) => {
                    let why = format!(
                        "your blueprint for this run was checked and parts of it were rejected: {problems}. Only when nothing of it can stay, return replace_all: true with the complete new tasks and checklist"
                    );
                    self.repair_prompt(draft, &why).await?
                }
            };
            let call = Call::new(AgentRole::Planner, call_key, &prompt)
                .continue_thread(session)
                .onward(onward.as_ref().filter(|_| rejected.is_none()));
            let Some(receipt) = self.call(call).await? else {
                return Ok(None);
            };
            session = receipt.session;
            if planned.trim().is_empty() {
                planned.clone_from(&receipt.report.summary);
            }
            let last = rejected.is_some();
            let mut draft = Blueprint::of(receipt.report);
            if let Some((old, ..)) = &rejected {
                let usable = |plan: &mut Blueprint| {
                    plan.tasks.iter_mut().for_each(|t| self.homed(t));
                    valid(plan.tasks.clone()).is_ok()
                        && self.checklist_problem(&plan.checklist).is_none()
                };
                draft = old.clone().corrected(draft, usable)?;
            }
            for task in &mut draft.tasks {
                self.homed(task);
            }
            let problem = self.checklist_problem(&draft.checklist);
            let tasks = draft.tasks.clone();
            match valid(tasks) {
                Ok(tasks) if problem.is_none() || last => {
                    accepted = Some(Blueprint { tasks, ..draft });
                    break;
                }
                outcome => {
                    // Never leave a rejected blueprint cached in checkpoints so
                    // a retry or Continue runs fresh instead of replaying it.
                    self.mark(call_key, serde_json::Value::Null).await?;
                    if last {
                        let kept = rejected.take().filter(|(_, _, bad_tasks)| !bad_tasks);
                        match (kept, outcome) {
                            (None, Err(error)) => return Err(error),
                            (kept, _) => accepted = kept.map(|(first, ..)| first),
                        }
                        break;
                    }
                    let mut problems = Vec::new();
                    match outcome {
                        Ok(tasks) => draft.tasks = tasks,
                        Err(error) => problems.push(error.public_message()),
                    }
                    let bad_tasks = !problems.is_empty();
                    problems.extend(problem);
                    rejected = Some((draft, problems.join("; "), bad_tasks));
                }
            }
        }
        if first && accepted.is_some() {
            self.mark(ACCEPTED, json!((&accepted, &session, &planned)))
                .await?;
        }
        let closed = self.close_gaps(accepted.unwrap_or_default(), session, &snap, valid);
        let Some((accepted, mut gaps)) = Box::pin(closed).await? else {
            return Ok(None);
        };
        let Blueprint {
            tasks,
            checklist,
            goal,
            stages,
            preset_checks: preset_links,
            ..
        } = accepted;
        let stages = stages.unwrap_or_default();
        self.need_target(&checklist).await?;
        let Some((checklist, extra_links)) = self.coverage(&tasks, checklist, &preset_rule).await?
        else {
            return Ok(None);
        };
        // Every check with its tasks: the blueprint's links, then the
        // coverage turn's. A link to a check that does not exist is dropped.
        let mut linked: Vec<LinkedCheck> = (checklist.into_iter())
            .map(|draft| LinkedCheck {
                draft,
                tasks: Vec::new(),
            })
            .collect();
        let own = (tasks.iter().enumerate()).flat_map(|(task, planned)| {
            let index = |i: &String| i.trim().parse::<usize>().ok();
            (planned.checks.iter().filter_map(index)).map(move |check| (check, task))
        });
        let extra = (extra_links.iter().enumerate())
            .flat_map(|(check, tasks)| tasks.iter().map(move |task| (check, *task)));
        for (check, task) in own.chain(extra) {
            if let Some(check) = linked.get_mut(check).filter(|c| !c.tasks.contains(&task)) {
                check.tasks.push(task);
            }
        }
        // Before the gate: what the person approves is what runs.
        let (linked, fitted) = self.fit_checks(linked, tasks.len());
        let look = self.second_look(&gaps.asks).await?;
        let summary = self
            .service
            .store
            .change(&self.run.id, |s, out| {
                if !self.live(s) {
                    return Ok(None);
                }
                let now = Utc::now();
                let task_count = tasks.len();
                let mut ids = Vec::new();
                for planned in tasks {
                    let mut task = self.task(s.tasks.len() + 1, planned.task);
                    task.context = task_context(&planned.read_first, &planned.notes);
                    task.bet = planned.bet.as_ref().map(super::moonshot::bet_draft);
                    // Over several repositories a task's group is its repository.
                    if !self.repo.multi() && !planned.group.trim().is_empty() {
                        task.group = planned.group.trim().to_string();
                    }
                    ids.push(task.id.clone());
                    s.tasks.push(task);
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
                        && c.source == "record"
                        && c.kind == CheckKind::Command
                        && c.task_ids.is_empty()
                }) {
                    check.task_ids.clone_from(&ids);
                }
                let (mut added, mut refused, mut dropped) = (0, 0, 0);
                for LinkedCheck { draft, tasks } in linked {
                    if draft.title.trim().is_empty() {
                        continue;
                    }
                    let task_ids = tasks.iter().filter_map(|t| ids.get(*t).cloned()).collect();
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
                let _ = write!(
                    summary,
                    "{} and {} recorded.",
                    count(task_count, "task"),
                    count(added, "check")
                );
                if let Some(goal) = goal.filter(|g| !g.trim().is_empty()) {
                    let trimmed = goal.trim();
                    let _ = write!(summary, "\nGoal: {trimmed}");
                    s.run.goal = Some(trimmed.to_string());
                }
                if let Some(step) = plan {
                    s.steps[step].output_summary =
                        Some(format!("{ONE_STEP}\n\n{}", planned.trim()).trim().to_string());
                }
                summary.push_str(&fitted);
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
                    // A change of the plan may bring these back.
                    let ids: Vec<_> = (s.steps.iter())
                        .filter(|row| row.status == StepStatus::Skipped && row.finished_at == Some(now))
                        .map(|row| &row.id)
                        .collect();
                    checkpoint(out, super::plan_change::DROPPED, ids);
                    summary.push_str("\nNot needed: ");
                    for (i, d) in dropped.iter().enumerate() {
                        if i > 0 {
                            summary.push_str("; ");
                        }
                        summary.push_str(d);
                    }
                }
                let added = super::repos::named(&s.run);
                if !added.is_empty() {
                    let _ = write!(summary, "\nAlso works in: {added}.");
                }
                summary.push_str(&gaps.settle(look.as_ref(), s, out));
                checkpoint(out, "task-review", stages.task_review.run == Some(true));
                checkpoint(out, &self.key("task-board"), &summary);
                if s.run.config.pause_after_planning {
                    // What was merged or left out is read before approving.
                    if let Some(step) = s.steps.iter_mut().find(|row| row.id == self.step.id) {
                        step.output_summary = Some(summary.clone());
                    }
                    let question = self.question(
                        None,
                        QuestionDraft {
                            question: PAUSE_QUESTION.into(),
                            context: {
                                let mut context = String::from("Pause after planning is on. Check the goal, tasks and checklist; edit, add or mark checks not relevant, then answer to continue.");
                                if !added.is_empty() {
                                    let _ = write!(context, "\nBesides the repository you picked, the plan changes: {added}.");
                                }
                                context
                            },
                            options: vec!["Continue".into()],
                        },
                    );
                    s.questions.push(question);
                    wait_for_human(s, &self.step.id, None);
                }
                Ok(Some(summary))
            })
            .await?;
        drop(look);
        let Some(summary) = summary else {
            return Ok(None);
        };
        if self.run.config.pause_after_planning {
            self.notify_waiting(&[PAUSE_QUESTION]).await;
        }
        self.after_planning(summary).await
    }

    /// How the blueprint divides the work and what each task's text says.
    fn split_rule(&self, snap: &FlowRunSnapshot) -> String {
        let quick = self.run.config.depth == FlowDepth::Quick;
        if quick {
            String::new()
        } else {
            // The tasks of a moonshot are bets, each measured by itself.
            let one = if self.run.config.keep_only_measured_wins {
                "TASKS:"
            } else {
                ONE_TASK
            };
            let reviewed = (snap.steps.iter().zip(&self.run.config.steps)).any(|(step, spec)| {
                step.step_order < self.step.step_order
                    && spec.enabled
                    && spec.kind == StepKind::PlanReview
            });
            let questions = if reviewed {
                String::new()
            } else {
                format!(
                    " Nobody reviewed the plan, so answer these yourself, in notes: {PLAN_QUESTIONS}"
                )
            };
            format!("{one} {TASK_TEXT}{questions}\n")
        }
    }

    /// What the blueprint's checklist holds; `plans_too` when it is the plan
    /// as well.
    fn checklist_rules(&self, plans_too: bool, skills: &str) -> String {
        let quick = self.run.config.depth == FlowDepth::Quick;
        let limit = self.check_limit();
        if quick {
            let first = if plans_too {
                "The plan is yours to write too: read the code the request touches and its callers, and find the repository's own test, build and lint commands (never assume them). summary is the plan a person approves: the approach, the files that change and any risk, in at most 12 short lines of Markdown, with nothing the tasks or checks already say."
            } else {
                "summary: one or two sentences."
            };
            let measured = match crate::presets::category(&self.run.preset_id) {
                PresetCategory::Performance => METRICS,
                _ if self.run.config.capture_before_after => METRICS,
                _ => "",
            };
            format!(
                "QUICK: this is a small change. Be brief and say each thing once. {first} Use one task unless parts are truly independent; its description is what to do, in a few sentences.\n\
                 Checklist: one check for each thing the request asks for, the edge or error case most likely to break, one for existing behaviour that must stay as it is, and the full test suite. Usually 3 to 7 in all; do not split one behaviour over several. Leave out every field that adds nothing to the title, and leave method and why_judgment out. {READABLE}\n\
                 {limit}\n\
                 Each check must fail if the work were broken. Selected skills ({skills}): one check for each rule that applies, with skill set to its name. {measured} A change to a web page or an API gets one ui or api check of it (an api check's requests go to {{{{base_url}}}}, each with an assertion); a command-line tool's output is a command check, never a terminal capture."
            )
        } else {
            format!(
                "Write the checklist (at most 200 checks) from these sources:\n\
             1. The acceptance criteria in the request.\n\
             2. Proper behaviour in general: the repository builds and its existing tests and linters pass. Find the commands in the repository (manifests, AGENTS.md, scripts); never assume them.\n\
             Check required tool versions against the baseline inventory. Fresh workers do not inherit shell exports. When a non-default interpreter is required, put the observed absolute executable or environment prefix directly in the command. Never invent a path or alter the test selection. Use a repository-provided heavy.sh for shared builds only when appropriate, never for all work.\n\
             3. Each selected skill ({skills}): what that skill says a correct result must satisfy. Set skill to its name.\n\
             4. When the change has a graphical or web surface or an API, at least one visible check (a command-line tool has none: its output is a command check, never a terminal capture): ui, with what to capture and, in how, which page and state to show, what the repository can run to capture it (Playwright, its end-to-end harness, or whatever drives that surface) and, for a web page, how to save a self-contained HTML snapshot of it (the page's DOM in that state with inline CSS and images as data URIs), or human with the steps to look when nothing can capture it; or api, preferably as requests on {{{{base_url}}}}, each with at least one assertion such as its status (a request without one is refused; the daemon runs them through its API client) and, in how, how to start the service locally on a given port; else a command that sends the request and exits non-zero when a field is wrong.\n\
             5. {METRICS}\n\
             {limit}\n\
             Kinds: command (a command exits 0), api (a request returns the stated fields), ui (a behaviour shown by captured images or an HTML snapshot), metric (a measured number meets a target), inspect (an independent agent confirms it by reading the code and cites file and line), human (only the person can judge). Priority says how much a failing check is worth fixing; every check is still verified.\n\
             Apply one test to every check: would this check fail if the work were broken? Rewrite or drop any check that would not.\n\
             {COVERAGE}\n{READABLE}\n{LADDER}"
            )
        }
    }

    /// The repositories the blueprint's tasks may work in, when the folder holds
    /// them side by side, and what it is told about a task's paths.
    pub(super) fn path_rule(&self) -> (Vec<String>, String) {
        let path_rule = if self.run.config.read_only {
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
                "{path_rule} {} Each task works in exactly one: set repo on the task to its folder, and every owned file lies under it (e.g. '{}/src'). Files in this folder outside them are read-only. Name the checks that span services; they run with every repository side by side.",
                match repos.as_slice() {
                    [only] => format!(
                        "This folder holds the run's repository in a folder of its own: {only}."
                    ),
                    _ => format!(
                        "This folder holds several repositories side by side: {}.",
                        repos.join(", ")
                    ),
                },
                repos[0]
            )
        };
        (repos, path_rule)
    }

    /// A task planned for the run's only repository, by the paths it has in the
    /// flow folder.
    pub(super) fn homed(&self, planned: &mut PlannedTask) {
        let Some(home) = self.repo.home() else {
            return;
        };
        planned.repo = home.to_string();
        for file in &mut planned.task.owned_files {
            let path = normalize_owned_path(file);
            if !is_owned(&path, &[home.to_string()]) {
                *file = match path.as_str() {
                    "." | "" => home.to_string(),
                    path => format!("{home}/{path}"),
                };
            }
        }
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
    pub(super) fn check(
        &self,
        draft: CheckDraft,
        task_ids: Vec<Id>,
        seq: usize,
    ) -> Option<ThreadFlowCheck> {
        let word = |s: &str| json!(s.trim().to_ascii_lowercase());
        let kind = serde_json::from_value(word(&draft.kind)).unwrap_or(CheckKind::Inspect);
        let priority =
            serde_json::from_value(word(&draft.priority)).unwrap_or(CheckPriority::Medium);
        let metric = draft
            .metric
            .and_then(|m| serde_json::from_value::<CheckMetric>(m).ok());
        let command = (draft.command.filter(|c| !c.trim().is_empty())).map(|c| self.repo.homed(c));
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
        // An estimate without a reason is a guess: the time stays unknown.
        let expected = (draft.expected_minutes.as_ref())
            .and_then(|m| m.as_f64().or_else(|| m.as_str()?.trim().parse().ok()))
            .filter(|m| (0.0..=100_000.0).contains(m) && !draft.expected_why.trim().is_empty())
            .map(|m| (m * 60.0).ceil().max(1.0) as u64);
        let now = Utc::now();
        Some(ThreadFlowCheck {
            id: new_id(),
            run_id: self.run.id.clone(),
            seq,
            title: plain_title(&draft.title),
            detail,
            kind,
            method,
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
            expected_secs: expected,
            expected_why: expected.map(|_| clip(draft.expected_why.trim(), 300).to_string()),
            created_at: now,
            updated_at: now,
        })
        // Requests that do not hold together are not a plan to verify.
        .filter(|c| crate::service::check_fields(c, true).is_ok())
    }

    /// A Moonshot explores toward a metric check. Without one the plan goes,
    /// with everything asked about it, so a Resume or Retry asks for another.
    async fn need_target(&self, checklist: &[CheckDraft]) -> Result<()> {
        let metric = |c: &CheckDraft| {
            self.check(c.clone(), Vec::new(), 0)
                .is_some_and(|c| c.kind == CheckKind::Metric)
        };
        if !self.run.config.explore_on_miss || checklist.iter().any(metric) {
            return Ok(());
        }
        for key in plan_keys() {
            self.mark(&key, Value::Null).await?;
        }
        Err(Error::Invalid(
            "the plan has no metric check with a measuring command and a numeric target, so there is nothing to explore toward".into(),
        ))
    }

    /// The plan reviewer's assignment, else the planner's.
    pub(super) fn plan_reviewer(&self) -> FlowRoleAssignment {
        let roles = &self.run.config.roles;
        if roles.plan_reviewer == FlowRoleAssignment::default() {
            roles.planner.clone()
        } else {
            roles.plan_reviewer.clone()
        }
    }

    /// One coverage turn on the accepted blueprint, by the plan reviewer's
    /// assignment (else the planner's): missing checks are added, unfalsifiable
    /// ones replaced, and checks a revert would not fail are flagged in `how`.
    /// Returns the checklist and, per check, the task indexes the turn linked.
    /// Only Deep pays for it: else its receipt is a skip (`skip_coverage`).
    async fn coverage(
        &self,
        tasks: &[PlannedTask],
        mut checklist: Vec<CheckDraft>,
        presets: &str,
    ) -> Result<Option<(Vec<CheckDraft>, Vec<Vec<usize>>)>> {
        self.skip_coverage().await?;
        let assignment = self.plan_reviewer();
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
             Add a check only where something the request asks for has none: a list that already covers it stays as it is. Replace a check that would still pass if the work were broken, and a judgment check a tool could decide, with one that fails. Return an empty checklist when nothing is missing; never repeat a check that is there.\n\
             {COVERAGE}\n{READABLE}\n{limit}\n{LADDER}\n{presets}Tasks: {rows}\nChecklist: {checks}",
            limit = self.check_limit(),
        );
        let call =
            Call::new(AgentRole::PlanReviewer, COVERAGE_TURN, &prompt).assignment(assignment);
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
    pub(super) fn checklist_problem(&self, checklist: &[CheckDraft]) -> Option<String> {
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
                    command: None,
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
            title: plain_title(&draft.title),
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
        // Without a per-task review step, the blueprint can ask for one.
        let reviewed = reviews_later
            || self
                .service
                .store
                .checkpoint(&self.run.id, "task-review")
                .await?
                == Some(json!(true));
        // Fixes of a review that Build itself drives go on there.
        let early = match self.reviews_early(&snap) {
            true => self.early_fixes().await?,
            false => Vec::new(),
        };
        // Moonshot: the harness and other plain tasks first, then the bets.
        let (bets, tasks): (Vec<_>, Vec<_>) = snap
            .tasks
            .into_iter()
            .filter(|t| {
                matches!(
                    t.status,
                    TaskStatus::Pending | TaskStatus::InProgress | TaskStatus::NeedsFixes
                ) || (reviewed && under_review(t))
            })
            .filter(|t| !early.contains(&t.id))
            .partition(|t| t.bet.is_some() && self.measures_bets());
        // Planned together, tasks share no file and all may run at once; one a
        // plan change added after another in the same files waits for it.
        let mut after = HashMap::new();
        for task in tasks.iter().filter(|t| under_review(t)) {
            let key = format!("{}{}", super::plan_change::AFTER, task.id);
            if let Some(ids) = self.service.store.checkpoint(&self.run.id, &key).await? {
                after.insert(task.id.clone(), serde_json::from_value(ids)?);
            }
        }
        let build = async {
            for wave in super::plan_change::waves(tasks, &after) {
                if !self.task_batch(wave, false, reviewed).await? {
                    return Ok(false);
                }
            }
            Ok(true)
        };
        if !otto_core::heap(|| self.beside_reviews(build)).await? {
            return Ok(None);
        }
        if reviewed {
            self.all_settled().await?;
        }
        if !bets.is_empty() && !otto_core::heap(|| self.run_bets(bets)).await? {
            return Ok(None);
        }
        Ok(Some("Implementation tasks settled.".into()))
    }

    pub(super) async fn review_tasks(&self) -> Result<Option<String>> {
        let snap = self.service.store.snapshot(&self.run.id).await?;
        let tasks = snap
            .tasks
            .into_iter()
            // A measured bet is kept or not by its number.
            .filter(|t| t.bet.is_none() || !self.measures_bets())
            .filter(|t| {
                matches!(
                    t.status,
                    TaskStatus::ReadyForReview | TaskStatus::InReview | TaskStatus::NeedsFixes
                ) || under_review(t)
                    || (t.status == TaskStatus::Pending && t.assigned_session_id.is_some())
            })
            .collect();
        if !self.task_batch(tasks, true, false).await? {
            return Ok(None);
        }
        self.all_settled().await?;
        Ok(Some("Per-task reviews settled.".into()))
    }

    /// The other tasks went on; one whose fixes ran out ends the step now.
    async fn all_settled(&self) -> Result<()> {
        let snap = self.service.store.snapshot(&self.run.id).await?;
        let stuck: Vec<String> = (snap.tasks.iter())
            .filter(|t| t.status == TaskStatus::NeedsFixes && t.bet.is_none())
            .map(|t| t.seq.to_string())
            .collect();
        match stuck.as_slice() {
            [] => Ok(()),
            [one] => Err(Error::Conflict(format!(
                "task {one} still needs fixes after {MAX_TASK_FIXES} attempts"
            ))),
            many => Err(Error::Conflict(format!(
                "tasks {} still need fixes after {MAX_TASK_FIXES} attempts each",
                many.join(", ")
            ))),
        }
    }

    /// `task` has no fix attempt left: say so at once, and let the lead
    /// change the plan. Without that the other tasks go on and the step ends
    /// with it. `false` while the lead decides.
    async fn out_of_fixes(&self, id: &Id) -> Result<bool> {
        let (task, asked) = (self.service.store)
            .change(&self.run.id, |snap, _| {
                let task = (snap.tasks.iter().find(|t| &t.id == id).cloned())
                    .ok_or_else(|| Error::NotFound("flow task".into()))?;
                let asked = self.live(snap)
                    && super::plan_change::ask_about(&mut snap.run, &self.spec.title, &task);
                Ok((task, asked))
            })
            .await?;
        let told = format!("stuck-{id}-{}-{asked}", task.fix_attempts);
        if self.prior(&told).await?.is_none() {
            self.mark(&told, json!(true)).await?;
            let next = if asked {
                "The lead decides how it goes on; running tasks are not interrupted."
            } else {
                "The other tasks go on; the run then stops for you."
            };
            let note = format!(
                "⚠ Task {} ({}) still needs fixes after {MAX_TASK_FIXES} attempts. {next}\nLast review: {}",
                task.seq,
                clip(&task.title, 120),
                clip(task.review_notes.as_deref().unwrap_or_default(), 1_000)
            );
            self.service.notify_root(self.run, &note).await;
        }
        Ok(!asked)
    }

    /// Work `tasks` off, as many at once as the limits let. `review`: they are
    /// built already. `reviewed`: each one is reviewed, and fixed, as soon as
    /// it is integrated, in the slot that built it: the others build on, and
    /// share no file with it. The only task of a repository the lenses read
    /// right after it has no review of its own.
    pub(super) async fn task_batch(
        &self,
        tasks: Vec<ThreadFlowTask>,
        review: bool,
        reviewed: bool,
    ) -> Result<bool> {
        let worktrees = if !self.repo.repos.is_empty() {
            self.run.config.max_worktrees
        } else {
            1
        };
        if tasks.is_empty() {
            return Ok(true);
        }
        for repo in self.repo.repos.values() {
            repo.check_branch().await?;
        }
        let concurrent = self.linked_parallel_agents().await.min(worktrees.max(1));
        let ended = &tokio::sync::Notify::new();
        let build = |task: ThreadFlowTask| async move {
            if review || (reviewed && under_review(&task)) {
                return otto_core::heap(|| self.review_task(&task.id)).await;
            }
            let reviewed = reviewed && !self.read_as_a_whole(&task).await?;
            if !otto_core::heap(|| self.run_task(&task.id, false, reviewed)).await? {
                return Ok(false);
            }
            if !reviewed {
                return Ok(true);
            }
            let snap = self.service.store.snapshot(&self.run.id).await?;
            let row = snap.tasks.iter().find(|t| t.id == task.id);
            if row.is_none_or(|t| t.status != TaskStatus::ReadyForReview) {
                return Ok(true);
            }
            otto_core::heap(|| self.review_task(&task.id)).await
        };
        let pending = tasks.into_iter().map(|task| async move {
            let out = build(task).await;
            ended.notify_one();
            out
        });
        otto_core::heap(|| {
            self.beside_build(
                ended,
                super::scheduling::run_while(pending, concurrent, || self.goes_on()),
            )
        })
        .await
    }

    pub(super) async fn run_task(&self, id: &Id, fix: bool, review_later: bool) -> Result<bool> {
        if !fix {
            self.until_decided(id).await?;
        }
        // Claim the task only while the run is running, so siblings never
        // show as in progress behind a pause or an open question.
        let started = self
            .service
            .store
            .change(&self.run.id, |snap, _| {
                if !self.live(snap) || snap.run.status != RunStatus::Running {
                    return Ok(None);
                }
                // The lead first decides what the plan becomes.
                if !fix && self.held(snap, id) {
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
        let Checkout {
            path: worktree,
            cwd,
            baseline,
            kept,
        } = self.checkout(&task, &key).await?;
        // The task's repository worktree inside its checkout.
        let worker = worktree.as_deref().map(|path| at(path, rel));
        let mut prompt = slice_brief(self.run, &task, &flow_checks);
        if let Some(notes) = &task.review_notes {
            use std::fmt::Write as _;
            let _ = write!(prompt, "\nReview changes requested: {}", clip(notes, 4000));
        }
        if fix {
            prompt.push_str(&super::plan_change::said_about(self.run, id));
            prompt.push_str(&must_keep(id, &flow_checks));
        }
        if let Some(base) = baseline.as_deref().filter(|_| kept) {
            use std::fmt::Write as _;
            let _ = write!(
                prompt,
                "\nAn earlier attempt at this was stopped. Its uncommitted edits are still in your folder (git diff {base}, git status): read them first, keep what is right and go on from there."
            );
        }
        prompt.push_str("\nReturn skill_checks including concrete evidence for every required skill and its evaluation (if enabled). Use only the listed ownership.");
        prompt.push_str(COMMIT_RULE);
        if !task.required_skills.is_empty() {
            prompt.push_str(OLD_ERRORS_RULE);
        }
        let role = if fix {
            AgentRole::Fixer
        } else {
            AgentRole::Implementer
        };
        let mut work = Call::new(role, &key, &prompt)
            .task(id, cwd.as_deref())
            .write()
            .collect();
        let handoff = if fix {
            // The first try at a review's findings takes up the work of the
            // task that wrote the code, a later one its own.
            let wrote = match task.fix_attempts {
                0 => self.builder_of(id).await?,
                _ => None,
            };
            let builder = (latest_of(&self.service.store.snapshot(&self.run.id).await?, wrote))
                .unwrap_or_else(|| (id.clone(), task.fix_attempts.saturating_sub(1)));
            let attempt = format!("task-{}-{}", builder.0, builder.1);
            self.handed_over(&attempt, rel).await?
        } else {
            String::new()
        };
        if fix {
            work = work.takes_up(&handoff);
        }
        let built = otto_core::heap(|| self.call(work)).await;
        if !matches!(built, Ok(Some(_)))
            && let (Some(worker), Some(base)) = (worker.as_deref(), baseline.as_deref())
        {
            self.save_edits(&key, worker, base).await;
        }
        let Some(receipt) = built? else {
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
        // Errors from before the task are Verify's, not this worker's.
        let on_base = (worktree.as_deref().zip(cwd.as_deref())).zip(baseline.as_deref());
        let mut old = Vec::new();
        let mut added = String::new();
        if let Some((folders, base)) = on_base
            && !skills_passed(&checks, enforce)
        {
            let seen = &receipt.commands;
            let compared = self.old_skill_errors(&mut checks, seen, &key, folders, base);
            let Some(errors) = Box::pin(compared).await? else {
                return Ok(false);
            };
            old.extend(errors.old);
            added = errors.added;
        }
        if !skills_passed(&checks, enforce) {
            // One repair turn in the same thread, which still holds the work.
            let repair = format!(
                "{}\nSKILL CHECK CORRECTION: required skill evidence is missing or failed. Run the checks now and return skill_checks with one entry per skill (kind \"skill\"{}) for: {}. Each needs passed and a concrete detail.{OLD_ERRORS_RULE}{added}",
                slice_brief(self.run, &task, &flow_checks),
                if enforce { " and kind \"eval\"" } else { "" },
                json!(task.required_skills),
            );
            let Some(fixed) = self
                .call(
                    Call::new(role, &repair_key, &repair)
                        .task(id, cwd.as_deref())
                        .write()
                        .collect()
                        .continue_thread(receipt.session.clone()),
                )
                .await?
            else {
                return Ok(false);
            };
            merge_checks(&mut checks, fixed.report.skill_checks);
            if let Some((folders, base)) = on_base
                && !skills_passed(&checks, enforce)
            {
                // Its first turn may have run the command, too.
                let seen = [receipt.commands.as_slice(), &fixed.commands].concat();
                let compared = self.old_skill_errors(&mut checks, &seen, &key, folders, base);
                let Some(errors) = Box::pin(compared).await? else {
                    return Ok(false);
                };
                old.extend(errors.old);
            }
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
        if !old.is_empty() {
            (self.service.store)
                .change(&self.run.id, |snap, _| {
                    if self.live(snap) {
                        self.check_old_errors(snap, &old);
                    }
                    Ok(())
                })
                .await?;
        }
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
                row.skill_checks = checks.skill_checks;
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
        let own_checks = !fix && {
            let snap = self.service.store.snapshot(&self.run.id).await?;
            !self.verify_checks_it(&snap)
        };
        let mut unmet = String::new();
        let review_later = if !own_checks {
            review_later
        } else {
            let verified = otto_core::heap(|| {
                self.task_checks(
                    &task,
                    &key,
                    role,
                    worktree.as_deref(),
                    baseline.as_deref(),
                    receipt.session.clone(),
                )
            });
            match verified.await? {
                None => return Ok(false),
                Some(true) => review_later,
                Some(false) => {
                    unmet = self.unmet(id).await?;
                    false
                }
            }
        };
        let mut allowed = Vec::new();
        if let (Some(worker), Some(base)) = (worker.as_deref(), baseline.as_deref())
            && self.prior(&format!("{key}-integrated")).await?.is_none()
        {
            match self.outside_files(&task, &key, rel, worker, base).await? {
                Outside::Stopped => return Ok(false),
                Outside::Allowed(files) => allowed = files,
                Outside::Retry(files) => {
                    self.discard(&key, worktree.as_deref()).await?;
                    let note = format!(
                        "An earlier attempt changed {}, which this task may not change; the person asked for another attempt without it. Keep every edit inside your owned_files.",
                        clip(&files.join(", "), 1000)
                    );
                    self.edit_task(id, |row| row.review_notes = Some(note))
                        .await?;
                    return otto_core::heap(|| self.run_task(id, fix, review_later)).await;
                }
            }
        }
        let _integrate = match repo {
            Some((_, repo)) => Some(self.service.integrate(&repo.root).await),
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
        if let (Some((_, repo)), Some(path), Some(worker), Some(base)) = (
            repo,
            worktree.as_deref(),
            worker.as_deref(),
            baseline.as_deref(),
        ) {
            let root = repo.root.as_str();
            // A private index and atomic git apply preserve the user's existing
            // staging area. Apply while holding the checkout's integration lock
            // so disjoint workers cannot race Git's worktree validation.
            if self.prior(&format!("{key}-integrated")).await?.is_none() {
                repo.check_branch().await?;
                let mut paths = self.repo_paths(rel, &task.owned_files);
                paths.extend(allowed.iter().cloned());
                let integrated = match apply_slice(Path::new(root), worker, base, &paths).await {
                    Ok(integrated) => integrated,
                    // The run's branch moved on in this task's files since it
                    // started (a sibling or a fix wrote them): merge three-way,
                    // and park with the conflicting files when that fails.
                    Err(err)
                        if repo.branch.is_some()
                            && err.public_message().contains("since dispatch") =>
                    {
                        match self.merge_moved(&task, &key, root, worker, base).await? {
                            Some(integrated) => integrated,
                            None => return Ok(false),
                        }
                    }
                    Err(err) => {
                        // Settled above; a file written since then ends here.
                        // Only that throws the attempt away: finished work is
                        // kept for a conflict in the person's checkout, so
                        // Continue can integrate it.
                        if err.public_message().contains("outside the task's files") {
                            self.discard(&key, Some(path)).await?;
                        }
                        return Err(err);
                    }
                };
                self.integrated(&key, rel, base, integrated).await?;
            }
        }
        self.edit_task(id, |row| {
            row.skill_checks = checks.skill_checks;
            row.status = if review_later {
                TaskStatus::ReadyForReview
            } else {
                TaskStatus::Done
            };
            let mut notes = format!("{unmet}{}", receipt.report.summary);
            if !allowed.is_empty() {
                use std::fmt::Write as _;
                let _ = write!(
                    notes,
                    "\n\nAlso changed, outside the task's planned files: {}",
                    clip(&allowed.join(", "), 1000)
                );
            }
            row.review_notes = Some(notes);
        })
        .await?;
        if let Some(path) = worktree.as_deref() {
            self.remove_workspace(path).await;
        }
        Ok(true)
    }

    /// Says which of task `id`'s own checks its worker could not get to pass:
    /// it is merged as it stands, and nobody may take it for finished work.
    async fn unmet(&self, id: &Id) -> Result<String> {
        let snap = self.service.store.snapshot(&self.run.id).await?;
        let failed: Vec<&str> = (snap.checks.iter())
            .filter(|c| c.status == CheckStatus::Failed && c.task_ids == std::slice::from_ref(id))
            .map(|c| c.title.as_str())
            .collect();
        if failed.is_empty() {
            return Ok(String::new());
        }
        Ok(format!(
            "Its own checks still failed when it was merged: {}. Verify runs them again.\n\n",
            clip(&failed.join("; "), 1000)
        ))
    }

    /// Forget attempt `key`: the next one starts from the branch with a fresh
    /// worktree, agent and checks.
    async fn discard(&self, key: &str, worktree: Option<&Path>) -> Result<()> {
        let generation = self.prior(&format!("{key}-generation")).await?;
        let generation = generation.and_then(|v| v.as_u64()).unwrap_or(0);
        self.mark(&format!("{key}-generation"), json!(generation + 1))
            .await?;
        for job in [
            key.to_string(),
            format!("{key}-skills"),
            format!("{key}-checkout-ready"),
            format!("{key}-saved"),
            format!("{key}-outside"),
        ] {
            self.mark(&job, Value::Null).await?;
        }
        if let Some(path) = worktree {
            self.remove_workspace(path).await;
        }
        Ok(())
    }

    /// The files attempt `key` changed outside the task's list. A few that
    /// nobody else owns (a test or a lock file beside a listed one) become the
    /// task's: they are reviewed and verified like the rest. A deletion, a
    /// hidden file (CI, hooks, agent settings), another task's file or a long
    /// list waits for the person.
    async fn outside_files(
        &self,
        task: &ThreadFlowTask,
        key: &str,
        rel: &str,
        worker: &Path,
        base: &str,
    ) -> Result<Outside> {
        let end = tree(worker).await?;
        let changed = async |filter: &str| {
            let args = [
                "diff",
                "--name-only",
                "-z",
                "--no-renames",
                filter,
                base,
                &end,
                "--",
            ];
            let out = crate::token_opt::git(worker, &args).await?;
            let out = String::from_utf8_lossy(&out).into_owned();
            Ok::<Vec<String>, Error>(out.split_terminator('\0').map(str::to_string).collect())
        };
        let owned = self.repo_paths(rel, &task.owned_files);
        let mut files = changed("--diff-filter=ACDMTUXB").await?;
        files.retain(|f| !is_owned(f, &owned));
        if files.is_empty() {
            return Ok(Outside::Allowed(files));
        }
        let deleted = changed("--diff-filter=D").await?;
        let snap = self.service.store.snapshot(&self.run.id).await?;
        // A fix that owns the whole repository claims no single file.
        let whole = |t: &ThreadFlowTask| t.owned_files.iter().any(|f| f == "." || f == rel);
        let others: Vec<(usize, Vec<String>)> = (snap.tasks.iter())
            .filter(|t| t.id != task.id && t.status != TaskStatus::Skipped && !whole(t))
            .map(|t| (t.seq, self.repo_paths(rel, &t.owned_files)))
            .collect();
        let owner = |f: &str| others.iter().find(|(_, paths)| is_owned(f, paths));
        let why = |f: &String| {
            if let Some((seq, _)) = owner(f) {
                Some(format!("it belongs to task {seq}"))
            } else if deleted.contains(f) {
                Some("it would be deleted".into())
            } else if f.split('/').any(|part| part.starts_with('.')) {
                Some("it is a hidden file, such as CI or tool settings".into())
            } else {
                None
            }
        };
        let doubts: Vec<String> = (files.iter())
            .filter_map(|f| why(f).map(|why| format!("- {f}: {why}")))
            .collect();
        if (!doubts.is_empty() || files.len() > MAX_WIDENED)
            && !self
                .ask_outside(task, key, &files, &doubts)
                .await?
                .unwrap_or(true)
        {
            return Ok(Outside::Retry(files));
        }
        let snap = self.service.store.snapshot(&self.run.id).await?;
        if !self.live(&snap) {
            return Ok(Outside::Stopped);
        }
        // The list a person reads, relative to the flow folder.
        let here = self.rel().to_string_lossy().into_owned();
        let listed: Vec<String> = (files.iter())
            .filter_map(|f| {
                if !rel.is_empty() {
                    Some(format!("{rel}/{f}"))
                } else if here.is_empty() {
                    Some(f.clone())
                } else {
                    f.strip_prefix(&here)?.strip_prefix('/').map(str::to_string)
                }
            })
            .collect();
        self.edit_task(&task.id, |row| {
            for file in listed {
                if !row.owned_files.contains(&file) {
                    row.owned_files.push(file);
                }
            }
        })
        .await?;
        Ok(Outside::Allowed(files))
    }

    /// Ask the person about `files`; whether they may stay. `None` when the
    /// run stopped. The question survives a restart.
    async fn ask_outside(
        &self,
        task: &ThreadFlowTask,
        key: &str,
        files: &[String],
        doubts: &[String],
    ) -> Result<Option<bool>> {
        let job = format!("{key}-outside");
        let asked: Option<(Id, Vec<String>)> = (self.prior(&job).await?)
            .filter(|v| !v.is_null())
            .map(serde_json::from_value)
            .transpose()?;
        // An answer counts for the files it was asked about.
        let question = match asked {
            Some((question, about)) if about == files => question,
            _ => {
                let many = files.len();
                let q = self.question(
                    Some(&task.id),
                    QuestionDraft {
                        question: clip(
                            &format!(
                                "Task {} ({}) changed {}, which is not in its list of files. Keep the change?",
                                task.seq,
                                clip(&task.title, 120),
                                if many == 1 {
                                    files[0].clone()
                                } else {
                                    format!("{many} files")
                                }
                            ),
                            500,
                        )
                        .to_string(),
                        context: clip(
                            &format!(
                                "{}\n\nThe task's files: {}\n\nThe change is still in the task's own copy.",
                                if doubts.is_empty() {
                                    files.iter().map(|f| format!("- {f}\n")).collect()
                                } else {
                                    doubts.join("\n")
                                },
                                task.owned_files.join(", ")
                            ),
                            4000,
                        )
                        .to_string(),
                        options: vec![ALLOW_FILES.into(), RETRY_WITHOUT.into()],
                    },
                );
                let id = q.id.clone();
                self.service
                    .store
                    .change(&self.run.id, |snap, out| {
                        if self.live(snap) {
                            snap.questions.push(q);
                            wait_for_human(snap, &self.step.id, Some(&task.id));
                            checkpoint(out, &self.key(&job), (&id, files));
                        }
                        Ok(())
                    })
                    .await?;
                id
            }
        };
        let Some(snap) = otto_core::heap(|| self.when_runnable_for(Some(&task.id))).await? else {
            return Ok(None);
        };
        self.edit_task(&task.id, |row| {
            if row.status == TaskStatus::NeedsInput {
                row.status = TaskStatus::InProgress;
            }
        })
        .await?;
        // Dismissed: the agent keeps to its list.
        let q = snap.questions.iter().find(|q| q.id == question);
        Ok(Some(q.and_then(|q| q.answer.as_deref()).is_some_and(|a| {
            a.trim().to_ascii_lowercase().starts_with("allow")
        })))
    }

    /// The task's worktree, the agent's folder inside it, and its base tree.
    async fn checkout(&self, task: &ThreadFlowTask, key: &str) -> Result<Checkout> {
        let Some((rel, repo)) = self.repo.holding(&task.owned_files) else {
            return Ok(Checkout::default());
        };
        let root = repo.root.as_str();
        // Store the private tree identity before creating or touching the
        // worktree. On resume the same checkout is retained for the same
        // attempt. A new fix attempt gets fresh source. With several
        // repositories the worktree sits at the repository's folder.
        let trees = self.service.worktrees.join(&self.run.id);
        // A fix works where the task was built, so its worker can go on in the
        // conversation that wrote it. That folder was removed with the attempt.
        let mut path = trees.join(key);
        let wrote = self.builder_of(&task.id).await?;
        if (task.fix_attempts > 0 || wrote.is_some()) && !path.is_dir() {
            path = trees.join(format!("task-{}-0", wrote.as_ref().unwrap_or(&task.id)));
        }
        let worker = at(&path, rel);
        let checkpoint_key = format!("{key}-base");
        self.carry_over(key).await?;
        // Cleared (null) when a conflict sent the attempt back to the branch.
        let prior = self.prior(&checkpoint_key).await?.filter(|v| !v.is_null());
        let baseline = if let Some(value) = prior {
            serde_json::from_value(value)?
        } else {
            let _integrate = self.service.integrate(root).await;
            let base = tree(Path::new(root)).await?;
            self.mark(&checkpoint_key, json!(base)).await?;
            base
        };
        let ready = format!("{key}-checkout-ready");
        let ready_ok = self.prior(&ready).await?.is_some_and(|v| !v.is_null());
        // An attempt that was stopped before it reported goes on with what it
        // had written: from its folder, or from the copy when that is gone.
        let unreported = self.prior(key).await?.is_none_or(|v| v.is_null());
        if !ready_ok || !worker.is_dir() {
            let saved = match self.prior(&format!("{key}-saved")).await? {
                Some(Value::String(saved)) if ready_ok && unreported => Some(saved),
                _ => None,
            };
            let start = saved.as_deref().unwrap_or(&baseline);
            prepare_worktree(Path::new(root), &worker, start).await?;
            self.mark(&ready, json!(true)).await?;
        }
        let kept = ready_ok && unreported && tree(&worker).await? != baseline;
        self.edit_task(&task.id, |row| {
            row.worktree_path = Some(path.to_string_lossy().into_owned())
        })
        .await?;
        Ok(Checkout {
            cwd: Some(self.task_cwd(&path, rel)),
            path: Some(path),
            baseline: Some(baseline),
            kept,
        })
    }

    /// A plan change can send an attempt that another step left open to this
    /// one: it goes on here with its folder and what is known about it.
    async fn carry_over(&self, key: &str) -> Result<()> {
        let ready = format!("{key}-checkout-ready");
        if self.prior(&ready).await?.is_some() {
            return Ok(());
        }
        let snap = self.service.store.snapshot(&self.run.id).await?;
        let read = |step: &Id, job: &str| {
            let key = format!("{step}:{job}");
            async move { self.service.store.checkpoint(&self.run.id, &key).await }
        };
        for step in (snap.steps.iter()).filter(|s| s.id != self.step.id) {
            if read(&step.id, &ready).await?.is_none_or(|v| v.is_null()) {
                continue;
            }
            // A review there refused what this attempt left on the branch: it is
            // over, and what was asked for since needs a new worker.
            let reviewed = key.replacen("task-", "review-", 1);
            for review in [format!("{reviewed}-repair"), reviewed] {
                if (read(&step.id, &review).await?).is_some_and(|v| !v.is_null()) {
                    return Ok(());
                }
            }
            // The folder is ready last: a stop on the way carries over again.
            for job in [
                "",
                "-base",
                "-saved",
                "-skills",
                "-outside",
                "-generation",
                "-integrated",
            ] {
                let job = format!("{key}{job}");
                if let Some(value) = read(&step.id, &job).await? {
                    self.mark(&job, value).await?;
                }
            }
            return self.mark(&ready, json!(true)).await;
        }
        Ok(())
    }

    /// Note what attempt `key` has written so far, for a resume that finds
    /// its folder gone. The stop goes on without it.
    async fn save_edits(&self, key: &str, worker: &Path, base: &str) {
        let saved = async {
            let now = tree(worker).await?;
            if now == base {
                return Ok(());
            }
            let key = self.key(&format!("{key}-saved"));
            (self.service.store)
                .change(&self.run.id, |_, out| {
                    checkpoint(out, &key, now);
                    Ok(())
                })
                .await
        };
        let saved: Result<()> = saved.await;
        if let Err(error) = saved {
            tracing::warn!(run_id = %self.run.id, %error, "saving a stopped task's edits");
        }
    }

    /// Integrate a finished task whose files moved on the run's branch since
    /// it started: a clean three-way merge lands it (its tree and the files
    /// it changed come back); a conflict parks the run with the files and
    /// sends the attempt back to the branch as it is now (`None`).
    async fn merge_moved(
        &self,
        task: &ThreadFlowTask,
        key: &str,
        root: &str,
        worker: &Path,
        base: &str,
    ) -> Result<Option<(String, Vec<String>)>> {
        let end = tree(worker).await?;
        let changed = crate::token_opt::git(
            worker,
            &[
                "diff",
                "--name-only",
                "-z",
                "--no-renames",
                base,
                &end,
                "--",
            ],
        )
        .await?;
        let changed: Vec<String> = String::from_utf8_lossy(&changed)
            .split_terminator('\0')
            .map(str::to_string)
            .collect();
        let files = match crate::branch::merge_task(Path::new(root), base, &end).await? {
            Ok(()) => return Ok(Some((end, changed))),
            Err(files) => files,
        };
        // Rebuild on Resume from the branch as it is now: a new base, a new
        // checkout, a new worker turn and fresh checks.
        let generation = self.prior(&format!("{key}-generation")).await?;
        let generation = generation.and_then(|v| v.as_u64()).unwrap_or(0);
        self.mark(&format!("{key}-generation"), json!(generation + 1))
            .await?;
        for job in [
            key.to_string(),
            format!("{key}-skills"),
            format!("{key}-base"),
            format!("{key}-checkout-ready"),
            format!("{key}-saved"),
        ] {
            self.mark(&job, Value::Null).await?;
        }
        let branch = self
            .repo
            .repos
            .values()
            .find(|r| r.root == root)
            .and_then(|r| r.branch.clone())
            .unwrap_or_default();
        let reason = format!(
            "Task {} ({}) conflicts with work already on branch {branch} in: {}. The run is paused; Resume rebuilds this task from the branch as it is now.",
            task.seq,
            clip(&task.title, 120),
            clip(&files.join(", "), 1000)
        );
        let note = format!(
            "An earlier attempt conflicted with other work on the branch in {}; build on what the branch holds now.",
            clip(&files.join(", "), 1000)
        );
        let parked = self
            .service
            .store
            .change(&self.run.id, |snap, _| {
                if !self.live(snap) {
                    return Ok(false);
                }
                if let Some(row) = snap.tasks.iter_mut().find(|t| t.id == task.id) {
                    row.review_notes = Some(note.clone());
                }
                crate::service::park(snap, RunStatus::Paused, Some(reason.clone()));
                Ok(true)
            })
            .await?;
        if parked {
            self.service
                .notify_root(self.run, &format!("⏸ {reason}"))
                .await;
        }
        Ok(None)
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
            // In progress: a fix whose turn was ended, still to be integrated.
            if matches!(task.status, TaskStatus::NeedsFixes | TaskStatus::InProgress) {
                let run = self.service.store.run(&self.run.id).await?;
                if super::plan_change::waits(&run, id) {
                    return Ok(false);
                }
                if task.fix_attempts >= max_fixes
                    && self
                        .prior(&format!("review-{}-{}", task.id, task.fix_attempts))
                        .await?
                        .is_some()
                {
                    return self.out_of_fixes(id).await;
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
            let mut trees = None;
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
                    trees = Some((base, end));
                    break;
                }
            }
            let fix = match trees {
                Some((base, end)) if task.fix_attempts > 0 => {
                    self.fix_to_review(&task, rel, &base, &end).await?
                }
                _ => None,
            };
            let outside = if super::plan_change::allowed(&self.run.config) {
                " Its worker may only change the owned files. A needed change in any other file is not a fix for the worker: list it as outside: [{file, change: what must change there}], and the lead changes the plan."
            } else {
                ""
            };
            let job = match &fix {
                Some(_) => format!(
                    "Review the fix of task {}, not the whole task again: whether each finding below is answered, and whether the fix itself is right and breaks nothing that uses it.",
                    task.seq
                ),
                None => format!(
                    "Review the implementation of task {}, its linked checks and the skill eval evidence.",
                    task.seq
                ),
            };
            let base_prompt = format!(
                "{job} {} Answer every open point of the report: fix, accept with a reason, or outside. Return approved: true only if requirements and validation are met and the result reaches the quality bar. For rejection return approved: false and concrete fixes in summary.{outside}{}{}\n{}\nFiles this attempt changed, the ones to review (git diff --stat):\n{changed}\nExisting checks and implementation report: {} {}",
                crate::playbooks::YARDSTICK,
                super::plan_change::said_about(self.run, id),
                fix.unwrap_or_default(),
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
                    .call(
                        Call::new(AgentRole::TaskReviewer, &call_key, &prompt)
                            .task(id, None)
                            .takes_up(""),
                    )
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
            let run = self.service.store.run(&self.run.id).await?;
            if super::plan_change::waits(&run, id) {
                let note = format!(
                    "⚠ The review of task {} ({}) asks for changes its worker may not make. The lead decides how it goes on; running tasks are not interrupted.",
                    task.seq,
                    clip(&task.title, 120)
                );
                self.service.notify_root(self.run, &note).await;
                return Ok(false);
            }
            if task.fix_attempts >= max_fixes {
                return self.out_of_fixes(id).await;
            }
        }
    }

    /// What the review of a fix reads: the findings the review before it
    /// returned, and what the fix changed (tree `base` to `end`). `None`
    /// when no review asked for this attempt: the whole task is reviewed.
    async fn fix_to_review(
        &self,
        task: &ThreadFlowTask,
        rel: &str,
        base: &str,
        end: &str,
    ) -> Result<Option<String>> {
        let last = format!("review-{}-{}", task.id, task.fix_attempts - 1);
        let mut asked = None;
        for step in self.service.store.snapshot(&self.run.id).await?.steps {
            for job in [format!("{last}-repair"), last.clone()] {
                let key = format!("{}:{job}", step.id);
                let receipt = self.service.store.checkpoint(&self.run.id, &key).await?;
                if let Some(receipt) = receipt
                    && receipt["report"]["approved"] == json!(false)
                    && let Some(said) = receipt["report"]["summary"].as_str()
                    && asked.is_none()
                {
                    asked = Some(said.to_string());
                }
            }
        }
        let Some(asked) = asked.filter(|said| !said.trim().is_empty()) else {
            return Ok(None);
        };
        let folder = at(Path::new(&self.run.cwd), rel);
        let (diff, _) = delta_review(&folder, base, end, base).await?;
        let inside = match rel {
            "" => String::new(),
            rel => format!("In {rel} (paths of the changes are inside it):\n"),
        };
        Ok(Some(format!(
            "\nThe findings of the review before this fix:\n{}\nWhat the fix changed (git diff {base} {end}):\n{inside}{diff}\nThe task, for reference only:",
            clip(&asked, 8_000)
        )))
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

/// A task whose work is in the branch: its review, or a fix it asked for, is
/// what is left. A fix is counted before it starts.
pub(crate) fn under_review(task: &ThreadFlowTask) -> bool {
    matches!(
        task.status,
        TaskStatus::ReadyForReview | TaskStatus::InReview
    ) || (task.fix_attempts > 0
        && matches!(
            task.status,
            TaskStatus::Pending | TaskStatus::InProgress | TaskStatus::NeedsFixes
        ))
}

/// Task `id` of the board with its last attempt.
fn latest_of(snap: &FlowRunSnapshot, id: Option<Id>) -> Option<(Id, u32)> {
    let id = id?;
    (snap.tasks.iter().find(|t| t.id == id)).map(|t| (id, t.fix_attempts))
}

/// Where a task's worker works; all unset outside a repository.
#[derive(Default)]
struct Checkout {
    path: Option<PathBuf>,
    /// The worker's folder in it.
    cwd: Option<PathBuf>,
    /// The tree it started from.
    baseline: Option<String>,
    /// It holds the edits of an attempt that was stopped.
    kept: bool,
}

/// What happens to the files a task changed outside its list.
enum Outside {
    /// They go in with the rest (repository paths; none when there are none).
    Allowed(Vec<String>),
    /// The attempt is thrown away and the task runs again.
    Retry(Vec<String>),
    Stopped,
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
/// each task then works in one of them, named or found from its files. An
/// error names every problem, so one repair can settle them all.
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
    let mut problems: Vec<String> = Vec::new();
    for planned in &mut drafts {
        let known = problems.len();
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
            problems.push("each task needs a title and owned files".into());
        }
        for path in &task.owned_files {
            let path_ok = if allow_external_paths {
                task_owned_path(path)
            } else {
                owned_path(path)
            };
            if !path_ok {
                problems.push(format!("invalid owned path '{path}'"));
                continue;
            }
            if is_owned(path, &prior) || prior.iter().any(|p| is_owned(p, &task.owned_files)) {
                problems.push(format!("task ownership overlaps at '{path}'"));
            }
        }
        prior.extend(task.owned_files.iter().cloned());
        if repos.is_empty() || problems.len() > known {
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
            problems.push(format!(
                "task '{}' needs repo, one of: {}",
                task.title.trim(),
                repos.join(", ")
            ));
        } else if !inside(&repo) {
            problems.push(format!(
                "task '{}' owns files outside its repository '{repo}': a task works in one repository",
                task.title.trim()
            ));
        }
        planned.repo = repo;
    }
    if problems.is_empty() {
        Ok(drafts)
    } else {
        problems.truncate(20);
        Err(Error::Invalid(problems.join("; ")))
    }
}

/// What a worker should know beyond its task: the files to read first and
/// the blueprint's notes, whole: what is cut here nobody would know of.
pub(super) fn task_context(read_first: &[String], notes: &str) -> String {
    let mut parts = Vec::new();
    if !read_first.is_empty() {
        parts.push(format!("Read first: {}", read_first.join(", ")));
    }
    if !notes.trim().is_empty() {
        parts.push(format!("Plan notes: {}", notes.trim()));
    }
    parts.join("\n")
}
