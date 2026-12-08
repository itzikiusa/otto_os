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
    "Analyze requirements, inspect the repo digest, and produce a detailed plan.",
);
const PLAN_REVIEW: Step = (
    "plan_review",
    "Plan Review",
    PlanReview,
    "Challenge assumptions and verify the proposed plan against the code.",
);
const TASKS: Step = (
    "task_list",
    "Task List",
    TaskList,
    "Create verifiable tasks with disjoint, concrete file ownership.",
);
const IMPLEMENT: Step = (
    "implement",
    "Implement",
    Implement,
    "Implement the assigned slice and check its acceptance criteria.",
);
const TASK_REVIEW: Step = (
    "task_review",
    "Per-Task Review",
    TaskReview,
    "Validate the assigned changes and report any fixes or clarifications.",
);
const INTERMEDIATE: Step = (
    "intermediate_summary",
    "Intermediate Summary",
    Summary,
    "Summarize changes and surface deferred items before full review.",
);
const BUILD: Step = (
    "build_gate",
    "Build Gate",
    VerifyGate,
    "Run the repository's build and relevant test commands and record their outcomes.",
);
const REVIEW: Step = (
    "full_review",
    "Multi-Lens Review",
    FullReview,
    "Review repository evidence from the assigned lens.",
);
const VERIFY: Step = (
    "verify_findings",
    "Verify Findings",
    VerifyFindings,
    "Independently check each deduplicated claim against the code and available evidence.",
);
const LOOP: Step = (
    "fix_iteration",
    "Review & Fix Iterations",
    FixLoop,
    "Fix verified claims and rerun review and skeptic verification after each round.",
);
const FINAL: Step = (
    "final_summary",
    "Final Summary",
    FinalSummary,
    "Summarize work completed, checks run, remaining issues, and evidence.",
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

struct Builtin {
    id: &'static str,
    name: &'static str,
    description: &'static str,
    category: PresetCategory,
    icon: &'static str,
    shortcut: &'static str,
    steps: &'static [Step],
}

const BUILTINS: &[Builtin] = &[
    Builtin {
        id: "feature-implementation",
        name: "Feature Implementation",
        category: Feature,
        description: "End-to-end feature delivery: multi-model plan & review, live task board, parallel worktree implementation with skill evals, per-task review, multi-lens review & verified fix loop.",
        icon: "sparkle",
        shortcut: "/feat",
        steps: &[
            PLAN,
            PLAN_REVIEW,
            TASKS,
            IMPLEMENT,
            TASK_REVIEW,
            INTERMEDIATE,
            BUILD,
            REVIEW,
            VERIFY,
            LOOP,
            FINAL,
        ],
    },
    Builtin {
        id: "performance-optimization",
        name: "Performance Optimization",
        category: Performance,
        description: "Measure a baseline, optimize in parallel, and review measured before-and-after results.",
        icon: "zap",
        shortcut: "/perf",
        steps: &[
            PERF_SCAN,
            TASKS,
            IMPLEMENT,
            TASK_REVIEW,
            BUILD,
            REVIEW,
            VERIFY,
            LOOP,
            FINAL,
        ],
    },
    Builtin {
        id: "pr-review-readonly",
        name: "Read-only PR Review",
        category: PresetCategory::Review,
        description: "Review a PR across multiple lenses and independently verify each finding.",
        icon: "pr",
        shortcut: "/review",
        steps: &[BASELINE, BUILD, REVIEW, VERIFY, FINAL],
    },
    Builtin {
        id: "test-coverage",
        name: "Test Coverage",
        category: Testing,
        description: "Identify coverage gaps, author and run tests, and check assertions and flakiness.",
        icon: "check",
        shortcut: "/tests",
        steps: &[
            COVERAGE,
            TASKS,
            IMPLEMENT,
            TASK_REVIEW,
            BUILD,
            REVIEW,
            VERIFY,
            FINAL,
        ],
    },
    Builtin {
        id: "bug-hunt-fix",
        name: "Bug Hunt & Fix",
        category: Debugging,
        description: "Reproduce a bug, verify its root cause, implement a fix and regression test, and review both.",
        icon: "bug",
        shortcut: "/bugfix",
        steps: &[
            REPRO,
            PLAN_REVIEW,
            TASKS,
            IMPLEMENT,
            TASK_REVIEW,
            BUILD,
            REVIEW,
            VERIFY,
            FINAL,
        ],
    },
    Builtin {
        id: "refactor-migration",
        name: "Refactor & Migration",
        category: Refactor,
        description: "Review the blast radius, partition independent changes, and verify behavior through a compile and test gate.",
        icon: "split",
        shortcut: "/refactor",
        steps: &[
            PLAN,
            PLAN_REVIEW,
            TASKS,
            IMPLEMENT,
            BUILD,
            REVIEW,
            VERIFY,
            LOOP,
            FINAL,
        ],
    },
    Builtin {
        id: "security-audit",
        name: "Security Audit",
        category: Security,
        description: "Identify and verify security issues through defensive source review and recheck applied hardening.",
        icon: "shield",
        shortcut: "/security",
        steps: &[
            SECURITY_SCAN,
            VERIFY,
            TASKS,
            IMPLEMENT,
            BUILD,
            REVIEW,
            VERIFY_AUDIT,
            FINAL,
        ],
    },
    Builtin {
        id: "review-fix-loop",
        name: "Review & Fix Loop",
        category: PresetCategory::Review,
        description: "Run the build gate, verify review findings, fix them in parallel, and re-review each delta.",
        icon: "repeat",
        shortcut: "/fixloop",
        steps: &[BUILD, REVIEW, VERIFY, LOOP, FINAL],
    },
    Builtin {
        id: "architecture-docs",
        name: "Architecture Docs",
        category: Docs,
        description: "Scan repository contracts, draft documentation in parallel, and verify it against source evidence.",
        icon: "book",
        shortcut: "/docs",
        steps: &[DOC_SCAN, TASKS, IMPLEMENT, TASK_REVIEW, FINAL],
    },
    Builtin {
        id: "release-readiness",
        name: "Release Readiness",
        category: Release,
        description: "Audit release scope, run build, lint and tests, and verify fixes before writing the release checklist.",
        icon: "rocket",
        shortcut: "/release",
        steps: &[RELEASE_SCAN, BUILD, REVIEW, VERIFY, LOOP, FINAL],
    },
];

const VERIFY_AUDIT: Step = (
    "verify_audit",
    "Re-Verification Audit",
    VerifyFindings,
    "Recheck applied hardening and verify the remaining defensive findings.",
);

pub fn builtins() -> Vec<FlowPreset> {
    BUILTINS
        .iter()
        .map(|b| {
            let steps = b
                .steps
                .iter()
                .map(|&(key, title, kind, description)| FlowStepSpec {
                    key: key.into(),
                    title: title.into(),
                    kind,
                    enabled: true,
                    skippable: kind != FinalSummary,
                    delegate_to_ai: false,
                    multi_model: kind == Plan || matches!(key, "perf_scan" | "security_scan"),
                    // 0 = unlimited (no hard active-time kill while the agent is working).
                    budget_secs: 0,
                    description: description.into(),
                })
                .collect();
            let read_only = b.id == "pr-review-readonly";
            // Only a fix loop spends fix iterations.
            let review_fix_iterations = match b.id {
                _ if !b.steps.iter().any(|step| step.2 == FixLoop) => 0,
                "review-fix-loop" => 3,
                _ => 2,
            };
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
    let config = serde_json::from_value(config)
        .map_err(|error| Error::Invalid(format!("invalid flow settings: {error}")))?;
    validate(&config)?;
    Ok(config)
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
