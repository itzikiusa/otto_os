//! Causal failure isolation (OT-25.01) and equivalent-run failure history
//! comparison / rerun advisory (OT-25.02).
//!
//! Pure, provider-neutral domain logic shared by both `otto-jenkins` and
//! `otto-gha`, plus the read-only Jenkins route
//! `GET /jenkins/controllers/{id}/analysis?job=&number=` (`ci:View`).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::routing::get;
use axum::{Json, Router};
use otto_core::{Error, Id};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::builds::{self, Stage, TestSummary};
use crate::controllers;
use crate::facts::{self, BuildFacts};
use crate::http::ApiResult;
use crate::joblog::parse::strip_ansi;
use crate::JenkinsCtx;

// ---------------------------------------------------------------------------
// Shared failure signature normalization
// ---------------------------------------------------------------------------

/// Strip volatile tokens (timestamps, hex SHAs, UUIDs, numeric durations,
/// line numbers, temp paths) so identical failures across matrix variants and
/// across runs hash to the same canonical signature.
pub fn normalize_error_fingerprint(raw: &str) -> String {
    let clean = strip_ansi(raw);
    let mut tokens: Vec<String> = Vec::new();
    for line in clean.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Keep the first meaningful error line (bounded to 180 chars) so
        // downstream stack-trace noise does not fragment identical failures.
        for word in trimmed.split_whitespace() {
            let norm = normalize_token(word);
            if !norm.is_empty() {
                tokens.push(norm);
            }
            if tokens.len() >= 24 {
                break;
            }
        }
        if !tokens.is_empty() {
            break;
        }
    }
    let joined = tokens.join(" ");
    if joined.len() > 160 {
        let cut = joined.floor_char_boundary(160);
        joined[..cut].to_string()
    } else {
        joined
    }
}

fn normalize_token(word: &str) -> String {
    let trimmed = word.trim_matches(|c: char| matches!(c, ',' | ';' | '(' | ')' | '[' | ']'));
    if trimmed.is_empty() {
        return String::new();
    }
    // ISO-8601 timestamps or HH:MM:SS clocks
    if is_timestamp_token(trimmed) {
        return String::new();
    }
    // UUIDs (8-4-4-4-12)
    if is_uuid_token(trimmed) {
        return "<uuid>".into();
    }
    // Git commit SHAs / long hex tokens (7..=64 hex chars)
    if (7..=64).contains(&trimmed.len()) && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        // Only normalize hex tokens that contain at least one digit (avoid plain English words like "deadbeef" edge? hex words like "failed" are 6 chars; 7+ hex words with a digit are overwhelmingly SHAs/ids).
        if trimmed.bytes().any(|b| b.is_ascii_digit()) {
            return "<hex>".into();
        }
    }
    // Temp / runner workspace paths
    if trimmed.starts_with("/tmp/")
        || trimmed.starts_with("/var/folders/")
        || trimmed.starts_with("/home/runner/work/")
        || trimmed.starts_with("/Users/runner/work/")
    {
        return "<tmp_path>".into();
    }
    // Duration tokens like 120ms, 3.4s, 42.10s
    if is_duration_token(trimmed) {
        return "<dur>".into();
    }
    // Pure integer tokens (build numbers, PIDs, port numbers, line counts)
    if trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return "<num>".into();
    }
    // Strip trailing `:line` or `:line:col` on source paths so line shifts don't break matching
    if let Some((path, rest)) = trimmed.split_once(':') {
        if !path.is_empty()
            && rest
                .split(':')
                .all(|seg| !seg.is_empty() && seg.bytes().all(|b| b.is_ascii_digit()))
        {
            return format!("{}:<line>", path.to_ascii_lowercase());
        }
    }
    trimmed.to_ascii_lowercase()
}

fn is_timestamp_token(s: &str) -> bool {
    // e.g. 2026-01-02T03:04:05Z or 03:04:05.123
    let b = s.as_bytes();
    if b.len() >= 19
        && b[4] == b'-'
        && b[7] == b'-'
        && (b[10] == b'T' || b[10] == b' ')
        && b[13] == b':'
        && b[16] == b':'
    {
        return true;
    }
    b.len() >= 8 && b[0].is_ascii_digit() && b[1].is_ascii_digit() && b[2] == b':' && b[5] == b':'
}

fn is_uuid_token(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b[8] == b'-'
        && b[13] == b'-'
        && b[18] == b'-'
        && b[23] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| matches!(i, 8 | 13 | 18 | 23) || c.is_ascii_hexdigit())
}

fn is_duration_token(s: &str) -> bool {
    let num = s
        .strip_suffix("ms")
        .or_else(|| s.strip_suffix('s'))
        .or_else(|| s.strip_suffix('m'));
    num.is_some_and(|n| {
        !n.is_empty()
            && n.bytes().all(|b| b.is_ascii_digit() || b == b'.')
            && n.bytes().any(|b| b.is_ascii_digit())
    })
}

/// Canonical normalized failure signature combining the failed step/stage name
/// and the normalized error fingerprint (if present).
pub fn normalize_failure_signature(step_or_stage: Option<&str>, error: Option<&str>) -> String {
    let step = step_or_stage
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(normalize_step_name);
    let err = error
        .map(normalize_error_fingerprint)
        .filter(|s| !s.is_empty());
    match (step, err) {
        (Some(s), Some(e)) => format!("{s} :: {e}"),
        (Some(s), None) => s,
        (None, Some(e)) => e,
        (None, None) => "unknown_failure".into(),
    }
}

fn normalize_step_name(raw: &str) -> String {
    strip_ansi(raw)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

fn short_hash(parts: &[&str]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p.as_bytes());
        h.update(b"\x1f");
    }
    hex::encode(&h.finalize()[..6])
}

// ---------------------------------------------------------------------------
// OT-25.01: Causal Failure Isolation
// ---------------------------------------------------------------------------

/// Causal role of a job, stage, or matrix failure group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureRole {
    /// Primary root-cause failure (especially one cascading downstream or failing shared setup).
    Origin,
    /// Distinct actionable failure unrelated to the primary origin's cascade.
    Independent,
    /// Downstream job/stage that ran and failed after an upstream dependency failed.
    CascadeFailed,
    /// Downstream job/stage skipped/not-built because an upstream dependency failed.
    CascadeSkipped,
    /// Downstream job or fail-fast matrix sibling canceled because an origin failed.
    CascadeCanceled,
}

/// Actionable failure category inferred from step/stage name and signature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureCategory {
    SharedSetup,
    TestFailure,
    BuildFailure,
    Infrastructure,
    Unknown,
}

/// One node in a provider-neutral execution DAG (GHA workflow job or Jenkins stage group).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DagNodeInput {
    pub key: String,
    pub name: String,
    pub needs: Vec<String>,
    pub matrix: bool,
}

/// One concrete job/variant execution mapped onto a `DagNodeInput`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DagJobInput {
    pub id: String,
    pub node_key: String,
    pub name: String,
    /// Normalized status: `completed`, `in_progress`, `queued`, …
    pub status: String,
    /// Normalized conclusion: `success`, `failure`, `timed_out`, `startup_failure`,
    /// `cancelled`, `aborted`, `skipped`, `not_built`, `unstable`, `neutral`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conclusion: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_step: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_excerpt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at_ms: Option<i64>,
    #[serde(default)]
    pub matrix_axes: Vec<String>,
}

/// One matrix or parallel variant belonging to an `ActionableFailureGroup`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatrixVariantRef {
    pub job_id: String,
    pub job_name: String,
    pub matrix_label: String,
    pub conclusion: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at_ms: Option<i64>,
}

/// One isolated actionable failure (either a single job/stage or a collapsed
/// group of matrix variants sharing the exact same failure signature).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionableFailureGroup {
    pub group_id: String,
    pub node_key: String,
    pub node_name: String,
    pub role: FailureRole,
    pub category: FailureCategory,
    pub signature: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_step: Option<String>,
    pub representative_job_id: String,
    pub representative_job_name: String,
    pub variants: Vec<MatrixVariantRef>,
    pub variant_count: usize,
    pub total_matrix_variants: usize,
    pub canceled_siblings: usize,
    pub cascade_downstream_count: usize,
    pub blocked_downstream_nodes: Vec<String>,
    pub common_axes: Vec<String>,
    pub summary: String,
}

/// One downstream job/node impacted by an upstream origin failure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CascadeItem {
    pub node_key: String,
    pub node_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    pub role: FailureRole,
    pub caused_by: Vec<String>,
    pub reason: String,
}

/// Complete causal failure isolation output for a CI run or Jenkins build.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailureIsolation {
    pub total_jobs: usize,
    pub failed_jobs: usize,
    pub actionable_count: usize,
    pub origin_count: usize,
    pub independent_count: usize,
    pub cascade_skipped_count: usize,
    pub cascade_canceled_count: usize,
    pub cascade_failed_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary_origin: Option<ActionableFailureGroup>,
    pub origins: Vec<ActionableFailureGroup>,
    pub independent_failures: Vec<ActionableFailureGroup>,
    pub cascades: Vec<CascadeItem>,
    pub summary: String,
}

fn is_failure_conclusion(c: Option<&str>) -> bool {
    matches!(
        c.map(|v| v.to_ascii_lowercase()).as_deref(),
        Some("failure" | "failed" | "timed_out" | "startup_failure" | "unstable")
    )
}

fn is_canceled_conclusion(c: Option<&str>) -> bool {
    matches!(
        c.map(|v| v.to_ascii_lowercase()).as_deref(),
        Some("cancelled" | "canceled" | "aborted")
    )
}

fn is_skipped_conclusion(c: Option<&str>) -> bool {
    matches!(
        c.map(|v| v.to_ascii_lowercase()).as_deref(),
        Some("skipped" | "not_built" | "not_executed")
    )
}

/// Infer whether a failure looks like shared setup, test failure, build failure,
/// or infrastructure failure from node name, step name, and signature.
pub fn infer_failure_category(
    node_name: &str,
    failed_step: Option<&str>,
    signature: &str,
) -> FailureCategory {
    let hay = format!(
        "{} {} {}",
        node_name.to_ascii_lowercase(),
        failed_step.unwrap_or_default().to_ascii_lowercase(),
        signature.to_ascii_lowercase()
    );
    const SETUP_HINTS: &[&str] = &[
        "setup",
        "set up",
        "bootstrap",
        "prepare",
        "checkout",
        "install deps",
        "install dependencies",
        "restore cache",
        "toolchain",
        "provision",
        "init",
        "env setup",
        "configure",
    ];
    const TEST_HINTS: &[&str] = &[
        "test",
        "spec",
        "jest",
        "vitest",
        "pytest",
        "junit",
        "cargo test",
        "go test",
        "assert",
        "e2e",
        "integration",
        "unit",
    ];
    const INFRA_HINTS: &[&str] = &[
        "runner",
        "timed_out",
        "timeout",
        "connection refused",
        "502",
        "503",
        "rate limit",
        "no space left",
        "oom",
    ];
    const BUILD_HINTS: &[&str] = &[
        "build",
        "compile",
        "typecheck",
        "tsc",
        "lint",
        "clippy",
        "webpack",
        "vite",
        "package",
    ];

    // Check setup hints specifically on step/node name first so a broken setup
    // step inside a `test` matrix job is still recognized as shared setup!
    let step_low = failed_step.unwrap_or_default().to_ascii_lowercase();
    let node_low = node_name.to_ascii_lowercase();
    if SETUP_HINTS
        .iter()
        .any(|h| step_low.contains(h) || node_low.contains(h))
    {
        return FailureCategory::SharedSetup;
    }
    if TEST_HINTS.iter().any(|h| hay.contains(h)) {
        return FailureCategory::TestFailure;
    }
    if INFRA_HINTS.iter().any(|h| hay.contains(h)) {
        return FailureCategory::Infrastructure;
    }
    if BUILD_HINTS.iter().any(|h| hay.contains(h)) {
        return FailureCategory::BuildFailure;
    }
    FailureCategory::Unknown
}

