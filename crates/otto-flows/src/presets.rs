use std::collections::{BTreeMap, HashSet};

use chrono::{DateTime, Utc};
use otto_core::{Error, Result, new_id};
use serde_json::Value;

use crate::store::Store;
use crate::types::*;

use PresetCategory::*;
use StepKind::*;

type Step = (&'static str, &'static str, StepKind, &'static str);

const PLAN: Step = (
    "plan",
    "Plan & Architecture",
    Plan,
    "Analyze requirements, inspect the repository, and produce a detailed plan.",
);
const FACTS: Step = (
    crate::engine::FACTS_STEP,
    "Collect Facts",
    Scan,
    "Look up what the code, its history, the production settings, database, logs and tickets say, with proof for each fact.",
);
const PLAN_REVIEW: Step = (
    "plan_review",
    "Plan Review",
    PlanReview,
    "Challenge assumptions and verify the proposed plan against the code.",
);
const PERF_SCAN: Step = (
    "perf_scan",
    "Baseline & Scope Scan",
    Scan,
    "Measure baseline performance. Use supplied profiles, telemetry or trace links when available and inspect the repository.",
);
const BASELINE: Step = (
    "baseline_capture",
    "Scope Snapshot",
    Scan,
    "Identify the review scope and existing build/test evidence.",
);
const COVERAGE: Step = (
    "coverage_scan",
    "Coverage & Gap Analysis",
    Scan,
    "Identify meaningful coverage gaps and weak assertions.",
);
const REPRO: Step = (
    "repro_scan",
    "Repro & Root-Cause Scan",
    Scan,
    "Reproduce the reported behavior and find its root cause.",
);
const SECURITY_SCAN: Step = (
    "security_scan",
    "Threat Model & Source Review",
    Scan,
    "Inspect source and configuration defensively. Identify trust boundaries and hardening opportunities with static evidence.",
);
const SKEPTIC: Step = (
    "verify_findings",
    "Verify Findings",
    VerifyFindings,
    "Independently check each scan finding against the code before it becomes a task.",
);
const DOC_SCAN: Step = (
    "repo_scan",
    "Repo & Contract Scan",
    Scan,
    "Identify the source, entry points, and contracts the docs should describe.",
);
const RELEASE_SCAN: Step = (
    "release_scan",
    "Diff & Changelog Audit",
    Scan,
    "Compare the release diff, changelog, and rollout assumptions.",
);

const RECORD: Step = (
    crate::engine::RECORD_STEP,
    "Record Behaviour",
    Scan,
    "Record what the code does now as replayable cases; the replay check they give must pass after every change.",
);

/// The cross-language method of the Port preset's runs.
/// The port preset's id; its replay check needs the port's command.
pub(crate) const PORT_PRESET: &str = "port-language";

const PORT: &str = "Port the code to another language. The request names the target language; when it does not, ask. \
     Port one unit per task behind the same interface, so the program works at every step: the original stays the fallback until every recorded case of that unit matches the port. \
     The plan names the exact command that will run the port, and it must run from a fresh checkout with nothing built: the toolchain's run form (go run ., cargo run -q --release --) or a launcher script committed with the port that builds first; a bare path to a build output is not acceptable. The Record step writes every case to invoke the program through {subject}, records the original with --subject set to the command that runs it now, and returns the plan's command as replay_subject; without one the run gets no replay check. The replay check runs the recorded cases with {subject} as that command, so builders make the port runnable by exactly that command. \
     Link the replay check only to the tasks after which the port can answer the recorded cases: every task when the original answers for units not yet ported, the last task when the port is a separate program. \
     Never paste recorded outputs into the port. Error kinds and exit codes must match the original; message text need not. \
     Parity means the recorded cases and what the request names. Behaviour that belongs to the original's runtime (its environment variables, buffering, closed standard streams, interpreter version) is out of scope unless a recorded case or the request covers it: a reviewer who suspects another difference reports it as a case to add, not as a reason to send the task back. \
     When the target is Rust or Go and rust-anything or go-anything is on PATH, use it for function-level recording and make its gate command a check; in a performance run that ports hot functions, the same for fast-anything. Otherwise use ottod cases.";

const MOONSHOT_SCAN: Step = (
    "moonshot_scan",
    "Cost & Target Scan",
    Scan,
    "Change nothing. Attribute the cost (where the time or memory goes) with what the repository already has, state what would have to be true to reach the target, and name the command that measures it, or specify the harness to write when there is none.",
);

/// The stages every built-in flow shares after its understanding steps.
const PIPELINE: [Step; 5] = [
    (
        "task_list",
        "Blueprint",
        TaskList,
        "Return the goal, the tasks, the verification checklist and the stages this run needs.",
    ),
    (
        "implement",
        "Build",
        Implement,
        "Implement each task in its worktree, run its linked checks, and integrate by ownership.",
    ),
    (
        "verify",
        "Verify",
        VerifyGate,
        "Verify the checklist with evidence; failing checks go back to fixers.",
    ),
    (
        "review",
        "Review",
        FixLoop,
        "Review the change through the chosen lenses, verify the findings, and fix them.",
    ),
    (
        "final_summary",
        "Summary",
        FinalSummary,
        "Report the goal, the changes, the checklist with evidence, findings and open risks.",
    ),
];

struct Builtin {
    id: &'static str,
    name: &'static str,
    description: &'static str,
    category: PresetCategory,
    icon: &'static str,
    shortcut: &'static str,
    /// The Understand stage (and Plan review), before `PIPELINE`.
    steps: &'static [Step],
    /// Standing instructions for every run.
    instructions: &'static str,
}

const BUILTINS: &[Builtin] = &[
    Builtin {
        id: "feature-implementation",
        name: "Feature Implementation",
        category: Feature,
        description: "End-to-end feature delivery: plan and plan review, a blueprint with a verification checklist, parallel worktree implementation, verification with evidence, lens review and a verified fix loop.",
        icon: "sparkle",
        shortcut: "/feat",
        steps: &[FACTS, PLAN, PLAN_REVIEW],
        instructions: "",
    },
    Builtin {
        id: "performance-optimization",
        name: "Performance Optimization",
        category: Performance,
        description: "Measure a baseline, optimize in parallel, and verify measured before-and-after results.",
        icon: "zap",
        shortcut: "/perf",
        steps: &[FACTS, PERF_SCAN, RECORD],
        instructions: "",
    },
    Builtin {
        id: "pr-review-readonly",
        name: "Read-only PR Review",
        category: PresetCategory::Review,
        description: "Review a PR across multiple lenses and independently verify each finding.",
        icon: "pr",
        shortcut: "/review",
        steps: &[BASELINE],
        instructions: "",
    },
    Builtin {
        id: "test-coverage",
        name: "Test Coverage",
        category: Testing,
        description: "Identify coverage gaps, author and run tests, and check assertions and flakiness.",
        icon: "check",
        shortcut: "/tests",
        steps: &[COVERAGE],
        instructions: "",
    },
    Builtin {
        id: "bug-hunt-fix",
        name: "Bug Hunt & Fix",
        category: Debugging,
        description: "Reproduce a bug, verify its root cause, implement a fix and regression test, and review both.",
        icon: "bug",
        shortcut: "/bugfix",
        steps: &[FACTS, REPRO, PLAN_REVIEW],
        instructions: "",
    },
    Builtin {
        id: "refactor-migration",
        name: "Refactor & Migration",
        category: Refactor,
        description: "Review the blast radius, record what the code does, partition independent changes, and verify every recorded case still matches.",
        icon: "split",
        shortcut: "/refactor",
        steps: &[FACTS, PLAN, PLAN_REVIEW, RECORD],
        instructions: "",
    },
    Builtin {
        id: PORT_PRESET,
        name: "Port to Another Language",
        category: Refactor,
        description: "Record what the original does, port it one unit at a time behind the same interface, and finish only when every recorded case matches the port.",
        icon: "swap",
        shortcut: "/port",
        steps: &[FACTS, PLAN, PLAN_REVIEW, RECORD],
        instructions: PORT,
    },
    Builtin {
        id: "security-audit",
        name: "Security Review",
        category: Security,
        description: "Review source defensively; with confirmed targets, Otto's checks and pentest lanes test them, and every finding is triaged confirmed, questionable or dismissed.",
        icon: "shield",
        shortcut: "/security",
        steps: &[SECURITY_SCAN, SKEPTIC],
        instructions: "",
    },
    Builtin {
        id: "review-fix-loop",
        name: "Review & Fix Loop",
        category: PresetCategory::Review,
        description: "Verify the working copy, verify review findings, fix them in parallel, and re-review each delta.",
        icon: "repeat",
        shortcut: "/fixloop",
        steps: &[BASELINE],
        instructions: "",
    },
    Builtin {
        id: "architecture-docs",
        name: "Architecture Docs",
        category: Docs,
        description: "Scan repository contracts, draft documentation in parallel, and verify it against source evidence.",
        icon: "book",
        shortcut: "/docs",
        steps: &[DOC_SCAN],
        instructions: "",
    },
    Builtin {
        id: "release-readiness",
        name: "Release Readiness",
        category: Release,
        description: "Audit release scope, run build, lint and tests, and verify fixes before writing the release checklist.",
        icon: "rocket",
        shortcut: "/release",
        steps: &[RELEASE_SCAN],
        instructions: "",
    },
    Builtin {
        id: "moonshot",
        name: "Moonshot",
        category: Performance,
        description: "Chase a measured target ordinary tuning will not reach: attribute the cost, build ranked bets in parallel, keep only measured wins, and replan on a miss.",
        icon: "target",
        shortcut: "/moonshot",
        steps: &[FACTS, MOONSHOT_SCAN],
        instructions: "",
    },
];

pub fn builtins() -> Vec<FlowPreset> {
    BUILTINS
        .iter()
        .map(|b| {
            let steps = b
                .steps
                .iter()
                .chain(&PIPELINE)
                .map(|&(key, title, kind, description)| FlowStepSpec {
                    key: key.into(),
                    title: title.into(),
                    kind,
                    enabled: true,
                    skippable: kind != FinalSummary,
                    delegate_to_ai: false,
                    multi_model: kind == Plan
                        || matches!(key, "perf_scan" | "security_scan" | "moonshot_scan"),
                    // 0 = unlimited (no hard active-time kill while the agent is working).
                    budget_secs: 0,
                    description: description.into(),
                })
                .collect();
            let read_only = b.id == "pr-review-readonly";
            let review_fix_iterations = if b.id == "review-fix-loop" { 3 } else { 2 };
            let moonshot = b.id == "moonshot";
            FlowPreset {
                id: b.id.into(),
                workspace_id: None,
                name: b.name.into(),
                description: b.description.into(),
                category: b.category,
                icon: b.icon.into(),
                shortcut: Some(b.shortcut.into()),
                builtin: true,
                config: FlowPresetConfig {
                    steps,
                    read_only,
                    review_fix_iterations,
                    capture_before_after: b.id == "performance-optimization",
                    explore_on_miss: moonshot,
                    keep_only_measured_wins: moonshot,
                    instructions: b.instructions.into(),
                    ..FlowPresetConfig::default()
                },
                created_by: None,
                created_at: DateTime::UNIX_EPOCH,
                updated_at: DateTime::UNIX_EPOCH,
            }
        })
        .collect()
}

pub(crate) fn is_builtin(id: &str) -> bool {
    BUILTINS.iter().any(|b| b.id == id)
}

/// A run's preset category: the built-in's, or `Custom`.
pub(crate) fn category(id: &str) -> PresetCategory {
    BUILTINS
        .iter()
        .find(|b| b.id == id)
        .map_or(Custom, |b| b.category)
}

pub(crate) fn validate(config: &FlowPresetConfig) -> Result<()> {
    if config.steps.is_empty()
        || config.steps.len() > 100
        || !config.steps.iter().any(|s| s.enabled)
    {
        return Err(Error::Invalid(
            "a flow needs 1–100 steps with at least one enabled".into(),
        ));
    }
    if !(1..=32).contains(&config.max_parallel_agents)
        || !(1..=32).contains(&config.max_worktrees)
        || config.review_fix_iterations > 20
        || config.verify_fix_rounds > 20
        || config.explore_rounds > 20
        || !(1..=10).contains(&config.discovery_passes)
        || config.finding_target > 500
        || config
            .speedup_target
            .is_some_and(|x| !(x > 1.0 && x <= 10_000.0))
        || !(0.0..=1000.0).contains(&config.min_gain_pct)
        || config.extra_planners.len() > 16
        || config.review_lenses.len() > 32
        || config.default_step_budget_secs > 86_400 * 7
        || config.min_free_disk_gb < 0.0
        || !(1.0..=100.0).contains(&config.max_ram_percent)
        || config.max_total_tokens == Some(0)
    {
        return Err(Error::Invalid(
            "invalid flow parallelism, budget, review, or resource limit".into(),
        ));
    }
    let mut keys = HashSet::new();
    for step in &config.steps {
        if !key_valid(&step.key)
            || step.title.trim().is_empty()
            || !keys.insert(&step.key)
            || step.budget_secs > 86_400 * 7
        {
            return Err(Error::Invalid(format!(
                "invalid or duplicate flow step '{}'",
                step.key
            )));
        }
    }
    let mut lenses = HashSet::new();
    if config
        .review_lenses
        .iter()
        .any(|lens| !key_valid(lens) || !lenses.insert(lens))
    {
        return Err(Error::Invalid(
            "review lenses must have unique slug names".into(),
        ));
    }
    if config.review_lenses.is_empty()
        && config
            .steps
            .iter()
            .any(|s| s.enabled && matches!(s.kind, FullReview | FixLoop))
    {
        return Err(Error::Invalid(
            "review steps require at least one review lens".into(),
        ));
    }
    if config.checks.len() > 100 {
        return Err(Error::Invalid("a preset holds at most 100 checks".into()));
    }
    for check in &config.checks {
        crate::service::check_fields(&check.row("", 0, 0), true)?;
    }
    Ok(())
}

fn key_valid(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 80
        && key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

fn validate_preset(preset: &FlowPreset) -> Result<()> {
    if preset.name.trim().is_empty() || preset.icon.trim().is_empty() {
        return Err(Error::Invalid("preset name and icon are required".into()));
    }
    if let Some(shortcut) = &preset.shortcut {
        let valid = shortcut.strip_prefix('/').is_some_and(key_valid)
            || shortcut
                .split_once('+')
                .is_some_and(|_| shortcut.split('+').all(key_valid));
        if !valid || shortcut.len() > 80 {
            return Err(Error::Invalid(
                "shortcut must be a slash command or key chord".into(),
            ));
        }
    }
    validate(&preset.config)
}

pub(crate) fn apply_override(
    base: &FlowPresetConfig,
    patch: Option<Value>,
) -> Result<FlowPresetConfig> {
    let mut config = serde_json::to_value(base)?;
    if let Some(patch) = patch {
        if !patch.is_object() {
            return Err(Error::Invalid("config override must be an object".into()));
        }
        merge(&mut config, patch);
    }
    let mut config: FlowPresetConfig = serde_json::from_value(config)
        .map_err(|error| Error::Invalid(format!("invalid flow settings: {error}")))?;
    shape_for_depth(&mut config);
    validate(&config)?;
    Ok(config)
}

/// One layer of flow settings over `config`; the later layer wins, key by
/// key (objects merge, lists replace). A role the layer moves to another
/// provider drops the model and effort picked for the old one, and one it
/// moves to another model drops the effort (not every model has it), unless
/// the layer names them too. A layer that chooses Quick shapes the settings below
/// it ([`shape_for_depth`]) before its own keys apply, so a number it sets
/// itself stands.
pub(crate) fn apply_layer(config: &FlowPresetConfig, patch: &Value) -> Result<FlowPresetConfig> {
    if !patch.is_object() {
        return Err(Error::Invalid("the flow settings must be an object".into()));
    }
    let decode = |value: Value| -> Result<FlowPresetConfig> {
        serde_json::from_value(value)
            .map_err(|error| Error::Invalid(format!("invalid flow settings: {error}")))
    };
    let mut value = serde_json::to_value(config)?;
    let mut patch = patch.clone();
    if let Some(roles) = patch.get_mut("roles").and_then(Value::as_object_mut) {
        // `null` = no pick of its own: what is below stays.
        roles.retain(|_, picked| !picked.is_null());
        for (role, picked) in roles {
            let Some(picked) = picked.as_object_mut() else {
                continue;
            };
            let below = &value["roles"][role.as_str()];
            let provider = (picked.get("provider").filter(|p| !p.is_null()))
                .is_some_and(|p| *p != below["provider"]);
            if provider {
                picked.entry("model").or_insert(Value::Null);
            }
            let model = picked.get("model").is_some_and(|m| *m != below["model"]);
            if provider || model {
                picked.entry("effort").or_insert(Value::Null);
            }
        }
    }
    merge(&mut value, patch.clone());
    let mut next = decode(value)?;
    if patch.get("depth").is_some() && next.depth == FlowDepth::Quick {
        shape_for_depth(&mut next);
        let mut value = serde_json::to_value(&next)?;
        merge(&mut value, patch);
        next = decode(value)?;
    }
    Ok(next)
}

/// The first key of `patch` that the settings do not have (its path), found
/// by comparing it with the settings `applied` it became part of.
pub(crate) fn unknown_key(patch: &Value, applied: &FlowPresetConfig) -> Result<Option<String>> {
    fn walk(patch: &Value, known: &Value, path: &str) -> Option<String> {
        match (patch, known) {
            (Value::Object(patch), Value::Object(known)) => patch.iter().find_map(|(key, v)| {
                let at = if path.is_empty() {
                    key.clone()
                } else {
                    format!("{path}.{key}")
                };
                match known.get(key) {
                    Some(k) => walk(v, k, &at),
                    // An unset optional field of a planned request is left out.
                    None if v.is_null() && path.contains("requests[") => None,
                    None => Some(at),
                }
            }),
            (Value::Array(patch), Value::Array(known)) => (patch.iter().zip(known).enumerate())
                .find_map(|(i, (p, k))| walk(p, k, &format!("{path}[{i}]"))),
            _ => None,
        }
    }
    Ok(walk(patch, &serde_json::to_value(applied)?, ""))
}

/// The budgets and caps a depth implies when the preset leaves them unset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DepthDefaults {
    pub planner: u64,
    pub plan_reviewer: u64,
    pub builder: u64,
    pub verifier: u64,
    pub reviewer: u64,
    pub summary: u64,
    pub run_secs: u64,
    pub run_tokens: u64,
    pub checks_per_task: usize,
    pub verify_fix_rounds: u32,
    pub review_fix_iterations: u32,
}

const MIN: u64 = 60;

pub(crate) fn depth_defaults(depth: FlowDepth) -> DepthDefaults {
    match depth {
        // One lead, no plan reviewers, the standard gate, one review pass.
        FlowDepth::Quick => DepthDefaults {
            planner: 10 * MIN,
            plan_reviewer: 0,
            builder: 15 * MIN,
            verifier: 8 * MIN,
            reviewer: 8 * MIN,
            summary: 3 * MIN,
            run_secs: 60 * MIN,
            run_tokens: 5_000_000,
            checks_per_task: 2,
            verify_fix_rounds: 1,
            review_fix_iterations: 1,
        },
        FlowDepth::Standard => DepthDefaults {
            planner: 10 * MIN,
            plan_reviewer: 5 * MIN,
            builder: 20 * MIN,
            verifier: 8 * MIN,
            reviewer: 8 * MIN,
            summary: 3 * MIN,
            run_secs: 3 * 60 * MIN,
            run_tokens: 20_000_000,
            checks_per_task: 4,
            verify_fix_rounds: 2,
            review_fix_iterations: 2,
        },
        // Every reviewer and pass, each still time-boxed.
        FlowDepth::Deep => DepthDefaults {
            planner: 20 * MIN,
            plan_reviewer: 15 * MIN,
            builder: 40 * MIN,
            verifier: 15 * MIN,
            reviewer: 15 * MIN,
            summary: 5 * MIN,
            run_secs: 8 * 60 * MIN,
            run_tokens: 60_000_000,
            checks_per_task: 8,
            verify_fix_rounds: 3,
            review_fix_iterations: 3,
        },
    }
}

impl FlowPresetConfig {
    /// The turn budget of `role` in seconds; 0 = none.
    pub(crate) fn turn_budget(&self, role: AgentRole) -> u64 {
        let d = depth_defaults(self.depth);
        let b = &self.turn_budgets;
        match role {
            AgentRole::Planner | AgentRole::Scanner => b.planner.unwrap_or(d.planner),
            AgentRole::PlanReviewer => b.plan_reviewer.unwrap_or(d.plan_reviewer),
            AgentRole::Implementer | AgentRole::Fixer => b.builder.unwrap_or(d.builder),
            AgentRole::Skeptic => b.verifier.unwrap_or(d.verifier),
            AgentRole::TaskReviewer | AgentRole::LensReviewer => b.reviewer.unwrap_or(d.reviewer),
            AgentRole::Summarizer | AgentRole::Conductor => b.summary.unwrap_or(d.summary),
        }
    }

    /// The run's wall-time budget in seconds; 0 = none.
    pub(crate) fn run_budget_secs(&self) -> u64 {
        self.run_budget_secs
            .unwrap_or(depth_defaults(self.depth).run_secs)
    }

    /// The run's fresh-token budget; 0 = none.
    pub(crate) fn run_budget_tokens(&self) -> u64 {
        self.run_budget_tokens
            .unwrap_or(depth_defaults(self.depth).run_tokens)
    }

    /// Seconds before the lead answers a blocking question; `None` = never
    /// (the default: a question waits for the person unless the run sets a
    /// deadline or delegates its questions).
    pub(crate) fn question_deadline_secs(&self) -> Option<u64> {
        if self.delegate_questions_to_ai {
            return Some(0);
        }
        self.question_auto_answer_secs.filter(|&secs| secs > 0)
    }

    /// Checks an agent has to judge that the plan may give one task.
    pub(crate) fn checks_per_task(&self) -> usize {
        self.max_checks_per_task
            .unwrap_or(depth_defaults(self.depth).checks_per_task)
            .max(1)
    }
}

/// Make Quick's shape real: one lead, no plan reviewers, one fix round and
/// one review pass. Standard and Deep keep the preset's steps; their budgets
/// come from [`depth_defaults`].
pub(crate) fn shape_for_depth(config: &mut FlowPresetConfig) {
    if config.depth != FlowDepth::Quick {
        return;
    }
    let d = depth_defaults(FlowDepth::Quick);
    config.verify_fix_rounds = config.verify_fix_rounds.min(d.verify_fix_rounds);
    config.review_fix_iterations = config.review_fix_iterations.min(d.review_fix_iterations);
    config.extra_planners.clear();
    for step in &mut config.steps {
        step.multi_model = false;
        if step.kind == PlanReview || step.key == crate::engine::FACTS_STEP {
            step.enabled = false;
        }
    }
    let keep: Vec<String> = ["correctness", "tests"]
        .into_iter()
        .filter(|lens| config.review_lenses.iter().any(|l| l == lens))
        .map(str::to_string)
        .collect();
    if !keep.is_empty() {
        config.review_lenses = keep;
    }
}

/// The Plan step and the blueprint right after it (their indexes) when Quick
/// does both in one: only the built-in's own two steps, as they ship. A step
/// somebody added between them or changed runs by itself.
pub(crate) fn one_step_plan(config: &FlowPresetConfig) -> Option<(usize, usize)> {
    let as_shipped = |at: usize, (key, title, kind, description): Step| {
        let s = &config.steps[at];
        s.key == key
            && s.title == title
            && s.kind == kind
            && s.description == description
            && s.budget_secs == 0
            && !s.multi_model
            && !s.delegate_to_ai
    };
    let mut on = (0..config.steps.len()).filter(|&i| config.steps[i].enabled);
    let plan = on.find(|&i| config.steps[i].kind == Plan)?;
    let blueprint = on.next()?;
    (config.depth == FlowDepth::Quick
        && config.extra_planners.is_empty()
        && as_shipped(plan, PLAN)
        && as_shipped(blueprint, PIPELINE[0]))
    .then_some((plan, blueprint))
}

fn merge(base: &mut Value, patch: Value) {
    match (base, patch) {
        (Value::Object(base), Value::Object(patch)) => {
            for (key, value) in patch {
                merge(base.entry(key).or_insert(Value::Null), value);
            }
        }
        (base, patch) => *base = patch,
    }
}

// SQL has one primary key. Use a workspace-qualified storage id for a local
// override while keeping the factory slug stable on the wire and in run snapshots.
fn storage_id(id: &str, ws: &str) -> String {
    format!("{id}@{ws}")
}

pub(crate) async fn list(store: &Store, ws: Option<&str>) -> Result<Vec<FlowPreset>> {
    let mut merged: BTreeMap<_, _> = builtins().into_iter().map(|p| (p.id.clone(), p)).collect();
    for mut row in store.presets(ws).await? {
        if row.builtin
            && let Some(ws) = row.workspace_id.as_deref()
        {
            let suffix = format!("@{ws}");
            row.id = row.id.strip_suffix(&suffix).unwrap_or(&row.id).to_string();
        }
        merged.insert(row.id.clone(), row);
    }
    let mut out = Vec::with_capacity(merged.len());
    for b in BUILTINS {
        if let Some(preset) = merged.remove(b.id) {
            out.push(preset);
        }
    }
    out.extend(merged.into_values());
    Ok(out)
}

pub(crate) async fn resolve(store: &Store, ws: Option<&str>, id: &str) -> Result<FlowPreset> {
    let presets = list(store, ws).await?;
    let matches_shortcut = |preset: &&FlowPreset| {
        preset
            .shortcut
            .as_deref()
            .is_some_and(|key| key.eq_ignore_ascii_case(id))
    };
    presets
        .iter()
        .find(|preset| preset.id == id)
        .or_else(|| {
            presets
                .iter()
                .filter(|preset| preset.workspace_id.is_some())
                .find(matches_shortcut)
        })
        .or_else(|| presets.iter().find(matches_shortcut))
        .cloned()
        .ok_or_else(|| Error::NotFound(format!("thread flow preset {id}")))
}

pub(crate) async fn create(
    store: &Store,
    actor: &str,
    req: CreateFlowPresetReq,
) -> Result<FlowPreset> {
    let now = Utc::now();
    let row = FlowPreset {
        id: new_id(),
        workspace_id: req.workspace_id,
        name: req.name,
        description: req.description,
        category: req.category.unwrap_or(Custom),
        icon: req.icon.unwrap_or_else(|| "split".into()),
        shortcut: req.shortcut,
        config: req.config,
        builtin: false,
        created_by: Some(actor.into()),
        created_at: now,
        updated_at: now,
    };
    check_shortcut(store, &row).await?;
    store.save_preset(&row).await?;
    Ok(row)
}

pub(crate) async fn update(
    store: &Store,
    mut row: FlowPreset,
    actor: &str,
    req: UpdateFlowPresetReq,
) -> Result<FlowPreset> {
    if let Some(name) = req.name {
        row.name = name;
    }
    if let Some(description) = req.description {
        row.description = description;
    }
    if let Some(category) = req.category {
        row.category = category;
    }
    if let Some(icon) = req.icon {
        row.icon = icon;
    }
    if let Some(shortcut) = req.shortcut {
        row.shortcut = shortcut;
    }
    row.config = apply_override(&row.config, req.config)?;
    row.updated_at = Utc::now();
    if row.builtin && row.workspace_id != req.workspace_id {
        row.workspace_id = req.workspace_id;
        row.created_at = row.updated_at;
        row.created_by = Some(actor.into());
    }
    check_shortcut(store, &row).await?;
    let id = row.id.clone();
    if row.builtin
        && let Some(ws) = &row.workspace_id
    {
        row.id = storage_id(&id, ws);
    }
    store.save_preset(&row).await?;
    row.id = id;
    Ok(row)
}

async fn check_shortcut(store: &Store, preset: &FlowPreset) -> Result<()> {
    validate_preset(preset)?;
    if let Some(shortcut) = preset.shortcut.as_deref()
        && list(store, preset.workspace_id.as_deref())
            .await?
            .iter()
            .any(|other| {
                other.id != preset.id
                    && other
                        .shortcut
                        .as_deref()
                        .is_some_and(|s| s.eq_ignore_ascii_case(shortcut))
            })
    {
        return Err(Error::Conflict(format!(
            "shortcut '{shortcut}' is already assigned"
        )));
    }
    Ok(())
}

pub(crate) async fn delete(store: &Store, row: FlowPreset, ws: Option<&str>) -> Result<bool> {
    match (row.builtin, ws) {
        (true, Some(ws)) => {
            store.remove_preset(&storage_id(&row.id, ws)).await?;
        }
        (true, None) => {
            let original = builtins()
                .into_iter()
                .find(|p| p.id == row.id)
                .ok_or_else(|| Error::NotFound("factory preset".into()))?;
            store.save_preset(&original).await?;
        }
        (false, _) => {
            store.remove_preset(&row.id).await?;
        }
    }
    Ok(row.builtin)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn head(id: &str) -> (FlowPreset, Vec<String>) {
        let preset = builtins().into_iter().find(|p| p.id == id).unwrap();
        let keys = preset.config.steps.iter().map(|s| s.key.clone());
        let head = keys
            .take(preset.config.steps.len() - PIPELINE.len())
            .collect();
        (preset, head)
    }

    #[test]
    fn a_layer_moves_a_role_whole_and_names_its_unknown_keys() {
        let base = FlowPresetConfig {
            roles: Box::new(FlowRoles {
                planner: FlowRoleAssignment {
                    provider: Some("claude".into()),
                    model: Some("opus".into()),
                    effort: Some("high".into()),
                },
                ..FlowRoles::default()
            }),
            ..FlowPresetConfig::default()
        };
        let moved = serde_json::json!({"roles":{"planner":{"provider":"codex"}}});
        let moved = apply_layer(&base, &moved).unwrap().roles.planner;
        assert_eq!(
            (moved.provider.as_deref(), moved.model, moved.effort),
            (Some("codex"), None, None)
        );
        let same = serde_json::json!({"roles":{"planner":{"provider":"claude","effort":"low"}}});
        let same = apply_layer(&base, &same).unwrap().roles.planner;
        assert_eq!(
            (same.model.as_deref(), same.effort.as_deref()),
            (Some("opus"), Some("low"))
        );
        for (patch, unknown) in [
            (
                serde_json::json!({"max_paralel_agents":2}),
                "max_paralel_agents",
            ),
            (
                serde_json::json!({"roles":{"planner":{"modell":"x"}}}),
                "roles.planner.modell",
            ),
            (serde_json::json!({"roles":{"boss":null}}), "roles.boss"),
            (
                serde_json::json!({"extra_planners":[{"provider":"codex"},{"who":"x"}]}),
                "extra_planners[1].who",
            ),
        ] {
            let applied = apply_layer(&base, &patch).unwrap();
            assert_eq!(
                unknown_key(&patch, &applied).unwrap().as_deref(),
                Some(unknown)
            );
        }
        let fine = serde_json::json!({"turn_budgets":{"builder":60},"security":{"fix":true},
            "checks":[{"title":"t","kind":"api","priority":"low","requests":[
                {"name":"a","url":"{{base_url}}/","assertions":[{"kind":"status","path":null,"value":200}]}]}]});
        let applied = apply_layer(&base, &fine).unwrap();
        assert_eq!(unknown_key(&fine, &applied).unwrap(), None);
    }

    #[test]
    fn choosing_quick_shapes_what_is_below_and_never_the_layers_own_numbers() {
        let base = head("feature-implementation").0.config;
        let quick = apply_layer(&base, &serde_json::json!({"depth":"quick"})).unwrap();
        assert_eq!(
            (quick.verify_fix_rounds, quick.review_fix_iterations),
            (1, 1)
        );
        let facts = |c: &FlowPresetConfig| {
            c.steps[0].key == crate::engine::FACTS_STEP && c.steps[0].enabled
        };
        assert!(
            facts(&base) && !facts(&quick),
            "a small change looks up nothing"
        );
        let own = serde_json::json!({"depth":"quick","verify_fix_rounds":7});
        let own = apply_layer(&base, &own).unwrap();
        assert_eq!((own.verify_fix_rounds, own.review_fix_iterations), (7, 1));
        let later = apply_layer(&quick, &serde_json::json!({"review_fix_iterations":4})).unwrap();
        assert_eq!(later.review_fix_iterations, 4);
    }

    #[test]
    fn refactor_perf_and_port_record_behaviour_before_the_blueprint() {
        let (record, facts) = (crate::engine::RECORD_STEP, crate::engine::FACTS_STEP);
        let (refactor, steps) = head("refactor-migration");
        assert_eq!(steps, [facts, "plan", "plan_review", record]);
        assert!(refactor.config.instructions.is_empty());
        let (perf, steps) = head("performance-optimization");
        assert_eq!(steps, [facts, "perf_scan", record]);
        assert!(perf.config.capture_before_after);
        let (port, steps) = head("port-language");
        assert_eq!(steps, [facts, "plan", "plan_review", record]);
        assert_eq!(
            (
                port.name.as_str(),
                port.category,
                port.icon.as_str(),
                port.shortcut.as_deref()
            ),
            ("Port to Another Language", Refactor, "swap", Some("/port"))
        );
        for words in [
            "target language",
            "one unit per task",
            "replay_subject",
            "exact command that will run the port",
            "from a fresh checkout with nothing built",
            "a bare path to a build output is not acceptable",
            "through {subject}",
            "runnable by exactly that command",
            "Never paste recorded outputs",
            "Parity means the recorded cases and what the request names",
            "Error kinds and exit codes must match",
            "rust-anything",
            "go-anything",
            "fast-anything",
            "ottod cases",
        ] {
            assert!(port.config.instructions.contains(words), "{words}");
        }
        let step = port.config.steps.iter().find(|s| s.key == record).unwrap();
        assert_eq!(
            (step.title.as_str(), step.kind, step.multi_model),
            ("Record Behaviour", Scan, false)
        );
        // Moonshot and the rest keep their steps.
        assert_eq!(head("moonshot").1, [facts, "moonshot_scan"]);
        assert_eq!(
            head("feature-implementation").1,
            [facts, "plan", "plan_review"]
        );
        validate(&port.config).unwrap();
    }
}
