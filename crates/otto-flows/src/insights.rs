//! Thread Flows Pass 5 operational analytics, planning governance, verification
//! provenance, performance diagnostics, and sanitized reporting (OT-06.04 .. OT-06.32).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::Path;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use otto_core::{Error, Id, Result, new_id};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::heavy_lock::HeavyLockStatus;
use crate::token_opt::is_owned;
use crate::types::*;

/// Checkpoint keys used by Pass 5 Thread Flows capabilities.
pub(crate) const CHECKLIST_PROVENANCE_KEY: &str = "checklist-provenance";
pub(crate) const SUPERSEDED_PLANS_KEY: &str = "superseded-plans";
pub(crate) const VERDICT_CONTESTATIONS_KEY: &str = "verdict-contestations";
pub(crate) const MINIMAL_REPROS_KEY: &str = "minimal-repros";
pub(crate) const DEFERRED_CRITERIA_KEY: &str = "deferred-criteria";
pub(crate) const FILE_BLOCKS_KEY: &str = "file-block-history";
pub(crate) const REPLAY_COMMAND_VERSIONS_KEY: &str = "replay-command-versions";
pub(crate) const DISK_ESTIMATE_KEY: &str = "disk-provision-estimate";
pub(crate) const RETRY_STAGGER_KEY: &str = "retry-stagger-schedule";
pub(crate) const STARTUP_VARIANCE_KEY: &str = "startup-variance";
pub(crate) const REPLAY_EXCLUSIONS_KEY: &str = "replay-exclusions";
pub(crate) const RESOURCE_BASELINE_KEY: &str = "resource-baseline";
pub(crate) const RESOURCE_AFTER_KEY: &str = "resource-after";
pub(crate) const BRANCH_COVERAGE_KEY: &str = "changed-branch-coverage";
pub(crate) const SCHEDULER_QUEUE_KEY: &str = "scheduler-queue-wait";