/// Extract matrix axis labels from a job name like `test (ubuntu-latest, 20)`
/// when explicit axes weren't supplied.
pub fn parse_matrix_axes(node_name: &str, job_name: &str, explicit: &[String]) -> Vec<String> {
    if !explicit.is_empty() {
        return explicit.to_vec();
    }
    if let Some(rest) = job_name.strip_prefix(node_name) {
        let trimmed = rest.trim();
        if let Some(inner) = trimmed.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
            return inner
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
        }
        if let Some(inner) = trimmed.strip_prefix('/') {
            return inner
                .split('/')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
        }
    }
    if let (Some(open), Some(close)) = (job_name.rfind('('), job_name.rfind(')')) {
        if close > open + 1 {
            return job_name[open + 1..close]
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
        }
    }
    Vec::new()
}

fn matrix_label(node_name: &str, job_name: &str, axes: &[String]) -> String {
    if !axes.is_empty() {
        return axes.join(", ");
    }
    if job_name != node_name {
        return job_name.to_string();
    }
    node_name.to_string()
}

/// Compute axes common to ALL failing variants of a matrix group (only when
/// multiple variants failed and they share at least one axis value).
fn compute_common_axes(variants_axes: &[Vec<String>]) -> Vec<String> {
    if variants_axes.len() < 2 {
        return Vec::new();
    }
    let Some(first) = variants_axes.first() else {
        return Vec::new();
    };
    let mut common = Vec::new();
    for axis in first {
        if variants_axes[1..]
            .iter()
            .all(|other| other.iter().any(|a| a == axis))
            && !common.contains(axis)
        {
            common.push(axis.clone());
        }
    }
    common
}

struct FailureOrigins<'a> {
    root_failed_nodes: HashSet<&'a str>,
    failed_ancestors: HashMap<&'a str, Vec<String>>,
    root_failed_sigs: HashMap<&'a str, HashSet<String>>,
}

fn collect_failure_origins<'a>(
    nodes: &'a [DagNodeInput],
    node_map: &HashMap<&str, &DagNodeInput>,
    jobs_by_node: &BTreeMap<String, Vec<&DagJobInput>>,
) -> FailureOrigins<'a> {
    // Identify which nodes have at least one failed job.
    let failed_nodes: HashSet<&str> = nodes
        .iter()
        .filter(|n| {
            jobs_by_node.get(&n.key).is_some_and(|js| {
                js.iter()
                    .any(|j| is_failure_conclusion(j.conclusion.as_deref()))
            })
        })
        .map(|n| n.key.as_str())
        .collect();

    // Compute transitive failed ancestors for every node (BFS backwards along `needs`, cycle-safe).
    let mut failed_ancestors: HashMap<&str, Vec<String>> = HashMap::new();
    for n in nodes {
        let mut seen: HashSet<&str> = HashSet::new();
        let mut queue: VecDeque<&str> = VecDeque::new();
        for dep in &n.needs {
            if seen.insert(dep.as_str()) {
                queue.push_back(dep.as_str());
            }
        }
        let mut origins_hit: BTreeSet<String> = BTreeSet::new();
        while let Some(cur) = queue.pop_front() {
            if failed_nodes.contains(cur) {
                origins_hit.insert(cur.to_string());
            }
            if let Some(def) = node_map.get(cur) {
                for parent in &def.needs {
                    if seen.insert(parent.as_str()) {
                        queue.push_back(parent.as_str());
                    }
                }
            }
        }
        // Keep only root-most failed ancestors (ancestors that don't themselves have a failed ancestor in the set).
        if !origins_hit.is_empty() {
            failed_ancestors.insert(n.key.as_str(), origins_hit.into_iter().collect());
        }
    }
    let root_failed_nodes: HashSet<&str> = failed_nodes
        .iter()
        .copied()
        .filter(|k| !failed_ancestors.contains_key(k))
        .collect();
    // Narrow `caused_by` to root failed nodes so transitive chains point straight to the true origin.
    for causes in failed_ancestors.values_mut() {
        let root_only: Vec<String> = causes
            .iter()
            .filter(|c| root_failed_nodes.contains(c.as_str()))
            .cloned()
            .collect();
        if !root_only.is_empty() {
            *causes = root_only;
        }
    }

    // Compute upstream failure signatures & node names per root failed node so
    // an executed downstream job (e.g. `if: always()`) with distinct, unrelated
    // failure evidence stays actionable instead of being hidden as CascadeFailed
    // (OT-25.01).
    let mut root_failed_sigs: HashMap<&str, HashSet<String>> = HashMap::new();
    for &root_key in &root_failed_nodes {
        let node_name = node_map.get(root_key).map_or(root_key, |n| n.name.as_str());
        let sigs: HashSet<String> = jobs_by_node
            .get(root_key)
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .filter(|j| is_failure_conclusion(j.conclusion.as_deref()))
            .map(|j| {
                normalize_failure_signature(
                    j.failed_step.as_deref().or(Some(node_name)),
                    j.error_excerpt.as_deref(),
                )
            })
            .collect();
        root_failed_sigs.insert(root_key, sigs);
    }

    FailureOrigins {
        root_failed_nodes,
        failed_ancestors,
        root_failed_sigs,
    }
}

/// Isolate the first actionable failure across a `needs` dependency DAG and
/// matrix variants (OT-25.01).
pub fn isolate_dag_failures(nodes: &[DagNodeInput], jobs: &[DagJobInput]) -> FailureIsolation {
    let mut node_map: HashMap<&str, &DagNodeInput> = HashMap::new();
    for n in nodes {
        node_map.insert(n.key.as_str(), n);
    }

    let mut jobs_by_node: BTreeMap<String, Vec<&DagJobInput>> = BTreeMap::new();
    for j in jobs {
        jobs_by_node.entry(j.node_key.clone()).or_default().push(j);
    }

    let FailureOrigins {
        root_failed_nodes,
        failed_ancestors,
        root_failed_sigs,
    } = collect_failure_origins(nodes, &node_map, &jobs_by_node);

    let is_evidence_tied_to_upstream =
        |n: &DagNodeInput, j: &DagJobInput, causes: &[String]| -> bool {
            let excerpt = j
                .error_excerpt
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let step = j
                .failed_step
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            // Without distinct error excerpt or failing step evidence, treat as cascade.
            if excerpt.is_none() && step.is_none() {
                return true;
            }
            let sig = normalize_failure_signature(step.or(Some(n.name.as_str())), excerpt);
            let hay = format!(
                "{} {}",
                step.unwrap_or_default().to_ascii_lowercase(),
                excerpt.unwrap_or_default().to_ascii_lowercase()
            );
            const UPSTREAM_TIE_HINTS: &[&str] = &[
                "upstream",
                "missing artifact",
                "artifact not found",
                "unable to find artifact",
                "dependency failed",
                "needs.",
                "prior stage failed",
                "skipped due to",
            ];
            if UPSTREAM_TIE_HINTS.iter().any(|h| hay.contains(h)) {
                return true;
            }
            for c in causes {
                if root_failed_sigs
                    .get(c.as_str())
                    .is_some_and(|sigs| sigs.contains(&sig))
                {
                    return true;
                }
                let cname = node_map
                    .get(c.as_str())
                    .map_or(c.as_str(), |dn| dn.name.as_str())
                    .to_ascii_lowercase();
                let ckey = c.to_ascii_lowercase();
                if excerpt.is_some()
                    && ((cname.len() >= 3 && hay.contains(&cname))
                        || (ckey.len() >= 3 && hay.contains(&ckey)))
                {
                    return true;
                }
            }
            false
        };

    // Compute downstream cascade impact per root-failed node.
    let mut cascades: Vec<CascadeItem> = Vec::new();
    let mut cascade_by_origin: HashMap<String, BTreeSet<String>> = HashMap::new();
    let mut cascade_skipped_count = 0usize;
    let mut cascade_canceled_count = 0usize;
    let mut cascade_failed_count = 0usize;
    let mut independent_downstream_jobs: HashMap<&str, Vec<&DagJobInput>> = HashMap::new();

    for n in nodes {
        let Some(causes) = failed_ancestors.get(n.key.as_str()) else {
            continue;
        };
        let node_jobs = jobs_by_node.get(&n.key).map_or(&[][..], Vec::as_slice);
        if node_jobs.is_empty() {
            // Workflow node never spawned a job because its `needs` failed.
            cascade_skipped_count += 1;
            for c in causes {
                cascade_by_origin
                    .entry(c.clone())
                    .or_default()
                    .insert(n.key.clone());
            }
            cascades.push(CascadeItem {
                node_key: n.key.clone(),
                node_name: n.name.clone(),
                job_id: None,
                role: FailureRole::CascadeSkipped,
                caused_by: causes.clone(),
                reason: format!("Skipped because upstream {} failed", causes.join(", ")),
            });
            continue;
        }
        for j in node_jobs {
            if is_failure_conclusion(j.conclusion.as_deref())
                && !is_evidence_tied_to_upstream(n, j, causes)
            {
                independent_downstream_jobs
                    .entry(n.key.as_str())
                    .or_default()
                    .push(j);
                continue;
            }
            let role = if is_failure_conclusion(j.conclusion.as_deref()) {
                cascade_failed_count += 1;
                FailureRole::CascadeFailed
            } else if is_canceled_conclusion(j.conclusion.as_deref()) {
                cascade_canceled_count += 1;
                FailureRole::CascadeCanceled
            } else if is_skipped_conclusion(j.conclusion.as_deref()) || j.conclusion.is_none() {
                cascade_skipped_count += 1;
                FailureRole::CascadeSkipped
            } else {
                continue;
            };
            for c in causes {
                cascade_by_origin
                    .entry(c.clone())
                    .or_default()
                    .insert(n.key.clone());
            }
            let verb = match role {
                FailureRole::CascadeFailed => "Failed downstream after",
                FailureRole::CascadeCanceled => "Canceled after",
                _ => "Skipped because",
            };
            cascades.push(CascadeItem {
                node_key: n.key.clone(),
                node_name: j.name.clone(),
                job_id: Some(j.id.clone()),
                role,
                caused_by: causes.clone(),
                reason: format!("{verb} upstream {} failed", causes.join(", ")),
            });
        }
    }

    // Group root failing jobs by (node_key, normalized signature) for matrix nodes,
    // plus any executed downstream jobs that failed with independent evidence.
    let mut candidate_groups: Vec<(ActionableFailureGroup, i64)> = Vec::new();
    let mut downstream_independent_groups: Vec<(ActionableFailureGroup, i64)> = Vec::new();
    for n in nodes {
        let is_root = root_failed_nodes.contains(n.key.as_str());
        let indep_jobs = independent_downstream_jobs.get(n.key.as_str());
        if !is_root && indep_jobs.is_none() {
            continue;
        }
        let node_jobs = jobs_by_node.get(&n.key).map_or(&[][..], Vec::as_slice);
        let total_variants = node_jobs.len().max(1);
        let canceled_siblings = if is_root {
            node_jobs
                .iter()
                .filter(|j| is_canceled_conclusion(j.conclusion.as_deref()))
                .count()
        } else {
            0
        };

        // Record fail-fast canceled siblings in the matrix as CascadeCanceled.
        if canceled_siblings > 0 {
            for j in node_jobs
                .iter()
                .filter(|j| is_canceled_conclusion(j.conclusion.as_deref()))
            {
                cascade_canceled_count += 1;
                cascades.push(CascadeItem {
                    node_key: n.key.clone(),
                    node_name: j.name.clone(),
                    job_id: Some(j.id.clone()),
                    role: FailureRole::CascadeCanceled,
                    caused_by: vec![n.key.clone()],
                    reason: format!("Matrix sibling canceled by fail-fast in {}", n.name),
                });
            }
        }

        // Partition failing jobs of this node by normalized failure signature.
        let mut by_sig: BTreeMap<String, Vec<&DagJobInput>> = BTreeMap::new();
        let failing_slice: Vec<&DagJobInput> = if is_root {
            node_jobs
                .iter()
                .copied()
                .filter(|j| is_failure_conclusion(j.conclusion.as_deref()))
                .collect()
        } else {
            indep_jobs.cloned().unwrap_or_default()
        };
        for j in failing_slice {
            let sig = normalize_failure_signature(
                j.failed_step.as_deref().or(Some(n.name.as_str())),
                j.error_excerpt.as_deref(),
            );
            by_sig.entry(sig).or_default().push(j);
        }

        let blocked_nodes: Vec<String> = if is_root {
            cascade_by_origin
                .get(&n.key)
                .map(|s| s.iter().cloned().collect())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let downstream_count = blocked_nodes.len();

        for (sig, mut members) in by_sig {
            // Earliest failing variant first, deterministic tie-break on job id.
            members.sort_by(|a, b| {
                a.completed_at_ms
                    .unwrap_or(i64::MAX)
                    .cmp(&b.completed_at_ms.unwrap_or(i64::MAX))
                    .then_with(|| {
                        a.started_at_ms
                            .unwrap_or(i64::MAX)
                            .cmp(&b.started_at_ms.unwrap_or(i64::MAX))
                    })
                    .then_with(|| a.id.cmp(&b.id))
            });
            let rep = members[0];
            let earliest_ms = rep
                .completed_at_ms
                .or(rep.started_at_ms)
                .unwrap_or(i64::MAX);
            let mut axes_all = Vec::with_capacity(members.len());
            let mut variants = Vec::with_capacity(members.len());
            for m in &members {
                let axes = parse_matrix_axes(&n.name, &m.name, &m.matrix_axes);
                let label = matrix_label(&n.name, &m.name, &axes);
                axes_all.push(axes);
                variants.push(MatrixVariantRef {
                    job_id: m.id.clone(),
                    job_name: m.name.clone(),
                    matrix_label: label,
                    conclusion: m
                        .conclusion
                        .clone()
                        .unwrap_or_else(|| "failure".to_string()),
                    completed_at_ms: m.completed_at_ms,
                });
            }
            let common_axes = compute_common_axes(&axes_all);
            let category = infer_failure_category(&n.name, rep.failed_step.as_deref(), &sig);
            let variant_count = variants.len();
            let group_id = short_hash(&[&n.key, &sig]);
            let summary = format_group_summary(
                &n.name,
                rep.failed_step.as_deref(),
                variant_count,
                total_variants,
                downstream_count,
                canceled_siblings,
                &common_axes,
            );
            let group = ActionableFailureGroup {
                group_id,
                node_key: n.key.clone(),
                node_name: n.name.clone(),
                role: if is_root {
                    FailureRole::Origin
                } else {
                    FailureRole::Independent
                },
                category,
                signature: sig,
                failed_step: rep.failed_step.clone(),
                representative_job_id: rep.id.clone(),
                representative_job_name: rep.name.clone(),
                variants,
                variant_count,
                total_matrix_variants: total_variants,
                canceled_siblings,
                cascade_downstream_count: downstream_count,
                blocked_downstream_nodes: blocked_nodes.clone(),
                common_axes,
                summary,
            };
            if is_root {
                candidate_groups.push((group, earliest_ms));
            } else {
                downstream_independent_groups.push((group, earliest_ms));
            }
        }
    }

    // Rank candidates to identify the primary origin:
    // 1. Largest downstream cascade count (breaks the most dependent jobs)
    // 2. SharedSetup category (shared setup step failure wins over leaf test failure)
    // 3. Largest matrix blast radius (variant_count)
    // 4. Earliest completion timestamp
    // 5. Lexical node_key + group_id for strict determinism
    candidate_groups.sort_by(|(a, a_ms), (b, b_ms)| {
        b.cascade_downstream_count
            .cmp(&a.cascade_downstream_count)
            .then_with(|| {
                (b.category == FailureCategory::SharedSetup)
                    .cmp(&(a.category == FailureCategory::SharedSetup))
            })
            .then_with(|| b.variant_count.cmp(&a.variant_count))
            .then_with(|| a_ms.cmp(b_ms))
            .then_with(|| a.node_key.cmp(&b.node_key))
            .then_with(|| a.group_id.cmp(&b.group_id))
    });

    let mut origins: Vec<ActionableFailureGroup> = Vec::new();
    let mut independent_failures: Vec<ActionableFailureGroup> = Vec::new();

    if let Some((primary, _)) = candidate_groups.first().cloned() {
        let primary_sig = primary.signature.clone();
        let primary_cat = primary.category;
        origins.push(primary);
        for (mut group, _) in candidate_groups.into_iter().skip(1) {
            // Another root node failing with the exact same shared setup
            // signature belongs to the same origin wave; anything with a
            // different signature or an independent test/build failure is
            // explicitly separated into `independent_failures`.
            let same_shared_setup = primary_cat == FailureCategory::SharedSetup
                && group.category == FailureCategory::SharedSetup
                && group.signature == primary_sig;
            if same_shared_setup {
                group.role = FailureRole::Origin;
                origins.push(group);
            } else {
                group.role = FailureRole::Independent;
                independent_failures.push(group);
            }
        }
    }

    downstream_independent_groups.sort_by(|(a, a_ms), (b, b_ms)| {
        a_ms.cmp(b_ms)
            .then_with(|| a.node_key.cmp(&b.node_key))
            .then_with(|| a.group_id.cmp(&b.group_id))
    });
    for (mut group, _) in downstream_independent_groups {
        group.role = FailureRole::Independent;
        independent_failures.push(group);
    }

    let total_jobs = jobs.len();
    let failed_jobs = jobs
        .iter()
        .filter(|j| is_failure_conclusion(j.conclusion.as_deref()))
        .count();
    let actionable_count = origins.len() + independent_failures.len();
    let primary_origin = origins.first().cloned();
    let summary = build_isolation_summary(
        primary_origin.as_ref(),
        origins.len(),
        independent_failures.len(),
        cascade_skipped_count,
        cascade_canceled_count,
        cascade_failed_count,
    );

    FailureIsolation {
        total_jobs,
        failed_jobs,
        actionable_count,
        origin_count: origins.len(),
        independent_count: independent_failures.len(),
        cascade_skipped_count,
        cascade_canceled_count,
        cascade_failed_count,
        primary_origin,
        origins,
        independent_failures,
        cascades,
        summary,
    }
}

fn format_group_summary(
    node_name: &str,
    failed_step: Option<&str>,
    variant_count: usize,
    total_variants: usize,
    downstream_count: usize,
    canceled_siblings: usize,
    common_axes: &[String],
) -> String {
    let mut parts = Vec::new();
    if variant_count > 1 {
        parts.push(format!(
            "{node_name}: {variant_count} of {total_variants} matrix variants failed"
        ));
    } else {
        parts.push(format!("{node_name} failed"));
    }
    if let Some(step) = failed_step.filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case(node_name))
    {
        parts.push(format!("in “{step}”"));
    }
    if !common_axes.is_empty() {
        parts.push(format!("(shared: {})", common_axes.join(", ")));
    }
    if downstream_count > 0 {
        parts.push(format!(
            "→ blocked {downstream_count} downstream {}",
            if downstream_count == 1 { "job" } else { "jobs" }
        ));
    }
    if canceled_siblings > 0 {
        parts.push(format!("({canceled_siblings} fail-fast canceled)"));
    }
    parts.join(" ")
}

fn build_isolation_summary(
    primary: Option<&ActionableFailureGroup>,
    origin_count: usize,
    independent_count: usize,
    cascade_skipped: usize,
    cascade_canceled: usize,
    cascade_failed: usize,
) -> String {
    let Some(p) = primary else {
        return "No actionable failures detected.".into();
    };
    let total_cascade = cascade_skipped + cascade_canceled + cascade_failed;
    let mut out = format!("First actionable failure: {}", p.summary);
    if origin_count > 1 {
        out.push_str(&format!(" (+{} matching origin)", origin_count - 1));
    }
    if independent_count > 0 {
        out.push_str(&format!(
            " · {} independent {} isolated separately",
            independent_count,
            if independent_count == 1 {
                "failure"
            } else {
                "failures"
            }
        ));
    }
    if total_cascade > 0 {
        out.push_str(&format!(
            " · {total_cascade} downstream cascade effects separated ({cascade_skipped} skipped, {cascade_canceled} canceled)"
        ));
    }
    out
}