/// Lowercase SHA-256 hex digest of a UTF-8 string.
pub fn sha256_str(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = Sha256::digest(input.as_bytes());
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

// ============================================================================
// OT-06.04: Longest dependency chain beside the worker graph
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CriticalPathNode {
    pub task_id: Id,
    pub seq: usize,
    pub title: String,
    pub status: TaskStatus,
    pub depth: usize,
    pub remaining_downstream: usize,
    pub eligible_to_resume: bool,
    pub blocked_by: Vec<Id>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CriticalPathReport {
    pub chain: Vec<CriticalPathNode>,
    pub chain_length: usize,
    pub total_tasks: usize,
    pub eligible_task_ids: Vec<Id>,
    pub blocked_task_ids: Vec<Id>,
    pub bottleneck_task_id: Option<Id>,
    pub checkpoint_revision: Option<String>,
}

fn task_satisfied_for_deps(status: TaskStatus) -> bool {
    matches!(
        status,
        TaskStatus::Done | TaskStatus::ReadyForReview | TaskStatus::Skipped
    )
}

/// Compute the longest dependency chain (critical path) through `tasks` alongside
/// which unfinished tasks are currently eligible to resume vs blocked by
/// unfinished prerequisites, carrying the checkpoint revision stamp.
pub fn compute_critical_path(
    tasks: &[ThreadFlowTask],
    checkpoint_revision: Option<String>,
) -> CriticalPathReport {
    if tasks.is_empty() {
        return CriticalPathReport {
            checkpoint_revision,
            ..CriticalPathReport::default()
        };
    }
    let idx_by_id: HashMap<&str, usize> = tasks
        .iter()
        .enumerate()
        .map(|(i, t)| (t.id.as_str(), i))
        .collect();
    let n = tasks.len();
    let mut prereqs: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut dependents: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut in_deg = vec![0usize; n];
    for (i, t) in tasks.iter().enumerate() {
        for dep in &t.depends_on {
            if let Some(&d) = idx_by_id.get(dep.as_str())
                && d != i
                && !prereqs[i].contains(&d)
            {
                prereqs[i].push(d);
                dependents[d].push(i);
                in_deg[i] += 1;
            }
        }
    }

    // Kahn's topological order for deterministic longest-path DP.
    let mut ready: BTreeSet<usize> = (0..n).filter(|&i| in_deg[i] == 0).collect();
    let mut topo = Vec::with_capacity(n);
    while let Some(u) = ready.pop_first() {
        topo.push(u);
        for &v in &dependents[u] {
            in_deg[v] -= 1;
            if in_deg[v] == 0 {
                ready.insert(v);
            }
        }
    }
    // Include any cyclic fallback nodes deterministically if graph wasn't validated.
    if topo.len() < n {
        let seen: HashSet<usize> = topo.iter().copied().collect();
        for i in 0..n {
            if !seen.contains(&i) {
                topo.push(i);
            }
        }
    }

    let mut depth = vec![1usize; n];
    let mut parent: Vec<Option<usize>> = vec![None; n];
    for &u in &topo {
        for &v in &dependents[u] {
            let candidate = depth[u] + 1;
            let better = candidate > depth[v]
                || (candidate == depth[v]
                    && parent[v].is_none_or(|cur| tasks[u].seq < tasks[cur].seq));
            if better {
                depth[v] = candidate;
                parent[v] = Some(u);
            }
        }
    }

    let mut rem_down = vec![0usize; n];
    for &u in topo.iter().rev() {
        let mut best = 0usize;
        for &v in &dependents[u] {
            best = best.max(1 + rem_down[v]);
        }
        rem_down[u] = best;
    }

    let end_idx = (0..n)
        .max_by(|&a, &b| {
            depth[a]
                .cmp(&depth[b])
                .then_with(|| tasks[b].seq.cmp(&tasks[a].seq))
        })
        .unwrap_or(0);

    let mut raw_chain = Vec::new();
    let mut cur = Some(end_idx);
    let mut guard = 0usize;
    while let Some(i) = cur {
        raw_chain.push(i);
        cur = parent[i];
        guard += 1;
        if guard > n {
            break;
        }
    }
    raw_chain.reverse();

    let satisfied: HashSet<&str> = tasks
        .iter()
        .filter(|t| task_satisfied_for_deps(t.status))
        .map(|t| t.id.as_str())
        .collect();

    let mut eligible_task_ids = Vec::new();
    let mut blocked_task_ids = Vec::new();
    for t in tasks {
        if task_satisfied_for_deps(t.status) {
            continue;
        }
        let unmet: Vec<Id> = t
            .depends_on
            .iter()
            .filter(|d| !satisfied.contains(d.as_str()))
            .cloned()
            .collect();
        if unmet.is_empty() {
            eligible_task_ids.push(t.id.clone());
        } else {
            blocked_task_ids.push(t.id.clone());
        }
    }

    let chain: Vec<CriticalPathNode> = raw_chain
        .into_iter()
        .map(|i| {
            let t = &tasks[i];
            let blocked_by: Vec<Id> = t
                .depends_on
                .iter()
                .filter(|d| !satisfied.contains(d.as_str()))
                .cloned()
                .collect();
            let eligible = !task_satisfied_for_deps(t.status) && blocked_by.is_empty();
            CriticalPathNode {
                task_id: t.id.clone(),
                seq: t.seq,
                title: t.title.clone(),
                status: t.status,
                depth: depth[i],
                remaining_downstream: rem_down[i],
                eligible_to_resume: eligible,
                blocked_by,
            }
        })
        .collect();

    let bottleneck_task_id = chain
        .iter()
        .find(|node| !task_satisfied_for_deps(node.status))
        .map(|node| node.task_id.clone());

    CriticalPathReport {
        chain_length: chain.len(),
        chain,
        total_tasks: tasks.len(),
        eligible_task_ids,
        blocked_task_ids,
        bottleneck_task_id,
        checkpoint_revision,
    }
}

// ============================================================================
// OT-06.05: Estimate peak disk use before provisioning worktrees
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiskProvisionEstimate {
    pub repo_working_bytes: u64,
    pub estimated_per_worktree_bytes: u64,
    pub planned_worktrees: usize,
    pub peak_bytes: u64,
    pub free_disk_bytes: u64,
    pub min_free_disk_bytes: u64,
    pub within_budget: bool,
    pub recommended_max_worktrees: usize,
    pub warning: Option<String>,
}

const BYTES_PER_GB: f64 = 1024.0 * 1024.0 * 1024.0;
const WORKTREE_METADATA_OVERHEAD_BYTES: u64 = 32 * 1024 * 1024; // 32 MiB git index/staging safety margin

/// Estimate working-tree footprint (excluding `.git` object store and heavy
/// ignored caches like `target` / `node_modules` that worktrees do not clone).
/// This synchronous directory walk must run on a blocking thread.
pub fn measure_repo_working_bytes(root: &Path) -> u64 {
    const MAX_ENTRIES: usize = 25_000;
    let mut total: u64 = 0;
    let mut visited: usize = 0;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        #[expect(
            clippy::disallowed_methods,
            reason = "checkout and estimate_disk_before_worktrees both offload the walk with spawn_blocking"
        )]
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            visited += 1;
            if visited > MAX_ENTRIES {
                return total;
            }
            let name = entry.file_name();
            if matches!(
                name.to_str(),
                Some(".git" | "target" | "node_modules" | ".otto-flow-worktrees")
            ) {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_dir() {
                stack.push(entry.path());
            } else if meta.is_file() {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

/// Estimate peak disk use before provisioning `planned_worktrees` concurrent
/// worktrees and recommend a safe upper bound against `free_disk_gb` and
/// `min_free_disk_gb`.
pub fn estimate_worktree_disk_usage(
    repo_working_bytes: u64,
    planned_worktrees: usize,
    free_disk_gb: f64,
    min_free_disk_gb: f64,
) -> DiskProvisionEstimate {
    // Each worktree checks out tracked files plus index/build scratch overhead (~1.25x + 32 MiB).
    let per_wt = repo_working_bytes
        .saturating_add(repo_working_bytes / 4)
        .saturating_add(WORKTREE_METADATA_OVERHEAD_BYTES);
    let planned = planned_worktrees.max(1);
    let peak_bytes = per_wt.saturating_mul(planned as u64);
    let free_disk_bytes = if free_disk_gb.is_finite() && free_disk_gb > 0.0 {
        (free_disk_gb * BYTES_PER_GB) as u64
    } else {
        0
    };
    let min_free_disk_bytes = if min_free_disk_gb.is_finite() && min_free_disk_gb > 0.0 {
        (min_free_disk_gb * BYTES_PER_GB) as u64
    } else {
        0
    };
    let headroom = free_disk_bytes.saturating_sub(min_free_disk_bytes);
    let within_budget = peak_bytes <= headroom;
    let recommended = headroom
        .checked_div(per_wt)
        .map_or(planned, |count| (count as usize).clamp(1, planned));
    let warning = if within_budget {
        None
    } else {
        let peak_gb = (peak_bytes as f64) / BYTES_PER_GB;
        let headroom_gb = (headroom as f64) / BYTES_PER_GB;
        Some(format!(
            "Peak disk estimate for {planned} worktree(s) ({peak_gb:.2} GB) exceeds safe free headroom ({headroom_gb:.2} GB above {min_free_disk_gb:.1} GB floor); cap concurrency at {recommended} worktree(s)."
        ))
    };
    DiskProvisionEstimate {
        repo_working_bytes,
        estimated_per_worktree_bytes: per_wt,
        planned_worktrees: planned,
        peak_bytes,
        free_disk_bytes,
        min_free_disk_bytes,
        within_budget,
        recommended_max_worktrees: recommended,
        warning,
    }
}

// ============================================================================
// OT-06.06: Explain unused capacity when ready tasks remain queued
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapacityConstraint {
    pub code: String,
    pub label: String,
    pub detail: String,
    pub affected_tasks: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapacityUtilizationReport {
    pub configured_parallel_agents: usize,
    pub configured_worktrees: usize,
    pub effective_concurrency: usize,
    pub active_workers: usize,
    pub idle_slots: usize,
    pub ready_queued_tasks: usize,
    pub blocked_by_dependencies: usize,
    pub reasons: Vec<CapacityConstraint>,
}

/// Diagnose why worker capacity slots are idle while ready or pending tasks
/// remain queued. Assumes Git worktree support unless told otherwise via
/// [`explain_unused_capacity_with_context`].
pub fn explain_unused_capacity(
    snap: &FlowRunSnapshot,
    heavy_lock: Option<&HeavyLockStatus>,
    disk_estimate: Option<&DiskProvisionEstimate>,
    staggered_retries_waiting: usize,
) -> CapacityUtilizationReport {
    explain_unused_capacity_with_context(
        snap,
        heavy_lock,
        disk_estimate,
        staggered_retries_waiting,
        true,
    )
}

/// Diagnose unused capacity using the scheduler's exact effective concurrency
/// (including non-Git directories where isolated worktrees are unavailable and
/// tasks are serialized to concurrency 1).
pub fn explain_unused_capacity_with_context(
    snap: &FlowRunSnapshot,
    heavy_lock: Option<&HeavyLockStatus>,
    disk_estimate: Option<&DiskProvisionEstimate>,
    staggered_retries_waiting: usize,
    has_git_worktree_support: bool,
) -> CapacityUtilizationReport {
    let configured_parallel = snap.run.config.max_parallel_agents.max(1);
    let configured_worktrees = snap.run.config.max_worktrees.max(1);
    let effective_worktrees = if has_git_worktree_support {
        configured_worktrees
    } else {
        1
    };
    let effective = configured_parallel.min(effective_worktrees).max(1);

    let active_workers = snap
        .agents
        .iter()
        .filter(|a| matches!(a.status, AgentStatus::Running | AgentStatus::WaitingLock))
        .count();
    let satisfied: HashSet<&str> = snap
        .tasks
        .iter()
        .filter(|t| task_satisfied_for_deps(t.status))
        .map(|t| t.id.as_str())
        .collect();

    let mut ready_queued = 0usize;
    let mut blocked_deps = 0usize;
    for t in &snap.tasks {
        if matches!(t.status, TaskStatus::Pending | TaskStatus::NeedsFixes) {
            if t.depends_on.iter().all(|d| satisfied.contains(d.as_str())) {
                ready_queued += 1;
            } else {
                blocked_deps += 1;
            }
        }
    }

    let idle_slots = configured_parallel.saturating_sub(active_workers);
    let mut reasons = Vec::new();

    if !has_git_worktree_support && configured_parallel > 1 {
        reasons.push(CapacityConstraint {
            code: "no_git_worktrees".into(),
            label: "No Git worktree isolation".into(),
            detail: format!(
                "Working directory is not a Git repository; scheduler serialized tasks to effective concurrency 1 instead of {configured_parallel} because isolated worktrees are unavailable."
            ),
            affected_tasks: ready_queued.max(configured_parallel.saturating_sub(1)),
        });
    }

    if snap.run.status == RunStatus::Paused {
        reasons.push(CapacityConstraint {
            code: "run_paused".into(),
            label: "Flow paused".into(),
            detail: "The run is paused; ready tasks remain queued until resumed.".into(),
            affected_tasks: ready_queued,
        });
    } else if snap.run.status == RunStatus::WaitingInput {
        reasons.push(CapacityConstraint {
            code: "waiting_input".into(),
            label: "Waiting for user input".into(),
            detail: "An open question or check decision holds scheduling.".into(),
            affected_tasks: ready_queued,
        });
    }

    if configured_worktrees < configured_parallel && ready_queued > 0 {
        reasons.push(CapacityConstraint {
            code: "worktree_cap".into(),
            label: "Worktree limit caps parallelism".into(),
            detail: format!(
                "max_worktrees ({configured_worktrees}) is lower than max_parallel_agents ({configured_parallel}), leaving {} slot(s) unused.",
                configured_parallel - configured_worktrees
            ),
            affected_tasks: ready_queued.min(configured_parallel - configured_worktrees),
        });
    }

    if let Some(lock) = heavy_lock
        && lock.queue_depth > 0
    {
        reasons.push(CapacityConstraint {
            code: "heavy_lock_contention".into(),
            label: "Heavy build/test lock contention".into(),
            detail: format!(
                "{} heavy job(s) waiting for {} / {} machine slot(s) or repository lock.",
                lock.queue_depth, lock.used_slots, lock.max_slots
            ),
            affected_tasks: lock.queue_depth,
        });
    }

    if let Some(est) = disk_estimate
        && !est.within_budget
    {
        reasons.push(CapacityConstraint {
            code: "disk_headroom_guard".into(),
            label: "Disk headroom guard".into(),
            detail: est
                .warning
                .clone()
                .unwrap_or_else(|| "Free disk headroom limits additional worktrees.".into()),
            affected_tasks: ready_queued,
        });
    }

    if let Some(res) = snap.run.metrics.resources.as_ref() {
        if res.ram_used_pct >= snap.run.config.max_ram_percent {
            reasons.push(CapacityConstraint {
                code: "ram_pressure_guard".into(),
                label: "RAM ceiling reached".into(),
                detail: format!(
                    "RAM usage ({:.0}%) reached max_ram_percent ({:.0}%).",
                    res.ram_used_pct, snap.run.config.max_ram_percent
                ),
                affected_tasks: ready_queued,
            });
        }
        if res.free_disk_gb < snap.run.config.min_free_disk_gb {
            reasons.push(CapacityConstraint {
                code: "low_disk_guard".into(),
                label: "Free disk floor breached".into(),
                detail: format!(
                    "Free disk ({:.1} GB) is below min_free_disk_gb ({:.1} GB).",
                    res.free_disk_gb, snap.run.config.min_free_disk_gb
                ),
                affected_tasks: ready_queued,
            });
        }
    }

    if staggered_retries_waiting > 0 {
        reasons.push(CapacityConstraint {
            code: "retry_stagger_backoff".into(),
            label: "Staggered provider-outage retry backoff".into(),
            detail: format!(
                "{staggered_retries_waiting} eligible worker(s) are staggered to avoid synchronized retry bursts."
            ),
            affected_tasks: staggered_retries_waiting,
        });
    }

    if blocked_deps > 0 && idle_slots > 0 {
        reasons.push(CapacityConstraint {
            code: "dependency_barrier".into(),
            label: "Dependency barrier".into(),
            detail: format!(
                "{blocked_deps} queued task(s) are waiting for prerequisite tasks to integrate."
            ),
            affected_tasks: blocked_deps,
        });
    }

    CapacityUtilizationReport {
        configured_parallel_agents: configured_parallel,
        configured_worktrees,
        effective_concurrency: effective,
        active_workers,
        idle_slots,
        ready_queued_tasks: ready_queued,
        blocked_by_dependencies: blocked_deps,
        reasons,
    }
}

// ============================================================================
// OT-06.07: Separate speculative findings from independently reproduced failures
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingEvidenceTier {
    IndependentlyReproduced,
    Speculative,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClassifiedFinding {
    pub finding_id: Id,
    pub title: String,
    pub severity: Severity,
    pub status: FindingStatus,
    pub tier: FindingEvidenceTier,
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FindingEvidencePartition {
    pub reproduced: Vec<ClassifiedFinding>,
    pub speculative: Vec<ClassifiedFinding>,
    pub reproduced_count: usize,
    pub speculative_count: usize,
}

fn indicates_unreproduced(text: &str) -> bool {
    let lower = text.to_ascii_lowercase().replace('\u{2019}', "'");
    [
        "could not reproduce",
        "couldn't reproduce",
        "unable to reproduce",
        "not reproduced",
        "cannot reproduce",
        "can't reproduce",
        "did not reproduce",
        "didn't reproduce",
        "unreproduced",
        "code inspection only",
        "static inspection only",
        "by inspection only",
        "not yet run",
        "not executed",
        "unexecuted",
        "proposed repro",
        "suggested repro",
    ]
    .iter()
    .any(|phrase| lower.contains(phrase))
}

fn indicates_passing_or_unexecuted(text: &str) -> bool {
    let lower = text.to_ascii_lowercase().replace('\u{2019}', "'");
    [
        "exited with status 0",
        "exited with code 0",
        "exited with 0",
        "exit status 0",
        "exit code 0",
        "exit_code=0",
        "exit_code: 0",
        "exit 0",
        "returned status 0",
        "returned 0",
        "all tests passed",
        "0 failed",
        "try running",
        "could reproduce",
        "should reproduce",
        "might reproduce",
        "can be reproduced",
        "to reproduce:",
        "to reproduce,",
        "would fail",
    ]
    .iter()
    .any(|phrase| lower.contains(phrase))
}

/// Parse an explicit numeric exit code following exit-status phrasing and
/// return `true` ONLY when a non-zero exit code was observed (OT-06.07).
fn has_nonzero_exit_code_mention(lower: &str) -> bool {
    let prefixes = [
        "exited with status ",
        "exited with code ",
        "exited with ",
        "exit status ",
        "exit code ",
        "exit_code=",
        "exit_code: ",
        "exit_code:",
        "exit ",
    ];
    for prefix in prefixes {
        let mut search = lower;
        while let Some(idx) = search.find(prefix) {
            let rest = &search[idx + prefix.len()..];
            let trimmed = rest.trim_start_matches([' ', ':', '=']);
            let num_end = trimmed
                .find(|c: char| !c.is_ascii_digit() && c != '-')
                .unwrap_or(trimmed.len());
            if num_end > 0
                && let Ok(code) = trimmed[..num_end].parse::<i64>()
                && code != 0
            {
                return true;
            }
            search = &search[idx + prefix.len()..];
        }
    }
    false
}

fn contains_observed_failure_proof(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty()
        || indicates_unreproduced(trimmed)
        || indicates_passing_or_unexecuted(trimmed)
    {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if has_nonzero_exit_code_mention(&lower) {
        return true;
    }
    [
        "assertion failed",
        "assertion `",
        "panicked at",
        "traceback (most recent call last)",
        "segfault",
        "sigsegv",
        "stack overflow",
        "fatal error",
        "test result: failed",
        "failing test",
        "failed with ",
        "http 400",
        "http 401",
        "http 403",
        "http 404",
        "http 409",
        "http 422",
        "http 429",
        "http 500",
        "http 502",
        "http 503",
        "status 500",
        "status 400",
        "status 401",
        "status 403",
        "status 404",
        "status 422",
        "returned 500",
        "returned 400",
        "returned 401",
        "returned 403",
        "returned 404",
        "returned 422",
        "returned 502",
        "returned 503",
        "error[e",
        "independently reproduced",
        "reproduced failure",
        "reproduced crash",
        "reproduced panic",
        "reproduced error",
        "reproduced bug",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
}

fn has_concrete_repro_proof(f: &ThreadFlowFinding) -> bool {
    // Explicit structured negative flag always classifies as unreproduced.
    if f.meta.get("reproduced").and_then(|v| v.as_bool()) == Some(false) {
        return false;
    }
    if f.verifier_note
        .as_deref()
        .is_some_and(indicates_unreproduced)
        || indicates_unreproduced(&f.evidence)
    {
        return false;
    }
    // An explicit zero `repro_exit_code` proves the command passed rather than
    // reproducing a failure, unless `reproduced: true` explicitly says a
    // failure condition was observed (e.g. exploit returned HTTP 200).
    let explicit_reproduced = f.meta.get("reproduced").and_then(|v| v.as_bool()) == Some(true);
    let has_request_evidence = f
        .meta
        .get("request_ids")
        .and_then(|v| v.as_array())
        .is_some_and(|a| !a.is_empty());
    let has_nonzero_repro_exit = f
        .meta
        .get("repro_exit_code")
        .and_then(|v| v.as_i64())
        .is_some_and(|code| code != 0);
    // Note: a proposed `repro_command` string alone NEVER qualifies without
    // observed failure evidence (OT-06.07).
    let has_observed_note = f
        .verifier_note
        .as_deref()
        .is_some_and(contains_observed_failure_proof);
    let has_observed_evidence = contains_observed_failure_proof(&f.evidence);

    explicit_reproduced
        || has_request_evidence
        || has_nonzero_repro_exit
        || has_observed_note
        || has_observed_evidence
}

/// Separate independently reproduced failures (verified/reverified/fixed with
/// structured proof of a reproduced failure) from inspected-only or speculative
/// leads.
pub fn partition_findings_by_evidence(findings: &[ThreadFlowFinding]) -> FindingEvidencePartition {
    let mut reproduced = Vec::new();
    let mut speculative = Vec::new();
    for f in findings {
        let verified_state = matches!(
            f.status,
            FindingStatus::Verified
                | FindingStatus::Assigned
                | FindingStatus::Fixed
                | FindingStatus::Reverified
        );
        if verified_state && has_concrete_repro_proof(f) {
            reproduced.push(ClassifiedFinding {
                finding_id: f.id.clone(),
                title: f.title.clone(),
                severity: f.severity,
                status: f.status,
                tier: FindingEvidenceTier::IndependentlyReproduced,
                reason: f
                    .verifier_note
                    .clone()
                    .filter(|n| !n.trim().is_empty())
                    .unwrap_or_else(|| "Independently reproduced with structured proof.".into()),
            });
        } else {
            let reason = match f.status {
                FindingStatus::Unverified => {
                    "Speculative lead awaiting independent reproduction.".into()
                }
                FindingStatus::Refuted => "Refuted during independent verification.".into(),
                FindingStatus::Deduped => "Duplicate of another discovery lead.".into(),
                _ => "Verified by inspection only; lacks structured proof of an independent reproduction.".into(),
            };
            speculative.push(ClassifiedFinding {
                finding_id: f.id.clone(),
                title: f.title.clone(),
                severity: f.severity,
                status: f.status,
                tier: FindingEvidenceTier::Speculative,
                reason,
            });
        }
    }
    FindingEvidencePartition {
        reproduced_count: reproduced.len(),
        speculative_count: speculative.len(),
        reproduced,
        speculative,
    }
}

// ============================================================================
// OT-06.08: Trace which user clarification changed each checklist item
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChecklistProvenanceEntry {
    pub check_id: Id,
    pub check_title: String,
    pub question_id: Id,
    pub question_text: String,
    pub answer_text: String,
    pub answered_by: Id,
    pub answered_at: DateTime<Utc>,
    pub change_kind: String,
    pub diff_summary: String,
}

// ============================================================================
// OT-06.09: Allow a scoped replan after a dependency is withdrawn
// ============================================================================

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct ReplacementTaskSpec {
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub owned_files: Vec<String>,
    #[serde(default)]
    pub depends_on: Vec<Id>,
    #[serde(default)]
    pub group: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ScopedReplanReq {
    pub withdrawn_task_id: Id,
    pub reason: String,
    #[serde(default)]
    pub replacement_tasks: Vec<ReplacementTaskSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopedReplanResult {
    pub withdrawn_task_id: Id,
    pub reason: String,
    pub affected_task_ids: Vec<Id>,
    pub preserved_task_ids: Vec<Id>,
    pub added_task_ids: Vec<Id>,
    pub superseded_plan_version: u32,
    pub checkpoint_revision: Option<String>,
}

/// Compute transitive dependents of `root_id` in `tasks`.
pub fn transitive_dependents(tasks: &[ThreadFlowTask], root_id: &str) -> Vec<Id> {
    let mut children: HashMap<&str, Vec<&str>> = HashMap::new();
    for t in tasks {
        for dep in &t.depends_on {
            children
                .entry(dep.as_str())
                .or_default()
                .push(t.id.as_str());
        }
    }
    let mut visited = HashSet::new();
    let mut queue = VecDeque::new();
    queue.push_back(root_id);
    let mut out = Vec::new();
    while let Some(cur) = queue.pop_front() {
        if let Some(nexts) = children.get(cur) {
            for &nxt in nexts {
                if visited.insert(nxt) {
                    out.push(nxt.to_string());
                    queue.push_back(nxt);
                }
            }
        }
    }
    out
}

// ============================================================================
// OT-06.10: Preview which completed tasks a direction change invalidates
// ============================================================================

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct DirectionChangePreviewReq {
    pub summary: String,
    pub changed_files: Vec<String>,
    pub changed_task_ids: Vec<Id>,
    pub changed_check_ids: Vec<Id>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvalidatedTaskPreview {
    pub task_id: Id,
    pub seq: usize,
    pub title: String,
    pub status: TaskStatus,
    pub reason: String,
    pub direct: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectionChangePreview {
    pub summary: String,
    pub invalidated_completed_tasks: Vec<InvalidatedTaskPreview>,
    pub invalidated_pending_tasks: Vec<InvalidatedTaskPreview>,
    pub preserved_completed_tasks: Vec<Id>,
    pub invalidated_check_ids: Vec<Id>,
    pub preserved_check_ids: Vec<Id>,
    pub estimated_rework_tokens: u64,
    pub checkpoint_revision: Option<String>,
}

/// Dry-run blast-radius preview for a direction change: computes which
/// completed tasks & checks become invalidated (directly or via downstream
/// dependencies) vs which completed tasks stay valid and preserved.
pub fn preview_direction_change(
    snap: &FlowRunSnapshot,
    req: &DirectionChangePreviewReq,
    checkpoint_revision: Option<String>,
) -> DirectionChangePreview {
    let explicit_tasks: HashSet<&str> = req.changed_task_ids.iter().map(String::as_str).collect();
    let mut direct_reasons: HashMap<Id, String> = HashMap::new();

    for t in &snap.tasks {
        if explicit_tasks.contains(t.id.as_str()) {
            direct_reasons.insert(
                t.id.clone(),
                "Directly targeted by the direction change.".into(),
            );
            continue;
        }
        let matching: Vec<&str> = t
            .owned_files
            .iter()
            .filter(|owned| {
                req.changed_files.iter().any(|cf| {
                    is_owned(cf, std::slice::from_ref(*owned))
                        || is_owned(owned, std::slice::from_ref(cf))
                })
            })
            .map(String::as_str)
            .collect();
        if !matching.is_empty() {
            direct_reasons.insert(
                t.id.clone(),
                format!("Owned file overlap: {}", matching.join(", ")),
            );
        }
    }

    let mut all_impacted: HashMap<Id, (bool, String)> = HashMap::new();
    for (tid, reason) in &direct_reasons {
        all_impacted.insert(tid.clone(), (true, reason.clone()));
    }
    for tid in direct_reasons.keys() {
        for dep_id in transitive_dependents(&snap.tasks, tid) {
            all_impacted.entry(dep_id).or_insert_with(|| {
                (
                    false,
                    format!("Depends transitively on invalidated task '{tid}'."),
                )
            });
        }
    }

    let mut invalidated_completed_tasks = Vec::new();
    let mut invalidated_pending_tasks = Vec::new();
    let mut preserved_completed_tasks = Vec::new();
    let mut estimated_rework_tokens: u64 = 0;

    for t in &snap.tasks {
        let completed = matches!(t.status, TaskStatus::Done | TaskStatus::ReadyForReview);
        if let Some((direct, reason)) = all_impacted.get(&t.id) {
            let entry = InvalidatedTaskPreview {
                task_id: t.id.clone(),
                seq: t.seq,
                title: t.title.clone(),
                status: t.status,
                reason: reason.clone(),
                direct: *direct,
            };
            if completed {
                estimated_rework_tokens = estimated_rework_tokens.saturating_add(t.tokens_used);
                invalidated_completed_tasks.push(entry);
            } else {
                invalidated_pending_tasks.push(entry);
            }
        } else if completed {
            preserved_completed_tasks.push(t.id.clone());
        }
    }

    let explicit_checks: HashSet<&str> = req.changed_check_ids.iter().map(String::as_str).collect();
    let mut invalidated_check_ids = Vec::new();
    let mut preserved_check_ids = Vec::new();
    for c in &snap.checks {
        let impacted = explicit_checks.contains(c.id.as_str())
            || c.task_ids.iter().any(|tid| all_impacted.contains_key(tid));
        if impacted {
            invalidated_check_ids.push(c.id.clone());
        } else {
            preserved_check_ids.push(c.id.clone());
        }
    }

    DirectionChangePreview {
        summary: req.summary.clone(),
        invalidated_completed_tasks,
        invalidated_pending_tasks,
        preserved_completed_tasks,
        invalidated_check_ids,
        preserved_check_ids,
        estimated_rework_tokens,
        checkpoint_revision,
    }
}

// ============================================================================
// OT-06.11: Expose duplicate discovery leads grouped by underlying cause
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CauseCluster {
    pub cause_key: String,
    pub canonical_finding_id: Id,
    pub canonical_title: String,
    pub file_path: String,
    pub symbol: Option<String>,
    pub duplicate_finding_ids: Vec<Id>,
    pub lenses: Vec<String>,
    pub total_leads: usize,
}

/// Group discovery leads by underlying root cause (`duplicate_of`, identical
/// fingerprint, or identical `(file_path, symbol)` pair).
pub fn group_duplicate_leads_by_cause(findings: &[ThreadFlowFinding]) -> Vec<CauseCluster> {
    let by_id: HashMap<&str, &ThreadFlowFinding> =
        findings.iter().map(|f| (f.id.as_str(), f)).collect();
    let mut groups: BTreeMap<String, Vec<&ThreadFlowFinding>> = BTreeMap::new();

    for f in findings {
        // Resolve root canonical finding through duplicate_of chain (bounded).
        let mut root = f;
        for _ in 0..8 {
            let Some(parent_id) = root.duplicate_of.as_deref() else {
                break;
            };
            let Some(&parent) = by_id.get(parent_id) else {
                break;
            };
            root = parent;
        }
        let cause_key = if !root.fingerprint.trim().is_empty() {
            format!("fp:{}", root.fingerprint.trim())
        } else if let Some(sym) = root.symbol.as_deref().filter(|s| !s.trim().is_empty()) {
            format!("sym:{}:{}", root.file_path.trim(), sym.trim())
        } else {
            format!(
                "loc:{}:{}",
                root.file_path.trim(),
                root.title.trim().to_ascii_lowercase()
            )
        };
        groups.entry(cause_key).or_default().push(f);
    }

    let mut clusters: Vec<CauseCluster> = groups
        .into_iter()
        .map(|(cause_key, members)| {
            let canonical = members
                .iter()
                .copied()
                .find(|m| m.duplicate_of.is_none() && m.status != FindingStatus::Deduped)
                .unwrap_or(members[0]);
            let duplicate_finding_ids: Vec<Id> = members
                .iter()
                .filter(|m| m.id != canonical.id)
                .map(|m| m.id.clone())
                .collect();
            let lenses: Vec<String> = members
                .iter()
                .map(|m| m.lens.clone())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            CauseCluster {
                cause_key,
                canonical_finding_id: canonical.id.clone(),
                canonical_title: canonical.title.clone(),
                file_path: canonical.file_path.clone(),
                symbol: canonical.symbol.clone(),
                duplicate_finding_ids,
                lenses,
                total_leads: members.len(),
            }
        })
        .collect();

    clusters.sort_by(|a, b| {
        b.total_leads
            .cmp(&a.total_leads)
            .then_with(|| a.canonical_title.cmp(&b.canonical_title))
    });
    clusters
}

// ============================================================================
// OT-06.12: Let reviewers contest an automated verdict with a counterexample
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerdictTargetKind {
    Finding,
    Check,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ContestVerdictReq {
    pub target_kind: VerdictTargetKind,
    pub target_id: Id,
    pub counterexample: String,
    #[serde(default)]
    pub expected_outcome: String,
    #[serde(default)]
    pub command_or_input: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerdictContestation {
    pub id: Id,
    pub target_kind: VerdictTargetKind,
    pub target_id: Id,
    pub prior_verdict: String,
    pub new_status: String,
    pub reviewer_id: Id,
    pub counterexample: String,
    pub expected_outcome: String,
    pub command_or_input: Option<String>,
    pub checkpoint_revision: Option<String>,
    pub created_at: DateTime<Utc>,
}

// ============================================================================
// OT-06.13: Display per-pass marginal yield of newly confirmed findings
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PassMarginalYield {
    pub round: u32,
    pub raw_findings: usize,
    pub newly_confirmed: usize,
    pub deduped: usize,
    pub refuted: usize,
    pub cumulative_confirmed: usize,
    pub marginal_yield_pct: f64,
    pub diminishing_returns: bool,
}

/// Compute per-round marginal yield of newly confirmed findings across review passes.
pub fn compute_pass_marginal_yield(findings: &[ThreadFlowFinding]) -> Vec<PassMarginalYield> {
    compute_pass_marginal_yield_with_rounds(findings, 0)
}

/// OT-06.13: Compute per-round marginal yield seeded from actual completed
/// review passes (`completed_rounds`), retaining zero-finding passes so
/// diminishing returns are always visible.
pub fn compute_pass_marginal_yield_with_rounds(
    findings: &[ThreadFlowFinding],
    completed_rounds: u32,
) -> Vec<PassMarginalYield> {
    let mut by_round: BTreeMap<u32, Vec<&ThreadFlowFinding>> = BTreeMap::new();
    for r in 1..=completed_rounds {
        by_round.entry(r).or_default();
    }
    for f in findings {
        by_round.entry(f.round.max(1)).or_default().push(f);
    }
    let mut seen_confirmed_keys: HashSet<String> = HashSet::new();
    let mut cumulative = 0usize;
    let mut prev_yield_pct: Option<f64> = None;
    let mut out = Vec::new();

    for (round, list) in by_round {
        let raw_findings = list.len();
        let mut newly_confirmed = 0usize;
        let mut deduped = 0usize;
        let mut refuted = 0usize;
        for f in list {
            match f.status {
                FindingStatus::Deduped => deduped += 1,
                FindingStatus::Refuted => refuted += 1,
                FindingStatus::Verified
                | FindingStatus::Assigned
                | FindingStatus::Fixed
                | FindingStatus::Reverified => {
                    let key = if !f.fingerprint.trim().is_empty() {
                        f.fingerprint.clone()
                    } else {
                        f.id.clone()
                    };
                    if seen_confirmed_keys.insert(key) {
                        newly_confirmed += 1;
                    }
                }
                FindingStatus::Unverified => {}
            }
        }
        cumulative += newly_confirmed;
        let marginal_yield_pct = if raw_findings == 0 {
            0.0
        } else {
            ((newly_confirmed as f64) * 100.0 / (raw_findings as f64) * 10.0).round() / 10.0
        };
        let diminishing_returns = round > 1
            && (newly_confirmed == 0
                || prev_yield_pct.is_some_and(|prev| marginal_yield_pct <= prev * 0.5));
        prev_yield_pct = Some(marginal_yield_pct);
        out.push(PassMarginalYield {
            round,
            raw_findings,
            newly_confirmed,
            deduped,
            refuted,
            cumulative_confirmed: cumulative,
            marginal_yield_pct,
            diminishing_returns,
        });
    }
    out
}

// ============================================================================
// OT-06.14: Flag a performance result dominated by startup variance
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StartupVarianceReport {
    pub metric_name: String,
    pub sample_count: usize,
    pub cold_first_ms: f64,
    pub steady_median_ms: f64,
    pub startup_ratio: f64,
    pub overall_cv_pct: f64,
    pub steady_cv_pct: f64,
    pub dominated_by_startup_variance: bool,
    pub recommendation: String,
}

fn median(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if sorted.is_empty() {
        return 0.0;
    }
    sorted.sort_by(|a, b| a.total_cmp(b));
    let mid = sorted.len() / 2;
    if !sorted.len().is_multiple_of(2) {
        sorted[mid]
    } else {
        (sorted[mid - 1] + sorted[mid]) / 2.0
    }
}

fn cv_pct(values: &[f64]) -> f64 {
    let finite: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if finite.len() < 2 {
        return 0.0;
    }
    let mean = finite.iter().sum::<f64>() / (finite.len() as f64);
    if mean.abs() < f64::EPSILON {
        return 0.0;
    }
    let var = finite
        .iter()
        .map(|v| {
            let d = v - mean;
            d * d
        })
        .sum::<f64>()
        / (finite.len() as f64);
    (var.sqrt() / mean.abs()) * 100.0
}

/// Detect whether a performance sample series is dominated by cold-start /
/// startup variance rather than steady-state work.
pub fn analyze_startup_variance(metric_name: &str, samples_ms: &[f64]) -> StartupVarianceReport {
    let finite: Vec<f64> = samples_ms
        .iter()
        .copied()
        .filter(|v| v.is_finite() && *v >= 0.0)
        .collect();
    if finite.is_empty() {
        return StartupVarianceReport {
            metric_name: metric_name.to_string(),
            sample_count: 0,
            cold_first_ms: 0.0,
            steady_median_ms: 0.0,
            startup_ratio: 1.0,
            overall_cv_pct: 0.0,
            steady_cv_pct: 0.0,
            dominated_by_startup_variance: false,
            recommendation: "Collect at least 3 samples to assess startup variance.".into(),
        };
    }
    let cold_first_ms = finite[0];
    let steady = if finite.len() > 1 {
        &finite[1..]
    } else {
        &finite[..]
    };
    let steady_median_ms = median(steady);
    let startup_ratio = if steady_median_ms > f64::EPSILON {
        cold_first_ms / steady_median_ms
    } else {
        1.0
    };
    let overall_cv = cv_pct(&finite);
    let steady_cv = cv_pct(steady);

    let dominated = finite.len() >= 2
        && ((startup_ratio >= 1.75 && overall_cv >= steady_cv * 1.5 + 5.0)
            || (startup_ratio >= 2.5)
            || (overall_cv >= 25.0 && steady_cv <= overall_cv * 0.5));

    let recommendation = if dominated {
        format!(
            "First sample ({cold_first_ms:.1} ms) is {startup_ratio:.2}x the steady-state median ({steady_median_ms:.1} ms; CV drops from {overall_cv:.1}% to {steady_cv:.1}%). Discard warm-up iterations or amortize startup across more steady-state iterations."
        )
    } else {
        "Startup variance is within normal bounds relative to steady-state measurements.".into()
    };

    StartupVarianceReport {
        metric_name: metric_name.to_string(),
        sample_count: finite.len(),
        cold_first_ms,
        steady_median_ms,
        startup_ratio: (startup_ratio * 100.0).round() / 100.0,
        overall_cv_pct: (overall_cv * 10.0).round() / 10.0,
        steady_cv_pct: (steady_cv * 10.0).round() / 10.0,
        dominated_by_startup_variance: dominated,
        recommendation,
    }
}

/// Extract per-sample durations (ms) from verification output lines such as
/// `OTTO_SAMPLES_MS=420,40,39,41` or JSON `"samples_ms":[...]`.
pub fn extract_benchmark_samples_ms(output: &str) -> Vec<f64> {
    for line in output.lines().rev() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("OTTO_SAMPLES_MS=") {
            let vals: Vec<f64> = rest
                .split([',', ' ', ';'])
                .filter_map(|tok| tok.trim().parse::<f64>().ok())
                .filter(|v| v.is_finite() && *v >= 0.0)
                .collect();
            if vals.len() >= 2 {
                return vals;
            }
        }
        if trimmed.starts_with('{')
            && let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed)
            && let Some(arr) = val
                .get("samples_ms")
                .or_else(|| val.get("wall_ms"))
                .and_then(|v| v.as_array())
        {
            let vals: Vec<f64> = arr
                .iter()
                .filter_map(|v| v.as_f64())
                .filter(|v| v.is_finite() && *v >= 0.0)
                .collect();
            if vals.len() >= 2 {
                return vals;
            }
        }
    }
    Vec::new()
}

/// OT-06.15: Persisted replay observation (included or excluded with reason).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplaySampleObservation {
    pub index: usize,
    pub baseline_ms: f64,
    pub candidate_ms: f64,
    #[serde(default)]
    pub excluded: bool,
    #[serde(default)]
    pub reason: Option<String>,
}

/// Extract replay sample observations/exclusions from command output line
/// `OTTO_REPLAY_EXCLUSIONS={"baseline_ms":[...],"candidate_ms":[...],"excluded":[[idx,"reason"]]}`.
pub fn extract_replay_exclusions_from_output(
    output: &str,
    target_speedup: Option<f64>,
) -> Option<ReplayExclusionImpact> {
    for line in output.lines().rev() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("OTTO_REPLAY_EXCLUSIONS=") else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<serde_json::Value>(rest.trim()) else {
            continue;
        };
        if let Some(obs_arr) = val.get("observations").and_then(|v| v.as_array()) {
            let mut base = Vec::new();
            let mut cand = Vec::new();
            let mut excl = Vec::new();
            for (i, item) in obs_arr.iter().enumerate() {
                if let (Some(b), Some(c)) = (
                    item.get("baseline_ms").and_then(|v| v.as_f64()),
                    item.get("candidate_ms").and_then(|v| v.as_f64()),
                ) {
                    let idx = item
                        .get("index")
                        .and_then(|v| v.as_u64())
                        .map(|n| n as usize)
                        .unwrap_or(i);
                    base.push(b);
                    cand.push(c);
                    if item.get("excluded").and_then(|v| v.as_bool()) == Some(true) {
                        let reason = item
                            .get("reason")
                            .and_then(|v| v.as_str())
                            .unwrap_or("excluded sample")
                            .to_string();
                        excl.push((idx, reason));
                    }
                }
            }
            if !base.is_empty() {
                let target = val
                    .get("target_speedup")
                    .and_then(|v| v.as_f64())
                    .or(target_speedup);
                return Some(quantify_replay_exclusions(&base, &cand, &excl, target));
            }
        }
        let base: Vec<f64> = val
            .get("baseline_ms")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|v| v.as_f64()).collect())
            .unwrap_or_default();
        let cand: Vec<f64> = val
            .get("candidate_ms")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|v| v.as_f64()).collect())
            .unwrap_or_default();
        let excl: Vec<(usize, String)> = val
            .get("excluded")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|entry| {
                        let pair = entry.as_array()?;
                        let idx = pair.first()?.as_u64()? as usize;
                        let reason = pair.get(1)?.as_str()?.to_string();
                        Some((idx, reason))
                    })
                    .collect()
            })
            .unwrap_or_default();
        if !base.is_empty() && !cand.is_empty() {
            let target = val
                .get("target_speedup")
                .and_then(|v| v.as_f64())
                .or(target_speedup);
            return Some(quantify_replay_exclusions(&base, &cand, &excl, target));
        }
    }
    None
}

// ============================================================================
// OT-06.15: Quantify how excluded replay samples change the measured speedup
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExcludedReplaySample {
    pub index: usize,
    pub baseline_ms: f64,
    pub candidate_ms: f64,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplayExclusionImpact {
    pub total_samples: usize,
    pub excluded_count: usize,
    pub speedup_all_samples: f64,
    pub speedup_included_only: f64,
    pub delta_speedup: f64,
    pub delta_pct: f64,
    pub target_speedup: Option<f64>,
    pub changes_verdict: bool,
    pub excluded: Vec<ExcludedReplaySample>,
}

/// Quantify exactly how excluding replay samples alters the measured speedup
/// (baseline / candidate) and whether exclusions flip target attainment.
pub fn quantify_replay_exclusions(
    baseline_ms: &[f64],
    candidate_ms: &[f64],
    excluded: &[(usize, String)],
    target_speedup: Option<f64>,
) -> ReplayExclusionImpact {
    let n = baseline_ms.len().min(candidate_ms.len());
    let excluded_map: HashMap<usize, &str> = excluded
        .iter()
        .filter(|(idx, _)| *idx < n)
        .map(|(idx, reason)| (*idx, reason.as_str()))
        .collect();

    let mut all_base = Vec::with_capacity(n);
    let mut all_cand = Vec::with_capacity(n);
    let mut inc_base = Vec::with_capacity(n);
    let mut inc_cand = Vec::with_capacity(n);
    let mut excluded_rows = Vec::new();

    for i in 0..n {
        let b = baseline_ms[i];
        let c = candidate_ms[i];
        if !b.is_finite() || !c.is_finite() || b <= 0.0 || c <= 0.0 {
            continue;
        }
        all_base.push(b);
        all_cand.push(c);
        if let Some(reason) = excluded_map.get(&i) {
            excluded_rows.push(ExcludedReplaySample {
                index: i,
                baseline_ms: b,
                candidate_ms: c,
                reason: (*reason).to_string(),
            });
        } else {
            inc_base.push(b);
            inc_cand.push(c);
        }
    }

    let ratio = |bs: &[f64], cs: &[f64]| -> f64 {
        let mb = median(bs);
        let mc = median(cs);
        if mc > f64::EPSILON { mb / mc } else { 0.0 }
    };
    let speedup_all = ratio(&all_base, &all_cand);
    let speedup_inc = ratio(&inc_base, &inc_cand);
    let delta_speedup = speedup_inc - speedup_all;
    let delta_pct = if speedup_all > f64::EPSILON {
        (delta_speedup / speedup_all) * 100.0
    } else {
        0.0
    };
    let changes_verdict = target_speedup.is_some_and(|t| (speedup_all >= t) != (speedup_inc >= t));

    ReplayExclusionImpact {
        total_samples: all_base.len(),
        excluded_count: excluded_rows.len(),
        speedup_all_samples: (speedup_all * 1000.0).round() / 1000.0,
        speedup_included_only: (speedup_inc * 1000.0).round() / 1000.0,
        delta_speedup: (delta_speedup * 1000.0).round() / 1000.0,
        delta_pct: (delta_pct * 10.0).round() / 10.0,
        target_speedup,
        changes_verdict,
        excluded: excluded_rows,
    }
}

// ============================================================================
// OT-06.16: Compare resource use alongside the speedup target
// ============================================================================

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ResourceUsagePoint {
    pub ram_used_pct: f64,
    pub cpu_load_pct: f32,
    pub free_disk_gb: f64,
    pub tokens_total: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpeedupResourceComparison {
    pub metric_name: String,
    pub baseline_value: Option<f64>,
    pub current_value: Option<f64>,
    pub target_value: Option<f64>,
    pub speedup_ratio: Option<f64>,
    pub target_speedup_ratio: Option<f64>,
    pub target_met: bool,
    pub baseline_resources: Option<ResourceUsagePoint>,
    pub after_resources: Option<ResourceUsagePoint>,
    pub ram_delta_pct: Option<f64>,
    pub cpu_delta_pct: Option<f64>,
    pub disk_delta_gb: Option<f64>,
    pub resource_regression_warning: Option<String>,
}

/// Compare measured speedup against the speedup target side-by-side with
/// RAM, CPU, disk, and token resource consumption deltas.
pub fn compare_speedup_and_resources(
    snap: &FlowRunSnapshot,
    baseline_resources: Option<ResourceUsagePoint>,
    after_resources: Option<ResourceUsagePoint>,
) -> Option<SpeedupResourceComparison> {
    let check = snap.checks.iter().find(|c| c.kind == CheckKind::Metric)?;
    let metric = check.metric.as_ref()?;
    // OT-06.31: Scope current metric selection to the active command version's
    // inputs digest so an older invalidated command's `metric.best` can never
    // mask a slower measurement from the edited command.
    let current_digest = crate::engine::check_inputs_digest(check);
    let current_version_values: Vec<f64> = check
        .evidence
        .iter()
        .filter(|e| {
            e.binding
                .as_ref()
                .is_none_or(|b| b.inputs_digest == current_digest)
        })
        .filter_map(|e| e.value)
        .collect();
    let has_stale_version_evidence = check.evidence.iter().any(|e| {
        e.binding
            .as_ref()
            .is_some_and(|b| b.inputs_digest != current_digest)
    });
    let current = if !current_version_values.is_empty() {
        current_version_values
            .into_iter()
            .reduce(|acc, v| match metric.direction {
                MetricDirection::Lower => acc.min(v),
                MetricDirection::Higher => acc.max(v),
            })
    } else if has_stale_version_evidence {
        None
    } else {
        metric.best
    };
    let speedup_ratio = match (metric.baseline, current) {
        (Some(base), Some(cur)) if base > 0.0 && cur > 0.0 => Some(match metric.direction {
            MetricDirection::Lower => base / cur,
            MetricDirection::Higher => cur / base,
        }),
        _ => None,
    };
    let target_speedup_ratio = match metric.baseline {
        Some(base) if base > 0.0 && metric.target > 0.0 => Some(match metric.direction {
            MetricDirection::Lower => base / metric.target,
            MetricDirection::Higher => metric.target / base,
        }),
        _ => None,
    };
    let target_met = current.is_some_and(|v| match metric.direction {
        MetricDirection::Lower => v <= metric.target,
        MetricDirection::Higher => v >= metric.target,
    });

    let after = after_resources.or_else(|| {
        snap.run
            .metrics
            .resources
            .as_ref()
            .map(|r| ResourceUsagePoint {
                ram_used_pct: r.ram_used_pct,
                cpu_load_pct: r.cpu_load_pct,
                free_disk_gb: r.free_disk_gb,
                tokens_total: snap
                    .run
                    .metrics
                    .tokens_in
                    .saturating_add(snap.run.metrics.tokens_out),
            })
    });

    let ram_delta_pct = match (&baseline_resources, &after) {
        (Some(b), Some(a)) => Some(((a.ram_used_pct - b.ram_used_pct) * 10.0).round() / 10.0),
        _ => None,
    };
    let cpu_delta_pct = match (&baseline_resources, &after) {
        (Some(b), Some(a)) => {
            Some(((f64::from(a.cpu_load_pct) - f64::from(b.cpu_load_pct)) * 10.0).round() / 10.0)
        }
        _ => None,
    };
    let disk_delta_gb = match (&baseline_resources, &after) {
        (Some(b), Some(a)) => Some(((a.free_disk_gb - b.free_disk_gb) * 100.0).round() / 100.0),
        _ => None,
    };

    let mut warnings = Vec::new();
    if ram_delta_pct.is_some_and(|d| d >= 15.0) {
        warnings.push(format!(
            "RAM usage increased by +{:.1} percentage points",
            ram_delta_pct.unwrap_or_default()
        ));
    }
    if cpu_delta_pct.is_some_and(|d| d >= 25.0) {
        warnings.push(format!(
            "CPU load increased by +{:.1} percentage points",
            cpu_delta_pct.unwrap_or_default()
        ));
    }
    if disk_delta_gb.is_some_and(|d| d <= -5.0) {
        warnings.push(format!(
            "Free disk dropped by {:.2} GB",
            disk_delta_gb.unwrap_or_default().abs()
        ));
    }

    Some(SpeedupResourceComparison {
        metric_name: metric.name.clone(),
        baseline_value: metric.baseline,
        current_value: current,
        target_value: Some(metric.target),
        speedup_ratio: speedup_ratio.map(|r| (r * 100.0).round() / 100.0),
        target_speedup_ratio: target_speedup_ratio.map(|r| (r * 100.0).round() / 100.0),
        target_met,
        baseline_resources,
        after_resources: after,
        ram_delta_pct,
        cpu_delta_pct,
        disk_delta_gb,
        resource_regression_warning: (!warnings.is_empty()).then(|| warnings.join("; ")),
    })
}

// ============================================================================
// OT-06.17: Save a minimal reproduction from a failing verification run
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MinimalReproBundle {
    pub id: Id,
    pub run_id: Id,
    pub check_id: Id,
    pub check_title: String,
    pub round: u32,
    pub revision: Option<String>,
    pub command: String,
    pub exit_code: Option<i32>,
    pub failing_excerpt: String,
    pub repro_script: String,
    pub artifact_path: String,
    pub created_at: DateTime<Utc>,
}

/// Build a minimal, self-contained reproduction descriptor from a failing
/// verification check round.
pub fn build_minimal_reproduction(
    run_id: &str,
    check: &ThreadFlowCheck,
    round: Option<u32>,
    fallback_revision: Option<String>,
    artifact_path: String,
) -> Result<MinimalReproBundle> {
    let ev = match round {
        Some(r) => check.evidence.iter().rev().find(|e| e.round == r),
        None => check.evidence.iter().rev().find(|e| !e.passed),
    }
    .ok_or_else(|| {
        Error::NotFound(format!(
            "no failing verification evidence found for check '{}'",
            check.title
        ))
    })?;
    if ev.passed {
        return Err(Error::Conflict(format!(
            "check '{}' round {} passed; minimal reproduction requires a failing verification run",
            check.title, ev.round
        )));
    }
    let command = ev
        .command
        .clone()
        .or_else(|| check.command.clone())
        .unwrap_or_else(|| format!("# Manual/UI check: {}", check.title));
    let revision = ev
        .binding
        .as_ref()
        .and_then(|b| b.revision.clone())
        .or(fallback_revision);
    // Keep only the most relevant failing lines (up to 40 lines) for a minimal repro.
    let failing_excerpt = ev
        .output_tail
        .lines()
        .rev()
        .take(40)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join("\n");
    let rev_comment = revision
        .as_deref()
        .map(|r| format!("# Integrated revision: {r}\n"))
        .unwrap_or_default();
    let repro_script = format!(
        "#!/usr/bin/env bash\nset -euo pipefail\n# Minimal reproduction for check: {}\n# Round: {}\n{rev_comment}{command}\n",
        check.title, ev.round
    );
    Ok(MinimalReproBundle {
        id: new_id(),
        run_id: run_id.into(),
        check_id: check.id.clone(),
        check_title: check.title.clone(),
        round: ev.round,
        revision,
        command,
        exit_code: ev.exit_code,
        failing_excerpt: if failing_excerpt.is_empty() {
            ev.summary.clone()
        } else {
            failing_excerpt
        },
        repro_script,
        artifact_path,
        created_at: Utc::now(),
    })
}

// ============================================================================
// OT-06.18: Measure which changed branches a passing test actually exercised
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedBranchLocation {
    pub file: String,
    pub line: u32,
    pub kind: String,
    pub snippet: String,
    pub exercised: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ChangedBranchCoverage {
    pub total_changed_branches: usize,
    pub exercised_branches: usize,
    pub unexercised_branches: usize,
    pub coverage_pct: f64,
    pub branches: Vec<ChangedBranchLocation>,
}

/// OT-06.18: Persisted changed-branch coverage report bound to a passing check
/// and integrated revision.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckBranchCoverageReport {
    pub check_id: Id,
    pub check_title: String,
    pub revision: Option<String>,
    pub coverage: ChangedBranchCoverage,
}

/// Parse executed line numbers per file from LCOV records (`SF:<path>`,
/// `DA:<line>,<hits>`) and/or `OTTO_COVERAGE_LINE=<path>:<line>` markers.
pub fn parse_executed_lines(text: &str) -> HashMap<String, HashSet<u32>> {
    let mut out: HashMap<String, HashSet<u32>> = HashMap::new();
    let mut current_sf: Option<String> = None;
    for raw in text.lines() {
        let line = raw.trim();
        if let Some(rest) = line.strip_prefix("SF:") {
            let clean = rest.trim().trim_start_matches("./").to_string();
            current_sf = (!clean.is_empty()).then_some(clean);
            continue;
        }
        if line == "end_of_record" {
            current_sf = None;
            continue;
        }
        if let Some(rest) = line.strip_prefix("DA:")
            && let Some(sf) = current_sf.as_ref()
            && let Some((ln_str, hits_str)) = rest.split_once(',')
            && let (Ok(ln), Ok(hits)) =
                (ln_str.trim().parse::<u32>(), hits_str.trim().parse::<u64>())
            && hits > 0
        {
            out.entry(sf.clone()).or_default().insert(ln);
            continue;
        }
        if let Some(rest) = line.strip_prefix("OTTO_COVERAGE_LINE=")
            && let Some((file, ln_str)) = rest.rsplit_once(':')
            && let Ok(ln) = ln_str.trim().parse::<u32>()
        {
            let clean = file.trim().trim_start_matches("./").to_string();
            if !clean.is_empty() && ln > 0 {
                out.entry(clean).or_default().insert(ln);
            }
        }
    }
    out
}

fn detect_branch_kind(trimmed: &str) -> Option<&'static str> {
    if trimmed.starts_with("//")
        || trimmed.starts_with('#')
        || trimmed.starts_with("/*")
        || trimmed.starts_with('*')
    {
        return None;
    }
    if trimmed.starts_with("else if") || trimmed.contains("} else if") {
        return Some("else_if");
    }
    if trimmed.starts_with("if ")
        || trimmed.starts_with("if(")
        || trimmed.contains(" if ")
        || trimmed.contains(" if(")
    {
        return Some("if");
    }
    if trimmed.starts_with("else") || trimmed.contains("} else") {
        return Some("else");
    }
    if trimmed.starts_with("match ") || trimmed.contains(" match ") {
        return Some("match");
    }
    if trimmed.starts_with("switch ") || trimmed.starts_with("switch(") {
        return Some("switch");
    }
    if trimmed.starts_with("case ") || trimmed.contains("=>") {
        return Some("arm");
    }
    if trimmed.contains("&&") || trimmed.contains("||") {
        return Some("boolean_op");
    }
    if trimmed.contains(" ? ") && trimmed.contains(" : ") {
        return Some("ternary");
    }
    if trimmed.starts_with("catch") || trimmed.contains(" catch") {
        return Some("catch");
    }
    None
}

fn parse_hunk_new_start(header: &str) -> Option<u32> {
    // Format: @@ -a,b +c,d @@
    let plus = header.split('+').nth(1)?;
    let num = plus.split(|c: char| !c.is_ascii_digit()).next()?;
    num.parse().ok()
}

/// Parse a unified diff, locate every added/changed conditional branch, and
/// measure which changed branches were actually exercised according to
/// `executed_lines_by_file` (e.g., from LCOV / coverage traces).
pub fn measure_changed_branch_coverage(
    diff_text: &str,
    executed_lines_by_file: &HashMap<String, HashSet<u32>>,
) -> ChangedBranchCoverage {
    let mut branches = Vec::new();
    let mut current_file = String::new();
    let mut current_line: u32 = 0;

    for raw_line in diff_text.lines() {
        if let Some(rest) = raw_line.strip_prefix("+++ ") {
            let clean = rest.trim();
            current_file = clean.strip_prefix("b/").unwrap_or(clean).to_string();
            continue;
        }
        if raw_line.starts_with("@@") {
            if let Some(start) = parse_hunk_new_start(raw_line) {
                current_line = start;
            }
            continue;
        }
        if raw_line.starts_with("--- ")
            || raw_line.starts_with("diff --git ")
            || raw_line.starts_with("index ")
        {
            continue;
        }
        if let Some(added) = raw_line.strip_prefix('+') {
            let trimmed = added.trim();
            if !current_file.is_empty()
                && let Some(kind) = detect_branch_kind(trimmed)
            {
                let exercised = executed_lines_by_file
                    .get(&current_file)
                    .is_some_and(|lines| lines.contains(&current_line));
                branches.push(ChangedBranchLocation {
                    file: current_file.clone(),
                    line: current_line,
                    kind: kind.to_string(),
                    snippet: trimmed.chars().take(120).collect(),
                    exercised,
                });
            }
            current_line = current_line.saturating_add(1);
        } else if raw_line.starts_with(' ') {
            current_line = current_line.saturating_add(1);
        }
    }

    let total = branches.len();
    let exercised = branches.iter().filter(|b| b.exercised).count();
    let unexercised = total.saturating_sub(exercised);
    let coverage_pct = if total == 0 {
        100.0
    } else {
        ((exercised as f64) * 100.0 / (total as f64) * 10.0).round() / 10.0
    };
    ChangedBranchCoverage {
        total_changed_branches: total,
        exercised_branches: exercised,
        unexercised_branches: unexercised,
        coverage_pct,
        branches,
    }
}

// ============================================================================
// OT-06.19: Link a merged line back to its worker and task
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineAttribution {
    pub file: String,
    pub line: Option<u32>,
    pub task_id: Id,
    pub task_seq: usize,
    pub task_title: String,
    pub worker_session_id: Option<Id>,
    pub worker_provider: Option<String>,
    pub worker_model: Option<String>,
    pub integration_seq: usize,
    pub revision: Option<String>,
}

/// Parsed unified-diff hunk with `-U0` line ranges on old and new sides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DiffHunkRange {
    old_start: u32,
    old_count: u32,
    new_start: u32,
    new_count: u32,
}

fn parse_u0_hunks(diff_text: &str) -> Vec<DiffHunkRange> {
    let mut hunks = Vec::new();
    for line in diff_text.lines() {
        let Some(rest) = line.strip_prefix("@@ -") else {
            continue;
        };
        let Some((old_part, after_old)) = rest.split_once(" +") else {
            continue;
        };
        let Some((new_part, _)) = after_old.split_once(" @@") else {
            continue;
        };
        let parse_range = |s: &str| -> Option<(u32, u32)> {
            if let Some((a, b)) = s.split_once(',') {
                Some((a.parse().ok()?, b.parse().ok()?))
            } else {
                Some((s.parse().ok()?, 1))
            }
        };
        if let (Some((old_start, old_count)), Some((new_start, new_count))) =
            (parse_range(old_part), parse_range(new_part))
        {
            hunks.push(DiffHunkRange {
                old_start,
                old_count,
                new_start,
                new_count,
            });
        }
    }
    hunks
}

/// Apply one patch's `-U0` hunks to a per-line ownership vector (`owners[line-1]`).
fn apply_hunks_to_line_owners(
    owners: &mut Vec<Option<usize>>,
    hunks: &[DiffHunkRange],
    owner_idx: usize,
) {
    // Apply hunks in reverse order so earlier line indices remain valid.
    for h in hunks.iter().rev() {
        if h.old_count == 0 {
            let insert_at = (h.old_start as usize).min(owners.len());
            let new_items = vec![Some(owner_idx); h.new_count as usize];
            owners.splice(insert_at..insert_at, new_items);
        } else {
            let start = h.old_start.saturating_sub(1) as usize;
            let end = start.saturating_add(h.old_count as usize);
            if end > owners.len() {
                owners.resize(end, None);
            }
            let new_items = vec![Some(owner_idx); h.new_count as usize];
            owners.splice(start..end, new_items);
        }
    }
}

/// OT-06.19: Resolve a specific line number on the final tree by replaying
/// landed hunks from Git in integration order, returning `None` for untouched
/// or out-of-bounds lines.
pub async fn attribute_merged_lines_in_repo(
    snap: &FlowRunSnapshot,
    journal: &[TaskIntegrationRecord],
    repo_roots: &BTreeMap<String, String>,
    file_filter: Option<&str>,
    line_filter: Option<u32>,
) -> Vec<LineAttribution> {
    let Some(target_line) = line_filter else {
        return attribute_merged_lines(snap, journal, file_filter, None);
    };
    if target_line == 0 {
        return Vec::new();
    }
    let tasks_by_id: HashMap<&str, &ThreadFlowTask> =
        snap.tasks.iter().map(|t| (t.id.as_str(), t)).collect();
    let mut landed: Vec<&TaskIntegrationRecord> = journal
        .iter()
        .filter(|r| r.state == TaskIntegrationState::Landed)
        .collect();
    landed.sort_by_key(|r| r.seq);

    // Group matching landed records by `(repo_rel, path)`.
    let mut records_by_file: BTreeMap<(String, String), Vec<&TaskIntegrationRecord>> =
        BTreeMap::new();
    for rec in landed {
        for path in &rec.paths {
            let full = if rec.repo_rel.is_empty() {
                path.clone()
            } else {
                format!("{}/{}", rec.repo_rel, path)
            };
            let matches_filter = file_filter.is_none_or(|f| f == full || f == path);
            if matches_filter {
                records_by_file
                    .entry((rec.repo_rel.clone(), path.clone()))
                    .or_default()
                    .push(rec);
            }
        }
    }

    let mut out = Vec::new();
    for ((repo_rel, path), recs) in records_by_file {
        let Some(root_str) = repo_roots.get(&repo_rel) else {
            continue;
        };
        let root = Path::new(root_str);
        // Seed initial line count from the first record's `pre_tree` (all untouched = None).
        let initial_lines =
            crate::token_opt::git(root, &["show", &format!("{}:{path}", recs[0].pre_tree)])
                .await
                .ok()
                .map(|bytes| String::from_utf8_lossy(&bytes).lines().count())
                .unwrap_or(0);
        let mut owners: Vec<Option<usize>> = vec![None; initial_lines];

        for (idx, rec) in recs.iter().enumerate() {
            let end_tree = rec
                .post_tree
                .as_deref()
                .unwrap_or(rec.worker_end_tree.as_str());
            let Ok(diff_bytes) = crate::token_opt::git(
                root,
                &[
                    "diff",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--no-renames",
                    "-U0",
                    &rec.pre_tree,
                    end_tree,
                    "--",
                    &path,
                ],
            )
            .await
            else {
                continue;
            };
            let diff_text = String::from_utf8_lossy(&diff_bytes);
            let hunks = parse_u0_hunks(&diff_text);
            apply_hunks_to_line_owners(&mut owners, &hunks, idx);
        }

        let Some(Some(owner_idx)) = owners.get((target_line - 1) as usize) else {
            // Untouched line or out-of-bounds line: return no attribution.
            continue;
        };
        let rec = recs[*owner_idx];
        let full = if repo_rel.is_empty() {
            path
        } else {
            format!("{repo_rel}/{path}")
        };
        let task = tasks_by_id.get(rec.task_id.as_str()).copied();
        out.push(LineAttribution {
            file: full,
            line: Some(target_line),
            task_id: rec.task_id.clone(),
            task_seq: task.map_or(rec.seq, |t| t.seq),
            task_title: rec.task_title.clone(),
            worker_session_id: task.and_then(|t| t.assigned_session_id.clone()),
            worker_provider: task.and_then(|t| t.assigned_provider.clone()),
            worker_model: task.and_then(|t| t.assigned_model.clone()),
            integration_seq: rec.seq,
            revision: rec
                .post_tree
                .clone()
                .or_else(|| Some(rec.worker_end_tree.clone())),
        });
    }
    out
}

/// Attribute merged files back to the landed task and worker session recorded
/// in the per-task integration journal. When a specific `line_filter` is
/// requested without repository hunk access, use [`attribute_merged_lines_in_repo`]
/// to resolve the exact line owner on the final tree; this pure helper only
/// returns file-level attribution (`line_filter == None`).
pub fn attribute_merged_lines(
    snap: &FlowRunSnapshot,
    journal: &[TaskIntegrationRecord],
    file_filter: Option<&str>,
    line_filter: Option<u32>,
) -> Vec<LineAttribution> {
    if line_filter.is_some() {
        // Without landed hunk diffs from Git we cannot prove line ownership;
        // never fabricate attribution for an unverified/untouched line.
        return Vec::new();
    }
    let tasks_by_id: HashMap<&str, &ThreadFlowTask> =
        snap.tasks.iter().map(|t| (t.id.as_str(), t)).collect();
    let mut latest_by_file: BTreeMap<String, &TaskIntegrationRecord> = BTreeMap::new();
    for rec in journal {
        if rec.state != TaskIntegrationState::Landed {
            continue;
        }
        for path in &rec.paths {
            let full = if rec.repo_rel.is_empty() {
                path.clone()
            } else {
                format!("{}/{}", rec.repo_rel, path)
            };
            let matches_filter = file_filter.is_none_or(|f| f == full || f == path);
            if matches_filter {
                latest_by_file.insert(full, rec);
            }
        }
    }

    latest_by_file
        .into_iter()
        .map(|(file, rec)| {
            let task = tasks_by_id.get(rec.task_id.as_str()).copied();
            LineAttribution {
                file,
                line: None,
                task_id: rec.task_id.clone(),
                task_seq: task.map_or(rec.seq, |t| t.seq),
                task_title: rec.task_title.clone(),
                worker_session_id: task.and_then(|t| t.assigned_session_id.clone()),
                worker_provider: task.and_then(|t| t.assigned_provider.clone()),
                worker_model: task.and_then(|t| t.assigned_model.clone()),
                integration_seq: rec.seq,
                revision: rec
                    .post_tree
                    .clone()
                    .or_else(|| Some(rec.worker_end_tree.clone())),
            }
        })
        .collect()
}

// ============================================================================
// OT-06.20: Let an owner defer a criterion with an explicit reason
// ============================================================================

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DeferCheckReq {
    pub reason: String,
    #[serde(default)]
    pub followup_ref: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CriterionDeferral {
    pub check_id: Id,
    pub check_title: String,
    pub deferred_by: Id,
    pub reason: String,
    pub followup_ref: Option<String>,
    pub checkpoint_revision: Option<String>,
    pub deferred_at: DateTime<Utc>,
}

// ============================================================================
// OT-06.21: Separate queue time from active agent time in flow reports
// ============================================================================

/// OT-06.21: Persisted scheduler ready-queue wait metrics (excluding
/// dependency-blocked intervals and heavy-lock wait).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchedulerQueueMetrics {
    pub total_queue_wait_ms: u64,
    #[serde(default)]
    pub by_step_ms: BTreeMap<String, u64>,
    #[serde(default)]
    pub by_task_ms: BTreeMap<Id, u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StepTimeBreakdown {
    pub step_key: String,
    pub title: String,
    pub active_secs: u64,
    pub queue_wait_secs: u64,
    #[serde(default)]
    pub lock_wait_secs: u64,
    #[serde(default)]
    pub scheduler_queue_secs: u64,
    pub active_pct: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentTimeBreakdown {
    pub agent_id: Id,
    pub label: String,
    pub role: AgentRole,
    pub active_secs: u64,
    pub queue_wait_secs: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TimeBreakdownReport {
    pub active_agent_secs: u64,
    pub queue_wait_secs: u64,
    #[serde(default)]
    pub lock_wait_secs: u64,
    #[serde(default)]
    pub scheduler_queue_secs: u64,
    #[serde(default)]
    pub scheduler_queue_ms: u64,
    pub total_accounted_secs: u64,
    pub active_pct: f64,
    pub queue_pct: f64,
    pub wall_clock_secs: u64,
    pub by_step: Vec<StepTimeBreakdown>,
    pub by_agent: Vec<AgentTimeBreakdown>,
}

fn ms_to_queue_secs(ms: u64) -> u64 {
    if ms == 0 { 0 } else { ms.div_ceil(1_000) }
}

/// Separate active agent execution time from queue/lock wait time across the
/// run, each step, and each worker agent.
pub fn compute_time_breakdown(snap: &FlowRunSnapshot) -> TimeBreakdownReport {
    compute_time_breakdown_with_queue(snap, None)
}

/// OT-06.21: Separate active agent execution time from BOTH heavy-lock wait
/// and scheduler ready-queue wait (excluding dependency-blocked intervals).
pub fn compute_time_breakdown_with_queue(
    snap: &FlowRunSnapshot,
    scheduler_queue: Option<&SchedulerQueueMetrics>,
) -> TimeBreakdownReport {
    let by_step: Vec<StepTimeBreakdown> = snap
        .steps
        .iter()
        .map(|s| {
            let sched_ms = scheduler_queue
                .and_then(|q| q.by_step_ms.get(&s.step_key).copied())
                .unwrap_or(0);
            let sched_secs = ms_to_queue_secs(sched_ms);
            let queue_total = s.lock_wait_secs.saturating_add(sched_secs);
            let total = s.active_secs.saturating_add(queue_total);
            let active_pct = if total == 0 {
                0.0
            } else {
                ((s.active_secs as f64) * 100.0 / (total as f64) * 10.0).round() / 10.0
            };
            StepTimeBreakdown {
                step_key: s.step_key.clone(),
                title: s.title.clone(),
                active_secs: s.active_secs,
                queue_wait_secs: queue_total,
                lock_wait_secs: s.lock_wait_secs,
                scheduler_queue_secs: sched_secs,
                active_pct,
            }
        })
        .collect();

    let by_agent: Vec<AgentTimeBreakdown> = snap
        .agents
        .iter()
        .map(|a| {
            let task_sched_secs = a
                .task_id
                .as_ref()
                .and_then(|tid| scheduler_queue.and_then(|q| q.by_task_ms.get(tid).copied()))
                .map(ms_to_queue_secs)
                .unwrap_or(0);
            AgentTimeBreakdown {
                agent_id: a.id.clone(),
                label: a.label.clone(),
                role: a.role,
                active_secs: a.active_secs,
                queue_wait_secs: a.lock_wait_secs.saturating_add(task_sched_secs),
            }
        })
        .collect();

    let step_active: u64 = by_step.iter().map(|s| s.active_secs).sum();
    let step_lock: u64 = by_step.iter().map(|s| s.lock_wait_secs).sum();
    let step_sched: u64 = by_step.iter().map(|s| s.scheduler_queue_secs).sum();
    let active_agent_secs = snap.run.metrics.active_secs.max(step_active);
    let lock_wait_secs = snap.run.metrics.lock_wait_secs.max(step_lock);
    let scheduler_queue_ms = scheduler_queue.map_or(0, |q| q.total_queue_wait_ms);
    let scheduler_queue_secs = ms_to_queue_secs(scheduler_queue_ms).max(step_sched);
    let queue_wait_secs = lock_wait_secs.saturating_add(scheduler_queue_secs);
    let total_accounted = active_agent_secs.saturating_add(queue_wait_secs);
    let (active_pct, queue_pct) = if total_accounted == 0 {
        (0.0, 0.0)
    } else {
        let a =
            ((active_agent_secs as f64) * 100.0 / (total_accounted as f64) * 10.0).round() / 10.0;
        let q = ((100.0 - a) * 10.0).round() / 10.0;
        (a, q)
    };
    let end = snap.run.finished_at.unwrap_or(snap.run.updated_at);
    let wall_clock_secs = (end - snap.run.created_at).num_seconds().max(0) as u64;

    TimeBreakdownReport {
        active_agent_secs,
        queue_wait_secs,
        lock_wait_secs,
        scheduler_queue_secs,
        scheduler_queue_ms,
        total_accounted_secs: total_accounted,
        active_pct,
        queue_pct,
        wall_clock_secs,
        by_step,
        by_agent,
    }
}

// ============================================================================
// OT-06.22: Show the cost of verification retries by criterion
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CriterionRetryCost {
    pub check_id: Id,
    pub check_title: String,
    pub total_attempts: u32,
    pub retry_attempts: u32,
    pub failed_rounds: usize,
    pub estimated_retry_tokens: u64,
    pub share_of_retry_cost_pct: f64,
    pub status: CheckStatus,
    /// True when the estimated retry tokens are split across multiple retried
    /// criteria linked to the same fix task (never double-counted).
    #[serde(default)]
    pub shared_task_tokens: bool,
}

/// Attribute verification retry counts and estimated retry token cost to each
/// criterion, allocating shared fix-task tokens once across linked retried
/// checks (never double-counting), ordered highest-cost first.
pub fn compute_verification_retry_costs(snap: &FlowRunSnapshot) -> Vec<CriterionRetryCost> {
    let verifier_tokens: u64 = snap
        .agents
        .iter()
        .filter(|a| matches!(a.role, AgentRole::Skeptic | AgentRole::Fixer))
        .map(|a| a.tokens_in.saturating_add(a.tokens_out))
        .sum();
    let total_retry_attempts_all: u64 = snap
        .checks
        .iter()
        .map(|c| u64::from(c.attempts.saturating_sub(1)))
        .sum();
    let total_attempts_all: u64 = snap.checks.iter().map(|c| u64::from(c.attempts)).sum();

    // Allocate each fix task's `tokens_used` at most once across the retried
    // checks linked to it, proportional to each check's `retry_attempts`.
    let mut allocated_task_tokens: HashMap<&str, u64> = HashMap::new();
    let mut shared_check_ids: HashSet<&str> = HashSet::new();
    for task in snap
        .tasks
        .iter()
        .filter(|t| t.fix_attempts > 0 && t.tokens_used > 0)
    {
        let linked_retried: Vec<&ThreadFlowCheck> = snap
            .checks
            .iter()
            .filter(|c| c.attempts > 1 && c.task_ids.contains(&task.id))
            .collect();
        if linked_retried.is_empty() {
            continue;
        }
        let is_shared = linked_retried.len() > 1;
        let weight_sum: u64 = linked_retried
            .iter()
            .map(|c| u64::from(c.attempts.saturating_sub(1)))
            .sum();
        if weight_sum == 0 {
            continue;
        }
        let mut distributed = 0u64;
        for (idx, c) in linked_retried.iter().enumerate() {
            let w = u64::from(c.attempts.saturating_sub(1));
            let share = if idx + 1 == linked_retried.len() {
                task.tokens_used.saturating_sub(distributed)
            } else {
                task.tokens_used.saturating_mul(w) / weight_sum
            };
            distributed = distributed.saturating_add(share);
            *allocated_task_tokens.entry(c.id.as_str()).or_insert(0) += share;
            if is_shared {
                shared_check_ids.insert(c.id.as_str());
            }
        }
    }

    // Allocate actual verifier retry share proportionally across retried checks
    // without exceeding total verifier tokens.
    let verifier_retry_pool = verifier_tokens
        .saturating_mul(total_retry_attempts_all)
        .checked_div(total_attempts_all)
        .unwrap_or_default();

    let mut rows: Vec<CriterionRetryCost> = snap
        .checks
        .iter()
        .map(|c| {
            let retry_attempts = c.attempts.saturating_sub(1);
            let failed_rounds = c.evidence.iter().filter(|e| !e.passed).count();
            let task_share = allocated_task_tokens
                .get(c.id.as_str())
                .copied()
                .unwrap_or(0);
            let verifier_share = if retry_attempts > 0 && total_retry_attempts_all > 0 {
                verifier_retry_pool.saturating_mul(u64::from(retry_attempts))
                    / total_retry_attempts_all
            } else {
                0
            };
            let est_tokens = if retry_attempts == 0 {
                0
            } else if verifier_share > 0 {
                verifier_share
            } else {
                task_share
            };
            CriterionRetryCost {
                check_id: c.id.clone(),
                check_title: c.title.clone(),
                total_attempts: c.attempts,
                retry_attempts,
                failed_rounds,
                estimated_retry_tokens: est_tokens,
                share_of_retry_cost_pct: 0.0,
                status: c.status,
                shared_task_tokens: shared_check_ids.contains(c.id.as_str()),
            }
        })
        .collect();

    let total_retry_weight: u64 = rows
        .iter()
        .map(|r| {
            if r.estimated_retry_tokens > 0 {
                r.estimated_retry_tokens
            } else {
                u64::from(r.retry_attempts)
            }
        })
        .sum();

    if total_retry_weight > 0 {
        for r in &mut rows {
            let w = if r.estimated_retry_tokens > 0 {
                r.estimated_retry_tokens
            } else {
                u64::from(r.retry_attempts)
            };
            r.share_of_retry_cost_pct =
                ((w as f64) * 100.0 / (total_retry_weight as f64) * 10.0).round() / 10.0;
        }
    }

    rows.sort_by(|a, b| {
        b.retry_attempts
            .cmp(&a.retry_attempts)
            .then_with(|| b.estimated_retry_tokens.cmp(&a.estimated_retry_tokens))
            .then_with(|| a.check_title.cmp(&b.check_title))
    });
    rows
}

// ============================================================================
// OT-06.23: Suggest splitting tasks repeatedly blocked by the same file
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileBlockEvent {
    pub file: String,
    pub task_id: Id,
    pub task_title: String,
    pub reason: String,
    pub at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskSplitSuggestion {
    pub hotspot_file: String,
    pub block_count: usize,
    pub affected_task_ids: Vec<Id>,
    pub affected_task_titles: Vec<String>,
    pub suggested_splits: Vec<String>,
    pub rationale: String,
}

/// Detect files that repeatedly block tasks (via recorded file-block events or
/// failed semantic conflict reports) and propose concrete task splits. Excludes
/// successful semantic validations and deduplicates a single failed joint check
/// recorded in both `semantic_conflicts` and `block_events`.
pub fn suggest_task_splits(
    tasks: &[ThreadFlowTask],
    semantic_conflicts: &[SemanticConflictReport],
    block_events: &[FileBlockEvent],
) -> Vec<TaskSplitSuggestion> {
    let tasks_by_id: HashMap<&str, &ThreadFlowTask> =
        tasks.iter().map(|t| (t.id.as_str(), t)).collect();
    let mut hits: BTreeMap<String, (usize, BTreeSet<Id>)> = BTreeMap::new();

    // Track recorded explicit block events `(file, task_id, timestamp)` so a
    // failed semantic conflict emitted for the same block is counted once.
    let mut recorded_blocks: Vec<(&str, &str, DateTime<Utc>)> =
        Vec::with_capacity(block_events.len());
    for ev in block_events {
        let entry = hits.entry(ev.file.clone()).or_default();
        entry.0 += 1;
        entry.1.insert(ev.task_id.clone());
        recorded_blocks.push((ev.file.as_str(), ev.task_id.as_str(), ev.at));
    }

    for sc in semantic_conflicts {
        // Successful joint validations never count as blocking events.
        if sc.passed {
            continue;
        }
        // Deduplicate files within one failed semantic conflict report so a
        // file appearing across multiple overlaps in the same failed check
        // increments at most once.
        let mut seen_in_report: BTreeMap<String, BTreeSet<Id>> = BTreeMap::new();
        for ov in &sc.overlaps {
            for f in ov.files_a.iter().chain(ov.files_b.iter()) {
                let ids = seen_in_report.entry(f.clone()).or_default();
                ids.insert(ov.task_a.clone());
                ids.insert(ov.task_b.clone());
            }
        }
        for (file, ids) in seen_in_report {
            let already_counted_in_block_events = recorded_blocks.iter().any(|(bf, btid, bat)| {
                *bf == file.as_str()
                    && *btid == sc.incoming_task_id.as_str()
                    && (*bat - sc.at).num_seconds().abs() <= 60
            });
            if already_counted_in_block_events {
                let entry = hits.entry(file).or_default();
                entry.1.extend(ids);
                continue;
            }
            let entry = hits.entry(file).or_default();
            entry.0 += 1;
            entry.1.extend(ids);
        }
    }

    let mut suggestions = Vec::new();
    for (file, (count, task_ids)) in hits {
        if count < 2 {
            continue;
        }
        let ids: Vec<Id> = task_ids.into_iter().collect();
        let titles: Vec<String> = ids
            .iter()
            .map(|id| {
                tasks_by_id
                    .get(id.as_str())
                    .map_or_else(|| id.clone(), |t| t.title.clone())
            })
            .collect();
        let stem = Path::new(&file)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("module");
        let suggested_splits = vec![
            format!(
                "Extract shared interface/types from '{file}' into a prerequisite '{stem}_contract' task"
            ),
            format!(
                "Split consumer edits touching '{file}' into disjoint sibling submodules after the contract lands"
            ),
        ];
        suggestions.push(TaskSplitSuggestion {
            hotspot_file: file.clone(),
            block_count: count,
            affected_task_ids: ids,
            affected_task_titles: titles,
            suggested_splits,
            rationale: format!(
                "'{file}' blocked task progress {count} times; splitting contract changes from consumers unblocks parallel workers."
            ),
        });
    }
    suggestions.sort_by(|a, b| {
        b.block_count
            .cmp(&a.block_count)
            .then_with(|| a.hotspot_file.cmp(&b.hotspot_file))
    });
    suggestions
}

// ============================================================================
// OT-06.24: Keep superseded plans accessible beside the final run report
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanTaskSummary {
    pub id: Id,
    pub seq: usize,
    pub title: String,
    pub owned_files: Vec<String>,
    pub depends_on: Vec<Id>,
    pub status: TaskStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanRevision {
    pub version: u32,
    pub superseded_at: DateTime<Utc>,
    pub reason: String,
    pub goal: Option<String>,
    pub revision_stamp: Option<String>,
    pub tasks: Vec<PlanTaskSummary>,
    pub checklist_titles: Vec<String>,
}

/// Snapshot the current run's plan before a replan or blueprint replacement.
pub fn snapshot_plan_revision(
    snap: &FlowRunSnapshot,
    version: u32,
    reason: String,
    revision_stamp: Option<String>,
) -> PlanRevision {
    PlanRevision {
        version,
        superseded_at: Utc::now(),
        reason,
        goal: snap.run.goal.clone(),
        revision_stamp,
        tasks: snap
            .tasks
            .iter()
            .map(|t| PlanTaskSummary {
                id: t.id.clone(),
                seq: t.seq,
                title: t.title.clone(),
                owned_files: t.owned_files.clone(),
                depends_on: t.depends_on.clone(),
                status: t.status,
            })
            .collect(),
        checklist_titles: snap.checks.iter().map(|c| c.title.clone()).collect(),
    }
}

// ============================================================================
// OT-06.25: Offer a compact read-only report with local usernames removed
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SanitizedCompactReport {
    pub run_id: Id,
    pub title: String,
    pub status: RunStatus,
    pub revision: Option<String>,
    pub redacted_usernames_count: usize,
    pub tasks_done: usize,
    pub tasks_total: usize,
    pub checks_passed: usize,
    pub checks_total: usize,
    pub active_agent_secs: u64,
    pub queue_wait_secs: u64,
    pub markdown: String,
    pub generated_at: DateTime<Utc>,
}

/// Scrub local OS usernames, home directory prefixes (`/Users/<name>`,
/// `/home/<name>`, `C:\Users\<name>`), standalone occurrences of usernames
/// discovered in those paths, explicit actor handles, and email local-parts
/// from `text`. Returns `(sanitized_text, replacements_made)`.
pub fn scrub_local_usernames(text: &str, known_handles: &[String]) -> (String, usize) {
    let mut out = text.to_string();
    let mut count = 0usize;
    let mut discovered_handles: Vec<String> = Vec::new();

    // 1. Scrub Unix home paths: /Users/<name> and /home/<name>
    for prefix in ["/Users/", "/home/"] {
        let mut cursor = 0usize;
        while cursor < out.len()
            && let Some(rel) = out[cursor..].find(prefix)
        {
            let pos = cursor + rel;
            let after = pos + prefix.len();
            let rest = &out[after..];
            if rest.starts_with("<user>") {
                cursor = after + "<user>".len();
                continue;
            }
            let seg_len = rest
                .find(|c: char| c == '/' || c.is_whitespace() || "\"'`):,;>".contains(c))
                .unwrap_or(rest.len());
            if seg_len == 0 {
                cursor = after;
                continue;
            }
            let name = rest[..seg_len].to_string();
            discovered_handles.push(name.clone());
            let target = format!("{prefix}{name}");
            let occurrences = out.matches(&target).count();
            out = out.replace(&target, &format!("{prefix}<user>"));
            count += occurrences;
            cursor = pos + prefix.len() + "<user>".len();
        }
    }

    // 2. Scrub Windows home paths: C:\Users\<name>
    for prefix in ["C:\\Users\\", "c:\\Users\\"] {
        let mut cursor = 0usize;
        while cursor < out.len()
            && let Some(rel) = out[cursor..].find(prefix)
        {
            let pos = cursor + rel;
            let after = pos + prefix.len();
            let rest = &out[after..];
            if rest.starts_with("<user>") {
                cursor = after + "<user>".len();
                continue;
            }
            let seg_len = rest
                .find(|c: char| {
                    c == '\\' || c == '/' || c.is_whitespace() || "\"'`):,;>".contains(c)
                })
                .unwrap_or(rest.len());
            if seg_len == 0 {
                cursor = after;
                continue;
            }
            let name = rest[..seg_len].to_string();
            discovered_handles.push(name.clone());
            let target = format!("{prefix}{name}");
            let occurrences = out.matches(&target).count();
            out = out.replace(&target, "C:\\Users\\<user>");
            count += occurrences;
            cursor = pos + "C:\\Users\\<user>".len();
        }
    }

    // 3. Scrub explicit known handles + handles discovered from home paths
    //    (ignoring short/generic tokens and never corrupting `<user>`).
    let is_safe_handle = |h: &str| {
        h.len() >= 3
            && !matches!(
                h.to_ascii_lowercase().as_str(),
                "<user>" | "user" | "users" | "root" | "plan" | "shared" | "public" | "default"
            )
    };
    let mut handles: Vec<&str> = known_handles
        .iter()
        .chain(discovered_handles.iter())
        .map(String::as_str)
        .filter(|h| is_safe_handle(h))
        .collect();
    handles.sort_by_key(|h| std::cmp::Reverse(h.len()));
    handles.dedup();
    for handle in handles {
        let mut replaced = String::with_capacity(out.len());
        let mut idx = 0;
        let mut handle_hits = 0usize;
        while idx < out.len() {
            if out[idx..].starts_with("<user>") {
                replaced.push_str("<user>");
                idx += "<user>".len();
            } else if out[idx..].starts_with(handle) {
                replaced.push_str("<user>");
                idx += handle.len();
                handle_hits += 1;
            } else if let Some(ch) = out[idx..].chars().next() {
                replaced.push(ch);
                idx += ch.len_utf8();
            } else {
                break;
            }
        }
        if handle_hits > 0 {
            out = replaced;
            count += handle_hits;
        }
    }

    // 4. Scrub `user@host` email/SSH tokens.
    let mut scrubbed_tokens = String::with_capacity(out.len());
    let mut idx = 0;
    let bytes = out.as_bytes();
    while idx < bytes.len() {
        // Scan word by word preserving whitespace exactly.
        let ws = bytes[idx].is_ascii_whitespace();
        let start = idx;
        while idx < bytes.len() && bytes[idx].is_ascii_whitespace() == ws {
            idx += 1;
        }
        let token = &out[start..idx];
        if !ws
            && let Some(at_pos) = token.find('@')
            && at_pos > 0
            && at_pos + 1 < token.len()
        {
            let before = &token[..at_pos];
            let after = &token[at_pos + 1..];
            let looks_like_handle = before
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "._+-".contains(c))
                && after
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphanumeric());
            if looks_like_handle && before != "<user>" {
                scrubbed_tokens.push_str("<user>@");
                scrubbed_tokens.push_str(after);
                count += 1;
                continue;
            }
        }
        scrubbed_tokens.push_str(token);
    }

    (scrubbed_tokens, count)
}

/// Build a compact, read-only run report with all local usernames removed.
pub fn build_sanitized_readonly_report(
    snap: &FlowRunSnapshot,
    revision: Option<String>,
    extra_handles: &[String],
) -> SanitizedCompactReport {
    let mut handles: Vec<String> = extra_handles.to_vec();
    if let Ok(u) = std::env::var("USER") {
        handles.push(u);
    }
    if let Ok(u) = std::env::var("LOGNAME") {
        handles.push(u);
    }
    handles.push(snap.run.created_by.clone());
    for q in &snap.questions {
        if let Some(by) = &q.answered_by {
            handles.push(by.clone());
        }
    }
    for c in &snap.checks {
        if let Some(dec) = &c.decision {
            handles.push(dec.by.clone());
        }
    }

    let timing = compute_time_breakdown(snap);
    let tasks_done = snap
        .tasks
        .iter()
        .filter(|t| t.status == TaskStatus::Done)
        .count();
    let checks_passed = snap
        .checks
        .iter()
        .filter(|c| c.status == CheckStatus::Passed)
        .count();

    use std::fmt::Write as _;
    let mut raw = String::with_capacity(1024);
    let _ = writeln!(raw, "# Flow Report (Read-Only): {}", snap.run.title);
    let _ = writeln!(raw, "- Status: `{:?}`", snap.run.status);
    let _ = writeln!(raw, "- Directory: `{}`", snap.run.cwd);
    if let Some(rev) = &revision {
        let _ = writeln!(raw, "- Checkpoint revision: `{rev}`");
    }
    if let Some(goal) = &snap.run.goal {
        let _ = writeln!(raw, "- Goal: {goal}");
    }
    let _ = writeln!(
        raw,
        "- Tasks: {tasks_done}/{} done · Checks: {checks_passed}/{} passed",
        snap.tasks.len(),
        snap.checks.len()
    );
    let _ = writeln!(
        raw,
        "- Time: {}s active agent · {}s queue wait",
        timing.active_agent_secs, timing.queue_wait_secs
    );
    if let Some(summary) = &snap.run.summary_markdown {
        let _ = writeln!(raw, "\n## Summary\n{}", summary.trim());
    }
    if !snap.tasks.is_empty() {
        let _ = writeln!(raw, "\n## Tasks");
        for t in &snap.tasks {
            let _ = writeln!(raw, "- #{} {} (`{:?}`)", t.seq, t.title, t.status);
        }
    }

    let (markdown, redacted_usernames_count) = scrub_local_usernames(&raw, &handles);
    let (clean_title, title_redactions) = scrub_local_usernames(&snap.run.title, &handles);

    SanitizedCompactReport {
        run_id: snap.run.id.clone(),
        title: clean_title,
        status: snap.run.status,
        revision,
        redacted_usernames_count: redacted_usernames_count + title_redactions,
        tasks_done,
        tasks_total: snap.tasks.len(),
        checks_passed,
        checks_total: snap.checks.len(),
        active_agent_secs: timing.active_agent_secs,
        queue_wait_secs: timing.queue_wait_secs,
        markdown,
        generated_at: Utc::now(),
    }
}

// ============================================================================
// OT-06.31: Version edits to replay commands and invalidate old results
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayCommandVersion {
    pub check_id: Id,
    pub version: u32,
    pub command: String,
    pub command_sha256: String,
    pub edited_by: Id,
    pub reason: String,
    pub invalidated_rounds: Vec<u32>,
    pub edited_at: DateTime<Utc>,
}

// ============================================================================
// OT-06.32: Stagger eligible worker retries to avoid synchronized bursts
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetryStaggerSlot {
    pub worker_key: String,
    pub worker_index: usize,
    pub attempt: u32,
    pub base_delay_ms: u64,
    pub stagger_offset_ms: u64,
    pub jitter_ms: u64,
    pub total_delay_ms: u64,
    pub scheduled_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetryStaggerSchedule {
    pub attempt: u32,
    pub min_gap_ms: u64,
    pub slots: Vec<RetryStaggerSlot>,
}

/// Deterministic, decorrelated retry delay for a single worker recovering from
/// a provider outage. Guarantees distinct per-worker slot offsets plus bounded
/// deterministic jitter so concurrent workers never retry in a synchronized burst.
pub fn compute_staggered_retry_delay_ms(
    worker_key: &str,
    worker_index: usize,
    attempt: u32,
    base_delay_ms: u64,
    min_gap_ms: u64,
) -> (u64, u64, u64) {
    let exp_base = base_delay_ms
        .saturating_mul(1u64 << attempt.min(5))
        .min(120_000);
    let stagger_offset = (worker_index as u64).saturating_mul(min_gap_ms.max(1));
    let digest = Sha256::digest(format!("{worker_key}:{attempt}").as_bytes());
    let hash_u64 = u64::from_le_bytes([
        digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7],
    ]);
    // Bounded jitter strictly smaller than `min_gap_ms / 2` so consecutive slots
    // never collide into a synchronized burst.
    let jitter_cap = (min_gap_ms / 2).max(1);
    let jitter = hash_u64 % jitter_cap;
    (exp_base, stagger_offset, jitter)
}

/// Plan a staggered retry schedule for all eligible workers recovering after a
/// provider outage, enforcing a strict minimum inter-worker spacing.
pub fn plan_staggered_retries(
    worker_keys: &[String],
    attempt: u32,
    base_delay_ms: u64,
    min_gap_ms: u64,
    now: DateTime<Utc>,
) -> RetryStaggerSchedule {
    let mut ordered: Vec<String> = worker_keys.to_vec();
    ordered.sort();
    ordered.dedup();
    let effective_gap = min_gap_ms.max(1);
    let mut slots = Vec::with_capacity(ordered.len());
    let mut last_total: Option<u64> = None;

    for (idx, key) in ordered.into_iter().enumerate() {
        let (exp_base, mut stagger_offset, jitter) =
            compute_staggered_retry_delay_ms(&key, idx, attempt, base_delay_ms, effective_gap);
        let mut total = exp_base
            .saturating_add(stagger_offset)
            .saturating_add(jitter);
        if let Some(prev) = last_total
            && total < prev.saturating_add(effective_gap)
        {
            let bump = prev.saturating_add(effective_gap) - total;
            stagger_offset = stagger_offset.saturating_add(bump);
            total = prev.saturating_add(effective_gap);
        }
        last_total = Some(total);
        let scheduled_at = now + ChronoDuration::milliseconds(total as i64);
        slots.push(RetryStaggerSlot {
            worker_key: key,
            worker_index: idx,
            attempt,
            base_delay_ms: exp_base,
            stagger_offset_ms: stagger_offset,
            jitter_ms: jitter,
            total_delay_ms: total,
            scheduled_at,
        });
    }

    RetryStaggerSchedule {
        attempt,
        min_gap_ms: effective_gap,
        slots,
    }
}

// ============================================================================
// Aggregate insights payload served by GET /thread-flows/{run_id}/insights
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlowInsightsReport {
    pub run_id: Id,
    pub checkpoint_revision: Option<String>,
    pub critical_path: CriticalPathReport,
    pub disk_estimate: Option<DiskProvisionEstimate>,
    pub capacity: CapacityUtilizationReport,
    pub findings_partition: FindingEvidencePartition,
    pub checklist_provenance: Vec<ChecklistProvenanceEntry>,
    pub cause_clusters: Vec<CauseCluster>,
    pub verdict_contestations: Vec<VerdictContestation>,
    pub pass_marginal_yield: Vec<PassMarginalYield>,
    pub speedup_resources: Option<SpeedupResourceComparison>,
    pub minimal_repros: Vec<MinimalReproBundle>,
    pub line_attribution: Vec<LineAttribution>,
    pub deferred_criteria: Vec<CriterionDeferral>,
    pub time_breakdown: TimeBreakdownReport,
    pub verification_retry_costs: Vec<CriterionRetryCost>,
    pub task_split_suggestions: Vec<TaskSplitSuggestion>,
    pub superseded_plans: Vec<PlanRevision>,
    pub replay_command_versions: Vec<ReplayCommandVersion>,
    pub retry_stagger: Option<RetryStaggerSchedule>,
    #[serde(default)]
    pub startup_variance: Vec<StartupVarianceReport>,
    #[serde(default)]
    pub replay_exclusions: Vec<ReplayExclusionImpact>,
    #[serde(default)]
    pub branch_coverage: Vec<CheckBranchCoverageReport>,
}