/// Adapt a Jenkins stage tree (sequential top-level stages + parallel/matrix
/// children) and optional JUnit `TestSummary` into [`FailureIsolation`].
pub fn isolate_jenkins_stages(stages: &[Stage], tests: Option<&TestSummary>) -> FailureIsolation {
    // Map stage id -> first failing test error linked via `enclosing_blocks`.
    let mut block_errors: HashMap<&str, String> = HashMap::new();
    if let Some(t) = tests {
        for f in &t.failures {
            let msg = format!(
                "{}.{}{}",
                f.class_name,
                f.name,
                f.error
                    .as_deref()
                    .map(|e| format!(": {e}"))
                    .unwrap_or_default()
            );
            for b in &f.enclosing_blocks {
                block_errors
                    .entry(b.as_str())
                    .or_insert_with(|| msg.clone());
            }
        }
    }

    let mut nodes: Vec<DagNodeInput> = Vec::new();
    let mut jobs: Vec<DagJobInput> = Vec::new();
    let mut prev_top_key: Option<String> = None;

    for st in stages {
        let needs = prev_top_key.iter().cloned().collect::<Vec<_>>();
        let node_key = if st.id.is_empty() {
            st.name.clone()
        } else {
            st.id.clone()
        };
        let is_parallel = !st.children.is_empty();
        nodes.push(DagNodeInput {
            key: node_key.clone(),
            name: st.name.clone(),
            needs,
            matrix: is_parallel,
        });
        if is_parallel {
            for branch in &st.children {
                let leaf = deepest_failing_leaf(branch).unwrap_or(branch);
                let error = block_errors
                    .get(leaf.id.as_str())
                    .or_else(|| block_errors.get(branch.id.as_str()))
                    .cloned();
                let failed_step = if leaf.id != branch.id {
                    Some(leaf.name.clone())
                } else {
                    Some(branch.name.clone())
                };
                jobs.push(DagJobInput {
                    id: if branch.id.is_empty() {
                        format!("{}/{}", st.name, branch.name)
                    } else {
                        branch.id.clone()
                    },
                    node_key: node_key.clone(),
                    name: format!("{} ({})", st.name, branch.name),
                    status: jenkins_stage_exec_status(&branch.status).into(),
                    conclusion: jenkins_stage_conclusion(&branch.status),
                    failed_step,
                    error_excerpt: error,
                    started_at_ms: (branch.start_ms > 0).then_some(branch.start_ms),
                    completed_at_ms: (branch.start_ms > 0)
                        .then_some(branch.start_ms + branch.duration_ms.max(0)),
                    matrix_axes: branch
                        .name
                        .split('/')
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect(),
                });
            }
        } else {
            let error = block_errors.get(st.id.as_str()).cloned();
            jobs.push(DagJobInput {
                id: node_key.clone(),
                node_key: node_key.clone(),
                name: st.name.clone(),
                status: jenkins_stage_exec_status(&st.status).into(),
                conclusion: jenkins_stage_conclusion(&st.status),
                failed_step: is_failure_conclusion(jenkins_stage_conclusion(&st.status).as_deref())
                    .then(|| st.name.clone()),
                error_excerpt: error,
                started_at_ms: (st.start_ms > 0).then_some(st.start_ms),
                completed_at_ms: (st.start_ms > 0).then_some(st.start_ms + st.duration_ms.max(0)),
                matrix_axes: Vec::new(),
            });
        }
        prev_top_key = Some(node_key);
    }

    isolate_dag_failures(&nodes, &jobs)
}

fn deepest_failing_leaf(stage: &Stage) -> Option<&Stage> {
    for child in &stage.children {
        if let Some(found) = deepest_failing_leaf(child) {
            return Some(found);
        }
    }
    if is_failure_conclusion(jenkins_stage_conclusion(&stage.status).as_deref()) {
        Some(stage)
    } else {
        None
    }
}

fn jenkins_stage_exec_status(status: &str) -> &'static str {
    match status.to_ascii_lowercase().as_str() {
        "running" | "in_progress" => "in_progress",
        "queued" | "paused" => "queued",
        _ => "completed",
    }
}

fn jenkins_stage_conclusion(status: &str) -> Option<String> {
    match status.to_ascii_lowercase().as_str() {
        "success" => Some("success".into()),
        "failed" | "failure" => Some("failure".into()),
        "unstable" => Some("unstable".into()),
        "aborted" | "cancelled" | "canceled" => Some("cancelled".into()),
        "skipped" | "not_built" | "not_executed" => Some("skipped".into()),
        "running" | "in_progress" | "queued" | "paused" | "" => None,
        other => Some(other.to_string()),
    }
}

// ---------------------------------------------------------------------------
// OT-25.02: Recent Equivalent Run Comparison & Rerun Advisory
// ---------------------------------------------------------------------------

/// 4-way classification comparing a failure against recent equivalent runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureClassification {
    NewRegression,
    RepeatedDeterministic,
    IntermittentFlake,
    InsufficientHistory,
}

/// Recommended scoped next step for a classified failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecommendedAction {
    InvestigateFix,
    InvestigateRegression,
    ScopedRerun,
    InspectLogs,
}

/// Which equivalent-run pool supplied the comparison history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HistoryScope {
    SameCommit,
    SameBranch,
    DefaultBranchBaseline,
}

/// Verdict of one historical equivalent run for a specific target failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EquivalentOutcomeKind {
    Pass,
    SameFailure,
    OtherFailure,
    Skipped,
}

/// One point in a target's recent equivalent-run history (newest first).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EquivalentRunOutcome {
    pub run_id: String,
    pub run_number: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<String>,
    pub outcome: EquivalentOutcomeKind,
    pub signature_matched: bool,
}

/// Input describing one failing target (job, matrix variant, or stage) to
/// evaluate against recent equivalent runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailureTargetInput {
    pub target_key: String,
    pub target_name: String,
    pub variant_key: String,
    pub signature: String,
    pub failed_step: Option<String>,
    pub current_commit_sha: Option<String>,
    pub current_branch: Option<String>,
}

/// One historical run sample for that same target/variant (ordered newest first).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistorySampleInput {
    pub run_id: String,
    pub run_number: u64,
    pub commit_sha: Option<String>,
    pub branch: Option<String>,
    pub timestamp: Option<String>,
    pub conclusion: Option<String>,
    pub failure_signature: Option<String>,
}

/// Per-failure history comparison and classification (kept separate per failure
/// so mixed runs show independent histories).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailureHistoryComparison {
    pub target_key: String,
    pub target_name: String,
    pub variant_key: String,
    pub signature: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_step: Option<String>,
    pub classification: FailureClassification,
    pub recommended_action: RecommendedAction,
    pub suggest_rerun: bool,
    pub suppress_blind_rerun: bool,
    pub scope: HistoryScope,
    pub compared_runs: usize,
    pub excluded_runs: usize,
    pub pass_count: usize,
    pub same_failure_count: usize,
    pub other_failure_count: usize,
    pub consecutive_same_failures: usize,
    pub prior_consecutive_passes: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_green_commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_green_run_number: Option<u64>,
    pub recent_outcomes: Vec<EquivalentRunOutcome>,
    pub rationale: String,
    pub follow_up: String,
}

/// One ordered follow-up item in a run-level rerun advisory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopedFollowUp {
    pub target_key: String,
    pub target_name: String,
    pub classification: FailureClassification,
    pub action: RecommendedAction,
    pub label: String,
    pub detail: String,
}

/// Run-level rerun advisory synthesized from every actionable failure's
/// separate history comparison.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunRerunAdvisory {
    pub overall_suggest_rerun: bool,
    pub suppress_blind_rerun: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suppress_reason: Option<String>,
    pub overall_classification: FailureClassification,
    pub comparisons: Vec<FailureHistoryComparison>,
    pub scoped_follow_ups: Vec<ScopedFollowUp>,
}

/// Compare one failing target against its own recent equivalent runs (newest
/// first, excluding the current run itself).
pub fn classify_failure_against_history(
    target: &FailureTargetInput,
    samples: &[HistorySampleInput],
) -> FailureHistoryComparison {
    let mut outcomes: Vec<EquivalentRunOutcome> = Vec::with_capacity(samples.len());
    let mut excluded_runs = 0usize;
    let mut pass_count = 0usize;
    let mut same_failure_count = 0usize;
    let mut other_failure_count = 0usize;
    let mut same_commit_same_fail = 0usize;
    let mut same_commit_pass = 0usize;
    let mut same_branch_matches = 0usize;
    let mut last_green_commit: Option<String> = None;
    let mut last_green_run_number: Option<u64> = None;

    for sample in samples {
        let same_commit = target
            .current_commit_sha
            .as_deref()
            .is_some_and(|sha| !sha.is_empty() && sample.commit_sha.as_deref() == Some(sha));
        let same_branch = target
            .current_branch
            .as_deref()
            .is_some_and(|br| !br.is_empty() && sample.branch.as_deref() == Some(br));
        if same_branch {
            same_branch_matches += 1;
        }

        let conc = sample.conclusion.as_deref().map(str::to_ascii_lowercase);
        let (outcome, sig_match) = match conc.as_deref() {
            Some("success") => {
                pass_count += 1;
                if same_commit {
                    same_commit_pass += 1;
                }
                if last_green_run_number.is_none() {
                    last_green_run_number = Some(sample.run_number);
                    last_green_commit = sample.commit_sha.clone();
                }
                (EquivalentOutcomeKind::Pass, false)
            }
            Some("failure" | "failed" | "timed_out" | "startup_failure" | "unstable") => {
                let matched = sample
                    .failure_signature
                    .as_deref()
                    .is_some_and(|sig| !sig.is_empty() && sig == target.signature);
                if matched {
                    same_failure_count += 1;
                    if same_commit {
                        same_commit_same_fail += 1;
                    }
                    (EquivalentOutcomeKind::SameFailure, true)
                } else {
                    other_failure_count += 1;
                    (EquivalentOutcomeKind::OtherFailure, false)
                }
            }
            _ => {
                excluded_runs += 1;
                (EquivalentOutcomeKind::Skipped, false)
            }
        };

        outcomes.push(EquivalentRunOutcome {
            run_id: sample.run_id.clone(),
            run_number: sample.run_number,
            commit_sha: sample.commit_sha.clone(),
            branch: sample.branch.clone(),
            timestamp: sample.timestamp.clone(),
            outcome,
            signature_matched: sig_match,
        });
    }

    let comparable: Vec<&EquivalentRunOutcome> = outcomes
        .iter()
        .filter(|o| o.outcome != EquivalentOutcomeKind::Skipped)
        .collect();
    let compared_runs = comparable.len();

    let scope = if same_commit_same_fail + same_commit_pass > 0 {
        HistoryScope::SameCommit
    } else if same_branch_matches > 0 {
        HistoryScope::SameBranch
    } else {
        HistoryScope::DefaultBranchBaseline
    };

    // Leading streak of consecutive matching failures immediately preceding this run.
    let prior_consecutive_same_failures = comparable
        .iter()
        .take_while(|o| o.outcome == EquivalentOutcomeKind::SameFailure)
        .count();
    let consecutive_same_failures = prior_consecutive_same_failures + 1;

    // Leading streak of consecutive passes immediately preceding this run.
    let prior_consecutive_passes = comparable
        .iter()
        .take_while(|o| o.outcome == EquivalentOutcomeKind::Pass)
        .count();

    // Detect pass/fail alternation in the history window (classic intermittent flake).
    let has_alternation = comparable.windows(2).any(|w| {
        matches!(
            (w[0].outcome, w[1].outcome),
            (
                EquivalentOutcomeKind::Pass,
                EquivalentOutcomeKind::SameFailure
            ) | (
                EquivalentOutcomeKind::SameFailure,
                EquivalentOutcomeKind::Pass
            )
        )
    });

    // Classification priority:
    // 1. Same commit already passed AND failed -> intermittent_flake.
    // 2. Repeated deterministically: same commit failed >= 1 prior time with 0 same-commit passes,
    //    OR failed with the exact same signature on the immediately preceding run(s) without alternation.
    // 3. Intermittent flake: both passes and matching failures exist in recent equivalent runs
    //    (alternating or previously passed after seeing this exact signature).
    // 4. New regression: prior equivalent runs were passing (>= 1 prior pass with 0 prior matching
    //    failures and either >= 2 comparable runs or a new commit vs last green).
    // 5. Insufficient history: fewer than 2 comparable historical runs and no deterministic repeat.
    let classification = if same_commit_pass > 0 {
        FailureClassification::IntermittentFlake
    } else if same_commit_same_fail >= 1
        || (prior_consecutive_same_failures >= 1 && !has_alternation)
    {
        FailureClassification::RepeatedDeterministic
    } else if same_failure_count >= 1 && pass_count >= 1 {
        FailureClassification::IntermittentFlake
    } else if same_failure_count == 0
        && prior_consecutive_passes >= 1
        && (compared_runs >= 2
            || (last_green_commit.is_some() && last_green_commit != target.current_commit_sha))
    {
        FailureClassification::NewRegression
    } else if compared_runs < 2 {
        FailureClassification::InsufficientHistory
    } else if prior_consecutive_same_failures >= 1 {
        FailureClassification::RepeatedDeterministic
    } else {
        FailureClassification::NewRegression
    };

    let (recommended_action, suggest_rerun, suppress_blind_rerun, rationale, follow_up) =
        match classification {
            FailureClassification::RepeatedDeterministic => {
                let reason = if same_commit_same_fail >= 1 {
                    format!(
                        "Repeated deterministically {} times on commit {} with the same failure signature.",
                        same_commit_same_fail + 1,
                        target
                            .current_commit_sha
                            .as_deref()
                            .map(|s| &s[..s.len().min(8)])
                            .unwrap_or("current")
                    )
                } else {
                    format!(
                        "Repeated deterministically across {consecutive_same_failures} consecutive equivalent runs with 0 intermittent passes."
                    )
                };
                (
                    RecommendedAction::InvestigateFix,
                    false,
                    true,
                    reason,
                    format!(
                        "Do not rerun {} — open a read-only investigation and fix the root cause.",
                        target.target_name
                    ),
                )
            }
            FailureClassification::IntermittentFlake => {
                let total_obs = compared_runs + 1;
                let total_same = same_failure_count + 1;
                (
                    RecommendedAction::ScopedRerun,
                    true,
                    false,
                    format!(
                        "Intermittent flake: matched this signature in {total_same} of {total_obs} equivalent runs ({pass_count} passed)."
                    ),
                    format!(
                        "Rerun only {} (scoped retry) and track the flake separately.",
                        target.target_name
                    ),
                )
            }
            FailureClassification::NewRegression => {
                let green_ref = last_green_commit
                    .as_deref()
                    .map(|s| format!(" since {}", &s[..s.len().min(8)]))
                    .unwrap_or_default();
                (
                    RecommendedAction::InvestigateRegression,
                    false,
                    true,
                    format!(
                        "New deterministic regression{green_ref}: {prior_consecutive_passes} consecutive prior equivalent {} passed with 0 matching failures.",
                        if prior_consecutive_passes == 1 {
                            "run"
                        } else {
                            "runs"
                        }
                    ),
                    format!(
                        "Investigate {} at the current commit before rerunning.",
                        target.target_name
                    ),
                )
            }
            FailureClassification::InsufficientHistory => (
                RecommendedAction::InspectLogs,
                false,
                false,
                format!(
                    "Insufficient history: only {compared_runs} comparable equivalent {} available.",
                    if compared_runs == 1 { "run" } else { "runs" }
                ),
                format!(
                    "Inspect {} logs before deciding whether to rerun.",
                    target.target_name
                ),
            ),
        };

    FailureHistoryComparison {
        target_key: target.target_key.clone(),
        target_name: target.target_name.clone(),
        variant_key: target.variant_key.clone(),
        signature: target.signature.clone(),
        failed_step: target.failed_step.clone(),
        classification,
        recommended_action,
        suggest_rerun,
        suppress_blind_rerun,
        scope,
        compared_runs,
        excluded_runs,
        pass_count,
        same_failure_count,
        other_failure_count,
        consecutive_same_failures,
        prior_consecutive_passes,
        last_green_commit,
        last_green_run_number,
        recent_outcomes: outcomes,
        rationale,
        follow_up,
    }
}

/// Synthesize a run-level rerun advisory from per-failure comparisons.
/// When ANY failure is `repeated_deterministic` or `new_regression`, blind
/// rerun suggestions are suppressed and ordered scoped follow-ups guide the
/// user to fix deterministic failures first and retry flaky jobs separately.
pub fn build_run_rerun_advisory(comparisons: Vec<FailureHistoryComparison>) -> RunRerunAdvisory {
    if comparisons.is_empty() {
        return RunRerunAdvisory {
            overall_suggest_rerun: false,
            suppress_blind_rerun: false,
            suppress_reason: None,
            overall_classification: FailureClassification::InsufficientHistory,
            comparisons,
            scoped_follow_ups: Vec::new(),
        };
    }

    let has_repeated = comparisons
        .iter()
        .any(|c| c.classification == FailureClassification::RepeatedDeterministic);
    let has_regression = comparisons
        .iter()
        .any(|c| c.classification == FailureClassification::NewRegression);
    let has_flake = comparisons
        .iter()
        .any(|c| c.classification == FailureClassification::IntermittentFlake);
    let all_flakes = comparisons
        .iter()
        .all(|c| c.classification == FailureClassification::IntermittentFlake);

    let overall_classification = if has_repeated {
        FailureClassification::RepeatedDeterministic
    } else if has_regression {
        FailureClassification::NewRegression
    } else if has_flake {
        FailureClassification::IntermittentFlake
    } else {
        FailureClassification::InsufficientHistory
    };

    let suppress_blind_rerun = has_repeated || has_regression;
    let overall_suggest_rerun = all_flakes;

    let suppress_reason = if has_repeated && has_flake {
        Some(
            "Blind rerun suppressed: deterministic repeated failure mixed with an intermittent flake. Fix the deterministic failure first, then run a scoped retry for the flake."
                .into(),
        )
    } else if has_regression && has_flake {
        Some(
            "Blind rerun suppressed: new regression mixed with an intermittent flake. Investigate the new regression first and handle the flaky job with a scoped retry."
                .into(),
        )
    } else if has_repeated {
        Some(
            "Blind rerun suppressed: the exact same failure signature already repeated deterministically."
                .into(),
        )
    } else if has_regression {
        Some(
            "Blind rerun suppressed: this is a new failure following passing equivalent runs — investigate the change first."
                .into(),
        )
    } else {
        None
    };

    // Order follow-ups so deterministic/regressions come before scoped flaky reruns.
    let mut ordered: Vec<&FailureHistoryComparison> = comparisons.iter().collect();
    ordered.sort_by_key(|c| match c.classification {
        FailureClassification::RepeatedDeterministic => 0,
        FailureClassification::NewRegression => 1,
        FailureClassification::InsufficientHistory => 2,
        FailureClassification::IntermittentFlake => 3,
    });

    let scoped_follow_ups = ordered
        .into_iter()
        .map(|c| {
            let label = match c.recommended_action {
                RecommendedAction::InvestigateFix => format!("Fix {}", c.target_name),
                RecommendedAction::InvestigateRegression => {
                    format!("Investigate {}", c.target_name)
                }
                RecommendedAction::ScopedRerun => format!("Scoped rerun: {}", c.target_name),
                RecommendedAction::InspectLogs => format!("Inspect {}", c.target_name),
            };
            ScopedFollowUp {
                target_key: c.target_key.clone(),
                target_name: c.target_name.clone(),
                classification: c.classification,
                action: c.recommended_action,
                label,
                detail: c.follow_up.clone(),
            }
        })
        .collect();

    RunRerunAdvisory {
        overall_suggest_rerun,
        suppress_blind_rerun,
        suppress_reason,
        overall_classification,
        comparisons,
        scoped_follow_ups,
    }
}

/// Build per-failure history comparisons for a Jenkins build from its isolated
/// failures and cached recent [`BuildFacts`] (newest first).
pub fn compare_jenkins_failures_against_history(
    current_number: u64,
    current_commit: Option<&str>,
    current_branch: Option<&str>,
    isolation: &FailureIsolation,
    recent_facts: &[BuildFacts],
) -> RunRerunAdvisory {
    let mut actionable: Vec<&ActionableFailureGroup> = Vec::new();
    actionable.extend(isolation.origins.iter());
    actionable.extend(isolation.independent_failures.iter());
    if actionable.is_empty() {
        return build_run_rerun_advisory(Vec::new());
    }

    let comparisons: Vec<FailureHistoryComparison> = actionable
        .into_iter()
        .map(|group| {
            let target = FailureTargetInput {
                target_key: group.group_id.clone(),
                target_name: group.node_name.clone(),
                variant_key: group.node_key.clone(),
                signature: group.signature.clone(),
                failed_step: group.failed_step.clone(),
                current_commit_sha: current_commit.map(str::to_string),
                current_branch: current_branch.map(str::to_string),
            };
            let samples: Vec<HistorySampleInput> = recent_facts
                .iter()
                .filter(|b| b.number != current_number && !b.building)
                .take(12)
                .map(|b| {
                    let stage_tick = b.stages.as_deref().and_then(|ticks| {
                        ticks
                            .iter()
                            .find(|t| t.name.eq_ignore_ascii_case(&group.node_name))
                            .or_else(|| {
                                group.failed_step.as_deref().and_then(|step| {
                                    ticks.iter().find(|t| t.name.eq_ignore_ascii_case(step))
                                })
                            })
                    });
                    let (conclusion, failure_sig) = if let Some(tick) = stage_tick {
                        let conc = jenkins_stage_conclusion(&tick.status);
                        let sig = is_failure_conclusion(conc.as_deref())
                            .then(|| normalize_failure_signature(Some(&tick.name), None));
                        (conc, sig)
                    } else {
                        // Do not assign the whole-build conclusion to a stage that did not run
                        // or whose stage ticks were not fetched (OT-25.02).
                        (None, None)
                    };
                    HistorySampleInput {
                        run_id: b.number.to_string(),
                        run_number: b.number,
                        commit_sha: b.commit.clone(),
                        branch: b.branch.clone(),
                        timestamp: Some(b.timestamp.to_string()),
                        conclusion,
                        failure_signature: failure_sig,
                    }
                })
                .collect();
            classify_failure_against_history(&target, &samples)
        })
        .collect();

    build_run_rerun_advisory(comparisons)
}

// ---------------------------------------------------------------------------
// Jenkins HTTP route: GET /jenkins/controllers/{id}/analysis?job=&number=
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct JenkinsPipelineHighlight {
    pub line: usize,
    pub kind: &'static str,
    pub category: &'static str,
    pub text: String,
}

#[derive(Debug, Serialize)]
pub struct JenkinsPipelineDiff {
    pub last_green_number: u64,
    pub last_green_revision: String,
    pub current_revision: String,
    pub file_path: String,
    pub changed: bool,
    pub added_lines: usize,
    pub removed_lines: usize,
    pub highlights: Vec<JenkinsPipelineHighlight>,
}

#[derive(Debug, Serialize)]
pub struct JenkinsTestBaseline {
    pub number: u64,
    pub revision: String,
    pub duration_ms: i64,
    pub passed: u64,
    pub failed: u64,
    pub skipped: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct JenkinsFlakySample {
    pub case_name: String,
    pub runner_image: String,
    pub image_available: bool,
    pub passed: bool,
    pub revision: String,
    pub attempt: u64,
}

#[derive(Debug, Serialize)]
pub struct JenkinsBuildAnalysis {
    pub job: String,
    pub number: u64,
    pub failure_isolation: FailureIsolation,
    pub rerun_advisory: RunRerunAdvisory,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pipeline_diff: Option<JenkinsPipelineDiff>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test_baseline: Option<JenkinsTestBaseline>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flaky_samples: Vec<JenkinsFlakySample>,
}

/// Sentinel label when a Jenkins build does not expose an agent/container image (OT-25.08).
pub const RUNNER_IMAGE_UNAVAILABLE: &str = "runner image unavailable";

/// Resolve the actual runner/agent image for a Jenkins build from build metadata.
/// Never substitutes the git branch name as a runner image (OT-25.08).
pub fn extract_jenkins_runner_image(
    built_on: Option<&str>,
    parameters: &[(String, String)],
) -> (String, bool) {
    for (name, value) in parameters {
        let key = name.trim().to_ascii_uppercase();
        if matches!(
            key.as_str(),
            "RUNNER_IMAGE" | "DOCKER_IMAGE" | "AGENT_IMAGE" | "BUILD_IMAGE" | "CONTAINER_IMAGE"
        ) {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                return (trimmed.to_string(), true);
            }
        }
    }
    if let Some(node) = built_on.map(str::trim).filter(|s| !s.is_empty()) {
        return (node.to_string(), true);
    }
    (RUNNER_IMAGE_UNAVAILABLE.to_string(), false)
}

/// Extract case-level test outcomes paired with the build's verified runner image
/// from a Jenkins JUnit `testReport` JSON payload and build metadata (OT-25.08).
pub fn collect_jenkins_flaky_case_samples(
    build_number: u64,
    revision: &str,
    built_on: Option<&str>,
    parameters: &[(String, String)],
    test_report_json: &serde_json::Value,
) -> Vec<JenkinsFlakySample> {
    let (runner_image, image_available) = extract_jenkins_runner_image(built_on, parameters);
    let mut out = Vec::new();
    for suite in test_report_json
        .get("suites")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
    {
        for case in suite
            .get("cases")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
        {
            let status = case
                .get("status")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            let passed = match status {
                "PASSED" | "FIXED" => true,
                "FAILED" | "REGRESSION" => false,
                _ => continue,
            };
            let class_name = case
                .get("className")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .trim();
            let name = case
                .get("name")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .trim();
            if name.is_empty() {
                continue;
            }
            let case_name = if class_name.is_empty() {
                name.to_string()
            } else {
                format!("{class_name}::{name}")
            };
            out.push(JenkinsFlakySample {
                case_name,
                runner_image: runner_image.clone(),
                image_available,
                passed,
                revision: revision.to_string(),
                attempt: build_number,
            });
            if out.len() >= 200 {
                return out;
            }
        }
    }
    out
}

async fn fetch_jenkins_build_case_samples(
    c: &crate::client::JenkinsClient,
    job: &str,
    build_number: u64,
    revision: &str,
) -> Vec<JenkinsFlakySample> {
    let base = crate::client::job_path(job);
    let meta_url =
        format!("{base}{build_number}/api/json?tree=builtOn,actions[parameters[name,value]]");
    let report_url = format!(
        "{base}{build_number}/testReport/api/json?tree=suites[cases[className,name,status]]"
    );
    let (meta_res, report_res) = tokio::join!(
        c.get_json::<serde_json::Value>(&meta_url),
        c.get_json::<serde_json::Value>(&report_url),
    );
    let Ok(report) = report_res else {
        return Vec::new();
    };
    let meta = meta_res.ok();
    let built_on = meta
        .as_ref()
        .and_then(|v| v.get("builtOn"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    let mut params = Vec::new();
    if let Some(actions) = meta
        .as_ref()
        .and_then(|v| v.get("actions"))
        .and_then(serde_json::Value::as_array)
    {
        for a in actions {
            for p in a
                .get("parameters")
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
            {
                if let (Some(k), Some(v)) = (
                    p.get("name").and_then(serde_json::Value::as_str),
                    p.get("value").and_then(serde_json::Value::as_str),
                ) {
                    params.push((k.to_string(), v.to_string()));
                }
            }
        }
    }
    collect_jenkins_flaky_case_samples(
        build_number,
        revision,
        built_on.as_deref(),
        &params,
        &report,
    )
}

#[derive(Deserialize)]
struct AnalysisQ {
    job: String,
    number: u64,
    #[serde(default)]
    include_insights: Option<bool>,
}

fn classify_jenkins_script_line(line: &str) -> &'static str {
    let low = line.to_ascii_lowercase();
    if low.contains("agent") || low.contains("label") || low.contains("image") {
        "runner"
    } else if low.contains("matrix") || low.contains("parallel") {
        "matrix"
    } else if low.contains("when ") || low.contains("if (") || low.contains("if(") {
        "condition"
    } else if low.contains("environment") || low.contains("env.") {
        "env"
    } else if low.contains("sh ") || low.contains("sh(") || low.contains("bat ") {
        "step"
    } else {
        "config"
    }
}

pub fn diff_jenkins_scripts(
    last_green_number: u64,
    last_green_revision: &str,
    current_revision: &str,
    last_green_script: &str,
    current_script: &str,
) -> JenkinsPipelineDiff {
    let old_lines: Vec<&str> = last_green_script.lines().collect();
    let new_lines: Vec<&str> = current_script.lines().collect();
    let max_len = old_lines.len().max(new_lines.len());
    let mut added_lines = 0usize;
    let mut removed_lines = 0usize;
    let mut highlights = Vec::new();
    for i in 0..max_len {
        let o = old_lines.get(i).copied();
        let n = new_lines.get(i).copied();
        if o != n {
            if let Some(old) = o.filter(|s| !s.trim().is_empty()) {
                removed_lines += 1;
                if highlights.len() < 40 {
                    highlights.push(JenkinsPipelineHighlight {
                        line: i + 1,
                        kind: "removed",
                        category: classify_jenkins_script_line(old),
                        text: otto_core::redact::redact_data_text(old.trim()).value,
                    });
                }
            }
            if let Some(new_l) = n.filter(|s| !s.trim().is_empty()) {
                added_lines += 1;
                if highlights.len() < 40 {
                    highlights.push(JenkinsPipelineHighlight {
                        line: i + 1,
                        kind: "added",
                        category: classify_jenkins_script_line(new_l),
                        text: otto_core::redact::redact_data_text(new_l.trim()).value,
                    });
                }
            }
        }
    }
    JenkinsPipelineDiff {
        last_green_number,
        last_green_revision: last_green_revision.to_string(),
        current_revision: current_revision.to_string(),
        file_path: "Jenkinsfile".to_string(),
        changed: added_lines > 0 || removed_lines > 0,
        added_lines,
        removed_lines,
        highlights,
    }
}

pub fn router() -> Router<Arc<dyn JenkinsCtx>> {
    Router::new().route("/jenkins/controllers/{id}/analysis", get(analysis_handler))
}

async fn analysis_handler(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Path(id): Path<Id>,
    Query(q): Query<AnalysisQ>,
) -> ApiResult<Json<JenkinsBuildAnalysis>> {
    let pool = ctx.pool();
    let ctrl = controllers::get(&pool, &id).await?;
    let client = controllers::client_for(ctx.as_ref(), &ctrl).await?;
    let (detail, stages, tests, recent) = tokio::join!(
        builds::build_header_detail(&client, &q.job, q.number),
        builds::stages(&client, &q.job, q.number),
        builds::test_summary(&client, &q.job, q.number),
        facts::job_rows(&pool, &ctrl.id, &q.job),
    );
    let detail = detail.map_err(Error::from)?;
    let stages = stages.map(|s| s.stages).unwrap_or_default();
    let tests = tests.ok().flatten();
    let mut recent = recent.unwrap_or_default();

    // Ensure recent comparable builds have stage ticks so stage history never
    // falls back to whole-build conclusions (OT-25.02, OT-25.05).
    {
        let mut need_ticks: Vec<&mut BuildFacts> = recent
            .iter_mut()
            .filter(|b| b.number != q.number && !b.building && b.stages.is_none())
            .take(8)
            .collect();
        if !need_ticks.is_empty() {
            let _ = facts::fill_ticks(&pool, &client, &mut need_ticks).await;
        }
    }

    let failure_isolation = isolate_jenkins_stages(&stages, tests.as_ref());
    let rerun_advisory = compare_jenkins_failures_against_history(
        q.number,
        detail.revision.as_deref(),
        detail.branch.as_deref(),
        &failure_isolation,
        &recent,
    );

    let (pipeline_diff, test_baseline, flaky_samples) = if q.include_insights == Some(true) {
        let cur_branch = detail.branch.as_deref().map(|b| {
            b.strip_prefix("refs/remotes/origin/")
                .or_else(|| b.strip_prefix("refs/heads/"))
                .unwrap_or(b)
        });
        let last_green = recent.iter().find(|b| {
            b.number < q.number
                && !b.building
                && b.result.as_deref() == Some("SUCCESS")
                && cur_branch.is_none_or(|cb| {
                    b.branch.as_deref().map(|bb| {
                        bb.strip_prefix("refs/remotes/origin/")
                            .or_else(|| bb.strip_prefix("refs/heads/"))
                            .unwrap_or(bb)
                    }) == Some(cb)
                })
        });
        let (pdiff, tbase) = if let Some(green) = last_green {
            let (cur_form, green_form, green_tests) = tokio::join!(
                crate::actions::replay_form(&client, &q.job, q.number),
                crate::actions::replay_form(&client, &q.job, green.number),
                builds::test_summary(&client, &q.job, green.number),
            );
            let pdiff = match (cur_form, green_form) {
                (Ok(cf), Ok(gf)) if !cf.main_script.is_empty() && !gf.main_script.is_empty() => {
                    Some(diff_jenkins_scripts(
                        green.number,
                        green.commit.as_deref().unwrap_or(""),
                        detail.revision.as_deref().unwrap_or(""),
                        &gf.main_script,
                        &cf.main_script,
                    ))
                }
                _ => None,
            };
            let tbase = green_tests.ok().flatten().map(|t| JenkinsTestBaseline {
                number: green.number,
                revision: green.commit.clone().unwrap_or_default(),
                duration_ms: green.duration_ms,
                passed: t.passed,
                failed: t.failed,
                skipped: t.skipped,
            });
            (pdiff, tbase)
        } else {
            (None, None)
        };

        // OT-25.08: Collect actual case-level outcomes and runner images across
        // current + recent completed builds (never using branch or stage names).
        let mut target_builds: Vec<(u64, String)> =
            vec![(q.number, detail.revision.clone().unwrap_or_default())];
        for b in recent
            .iter()
            .filter(|b| b.number != q.number && !b.building)
            .take(5)
        {
            target_builds.push((b.number, b.commit.clone().unwrap_or_default()));
        }
        let sample_batches = futures_util::future::join_all(
            target_builds
                .iter()
                .map(|(num, rev)| fetch_jenkins_build_case_samples(&client, &q.job, *num, rev)),
        )
        .await;
        let flaky_samples: Vec<JenkinsFlakySample> = sample_batches.into_iter().flatten().collect();

        (pdiff, tbase, flaky_samples)
    } else {
        (None, None, Vec::new())
    };

    Ok(Json(JenkinsBuildAnalysis {
        job: q.job,
        number: q.number,
        failure_isolation,
        rerun_advisory,
        pipeline_diff,
        test_baseline,
        flaky_samples,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builds::TestCase;

    #[test]
    fn isolates_shared_setup_origin_and_independent_test_in_30_job_fixture() {
        // 30-job fixture:
        // - `setup` fails on shared setup step "Install toolchain & restore cache"
        // - 20 downstream jobs depend on `setup` (directly or transitively) and are skipped/canceled
        // - 8 matrix jobs in `e2e` depend on `setup` and are skipped
        // - 1 independent root job `unit-auth` (no dependency on `setup`) fails on `Run auth tests`
        let mut nodes = vec![
            DagNodeInput {
                key: "setup".into(),
                name: "Shared Setup".into(),
                needs: vec![],
                matrix: false,
            },
            DagNodeInput {
                key: "build".into(),
                name: "Build".into(),
                needs: vec!["setup".into()],
                matrix: false,
            },
            DagNodeInput {
                key: "unit-auth".into(),
                name: "Unit Auth".into(),
                needs: vec![],
                matrix: false,
            },
        ];
        for i in 1..=19 {
            nodes.push(DagNodeInput {
                key: format!("svc-{i}"),
                name: format!("Service {i}"),
                needs: vec!["build".into()],
                matrix: false,
            });
        }
        nodes.push(DagNodeInput {
            key: "e2e".into(),
            name: "E2E Matrix".into(),
            needs: vec!["setup".into()],
            matrix: true,
        });

        let mut jobs = vec![
            DagJobInput {
                id: "1".into(),
                node_key: "setup".into(),
                name: "Shared Setup".into(),
                status: "completed".into(),
                conclusion: Some("failure".into()),
                failed_step: Some("Setup toolchain".into()),
                error_excerpt: Some("curl: (22) 503 Service Unavailable".into()),
                started_at_ms: Some(1_000),
                completed_at_ms: Some(2_000),
                matrix_axes: vec![],
            },
            DagJobInput {
                id: "2".into(),
                node_key: "build".into(),
                name: "Build".into(),
                status: "completed".into(),
                conclusion: Some("skipped".into()),
                failed_step: None,
                error_excerpt: None,
                started_at_ms: None,
                completed_at_ms: None,
                matrix_axes: vec![],
            },
            DagJobInput {
                id: "3".into(),
                node_key: "unit-auth".into(),
                name: "Unit Auth".into(),
                status: "completed".into(),
                conclusion: Some("failure".into()),
                failed_step: Some("Run auth unit tests".into()),
                error_excerpt: Some("FAIL auth::token_expiry expected 200 got 401".into()),
                started_at_ms: Some(1_000),
                completed_at_ms: Some(4_500),
                matrix_axes: vec![],
            },
        ];
        for i in 1..=19 {
            jobs.push(DagJobInput {
                id: format!("{}", 3 + i),
                node_key: format!("svc-{i}"),
                name: format!("Service {i}"),
                status: "completed".into(),
                conclusion: Some(if i % 5 == 0 { "cancelled" } else { "skipped" }.into()),
                failed_step: None,
                error_excerpt: None,
                started_at_ms: None,
                completed_at_ms: None,
                matrix_axes: vec![],
            });
        }
        for m in 1..=8 {
            jobs.push(DagJobInput {
                id: format!("{}", 22 + m),
                node_key: "e2e".into(),
                name: format!("E2E Matrix (shard-{m})"),
                status: "completed".into(),
                conclusion: Some("skipped".into()),
                failed_step: None,
                error_excerpt: None,
                started_at_ms: None,
                completed_at_ms: None,
                matrix_axes: vec![format!("shard-{m}")],
            });
        }
        assert_eq!(jobs.len(), 30);

        let res = isolate_dag_failures(&nodes, &jobs);
        assert_eq!(res.total_jobs, 30);
        assert_eq!(res.failed_jobs, 2);
        assert_eq!(res.actionable_count, 2);
        assert_eq!(res.origin_count, 1);
        assert_eq!(res.independent_count, 1);

        let primary = res.primary_origin.expect("primary origin");
        assert_eq!(primary.node_key, "setup");
        assert_eq!(primary.role, FailureRole::Origin);
        assert_eq!(primary.category, FailureCategory::SharedSetup);
        assert_eq!(primary.cascade_downstream_count, 21); // build + 19 svc + e2e node

        assert_eq!(res.independent_failures.len(), 1);
        assert_eq!(res.independent_failures[0].node_key, "unit-auth");
        assert_eq!(res.independent_failures[0].role, FailureRole::Independent);
        assert_eq!(
            res.independent_failures[0].category,
            FailureCategory::TestFailure
        );
        // 28 downstream jobs (build + 19 svc + 8 e2e shards) separated as cascade effects.
        assert_eq!(res.cascade_skipped_count + res.cascade_canceled_count, 28);
        assert!(res
            .cascades
            .iter()
            .all(|c| c.caused_by == vec!["setup".to_string()]));
    }

    #[test]
    fn groups_identical_matrix_failures_extracts_common_axes_and_counts_fail_fast_cancels() {
        let nodes = vec![DagNodeInput {
            key: "test".into(),
            name: "test".into(),
            needs: vec![],
            matrix: true,
        }];
        let jobs = vec![
            DagJobInput {
                id: "10".into(),
                node_key: "test".into(),
                name: "test (ubuntu-latest, 18)".into(),
                status: "completed".into(),
                conclusion: Some("failure".into()),
                failed_step: Some("Run cargo test".into()),
                error_excerpt: Some("2026-01-02T03:04:05Z FAIL cart::round in 142ms".into()),
                started_at_ms: Some(100),
                completed_at_ms: Some(500),
                matrix_axes: vec![],
            },
            DagJobInput {
                id: "11".into(),
                node_key: "test".into(),
                name: "test (ubuntu-latest, 20)".into(),
                status: "completed".into(),
                conclusion: Some("failure".into()),
                failed_step: Some("Run cargo test".into()),
                error_excerpt: Some("2026-01-02T03:04:09Z FAIL cart::round in 198ms".into()),
                started_at_ms: Some(100),
                completed_at_ms: Some(600),
                matrix_axes: vec![],
            },
            DagJobInput {
                id: "12".into(),
                node_key: "test".into(),
                name: "test (macos-latest, 20)".into(),
                status: "completed".into(),
                conclusion: Some("cancelled".into()),
                failed_step: None,
                error_excerpt: None,
                started_at_ms: Some(100),
                completed_at_ms: Some(650),
                matrix_axes: vec![],
            },
            DagJobInput {
                id: "13".into(),
                node_key: "test".into(),
                name: "test (macos-latest, 18)".into(),
                status: "completed".into(),
                conclusion: Some("success".into()),
                failed_step: None,
                error_excerpt: None,
                started_at_ms: Some(100),
                completed_at_ms: Some(400),
                matrix_axes: vec![],
            },
        ];

        let res = isolate_dag_failures(&nodes, &jobs);
        assert_eq!(res.actionable_count, 1);
        let p = res.primary_origin.expect("matrix origin");
        assert_eq!(p.variant_count, 2);
        assert_eq!(p.total_matrix_variants, 4);
        assert_eq!(p.representative_job_id, "10");
        assert_eq!(p.common_axes, vec!["ubuntu-latest".to_string()]);
        assert_eq!(p.canceled_siblings, 1);
        assert_eq!(res.cascade_canceled_count, 1);
    }

    #[test]
    fn jenkins_stages_isolate_sequential_cascade_and_parallel_independent_failure() {
        let stages = vec![
            Stage {
                id: "1".into(),
                name: "Checkout".into(),
                status: "success".into(),
                start_ms: 1000,
                duration_ms: 500,
                children: vec![],
            },
            Stage {
                id: "2".into(),
                name: "Test".into(),
                status: "failed".into(),
                start_ms: 2000,
                duration_ms: 4000,
                children: vec![
                    Stage {
                        id: "2a".into(),
                        name: "linux-18".into(),
                        status: "failed".into(),
                        start_ms: 2000,
                        duration_ms: 1200,
                        children: vec![Stage {
                            id: "2a1".into(),
                            name: "Setup DB".into(),
                            status: "failed".into(),
                            start_ms: 2000,
                            duration_ms: 1200,
                            children: vec![],
                        }],
                    },
                    Stage {
                        id: "2b".into(),
                        name: "linux-20".into(),
                        status: "failed".into(),
                        start_ms: 2000,
                        duration_ms: 1400,
                        children: vec![Stage {
                            id: "2b1".into(),
                            name: "Setup DB".into(),
                            status: "failed".into(),
                            start_ms: 2000,
                            duration_ms: 1400,
                            children: vec![],
                        }],
                    },
                    Stage {
                        id: "2c".into(),
                        name: "auth-spec".into(),
                        status: "failed".into(),
                        start_ms: 2000,
                        duration_ms: 3500,
                        children: vec![],
                    },
                ],
            },
            Stage {
                id: "3".into(),
                name: "Deploy".into(),
                status: "skipped".into(),
                start_ms: 0,
                duration_ms: 0,
                children: vec![],
            },
        ];
        let tests = TestSummary {
            passed: 90,
            failed: 1,
            skipped: 0,
            failures: vec![TestCase {
                enclosing_blocks: vec!["2c".into()],
                class_name: "AuthSpec".into(),
                name: "rejectsExpiredJwt".into(),
                status: "FAILED".into(),
                error: Some("expected 401 got 200".into()),
            }],
            failures_loaded: true,
            next_suite_offset: None,
            truncated: false,
        };

        let iso = isolate_jenkins_stages(&stages, Some(&tests));
        assert_eq!(iso.origin_count, 1);
        assert_eq!(iso.independent_count, 1);
        let p = iso.primary_origin.expect("setup db origin");
        assert_eq!(p.failed_step.as_deref(), Some("Setup DB"));
        assert_eq!(p.variant_count, 2);
        assert_eq!(p.cascade_downstream_count, 1);
        assert_eq!(iso.independent_failures[0].representative_job_id, "2c");
        assert_eq!(iso.cascade_skipped_count, 1);
    }

    #[test]
    fn mixed_intermittent_flake_and_new_regression_keep_separate_histories_and_suppress_blind_rerun(
    ) {
        let flake_sig =
            normalize_failure_signature(Some("Run browser e2e"), Some("timeout waiting for port"));
        let reg_sig = normalize_failure_signature(
            Some("Run unit tests"),
            Some("assertion left == right: 1999 != 2000"),
        );

        let flake_cmp = classify_failure_against_history(
            &FailureTargetInput {
                target_key: "e2e".into(),
                target_name: "e2e (chrome)".into(),
                variant_key: "e2e (chrome)".into(),
                signature: flake_sig.clone(),
                failed_step: Some("Run browser e2e".into()),
                current_commit_sha: Some("deadbeef1234".into()),
                current_branch: Some("main".into()),
            },
            &[
                HistorySampleInput {
                    run_id: "104".into(),
                    run_number: 104,
                    commit_sha: Some("aaa1111".into()),
                    branch: Some("main".into()),
                    timestamp: None,
                    conclusion: Some("success".into()),
                    failure_signature: None,
                },
                HistorySampleInput {
                    run_id: "103".into(),
                    run_number: 103,
                    commit_sha: Some("bbb2222".into()),
                    branch: Some("main".into()),
                    timestamp: None,
                    conclusion: Some("failure".into()),
                    failure_signature: Some(flake_sig.clone()),
                },
                HistorySampleInput {
                    run_id: "102".into(),
                    run_number: 102,
                    commit_sha: Some("ccc3333".into()),
                    branch: Some("main".into()),
                    timestamp: None,
                    conclusion: Some("success".into()),
                    failure_signature: None,
                },
            ],
        );
        assert_eq!(
            flake_cmp.classification,
            FailureClassification::IntermittentFlake
        );
        assert!(flake_cmp.suggest_rerun);
        assert!(!flake_cmp.suppress_blind_rerun);

        let reg_cmp = classify_failure_against_history(
            &FailureTargetInput {
                target_key: "unit".into(),
                target_name: "unit-cart".into(),
                variant_key: "unit-cart".into(),
                signature: reg_sig,
                failed_step: Some("Run unit tests".into()),
                current_commit_sha: Some("deadbeef1234".into()),
                current_branch: Some("main".into()),
            },
            &[
                HistorySampleInput {
                    run_id: "104".into(),
                    run_number: 104,
                    commit_sha: Some("aaa1111".into()),
                    branch: Some("main".into()),
                    timestamp: None,
                    conclusion: Some("success".into()),
                    failure_signature: None,
                },
                HistorySampleInput {
                    run_id: "103".into(),
                    run_number: 103,
                    commit_sha: Some("bbb2222".into()),
                    branch: Some("main".into()),
                    timestamp: None,
                    conclusion: Some("success".into()),
                    failure_signature: None,
                },
            ],
        );
        assert_eq!(reg_cmp.classification, FailureClassification::NewRegression);
        assert!(!reg_cmp.suggest_rerun);
        assert!(reg_cmp.suppress_blind_rerun);
        assert_eq!(reg_cmp.last_green_commit.as_deref(), Some("aaa1111"));

        let advisory = build_run_rerun_advisory(vec![flake_cmp, reg_cmp]);
        assert!(advisory.suppress_blind_rerun);
        assert!(!advisory.overall_suggest_rerun);
        assert_eq!(advisory.comparisons.len(), 2);
        assert_eq!(advisory.scoped_follow_ups.len(), 2);
        // Deterministic regression is prioritized ahead of scoped flaky rerun.
        assert_eq!(advisory.scoped_follow_ups[0].target_key, "unit");
        assert_eq!(
            advisory.scoped_follow_ups[0].action,
            RecommendedAction::InvestigateRegression
        );
        assert_eq!(advisory.scoped_follow_ups[1].target_key, "e2e");
        assert_eq!(
            advisory.scoped_follow_ups[1].action,
            RecommendedAction::ScopedRerun
        );
    }

    #[test]
    fn repeated_deterministic_suppresses_rerun_and_insufficient_history_is_cautious() {
        let sig =
            normalize_failure_signature(Some("Compile"), Some("error[E0308]: mismatched types"));
        let rep = classify_failure_against_history(
            &FailureTargetInput {
                target_key: "build".into(),
                target_name: "build".into(),
                variant_key: "build".into(),
                signature: sig.clone(),
                failed_step: Some("Compile".into()),
                current_commit_sha: Some("abc12345".into()),
                current_branch: Some("feat/x".into()),
            },
            &[HistorySampleInput {
                run_id: "50".into(),
                run_number: 50,
                commit_sha: Some("abc12345".into()),
                branch: Some("feat/x".into()),
                timestamp: None,
                conclusion: Some("failure".into()),
                failure_signature: Some(sig.clone()),
            }],
        );
        assert_eq!(
            rep.classification,
            FailureClassification::RepeatedDeterministic
        );
        assert!(rep.suppress_blind_rerun);
        assert!(!rep.suggest_rerun);
        assert_eq!(rep.scope, HistoryScope::SameCommit);
        assert_eq!(rep.consecutive_same_failures, 2);

        let ins = classify_failure_against_history(
            &FailureTargetInput {
                target_key: "new-job".into(),
                target_name: "new-job".into(),
                variant_key: "new-job".into(),
                signature: sig,
                failed_step: Some("Compile".into()),
                current_commit_sha: Some("abc12345".into()),
                current_branch: Some("feat/x".into()),
            },
            &[],
        );
        assert_eq!(
            ins.classification,
            FailureClassification::InsufficientHistory
        );
        assert!(!ins.suggest_rerun);
        assert_eq!(ins.recommended_action, RecommendedAction::InspectLogs);
    }

    #[test]
    fn keeps_executed_always_downstream_independent_failure_actionable() {
        let nodes = vec![
            DagNodeInput {
                key: "setup".into(),
                name: "Shared Setup".into(),
                needs: vec![],
                matrix: false,
            },
            DagNodeInput {
                key: "audit".into(),
                name: "Audit Check".into(),
                needs: vec!["setup".into()],
                matrix: false,
            },
            DagNodeInput {
                key: "downstream_artifact".into(),
                name: "Package".into(),
                needs: vec!["setup".into()],
                matrix: false,
            },
        ];
        let jobs = vec![
            DagJobInput {
                id: "1".into(),
                node_key: "setup".into(),
                name: "Shared Setup".into(),
                status: "completed".into(),
                conclusion: Some("failure".into()),
                failed_step: Some("Install toolchain".into()),
                error_excerpt: Some("curl 503 service unavailable".into()),
                started_at_ms: Some(1000),
                completed_at_ms: Some(2000),
                matrix_axes: vec![],
            },
            // Ran under `if: always()` and failed on its own unrelated assertion.
            DagJobInput {
                id: "2".into(),
                node_key: "audit".into(),
                name: "Audit Check".into(),
                status: "completed".into(),
                conclusion: Some("failure".into()),
                failed_step: Some("Verify license headers".into()),
                error_excerpt: Some("AssertionError: missing SPDX header in billing.rs:14".into()),
                started_at_ms: Some(2100),
                completed_at_ms: Some(3000),
                matrix_axes: vec![],
            },
            // Downstream failure whose evidence directly ties to missing upstream artifact.
            DagJobInput {
                id: "3".into(),
                node_key: "downstream_artifact".into(),
                name: "Package".into(),
                status: "completed".into(),
                conclusion: Some("failure".into()),
                failed_step: Some("Download build".into()),
                error_excerpt: Some("Error: missing artifact from upstream setup".into()),
                started_at_ms: Some(2100),
                completed_at_ms: Some(2400),
                matrix_axes: vec![],
            },
        ];

        let iso = isolate_dag_failures(&nodes, &jobs);
        assert_eq!(iso.primary_origin.as_ref().unwrap().node_key, "setup");
        assert_eq!(iso.actionable_count, 2);
        assert_eq!(iso.independent_failures.len(), 1);
        assert_eq!(iso.independent_failures[0].node_key, "audit");
        assert_eq!(iso.independent_failures[0].role, FailureRole::Independent);
        assert_eq!(iso.cascade_failed_count, 1);
        assert!(iso
            .cascades
            .iter()
            .any(|c| c.node_key == "downstream_artifact" && c.role == FailureRole::CascadeFailed));
        assert!(!iso.cascades.iter().any(|c| c.node_key == "audit"));
    }

    #[test]
    fn missing_stage_ticks_do_not_assign_whole_build_failure_to_unrun_stage() {
        let stages = vec![
            crate::builds::Stage {
                id: "1".into(),
                name: "Compile".into(),
                status: "success".into(),
                start_ms: 1000,
                duration_ms: 1000,
                children: vec![],
            },
            crate::builds::Stage {
                id: "2".into(),
                name: "Test".into(),
                status: "failed".into(),
                start_ms: 2000,
                duration_ms: 3000,
                children: vec![],
            },
        ];
        let iso = isolate_jenkins_stages(&stages, None);
        // Prior build failed in Compile (Test never ran) and another build has no stage ticks at all.
        let recent = vec![
            BuildFacts {
                controller_id: "jk-1".into(),
                job: "team/app".into(),
                number: 41,
                result: Some("FAILURE".into()),
                building: false,
                timestamp: 1_700_000_000_000,
                duration_ms: 1500,
                display_name: "#41".into(),
                description: None,
                version: None,
                started_by: None,
                commit: Some("deadbeef".into()),
                branch: Some("main".into()),
                parameters: vec![],
                stages: Some(vec![crate::facts::StageTick {
                    name: "Compile".into(),
                    status: "failed".into(),
                    duration_ms: 1500,
                }]),
            },
            BuildFacts {
                controller_id: "jk-1".into(),
                job: "team/app".into(),
                number: 40,
                result: Some("FAILURE".into()),
                building: false,
                timestamp: 1_699_999_000_000,
                duration_ms: 1200,
                display_name: "#40".into(),
                description: None,
                version: None,
                started_by: None,
                commit: Some("deadbeef".into()),
                branch: Some("main".into()),
                parameters: vec![],
                stages: None,
            },
        ];
        let adv = compare_jenkins_failures_against_history(
            42,
            Some("deadbeef"),
            Some("main"),
            &iso,
            &recent,
        );
        assert_eq!(
            adv.overall_classification,
            FailureClassification::InsufficientHistory
        );
        assert_eq!(adv.comparisons[0].compared_runs, 0);
        assert_eq!(adv.comparisons[0].same_failure_count, 0);
    }

    #[test]
    fn jenkins_flaky_samples_collect_case_outcomes_across_two_runner_images_on_same_branch() {
        let report_pass = serde_json::json!({
            "suites": [{
                "cases": [
                    { "className": "e2e.CartSpec", "name": "checkout_discount", "status": "PASSED" },
                    { "className": "e2e.AuthSpec", "name": "refresh_token", "status": "PASSED" }
                ]
            }]
        });
        let report_fail = serde_json::json!({
            "suites": [{
                "cases": [
                    { "className": "e2e.CartSpec", "name": "checkout_discount", "status": "FAILED" },
                    { "className": "e2e.AuthSpec", "name": "refresh_token", "status": "PASSED" }
                ]
            }]
        });

        // Two distinct runner images on the same branch (`main`) produce distinct runner_image labels.
        let s1 = collect_jenkins_flaky_case_samples(
            41,
            "abc1234",
            Some("linux-agent-1"),
            &[("RUNNER_IMAGE".into(), "ubuntu-22.04".into())],
            &report_pass,
        );
        let s2 = collect_jenkins_flaky_case_samples(
            42,
            "abc1234",
            Some("linux-agent-2"),
            &[("RUNNER_IMAGE".into(), "ubuntu-24.04".into())],
            &report_fail,
        );
        // Unavailable image metadata is explicitly labeled unavailable (never the branch name).
        let s3 = collect_jenkins_flaky_case_samples(43, "abc1234", None, &[], &report_fail);

        assert_eq!(s1[0].case_name, "e2e.CartSpec::checkout_discount");
        assert_eq!(s1[0].runner_image, "ubuntu-22.04");
        assert!(s1[0].image_available);
        assert!(s1[0].passed);

        assert_eq!(s2[0].case_name, "e2e.CartSpec::checkout_discount");
        assert_eq!(s2[0].runner_image, "ubuntu-24.04");
        assert!(s2[0].image_available);
        assert!(!s2[0].passed);
        assert_eq!(s2[1].case_name, "e2e.AuthSpec::refresh_token");
        assert!(s2[1].passed);

        assert_eq!(s3[0].runner_image, RUNNER_IMAGE_UNAVAILABLE);
        assert!(!s3[0].image_available);
    }
}
