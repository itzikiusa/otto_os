//! GitHub Actions causal failure isolation (OT-25.01), equivalent-run failure
//! history comparison / rerun advisory (OT-25.02), and unified artifact
//! provenance (OT-25.03).
//!
//! Routes (both strictly read-only, `ci:View`):
//! - `GET /gha/connections/{id}/run/analysis?repo=&run_id=&attempt=`
//! - `GET /gha/connections/{id}/run/provenance?repo=&run_id=&attempt=`

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::{Extension, Json};
use futures_util::future::join_all;
use otto_core::auth::AuthUser;
use otto_core::{Error, Id};
use otto_jenkins::analysis::{
    build_run_rerun_advisory, classify_failure_against_history, isolate_dag_failures,
    normalize_failure_signature, parse_matrix_axes, ActionableFailureGroup, DagJobInput,
    DagNodeInput, FailureIsolation, FailureTargetInput, HistorySampleInput, RunRerunAdvisory,
};
use otto_jenkins::http::ApiResult;
use otto_jenkins::p5_insights::AttemptRevisionBinding;
use otto_jenkins::provenance::{
    infer_stage_role, normalize_digest, sanitize_input, ArtifactProvenance, ProvenanceInput,
    ProvenanceProvider, ProvenanceTestSummary,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::http::{collection, file_at_commit, jobs_of, open_repo, resolve_run_attempt, runs_path};
use crate::p5_workflow::{
    self, InheritedWorkflowInputsReport, MatrixSpec, PipelineDefinitionDiff, PrBlockingCheckEntry,
    PrBlockingChecksWatch, SkippedJobExplanation,
};
use crate::runs::{self, Graph, Job, Run, RunSummary};
use crate::GhaCtx;

/// Max recent completed runs sampled per analysis request to stay friendly to
/// GitHub's REST rate limit.
const MAX_HISTORY_RUNS: usize = 8;

#[derive(Debug, Default, Deserialize)]
pub struct AnalysisQ {
    pub repo: Option<String>,
    pub run_id: Option<i64>,
    pub attempt: Option<i64>,
    #[serde(default)]
    pub include_insights: Option<bool>,
}

/// First failed step of a GitHub Actions job, if any.
pub fn first_failed_step(job: &Job) -> Option<String> {
    job.steps
        .iter()
        .find(|st| {
            matches!(
                st.conclusion.as_deref(),
                Some("failure" | "timed_out" | "startup_failure")
            )
        })
        .map(|st| st.name.clone())
}

/// Run causal failure isolation (OT-25.01) across a GitHub Actions workflow
/// `needs` graph and its jobs / matrix variants.
pub fn isolate_gha_run(graph: &Graph, jobs: &[Job]) -> FailureIsolation {
    let nodes: Vec<DagNodeInput> = graph
        .nodes
        .iter()
        .map(|n| DagNodeInput {
            key: n.key.clone(),
            name: n.name.clone(),
            needs: n.needs.clone(),
            matrix: n.matrix,
        })
        .collect();

    let node_names: std::collections::HashMap<&str, &str> = graph
        .nodes
        .iter()
        .map(|n| (n.key.as_str(), n.name.as_str()))
        .collect();

    let dag_jobs: Vec<DagJobInput> = jobs
        .iter()
        .map(|j| {
            let node_key = j.node.clone().unwrap_or_else(|| j.id.to_string());
            let node_name = node_names
                .get(node_key.as_str())
                .copied()
                .unwrap_or(j.name.as_str());
            let failed_step = first_failed_step(j);
            let matrix_axes = parse_matrix_axes(node_name, &j.name, &[]);
            DagJobInput {
                id: j.id.to_string(),
                node_key,
                name: j.name.clone(),
                status: j.status.clone(),
                conclusion: j.conclusion.clone(),
                failed_step,
                error_excerpt: None,
                started_at_ms: runs::ms(j.started_at.as_deref()),
                completed_at_ms: runs::ms(j.completed_at.as_deref()),
                matrix_axes,
            }
        })
        .collect();

    isolate_dag_failures(&nodes, &dag_jobs)
}

/// Compare each isolated actionable failure in a GitHub Actions run against
/// recent equivalent runs (same workflow, same branch/commit, same job/matrix
/// variant), keeping histories strictly separate per failure (OT-25.02).
pub fn compare_gha_failures_against_history(
    current: &Run,
    isolation: &FailureIsolation,
    historical_runs: &[(RunSummary, Vec<Job>)],
) -> RunRerunAdvisory {
    let mut actionable: Vec<&ActionableFailureGroup> = Vec::new();
    actionable.extend(isolation.origins.iter());
    actionable.extend(isolation.independent_failures.iter());
    if actionable.is_empty() {
        return build_run_rerun_advisory(Vec::new());
    }

    let comparisons = actionable
        .into_iter()
        .map(|group| {
            let target = FailureTargetInput {
                target_key: group.group_id.clone(),
                target_name: group.representative_job_name.clone(),
                variant_key: group.representative_job_name.clone(),
                signature: group.signature.clone(),
                failed_step: group.failed_step.clone(),
                current_commit_sha: Some(current.summary.head_sha.clone()),
                current_branch: current.summary.head_branch.clone(),
            };

            let samples: Vec<HistorySampleInput> = historical_runs
                .iter()
                .filter(|(r, _)| {
                    r.id != current.summary.id || r.run_attempt < current.summary.run_attempt
                })
                .filter_map(|(r, jobs)| {
                    let matched_job = find_equivalent_job(jobs, group)?;
                    let failed_step = first_failed_step(matched_job);
                    let sig = matches!(
                        matched_job.conclusion.as_deref(),
                        Some("failure" | "timed_out" | "startup_failure")
                    )
                    .then(|| {
                        normalize_failure_signature(
                            failed_step.as_deref().or(Some(group.node_name.as_str())),
                            None,
                        )
                    });
                    Some(HistorySampleInput {
                        run_id: format!("{}:{}", r.id, r.run_attempt),
                        run_number: r.run_number.max(0) as u64,
                        commit_sha: Some(r.head_sha.clone()),
                        branch: r.head_branch.clone(),
                        timestamp: Some(r.updated_at.clone()),
                        conclusion: matched_job.conclusion.clone(),
                        failure_signature: sig,
                    })
                })
                .collect();

            classify_failure_against_history(&target, &samples)
        })
        .collect();

    build_run_rerun_advisory(comparisons)
}

fn normalized_axis_set(node_name: &str, job_name: &str) -> BTreeSet<String> {
    parse_matrix_axes(node_name, job_name, &[])
        .into_iter()
        .map(|a| a.to_ascii_lowercase())
        .collect()
}

fn find_equivalent_job<'a>(jobs: &'a [Job], group: &ActionableFailureGroup) -> Option<&'a Job> {
    // 1. Exact representative job name match (e.g. exact matrix variant `Test (macOS)`).
    if let Some(j) = jobs
        .iter()
        .find(|j| j.name == group.representative_job_name)
    {
        return Some(j);
    }
    // 2. Exact match on any variant name belonging to this failure group.
    if let Some(j) = jobs
        .iter()
        .find(|j| group.variants.iter().any(|v| v.job_name == j.name))
    {
        return Some(j);
    }
    // 3. Matrix-equivalent variant match: same workflow node AND identical unordered
    //    matrix axes (e.g. `Test (ubuntu, 20)` == `Test (20, ubuntu)`), NEVER matching
    //    a different OS/variant like `Test (Linux)` for `Test (macOS)` (OT-25.02).
    let target_axes = normalized_axis_set(&group.node_name, &group.representative_job_name);
    if !target_axes.is_empty() {
        return jobs.iter().find(|j| {
            let same_node = j
                .node
                .as_deref()
                .is_some_and(|k| k == group.node_key || k == group.node_name)
                || j.name.starts_with(&format!("{} (", group.node_name))
                || j.name.starts_with(&format!("{} / ", group.node_name));
            same_node && normalized_axis_set(&group.node_name, &j.name) == target_axes
        });
    }
    // 4. Non-matrix job: exact job name == node name only (never match matrix children).
    jobs.iter().find(|j| j.name == group.node_name)
}

fn verified_gha_artifact_attempt(run: &Run, jobs: &[Job], artifact: &Value) -> Option<u64> {
    if let Some(att) = artifact
        .pointer("/workflow_run/run_attempt")
        .or_else(|| artifact.get("run_attempt"))
        .and_then(Value::as_u64)
        .filter(|&a| a >= 1)
    {
        return Some(att);
    }
    if run.attempts <= 1 {
        return Some(1);
    }
    // Multi-attempt run where GitHub's run-level artifacts endpoint omitted `run_attempt`:
    // only attribute to the selected attempt when `created_at` falls inside this attempt's
    // verified execution window.
    let created = artifact
        .get("created_at")
        .and_then(Value::as_str)
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())?;
    let start = run
        .summary
        .run_started_at
        .as_deref()
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .or_else(|| {
            jobs.iter()
                .filter_map(|j| j.started_at.as_deref())
                .filter_map(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .min()
        })?;
    if created < start {
        return None;
    }
    let end = jobs
        .iter()
        .filter_map(|j| j.completed_at.as_deref())
        .filter_map(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .max()
        .or_else(|| {
            (run.summary.status == "completed")
                .then(|| chrono::DateTime::parse_from_rfc3339(&run.summary.updated_at).ok())
                .flatten()
        });
    if let Some(end_ts) = end {
        if created > end_ts + chrono::Duration::seconds(120) {
            return None;
        }
    }
    Some(run.summary.run_attempt.max(1) as u64)
}

/// Extract unified [`ArtifactProvenance`] records for every artifact of a
/// GitHub Actions run (OT-25.03).
pub fn provenance_from_gha_run(
    connection_id: &str,
    run: &Run,
    jobs: &[Job],
    artifacts: &[Value],
    workflow_inputs: &[(String, String)],
) -> Vec<ArtifactProvenance> {
    let build_inputs: Vec<ProvenanceInput> = workflow_inputs
        .iter()
        .map(|(k, v)| sanitize_input(k, Some(v), false))
        .collect();

    let test_results = summarize_gha_tests(jobs);
    let stage_role = infer_stage_role(&run.summary.name);
    let repo_url = format!("https://github.com/{}", run.summary.repo);

    artifacts
        .iter()
        .filter_map(|a| {
            let name = a.get("name").and_then(Value::as_str)?.trim().to_string();
            if name.is_empty() {
                return None;
            }
            let artifact_id = a
                .get("id")
                .and_then(Value::as_i64)
                .map(|id| id.to_string())
                .or_else(|| {
                    a.get("id")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                });
            let raw_digest = a.get("digest").and_then(Value::as_str);
            let digest = raw_digest.and_then(normalize_digest);
            let size_bytes = a.get("size_in_bytes").and_then(Value::as_u64);
            let created_at = a
                .get("created_at")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| Some(run.summary.updated_at.clone()));
            let run_attempt = verified_gha_artifact_attempt(run, jobs, a);

            Some(ArtifactProvenance {
                artifact_id,
                artifact_name: name,
                artifact_path: None,
                digest_verified: digest.is_some(),
                digest,
                size_bytes,
                provider: ProvenanceProvider::GithubActions,
                pipeline_id: connection_id.to_string(),
                repo_or_job: run.summary.repo.clone(),
                workflow_or_pipeline: run.summary.name.clone(),
                run_id: run.summary.id.to_string(),
                run_number: run.summary.run_number.max(0) as u64,
                run_attempt,
                source_commit_sha: Some(run.summary.head_sha.clone()),
                source_branch: run.summary.head_branch.clone(),
                source_repo_url: Some(repo_url.clone()),
                build_inputs: build_inputs.clone(),
                test_results: test_results.clone(),
                produced_at: created_at,
                stage_role,
                html_url: Some(run.summary.html_url.clone()),
            })
        })
        .collect()
}

fn summarize_gha_tests(jobs: &[Job]) -> Option<ProvenanceTestSummary> {
    // Prefer jobs whose name indicates test execution; otherwise fall back to all completed jobs.
    let test_jobs: Vec<&Job> = jobs
        .iter()
        .filter(|j| {
            let low = j.name.to_ascii_lowercase();
            low.contains("test")
                || low.contains("spec")
                || low.contains("check")
                || low.contains("e2e")
                || low.contains("lint")
        })
        .collect();
    let pool = if !test_jobs.is_empty() {
        test_jobs
    } else {
        jobs.iter().collect()
    };
    if pool.is_empty() {
        return None;
    }
    let mut passed = 0u64;
    let mut failed = 0u64;
    let mut skipped = 0u64;
    for j in pool {
        match j.conclusion.as_deref() {
            Some("success") => passed += 1,
            Some("failure" | "timed_out" | "startup_failure") => failed += 1,
            Some("skipped" | "neutral" | "cancelled") => skipped += 1,
            _ => {}
        }
    }
    let total = passed + failed + skipped;
    let status = if failed > 0 {
        "failed"
    } else if total == 0 {
        "missing"
    } else {
        "passed"
    };
    Some(ProvenanceTestSummary {
        passed,
        failed,
        skipped,
        total,
        status: status.into(),
        source: "gha_jobs".into(),
    })
}

// ---------------------------------------------------------------------------
// HTTP Handlers
// ---------------------------------------------------------------------------

pub const RUNNER_IMAGE_UNAVAILABLE: &str = "runner image unavailable";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GhaFlakySample {
    pub case_name: String,
    pub runner_image: String,
    pub image_available: bool,
    pub passed: bool,
    pub revision: String,
    pub attempt: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GhaTestCaseCounts {
    pub passed: u64,
    pub failed: u64,
    pub skipped: u64,
    pub source: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct GhaComparableRunInputs {
    pub run_id: i64,
    pub run_number: i64,
    pub event: String,
    pub revision: String,
    pub attempt: i64,
    pub inputs: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GhaTestBaseline {
    pub run_id: i64,
    pub run_number: i64,
    pub revision: String,
    pub attempt: i64,
    pub duration_ms: i64,
    pub passed: u64,
    pub failed: u64,
    pub skipped: u64,
    pub source: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct GhaWorkflowInsights {
    pub skipped_jobs: Vec<SkippedJobExplanation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pipeline_diff: Option<PipelineDefinitionDiff>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inherited_inputs: Option<InheritedWorkflowInputsReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_matrix: Option<MatrixSpec>,
    pub job_environments: BTreeMap<String, String>,
    pub flaky_samples: Vec<GhaFlakySample>,
    pub workflow_inputs: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comparable_run: Option<GhaComparableRunInputs>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_test_counts: Option<GhaTestCaseCounts>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test_baseline: Option<GhaTestBaseline>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pr_watch: Option<PrBlockingChecksWatch>,
    pub pr_required_checks_verified: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pr_watch_status: Option<String>,
}

fn is_generic_runner_routing_tag(label: &str) -> bool {
    matches!(
        label.trim().to_ascii_lowercase().as_str(),
        "" | "self-hosted"
            | "x64"
            | "x86"
            | "x86_64"
            | "arm"
            | "arm64"
            | "aarch64"
            | "linux"
            | "macos"
            | "windows"
            | "large"
            | "medium"
            | "small"
            | "gpu"
            | "default"
    )
}

/// Extract container image hints (`jobs.<key>.container` string or `.image`) from workflow YAML.
fn extract_workflow_container_images(workflow_yaml: &str) -> BTreeMap<String, String> {
    let parsed: serde_yaml::Value =
        serde_yaml::from_str(workflow_yaml).unwrap_or(serde_yaml::Value::Null);
    let mut out = BTreeMap::new();
    let Some(jobs) = parsed.get("jobs").and_then(serde_yaml::Value::as_mapping) else {
        return out;
    };
    for (k, v) in jobs {
        let Some(key) = k.as_str() else { continue };
        let img = match v.get("container") {
            Some(serde_yaml::Value::String(s)) => Some(s.trim().to_string()),
            Some(serde_yaml::Value::Mapping(m)) => m
                .get(serde_yaml::Value::String("image".into()))
                .and_then(serde_yaml::Value::as_str)
                .map(|s| s.trim().to_string()),
            _ => None,
        };
        if let Some(img) = img.filter(|s| !s.is_empty()) {
            out.insert(key.to_string(), img);
        }
    }
    out
}

/// Resolve the actual runner/container image for a GitHub Actions job (OT-25.08).
/// Prefers explicit container image from workflow YAML, then specific OS/image labels
/// (ignoring generic routing tags like `self-hosted` or `x64`), and explicitly marks
/// unavailable image data instead of guessing.
pub fn extract_gha_runner_image(
    job: &Job,
    container_images: &BTreeMap<String, String>,
) -> (String, bool) {
    if let Some(node) = job.node.as_deref() {
        if let Some(img) = container_images.get(node) {
            return (img.clone(), true);
        }
    }
    for label in &job.labels {
        let trimmed = label.trim();
        if !trimmed.is_empty() && !is_generic_runner_routing_tag(trimmed) {
            return (trimmed.to_string(), true);
        }
    }
    (RUNNER_IMAGE_UNAVAILABLE.to_string(), false)
}

/// Collect case-level flaky samples for GitHub Actions runs using real check-run
/// failure annotations/cases and verified runner images (OT-25.08).
/// Never collapses distinct test failures inside the same job into one flaky job outcome.
pub fn collect_gha_flaky_case_samples(
    run_entries: &[(String, i64, &[Job])],
    failed_cases_by_job_id: &BTreeMap<i64, Vec<String>>,
    workflow_yaml: Option<&str>,
) -> Vec<GhaFlakySample> {
    let container_images = workflow_yaml
        .map(extract_workflow_container_images)
        .unwrap_or_default();

    // Index all distinct test case names observed across attempts for each job name.
    let mut known_cases_by_job_name: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (_, _, jobs) in run_entries {
        for j in *jobs {
            if let Some(cases) = failed_cases_by_job_id.get(&j.id) {
                let entry = known_cases_by_job_name.entry(j.name.clone()).or_default();
                for c in cases {
                    let trimmed = c.trim();
                    if !trimmed.is_empty() {
                        entry.insert(trimmed.to_string());
                    }
                }
            }
        }
    }

    let mut samples = Vec::new();
    for (rev, att, jobs) in run_entries {
        for j in *jobs {
            let conclusion = j.conclusion.as_deref();
            let is_pass = conclusion == Some("success");
            let is_fail = matches!(
                conclusion,
                Some("failure" | "timed_out" | "startup_failure")
            );
            if !is_pass && !is_fail {
                continue;
            }
            let (runner_image, image_available) = extract_gha_runner_image(j, &container_images);
            let known_cases = known_cases_by_job_name.get(&j.name);
            let job_failed_cases: BTreeSet<&str> = failed_cases_by_job_id
                .get(&j.id)
                .map(|v| {
                    v.iter()
                        .map(|s| s.trim())
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default();

            if let Some(cases) = known_cases.filter(|c| !c.is_empty()) {
                for case_name in cases {
                    let passed = if is_pass {
                        true
                    } else {
                        !job_failed_cases.contains(case_name.as_str())
                    };
                    samples.push(GhaFlakySample {
                        case_name: case_name.clone(),
                        runner_image: runner_image.clone(),
                        image_available,
                        passed,
                        revision: rev.clone(),
                        attempt: (*att).max(1) as u64,
                    });
                }
            }
        }
    }
    samples
}

fn extract_failed_case_names_from_annotations(annotations: &[Value]) -> Vec<String> {
    let mut out = Vec::new();
    for a in annotations {
        let level = a
            .get("annotation_level")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if !level.eq_ignore_ascii_case("failure") {
            continue;
        }
        let title = a
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let path = a
            .get("path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != ".github");
        let line = a.get("start_line").and_then(Value::as_u64).unwrap_or(0);
        let msg = a
            .get("message")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        // Ignore generic GitHub runner exit-code annotations (not test-case names).
        if msg.starts_with("Process completed with exit code") && title.is_none() {
            continue;
        }
        let case_name = match (title, path) {
            (Some(t), _) if !t.eq_ignore_ascii_case("Process completed with exit code") => {
                t.to_string()
            }
            (None, Some(p)) if line > 0 => format!("{p}:{line}"),
            (None, Some(p)) => p.to_string(),
            _ => continue,
        };
        if !out.contains(&case_name) {
            out.push(case_name);
        }
    }
    out
}

/// Select the newest equivalent successful run strictly preceding `current` (OT-25.11).
/// Never selects a future green run (e.g. run 42 when inspecting run 41).
pub fn select_preceding_green_run<'a>(
    current: &RunSummary,
    history: &'a [(RunSummary, Vec<Job>)],
) -> Option<&'a (RunSummary, Vec<Job>)> {
    history
        .iter()
        .filter(|(r, _)| {
            if r.id == current.id || r.conclusion.as_deref() != Some("success") {
                return false;
            }
            if r.workflow_id != current.workflow_id {
                return false;
            }
            if current.head_branch.is_some() && r.head_branch != current.head_branch {
                return false;
            }
            if current.run_number > 0 && r.run_number > 0 {
                r.run_number < current.run_number
            } else {
                r.created_at < current.created_at
            }
        })
        .max_by(|(a, _), (b, _)| {
            a.run_number
                .cmp(&b.run_number)
                .then_with(|| a.created_at.cmp(&b.created_at))
                .then_with(|| a.id.cmp(&b.id))
        })
}

/// Parse actual test-case counts (`passed`, `failed`, `skipped`) from a test reporter's
/// check-run title/summary text (OT-25.21). Returns `None` if no real case counts are present.
pub fn parse_test_case_counts_from_text(text: &str) -> Option<(u64, u64, u64)> {
    let mut passed: Option<u64> = None;
    let mut failed: Option<u64> = None;
    let mut skipped: Option<u64> = None;

    let tokens: Vec<&str> = text
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|s| !s.is_empty())
        .collect();

    for i in 0..tokens.len() {
        if let Ok(n) = tokens[i].parse::<u64>() {
            // Pattern: "<N> passed" / "<N> failed" / "<N> skipped"
            if let Some(next) = tokens.get(i + 1) {
                match next.to_ascii_lowercase().as_str() {
                    "passed" | "passing" | "succeeded" | "ok" => {
                        passed = Some(passed.unwrap_or(0) + n);
                        continue;
                    }
                    "failed" | "failing" | "failures" | "errors" => {
                        failed = Some(failed.unwrap_or(0) + n);
                        continue;
                    }
                    "skipped" | "ignored" | "pending" => {
                        skipped = Some(skipped.unwrap_or(0) + n);
                        continue;
                    }
                    _ => {}
                }
            }
            // Pattern: "passed: <N>" / "failed: <N>" / "skipped: <N>"
            if i > 0 {
                match tokens[i - 1].to_ascii_lowercase().as_str() {
                    "passed" | "passing" => passed = Some(passed.unwrap_or(0) + n),
                    "failed" | "failing" | "failures" => failed = Some(failed.unwrap_or(0) + n),
                    "skipped" | "ignored" => skipped = Some(skipped.unwrap_or(0) + n),
                    _ => {}
                }
            }
        }
    }

    if passed.is_none() && failed.is_none() && skipped.is_none() {
        return None;
    }
    let p = passed.unwrap_or(0);
    let f = failed.unwrap_or(0);
    let s = skipped.unwrap_or(0);
    if p + f + s == 0 {
        return None;
    }
    Some((p, f, s))
}

/// Extract actual test-case counts for a specific run's jobs from GitHub check-run
/// outputs (OT-25.21). Never falls back to counting jobs as tests.
pub fn extract_gha_test_case_counts(
    jobs: &[Job],
    check_runs: &[Value],
) -> Option<GhaTestCaseCounts> {
    let job_ids: BTreeSet<i64> = jobs.iter().map(|j| j.id).collect();
    let job_names: BTreeSet<String> = jobs.iter().map(|j| j.name.to_ascii_lowercase()).collect();
    let mut passed = 0u64;
    let mut failed = 0u64;
    let mut skipped = 0u64;
    let mut found = false;

    for cr in check_runs {
        let cr_id = cr.get("id").and_then(Value::as_i64);
        let cr_name = cr
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_ascii_lowercase();
        let belongs = cr_id.is_some_and(|id| job_ids.contains(&id))
            || job_names.contains(&cr_name)
            || cr_name.contains("test")
            || cr_name.contains("junit");
        if !belongs {
            continue;
        }
        let title = cr
            .pointer("/output/title")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let summary = cr
            .pointer("/output/summary")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let combined = format!("{title}\n{summary}");
        if let Some((p, f, s)) = parse_test_case_counts_from_text(&combined) {
            passed += p;
            failed += f;
            skipped += s;
            found = true;
        }
    }

    found.then(|| GhaTestCaseCounts {
        passed,
        failed,
        skipped,
        source: "check_run_report".into(),
    })
}

#[derive(Debug, Serialize)]
pub struct GhaRunAnalysisResp {
    pub repo: String,
    pub run_id: i64,
    pub run_number: i64,
    pub run_attempt: i64,
    pub failure_isolation: FailureIsolation,
    pub rerun_advisory: RunRerunAdvisory,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub insights: Option<GhaWorkflowInsights>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate: Option<crate::client::Rate>,
}

#[derive(Debug, Serialize)]
pub struct GhaRunProvenanceResp {
    pub repo: String,
    pub run_id: i64,
    pub run_number: i64,
    pub artifacts: Vec<ArtifactProvenance>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate: Option<crate::client::Rate>,
}

/// Resolve a reusable workflow `uses:` reference at its pinned ref (`./path` at
/// current `head_sha`, or `owner/repo/path@ref`).
async fn fetch_reusable_workflow(
    gh: &crate::client::Gh,
    conn_id: &Id,
    current_repo: &str,
    head_sha: &str,
    uses: &str,
) -> Option<(String, String)> {
    let trimmed = uses.trim();
    if let Some(rel) = trimmed.strip_prefix("./") {
        let text = file_at_commit(gh, conn_id, current_repo, rel, head_sha)
            .await
            .ok()?;
        return Some((trimmed.to_string(), text));
    }
    let (left, git_ref) = trimmed.split_once('@')?;
    let mut parts = left.splitn(3, '/');
    let owner = parts.next()?;
    let repo_name = parts.next()?;
    let path = parts.next()?;
    let target_repo = format!("{owner}/{repo_name}");
    let text = file_at_commit(gh, conn_id, &target_repo, path, git_ref)
        .await
        .ok()?;
    Some((trimmed.to_string(), text))
}

/// Extract verified GitHub Actions `(workflow_run_id, run_attempt)` for a check run
/// from its `details_url`/`html_url` and the commit's workflow runs list (OT-25.23).
/// Never fabricates `attempt: 1` or treats `check_run.id` as a workflow run ID.
fn parse_actions_run_url(url: &str) -> (Option<i64>, Option<i64>) {
    let Some(after) = url.split("/actions/runs/").nth(1) else {
        return (None, None);
    };
    let mut segs = after.split('/');
    let run_id = segs
        .next()
        .and_then(|s| s.split('?').next())
        .and_then(|s| s.parse::<i64>().ok());
    let mut attempt = None;
    let parts: Vec<&str> = after.split('/').collect();
    for w in parts.windows(2) {
        if w[0] == "attempts" {
            attempt = w[1]
                .split('?')
                .next()
                .and_then(|s| s.parse::<i64>().ok())
                .filter(|&a| a >= 1);
            break;
        }
    }
    (run_id, attempt)
}

/// Fetch real PR head SHA, required status checks from branch protection / rules,
/// and check runs across all workflows at the PR head revision (OT-25.23).
/// Returns `(watch, required_checks_verified, status)` where `status` distinguishes
/// `"ok"`, `"no_required_checks"`, `"checks_unavailable"`, and `"protection_unavailable"`.
pub(crate) async fn build_pr_watch(
    gh: &crate::client::Gh,
    repo: &str,
    pr_number: i64,
) -> (Option<PrBlockingChecksWatch>, bool, String) {
    let Ok(pr_val) = gh
        .get(&format!("repos/{repo}/pulls/{pr_number}"), &[])
        .await
    else {
        return (None, false, "protection_unavailable".into());
    };
    let Some(pr_head_sha) = pr_val
        .pointer("/head/sha")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
    else {
        return (None, false, "protection_unavailable".into());
    };
    let base_ref = pr_val
        .pointer("/base/ref")
        .and_then(Value::as_str)
        .unwrap_or("main");

    // 1. Read required status checks from branch protection (or branch rulesets).
    let mut required_names: Vec<String> = Vec::new();
    let mut required_verified = false;
    if let Ok(prot) = gh
        .get(
            &format!("repos/{repo}/branches/{base_ref}/protection/required_status_checks"),
            &[],
        )
        .await
    {
        required_verified = true;
        if let Some(contexts) = prot.get("contexts").and_then(Value::as_array) {
            for c in contexts.iter().filter_map(Value::as_str) {
                if !c.is_empty() && !required_names.iter().any(|x| x.eq_ignore_ascii_case(c)) {
                    required_names.push(c.to_string());
                }
            }
        }
        if let Some(checks) = prot.get("checks").and_then(Value::as_array) {
            for c in checks
                .iter()
                .filter_map(|v| v.get("context").and_then(Value::as_str))
            {
                if !c.is_empty() && !required_names.iter().any(|x| x.eq_ignore_ascii_case(c)) {
                    required_names.push(c.to_string());
                }
            }
        }
    } else if let Ok(rules) = gh
        .get(&format!("repos/{repo}/rules/branches/{base_ref}"), &[])
        .await
    {
        if let Some(arr) = rules.as_array() {
            required_verified = true;
            for rule in arr {
                if rule.get("type").and_then(Value::as_str) == Some("required_status_checks") {
                    if let Some(checks) = rule
                        .pointer("/parameters/required_status_checks")
                        .and_then(Value::as_array)
                    {
                        for c in checks
                            .iter()
                            .filter_map(|v| v.get("context").and_then(Value::as_str))
                        {
                            if !c.is_empty()
                                && !required_names.iter().any(|x| x.eq_ignore_ascii_case(c))
                            {
                                required_names.push(c.to_string());
                            }
                        }
                    }
                }
            }
        }
    }

    if !required_verified {
        return (None, false, "protection_unavailable".into());
    }
    if required_names.is_empty() {
        return (None, true, "no_required_checks".into());
    }

    // 2. Read all check runs AND workflow runs across all workflows at `pr_head_sha`
    // so workflow `run_id` and `run_attempt` are verified rather than fabricated.
    let cr_path = format!("repos/{repo}/commits/{pr_head_sha}/check-runs");
    let cr_q = [("per_page", "100".to_string())];
    let wf_path = format!("repos/{repo}/actions/runs");
    let wf_q = [
        ("head_sha", pr_head_sha.clone()),
        ("per_page", "100".to_string()),
    ];
    let (cr_res, wf_runs_res) = tokio::join!(gh.get(&cr_path, &cr_q), gh.get(&wf_path, &wf_q));
    let Ok(cr_val) = cr_res else {
        // Required checks WERE found in branch protection, but check-run results are unavailable.
        // Never misreport this as "no required checks configured".
        return (None, false, "checks_unavailable".into());
    };
    let mut run_attempt_by_run_id: BTreeMap<i64, i64> = BTreeMap::new();
    if let Ok(runs_val) = wf_runs_res {
        for r in runs_val
            .get("workflow_runs")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice)
        {
            if let (Some(rid), Some(att)) = (
                r.get("id").and_then(Value::as_i64),
                r.get("run_attempt")
                    .and_then(Value::as_i64)
                    .filter(|&a| a >= 1),
            ) {
                run_attempt_by_run_id.insert(rid, att);
            }
        }
    }

    let req_set: BTreeSet<String> = required_names
        .iter()
        .map(|s| s.to_ascii_lowercase())
        .collect();
    let mut latest_by_name: BTreeMap<String, PrBlockingCheckEntry> = BTreeMap::new();
    let mut ignored_non_blocking = 0usize;
    let mut stale_checks_excluded = 0usize;

    for cr in cr_val
        .get("check_runs")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice)
    {
        let Some(name) = cr.get("name").and_then(Value::as_str) else {
            continue;
        };
        let key = name.to_ascii_lowercase();
        if !req_set.contains(&key) {
            ignored_non_blocking += 1;
            continue;
        }
        let head = cr
            .get("head_sha")
            .and_then(Value::as_str)
            .unwrap_or(&pr_head_sha);
        if head != pr_head_sha {
            stale_checks_excluded += 1;
            continue;
        }
        let check_run_id = cr.get("id").and_then(Value::as_i64);
        let url_hint = cr
            .get("details_url")
            .and_then(Value::as_str)
            .or_else(|| cr.get("html_url").and_then(Value::as_str))
            .unwrap_or_default();
        let (parsed_run_id, parsed_attempt) = parse_actions_run_url(url_hint);
        let explicit_attempt = cr
            .get("run_attempt")
            .and_then(Value::as_i64)
            .filter(|&a| a >= 1);
        let verified_attempt = explicit_attempt
            .or(parsed_attempt)
            .or_else(|| parsed_run_id.and_then(|rid| run_attempt_by_run_id.get(&rid).copied()));

        let entry = PrBlockingCheckEntry {
            check_name: name.to_string(),
            run_id: parsed_run_id,
            check_run_id,
            attempt: verified_attempt,
            revision: head.to_string(),
            status: cr
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("queued")
                .to_string(),
            conclusion: cr
                .get("conclusion")
                .and_then(Value::as_str)
                .map(str::to_string),
            blocking: true,
            stale_revision: false,
        };
        // Keep newest check_run id (or higher verified attempt) for duplicate check names on the same SHA.
        let replace =
            latest_by_name
                .get(&key)
                .is_none_or(|prev| match (entry.attempt, prev.attempt) {
                    (Some(a), Some(b)) if a != b => a > b,
                    _ => entry.check_run_id.unwrap_or(0) >= prev.check_run_id.unwrap_or(0),
                });
        if replace {
            latest_by_name.insert(key, entry);
        }
    }

    let blocking_checks: Vec<PrBlockingCheckEntry> = latest_by_name.into_values().collect();
    let any_failed = blocking_checks.iter().any(|c| {
        matches!(
            c.conclusion.as_deref(),
            Some("failure" | "timed_out" | "startup_failure" | "cancelled")
        )
    });
    let any_pending = blocking_checks
        .iter()
        .any(|c| c.status != "completed" || c.conclusion.is_none());
    let merge_state = if any_failed {
        "blocked"
    } else if any_pending || blocking_checks.len() < req_set.len() {
        "pending"
    } else {
        "ready"
    };

    (
        Some(PrBlockingChecksWatch {
            pr_number,
            pr_head_sha,
            merge_state: merge_state.into(),
            blocking_checks,
            ignored_non_blocking,
            stale_checks_excluded,
        }),
        true,
        "ok".into(),
    )
}

/// `GET /gha/connections/{id}/run/analysis?repo=&run_id=&attempt=&include_insights=` (`ci:View`).
pub async fn analysis_handler(
    State(ctx): State<Arc<dyn GhaCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<AnalysisQ>,
) -> ApiResult<Json<GhaRunAnalysisResp>> {
    let (conn, gh, repo) = open_repo(ctx.as_ref(), &user, &id, q.repo.as_deref()).await?;
    let run_id = q
        .run_id
        .ok_or_else(|| Error::Invalid("run_id is required.".into()))?;

    let latest = gh
        .get(&format!("repos/{repo}/actions/runs/{run_id}"), &[])
        .await?;
    let (attempts, attempt) = resolve_run_attempt(&latest, q.attempt);
    let shown = if attempt == attempts {
        latest.clone()
    } else {
        gh.get(
            &format!("repos/{repo}/actions/runs/{run_id}/attempts/{attempt}"),
            &[],
        )
        .await?
    };
    let run = runs::run(&repo, &shown, attempts);
    let mut jobs = jobs_of(&gh, &repo, run_id, attempt).await?;
    let file = file_at_commit(&gh, &conn.id, &repo, &run.path, &run.summary.head_sha).await;
    let workflow_yaml = file.as_deref().ok();
    let graph = runs::graph(
        file.as_deref().map_err(Clone::clone),
        &mut jobs,
        run.summary.status == "completed",
    );
    let failure_isolation = isolate_gha_run(&graph, &jobs);
    let want_insights = q.include_insights == Some(true);

    // Sample historical runs when there is an actionable failure OR when insights are requested.
    let mut hist_pairs: Vec<(RunSummary, Vec<Job>)> = Vec::new();
    let mut recent_runs_raw: Vec<Value> = Vec::new();
    if failure_isolation.actionable_count > 0 || want_insights {
        // 1. Earlier attempts of this exact run (same commit!).
        if attempt > 1 {
            let prev_attempts = (1..attempt).rev().take(3).map(|a| {
                let gh = gh.clone();
                let repo = repo.clone();
                let summary = RunSummary {
                    run_attempt: a,
                    ..run.summary.clone()
                };
                async move {
                    let jobs = jobs_of(&gh, &repo, run_id, a).await.ok()?;
                    Some((summary, jobs))
                }
            });
            for item in join_all(prev_attempts).await.into_iter().flatten() {
                hist_pairs.push(item);
            }
        }
        // 2. Recent completed runs of the same workflow (preferring same branch).
        let mut query = vec![("per_page", "20".to_string())];
        if let Some(ref br) = run.summary.head_branch {
            query.push(("branch", br.clone()));
        }
        if let Ok(list_val) = gh
            .get(&runs_path(&repo, Some(run.summary.workflow_id)), &query)
            .await
        {
            if let Some(arr) = list_val.get("workflow_runs").and_then(Value::as_array) {
                recent_runs_raw = arr.clone();
            }
            let all_completed: Vec<RunSummary> = runs::run_rows(&repo, &list_val)
                .into_iter()
                .filter(|r| r.id != run.summary.id && r.status == "completed")
                .collect();
            // Prefer runs strictly preceding the selected build so historical baseline
            // lookup never loses earlier green runs to newer runs (OT-25.11).
            let (mut preceding, newer): (Vec<RunSummary>, Vec<RunSummary>) =
                all_completed.into_iter().partition(|r| {
                    if run.summary.run_number > 0 && r.run_number > 0 {
                        r.run_number < run.summary.run_number
                    } else {
                        r.created_at < run.summary.created_at
                    }
                });
            preceding.extend(newer);
            let candidates: Vec<RunSummary> =
                preceding.into_iter().take(MAX_HISTORY_RUNS).collect();
            let reads = candidates.into_iter().map(|r| {
                let gh = gh.clone();
                let repo = repo.clone();
                async move {
                    let jobs = jobs_of(&gh, &repo, r.id, r.run_attempt).await.ok()?;
                    Some((r, jobs))
                }
            });
            for item in join_all(reads).await.into_iter().flatten() {
                hist_pairs.push(item);
            }
        }
    }

    let rerun_advisory = if failure_isolation.actionable_count > 0 {
        compare_gha_failures_against_history(&run, &failure_isolation, &hist_pairs)
    } else {
        build_run_rerun_advisory(Vec::new())
    };

    let insights = if want_insights {
        let binding = AttemptRevisionBinding {
            build_id: run.summary.id.to_string(),
            revision: run.summary.head_sha.clone(),
            attempt: attempt.max(1) as u64,
        };

        // OT-25.10: Conditional skipped jobs from real workflow YAML + changed paths.
        let changed_paths: Vec<String> = if jobs
            .iter()
            .any(|j| j.conclusion.as_deref() == Some("skipped"))
        {
            gh.get(
                &format!("repos/{repo}/commits/{}", run.summary.head_sha),
                &[],
            )
            .await
            .ok()
            .and_then(|v| {
                v.get("files").and_then(Value::as_array).map(|fs| {
                    fs.iter()
                        .filter_map(|f| f.get("filename").and_then(Value::as_str))
                        .map(str::to_string)
                        .collect()
                })
            })
            .unwrap_or_default()
        } else {
            Vec::new()
        };
        let skipped_jobs = workflow_yaml
            .map(|yaml| {
                p5_workflow::explain_conditional_skipped_jobs_with_paths(
                    binding.clone(),
                    yaml,
                    &run.summary.event,
                    run.summary.head_branch.as_deref(),
                    &changed_paths,
                    &jobs,
                )
            })
            .unwrap_or_default();

        // OT-25.15 & OT-25.14: Job environments & workflow matrix spec.
        let job_environments = workflow_yaml
            .map(p5_workflow::extract_job_environments)
            .unwrap_or_default();
        let current_matrix = workflow_yaml.and_then(p5_workflow::extract_workflow_matrix);

        // OT-25.13: Inherited workflow inputs from reusable workflow definitions.
        let inherited_inputs = if let Some(yaml) = workflow_yaml {
            let refs = p5_workflow::extract_reusable_workflow_refs(yaml);
            if refs.is_empty() {
                None
            } else {
                let fetched = join_all(refs.iter().map(|r| {
                    fetch_reusable_workflow(&gh, &conn.id, &repo, &run.summary.head_sha, r)
                }))
                .await;
                let reusable_files: BTreeMap<String, String> =
                    fetched.into_iter().flatten().collect();
                let report = p5_workflow::resolve_inherited_reusable_inputs(
                    binding.clone(),
                    yaml,
                    &reusable_files,
                );
                (!report.inputs.is_empty() || report.secrets_inherited).then_some(report)
            }
        } else {
            None
        };

        // OT-25.11 & OT-25.21: Newest equivalent green run strictly PRECEDING the selected build.
        let last_green = select_preceding_green_run(&run.summary, &hist_pairs);
        let pipeline_diff =
            if let (Some(cur_yaml), Some((green_run, _))) = (workflow_yaml, last_green) {
                if let Ok(green_yaml) =
                    file_at_commit(&gh, &conn.id, &repo, &run.path, &green_run.head_sha).await
                {
                    Some(p5_workflow::diff_pipeline_definitions_since_green(
                        binding.clone(),
                        &green_run.head_sha,
                        &run.path,
                        &green_yaml,
                        cur_yaml,
                    ))
                } else {
                    None
                }
            } else {
                None
            };

        // OT-25.21: Extract actual test-case counts from check-run reports (never job counts!).
        let cur_check_runs: Vec<Value> = gh
            .get(
                &format!("repos/{repo}/commits/{}/check-runs", run.summary.head_sha),
                &[("per_page", "100".to_string())],
            )
            .await
            .ok()
            .and_then(|v| v.get("check_runs").and_then(Value::as_array).cloned())
            .unwrap_or_default();
        let current_test_counts = extract_gha_test_case_counts(&jobs, &cur_check_runs);

        let test_baseline = if let Some((green_run, green_jobs)) = last_green {
            let green_check_runs: Vec<Value> = if green_run.head_sha == run.summary.head_sha {
                cur_check_runs.clone()
            } else {
                gh.get(
                    &format!("repos/{repo}/commits/{}/check-runs", green_run.head_sha),
                    &[("per_page", "100".to_string())],
                )
                .await
                .ok()
                .and_then(|v| v.get("check_runs").and_then(Value::as_array).cloned())
                .unwrap_or_default()
            };
            extract_gha_test_case_counts(green_jobs, &green_check_runs).map(|counts| {
                GhaTestBaseline {
                    run_id: green_run.id,
                    run_number: green_run.run_number,
                    revision: green_run.head_sha.clone(),
                    attempt: green_run.run_attempt,
                    duration_ms: green_run.duration_ms.unwrap_or_default(),
                    passed: counts.passed,
                    failed: counts.failed,
                    skipped: counts.skipped,
                    source: counts.source,
                }
            })
        } else {
            None
        };

        // OT-25.08: Collect actual case-level outcomes (from check-run failure annotations)
        // and verified runner images across current + historical attempts.
        let mut failed_job_ids: Vec<i64> = Vec::new();
        for j in jobs
            .iter()
            .chain(hist_pairs.iter().flat_map(|(_, js)| js.iter()))
        {
            if matches!(
                j.conclusion.as_deref(),
                Some("failure" | "timed_out" | "startup_failure")
            ) && !failed_job_ids.contains(&j.id)
            {
                failed_job_ids.push(j.id);
                if failed_job_ids.len() >= 8 {
                    break;
                }
            }
        }
        let ann_fetches = join_all(failed_job_ids.into_iter().map(|jid| {
            let gh = gh.clone();
            let repo = repo.clone();
            async move {
                let val = gh
                    .get(
                        &format!("repos/{repo}/check-runs/{jid}/annotations"),
                        &[("per_page", "50".to_string())],
                    )
                    .await
                    .ok()?;
                let arr = val.as_array()?;
                let cases = extract_failed_case_names_from_annotations(arr);
                (!cases.is_empty()).then_some((jid, cases))
            }
        }))
        .await;
        let failed_cases_by_job_id: BTreeMap<i64, Vec<String>> =
            ann_fetches.into_iter().flatten().collect();

        let mut sample_runs: Vec<(String, i64, &[Job])> =
            vec![(run.summary.head_sha.clone(), attempt, &jobs)];
        for (r, js) in &hist_pairs {
            sample_runs.push((r.head_sha.clone(), r.run_attempt, js.as_slice()));
        }
        let flaky_samples =
            collect_gha_flaky_case_samples(&sample_runs, &failed_cases_by_job_id, workflow_yaml);

        // OT-25.12: Sanitized workflow inputs for current run & comparable counterpart run.
        let workflow_inputs: BTreeMap<String, String> =
            p5_workflow::extract_workflow_dispatch_inputs(&shown, workflow_yaml)
                .into_iter()
                .collect();
        let want_manual = run.summary.event != "workflow_dispatch";
        let comparable_run = recent_runs_raw
            .iter()
            .find(|rv| {
                let rid = rv.get("id").and_then(Value::as_i64).unwrap_or_default();
                let ev = rv.get("event").and_then(Value::as_str).unwrap_or_default();
                rid != run.summary.id
                    && if want_manual {
                        ev == "workflow_dispatch"
                    } else {
                        ev != "workflow_dispatch"
                    }
            })
            .map(|rv| {
                let rs = runs::run_summary(&repo, rv);
                let inputs = p5_workflow::extract_workflow_dispatch_inputs(rv, workflow_yaml)
                    .into_iter()
                    .collect();
                GhaComparableRunInputs {
                    run_id: rs.id,
                    run_number: rs.run_number,
                    event: rs.event,
                    revision: rs.head_sha,
                    attempt: rs.run_attempt,
                    inputs,
                }
            });

        // OT-25.23: PR-blocking checks watch using real PR head, verified workflow run/attempt,
        // and distinct unavailable vs empty-required-set status.
        let (pr_watch, pr_required_checks_verified, pr_watch_status) =
            if let Some(&pr_num) = run.pull_requests.first() {
                let (w, v, s) = build_pr_watch(&gh, &repo, pr_num).await;
                (w, v, Some(s))
            } else {
                (None, false, None)
            };

        Some(GhaWorkflowInsights {
            skipped_jobs,
            pipeline_diff,
            inherited_inputs,
            current_matrix,
            job_environments,
            flaky_samples,
            workflow_inputs,
            comparable_run,
            current_test_counts,
            test_baseline,
            pr_watch,
            pr_required_checks_verified,
            pr_watch_status,
        })
    } else {
        None
    };

    Ok(Json(GhaRunAnalysisResp {
        repo,
        run_id: run.summary.id,
        run_number: run.summary.run_number,
        run_attempt: attempt,
        failure_isolation,
        rerun_advisory,
        insights,
        rate: gh.rate(),
    }))
}

/// `GET /gha/connections/{id}/run/provenance?repo=&run_id=&attempt=` (`ci:View`).
pub async fn provenance_handler(
    State(ctx): State<Arc<dyn GhaCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<AnalysisQ>,
) -> ApiResult<Json<GhaRunProvenanceResp>> {
    let (conn, gh, repo) = open_repo(ctx.as_ref(), &user, &id, q.repo.as_deref()).await?;
    let run_id = q
        .run_id
        .ok_or_else(|| Error::Invalid("run_id is required.".into()))?;

    let latest = gh
        .get(&format!("repos/{repo}/actions/runs/{run_id}"), &[])
        .await?;
    let (attempts, attempt) = resolve_run_attempt(&latest, q.attempt);
    let shown = if attempt == attempts {
        latest.clone()
    } else {
        gh.get(
            &format!("repos/{repo}/actions/runs/{run_id}/attempts/{attempt}"),
            &[],
        )
        .await?
    };
    let run = runs::run(&repo, &shown, attempts);
    let artifacts_path = format!("repos/{repo}/actions/runs/{run_id}/artifacts");
    let (jobs_res, artifacts_res, wf_file) = tokio::join!(
        jobs_of(&gh, &repo, run_id, attempt),
        collection(&gh, &artifacts_path, "artifacts"),
        file_at_commit(&gh, &conn.id, &repo, &run.path, &run.summary.head_sha),
    );
    let jobs = jobs_res?;
    let raw_artifacts = artifacts_res?;
    let workflow_inputs =
        p5_workflow::extract_workflow_dispatch_inputs(&shown, wf_file.as_deref().ok());
    let artifacts =
        provenance_from_gha_run(&conn.id, &run, &jobs, &raw_artifacts, &workflow_inputs);

    Ok(Json(GhaRunProvenanceResp {
        repo,
        run_id: run.summary.id,
        run_number: run.summary.run_number,
        artifacts,
        rate: gh.rate(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use otto_jenkins::analysis::{FailureCategory, FailureClassification, FailureRole};
    use otto_jenkins::provenance::{
        trace_artifact_provenance, IntegrityStatus, ProvenanceStageRole, SubstitutionKind,
    };
    use serde_json::json;

    fn mk_job(
        id: i64,
        name: &str,
        conclusion: &str,
        failed_step: Option<&str>,
        completed_at: Option<&str>,
    ) -> Job {
        let mut steps = vec![runs::Step {
            number: 1,
            name: "Checkout".into(),
            status: "completed".into(),
            conclusion: Some("success".into()),
            started_at: None,
            completed_at: None,
            duration_ms: Some(1000),
        }];
        if let Some(st) = failed_step {
            steps.push(runs::Step {
                number: 2,
                name: st.into(),
                status: "completed".into(),
                conclusion: Some("failure".into()),
                started_at: None,
                completed_at: completed_at.map(str::to_string),
                duration_ms: Some(2000),
            });
        }
        Job {
            id,
            name: name.into(),
            status: "completed".into(),
            conclusion: Some(conclusion.into()),
            created_at: Some("2026-04-01T09:59:50Z".into()),
            started_at: Some("2026-04-01T10:00:00Z".into()),
            completed_at: completed_at.map(str::to_string),
            duration_ms: Some(3000),
            runner_name: Some("ubuntu-runner".into()),
            labels: vec!["ubuntu-latest".into()],
            html_url: format!("https://github.com/acme/shop/actions/runs/500/job/{id}"),
            run_attempt: 1,
            steps,
            log: "available",
            node: None,
        }
    }

    fn mk_run_summary(id: i64, run_number: i64, sha: &str, conclusion: &str) -> RunSummary {
        RunSummary {
            id,
            repo: "acme/shop".into(),
            workflow_id: 4,
            name: "CI".into(),
            display_title: format!("Run #{run_number}"),
            run_number,
            run_attempt: 1,
            event: "push".into(),
            status: "completed".into(),
            conclusion: Some(conclusion.into()),
            head_branch: Some("main".into()),
            head_sha: sha.into(),
            actor: None,
            created_at: "2026-04-01T10:00:00Z".into(),
            run_started_at: Some("2026-04-01T10:00:00Z".into()),
            updated_at: "2026-04-01T10:05:00Z".into(),
            duration_ms: Some(300_000),
            html_url: format!("https://github.com/acme/shop/actions/runs/{id}"),
        }
    }

    #[test]
    fn gha_30_job_workflow_isolates_setup_origin_and_independent_test() {
        let mut yaml = String::from(
            "name: CI\non: [push]\njobs:\n  setup:\n    name: Setup Toolchain\n    runs-on: ubuntu-latest\n  unit-billing:\n    name: Unit Billing\n    runs-on: ubuntu-latest\n  matrix-tests:\n    name: Matrix Tests\n    needs: setup\n    strategy:\n      matrix:\n        shard: [1, 2, 3, 4, 5, 6, 7, 8]\n",
        );
        for i in 1..=20 {
            yaml.push_str(&format!(
                "  service-{i}:\n    name: Service {i}\n    needs: setup\n    runs-on: ubuntu-latest\n"
            ));
        }

        let mut jobs = vec![
            mk_job(
                1,
                "Setup Toolchain",
                "failure",
                Some("Setup rustup & cache"),
                Some("2026-04-01T10:01:00Z"),
            ),
            mk_job(
                2,
                "Unit Billing",
                "failure",
                Some("Run billing unit tests"),
                Some("2026-04-01T10:02:00Z"),
            ),
        ];
        for i in 1..=20 {
            jobs.push(mk_job(
                2 + i,
                &format!("Service {i}"),
                "skipped",
                None,
                None,
            ));
        }
        for s in 1..=8 {
            jobs.push(mk_job(
                22 + s,
                &format!("Matrix Tests ({s})"),
                "skipped",
                None,
                None,
            ));
        }
        assert_eq!(jobs.len(), 30);

        let graph = runs::graph(Ok(&yaml), &mut jobs, true);
        let iso = isolate_gha_run(&graph, &jobs);

        assert_eq!(iso.total_jobs, 30);
        assert_eq!(iso.origin_count, 1);
        assert_eq!(iso.independent_count, 1);
        assert_eq!(iso.cascade_skipped_count, 28);
        let primary = iso.primary_origin.expect("setup origin");
        assert_eq!(primary.node_key, "setup");
        assert_eq!(primary.role, FailureRole::Origin);
        assert_eq!(primary.category, FailureCategory::SharedSetup);
        assert_eq!(iso.independent_failures[0].node_key, "unit-billing");
        assert_eq!(iso.independent_failures[0].role, FailureRole::Independent);
        assert_eq!(
            iso.independent_failures[0].category,
            FailureCategory::TestFailure
        );
    }

    #[test]
    fn gha_mixed_flake_and_regression_histories_suppress_blind_rerun() {
        let yaml = "name: CI\non: [push]\njobs:\n  e2e:\n    runs-on: ubuntu-latest\n  unit:\n    runs-on: ubuntu-latest\n";
        let mut jobs = vec![
            mk_job(
                10,
                "e2e",
                "failure",
                Some("Run Playwright e2e"),
                Some("2026-04-01T10:01:00Z"),
            ),
            mk_job(
                11,
                "unit",
                "failure",
                Some("Run cargo test"),
                Some("2026-04-01T10:02:00Z"),
            ),
        ];
        let graph = runs::graph(Ok(yaml), &mut jobs, true);
        let iso = isolate_gha_run(&graph, &jobs);
        let current = Run {
            summary: mk_run_summary(500, 50, "newsha0001", "failure"),
            path: ".github/workflows/ci.yml".into(),
            attempts: 1,
            triggering_actor: None,
            head_commit: None,
            pull_requests: vec![],
        };

        // Recent runs: `e2e` flaked on #48 and passed on #49/#47; `unit` passed cleanly on #49/#48/#47!
        let history = vec![
            (
                mk_run_summary(499, 49, "prevsha049", "success"),
                vec![
                    mk_job(100, "e2e", "success", None, None),
                    mk_job(101, "unit", "success", None, None),
                ],
            ),
            (
                mk_run_summary(498, 48, "prevsha048", "failure"),
                vec![
                    mk_job(200, "e2e", "failure", Some("Run Playwright e2e"), None),
                    mk_job(201, "unit", "success", None, None),
                ],
            ),
            (
                mk_run_summary(497, 47, "prevsha047", "success"),
                vec![
                    mk_job(300, "e2e", "success", None, None),
                    mk_job(301, "unit", "success", None, None),
                ],
            ),
        ];

        let advisory = compare_gha_failures_against_history(&current, &iso, &history);
        assert!(advisory.suppress_blind_rerun);
        assert!(!advisory.overall_suggest_rerun);
        assert_eq!(advisory.comparisons.len(), 2);
        let e2e_cmp = advisory
            .comparisons
            .iter()
            .find(|c| c.target_name == "e2e")
            .expect("e2e comparison");
        let unit_cmp = advisory
            .comparisons
            .iter()
            .find(|c| c.target_name == "unit")
            .expect("unit comparison");
        assert_eq!(
            e2e_cmp.classification,
            FailureClassification::IntermittentFlake
        );
        assert_eq!(
            unit_cmp.classification,
            FailureClassification::NewRegression
        );
        assert_eq!(advisory.scoped_follow_ups[0].target_name, "unit");
        assert_eq!(advisory.scoped_follow_ups[1].target_name, "e2e");
    }

    #[test]
    fn gha_provenance_traces_with_jenkins_promotion_and_flags_substituted_artifact() {
        let digest_ok = "sha256:1111111111111111111111111111111111111111111111111111111111111111";
        let digest_tampered =
            "sha256:9999999999999999999999999999999999999999999999999999999999999999";

        let run = Run {
            summary: mk_run_summary(
                600,
                60,
                "cafe0123456789abcdef0123456789abcdef0123",
                "success",
            ),
            path: ".github/workflows/build.yml".into(),
            attempts: 1,
            triggering_actor: None,
            head_commit: None,
            pull_requests: vec![],
        };
        let jobs = vec![
            mk_job(1, "unit-tests", "success", None, None),
            mk_job(2, "integration-tests", "success", None, None),
        ];
        let raw_artifacts = vec![json!({
            "id": 77,
            "name": "shop-api-linux.tar.gz",
            "size_in_bytes": 1_048_576,
            "created_at": "2026-04-01T10:04:00Z",
            "digest": digest_ok
        })];
        let gha_items = provenance_from_gha_run(
            "gha-conn-1",
            &run,
            &jobs,
            &raw_artifacts,
            &[
                ("release_channel".into(), "stable".into()),
                ("deploy_token".into(), "ghp_secret12345".into()),
            ],
        );
        assert_eq!(gha_items.len(), 1);
        assert_eq!(gha_items[0].digest.as_deref(), Some(digest_ok));
        assert!(gha_items[0].build_inputs[1].redacted);
        assert_eq!(
            gha_items[0]
                .test_results
                .as_ref()
                .map(|t| (t.passed, t.failed)),
            Some((2, 0))
        );

        let jenkins_promoted = ArtifactProvenance {
            artifact_id: Some("9:dist/shop-api-linux.tar.gz".into()),
            artifact_name: "shop-api-linux.tar.gz".into(),
            artifact_path: Some("dist/shop-api-linux.tar.gz".into()),
            digest: Some(digest_ok.into()),
            digest_verified: true,
            size_bytes: Some(1_048_576),
            provider: ProvenanceProvider::Jenkins,
            pipeline_id: "jk-1".into(),
            repo_or_job: "release/promote-shop".into(),
            workflow_or_pipeline: "promote-shop #9".into(),
            run_id: "9".into(),
            run_number: 9,
            run_attempt: None,
            source_commit_sha: Some("cafe0123456789abcdef0123456789abcdef0123".into()),
            source_branch: Some("main".into()),
            source_repo_url: None,
            build_inputs: vec![],
            test_results: None,
            produced_at: Some("2026-04-01T10:20:00Z".into()),
            stage_role: ProvenanceStageRole::Promote,
            html_url: None,
        };
        let substituted = ArtifactProvenance {
            digest: Some(digest_tampered.into()),
            run_id: "10".into(),
            run_number: 10,
            repo_or_job: "deploy/prod-shop".into(),
            stage_role: ProvenanceStageRole::Deploy,
            ..jenkins_promoted.clone()
        };

        let chain = trace_artifact_provenance(&gha_items[0], &[jenkins_promoted, substituted]);
        assert_eq!(chain.integrity_status, IntegrityStatus::Substituted);
        assert_eq!(chain.hops.len(), 2);
        assert_eq!(
            chain.providers_crossed,
            vec![
                ProvenanceProvider::GithubActions,
                ProvenanceProvider::Jenkins
            ]
        );
        assert_eq!(chain.substitutions.len(), 1);
        assert_eq!(
            chain.substitutions[0].kind,
            SubstitutionKind::DigestMismatch
        );
    }

    #[test]
    fn excludes_mismatched_matrix_variant_history_for_new_os_variant() {
        // Current run fails on `Test (macOS)`. Historical runs only ever ran `Test (Linux)`.
        let mut cur_job = mk_job(
            200,
            "Test (macOS)",
            "failure",
            Some("Run tests"),
            Some("2026-04-02T10:02:00Z"),
        );
        cur_job.node = Some("test".into());
        let graph = Graph {
            source: "workflow_file",
            error: None,
            nodes: vec![runs::Node {
                key: "test".into(),
                name: "Test".into(),
                needs: vec![],
                jobs: vec![200],
                status: "completed".into(),
                conclusion: Some("failure".into()),
                matrix: true,
                uses: None,
            }],
        };
        let iso = isolate_gha_run(&graph, &[cur_job]);
        let current_run = runs::run(
            "acme/shop",
            &json!({
                "id": 500,
                "workflow_id": 1,
                "name": "CI",
                "display_title": "Add macOS matrix",
                "run_number": 50,
                "run_attempt": 1,
                "event": "pull_request",
                "status": "completed",
                "conclusion": "failure",
                "head_branch": "feat/macos",
                "head_sha": "aaaa111122223333444455556666777788889999",
                "created_at": "2026-04-02T10:00:00Z",
                "updated_at": "2026-04-02T10:03:00Z",
                "html_url": "https://github.com/acme/shop/actions/runs/500",
                "path": ".github/workflows/ci.yml"
            }),
            1,
        );
        let hist_pass = (
            runs::run_summary(
                "acme/shop",
                &json!({
                    "id": 499,
                    "workflow_id": 1,
                    "name": "CI",
                    "display_title": "Linux pass",
                    "run_number": 49,
                    "run_attempt": 1,
                    "event": "push",
                    "status": "completed",
                    "conclusion": "success",
                    "head_branch": "main",
                    "head_sha": "bbbb111122223333444455556666777788889999",
                    "created_at": "2026-04-01T10:00:00Z",
                    "updated_at": "2026-04-01T10:03:00Z",
                    "html_url": "https://github.com/acme/shop/actions/runs/499"
                }),
            ),
            vec![mk_job(199, "Test (Linux)", "success", None, None)],
        );
        let hist_fail = (
            runs::run_summary(
                "acme/shop",
                &json!({
                    "id": 498,
                    "workflow_id": 1,
                    "name": "CI",
                    "display_title": "Linux flake",
                    "run_number": 48,
                    "run_attempt": 1,
                    "event": "push",
                    "status": "completed",
                    "conclusion": "failure",
                    "head_branch": "main",
                    "head_sha": "cccc111122223333444455556666777788889999",
                    "created_at": "2026-04-01T09:00:00Z",
                    "updated_at": "2026-04-01T09:03:00Z",
                    "html_url": "https://github.com/acme/shop/actions/runs/498"
                }),
            ),
            vec![mk_job(
                198,
                "Test (Linux)",
                "failure",
                Some("Run tests"),
                None,
            )],
        );

        let adv = compare_gha_failures_against_history(&current_run, &iso, &[hist_pass, hist_fail]);
        assert_eq!(adv.comparisons.len(), 1);
        assert_eq!(adv.comparisons[0].compared_runs, 0);
        assert_eq!(
            adv.comparisons[0].classification,
            FailureClassification::InsufficientHistory
        );
        assert!(!adv.comparisons[0].suggest_rerun);
        assert!(!adv.overall_suggest_rerun);
    }

    #[test]
    fn gha_provenance_preserves_artifact_ids_and_verified_attempt_across_same_name_retries() {
        let d1 = "sha256:1111111111111111111111111111111111111111111111111111111111111111";
        let d2 = "sha256:2222222222222222222222222222222222222222222222222222222222222222";
        let run_att2 = runs::run(
            "acme/shop",
            &json!({
                "id": 777,
                "workflow_id": 4,
                "name": "Build",
                "display_title": "Release build",
                "run_number": 77,
                "run_attempt": 2,
                "event": "push",
                "status": "completed",
                "conclusion": "success",
                "head_branch": "main",
                "head_sha": "cafe0123456789abcdef0123456789abcdef0123",
                "created_at": "2026-04-01T10:00:00Z",
                "run_started_at": "2026-04-01T10:10:00Z",
                "updated_at": "2026-04-01T10:15:00Z",
                "html_url": "https://github.com/acme/shop/actions/runs/777",
                "path": ".github/workflows/build.yml"
            }),
            2,
        );
        let jobs_att2 = vec![Job {
            id: 202,
            name: "build".into(),
            status: "completed".into(),
            conclusion: Some("success".into()),
            created_at: Some("2026-04-01T10:10:00Z".into()),
            started_at: Some("2026-04-01T10:10:05Z".into()),
            completed_at: Some("2026-04-01T10:14:00Z".into()),
            duration_ms: Some(235_000),
            runner_name: Some("r2".into()),
            labels: vec!["ubuntu-24.04".into()],
            html_url: "https://github.com/acme/shop/actions/runs/777/job/202".into(),
            run_attempt: 2,
            steps: vec![],
            log: "available",
            node: Some("build".into()),
        }];
        let raw_artifacts = vec![
            json!({
                "id": 9001,
                "name": "app.zip",
                "digest": d1,
                "size_in_bytes": 1000,
                "created_at": "2026-04-01T10:04:00Z"
            }),
            json!({
                "id": 9002,
                "name": "app.zip",
                "digest": d2,
                "size_in_bytes": 1024,
                "created_at": "2026-04-01T10:13:00Z"
            }),
        ];
        let items = provenance_from_gha_run("gha-1", &run_att2, &jobs_att2, &raw_artifacts, &[]);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].artifact_id.as_deref(), Some("9001"));
        assert_eq!(items[0].digest.as_deref(), Some(d1));
        // Artifact 9001 was created BEFORE attempt 2 started, so attempt 2 must NOT be attached to it.
        assert_eq!(items[0].run_attempt, None);
        assert_eq!(items[1].artifact_id.as_deref(), Some("9002"));
        assert_eq!(items[1].digest.as_deref(), Some(d2));
        assert_eq!(items[1].run_attempt, Some(2));

        // Tracing flags the same-name digest substitution across the two uploads.
        let chain = trace_artifact_provenance(&items[1], std::slice::from_ref(&items[0]));
        assert_eq!(chain.integrity_status, IntegrityStatus::Substituted);
        assert_eq!(chain.substitutions.len(), 1);
    }

    #[test]
    fn select_preceding_green_run_ignores_future_green_builds_when_inspecting_older_run() {
        let run_40_green = (
            mk_run_summary(400, 40, "sha40", "success"),
            vec![mk_job(1, "test", "success", None, None)],
        );
        let run_41_failed = mk_run_summary(401, 41, "sha41", "failure");
        let run_42_green = (
            mk_run_summary(402, 42, "sha42", "success"),
            vec![mk_job(2, "test", "success", None, None)],
        );
        // History is newest-first: [42 (green), 40 (green)].
        let history = vec![run_42_green, run_40_green];
        let picked = select_preceding_green_run(&run_41_failed, &history)
            .expect("should select preceding green run 40");
        assert_eq!(picked.0.run_number, 40);
        assert_eq!(picked.0.head_sha, "sha40");
    }

    #[test]
    fn gha_flaky_samples_separate_independent_test_cases_and_detect_runner_images() {
        let mut j1 = mk_job(10, "test", "failure", Some("Run tests"), None);
        j1.labels = vec!["self-hosted".into(), "x64".into(), "ubuntu-24.04".into()];
        let mut j2 = mk_job(11, "test", "failure", Some("Run tests"), None);
        j2.labels = vec!["self-hosted".into(), "x64".into()]; // no OS/image label -> unavailable
        let mut j3 = mk_job(12, "test", "success", None, None);
        j3.labels = vec!["ubuntu-22.04".into()];

        let mut failed_cases = BTreeMap::new();
        failed_cases.insert(10, vec!["e2e::cart_rounding".into()]);
        failed_cases.insert(11, vec!["e2e::auth_refresh".into()]);

        let runs = vec![
            ("sha1".to_string(), 1, std::slice::from_ref(&j1)),
            ("sha1".to_string(), 2, std::slice::from_ref(&j2)),
            ("sha1".to_string(), 3, std::slice::from_ref(&j3)),
        ];
        let samples = collect_gha_flaky_case_samples(&runs, &failed_cases, None);
        // Two independent test cases exist; neither collapses into whole job name `"test"`.
        assert!(samples.iter().all(|s| s.case_name != "test"));
        let cart_fail = samples
            .iter()
            .find(|s| s.case_name == "e2e::cart_rounding" && !s.passed)
            .unwrap();
        assert_eq!(cart_fail.runner_image, "ubuntu-24.04");
        assert!(cart_fail.image_available);

        let auth_fail = samples
            .iter()
            .find(|s| s.case_name == "e2e::auth_refresh" && !s.passed)
            .unwrap();
        assert_eq!(auth_fail.runner_image, RUNNER_IMAGE_UNAVAILABLE);
        assert!(!auth_fail.image_available);
    }

    #[test]
    fn gha_test_case_counts_extract_real_report_counts_and_never_substitute_job_count() {
        let j = mk_job(50, "unit-tests", "success", None, None);
        let green_cr = vec![json!({
            "id": 50,
            "name": "unit-tests",
            "output": {
                "title": "140 passed, 0 failed, 2 skipped",
                "summary": "All unit tests passed."
            }
        })];
        let retry_cr = vec![json!({
            "id": 50,
            "name": "unit-tests",
            "output": {
                "title": "40 passed, 0 failed",
                "summary": "Subset ran."
            }
        })];
        let no_report_cr = vec![json!({
            "id": 50,
            "name": "unit-tests",
            "output": { "title": null, "summary": null }
        })];

        let green = extract_gha_test_case_counts(std::slice::from_ref(&j), &green_cr).unwrap();
        assert_eq!((green.passed, green.failed, green.skipped), (140, 0, 2));
        let retry = extract_gha_test_case_counts(std::slice::from_ref(&j), &retry_cr).unwrap();
        assert_eq!((retry.passed, retry.failed, retry.skipped), (40, 0, 0));
        // When no report counts exist, return None instead of presenting 1 job as 1 test.
        assert!(extract_gha_test_case_counts(std::slice::from_ref(&j), &no_report_cr).is_none());
    }

    #[tokio::test]
    async fn pr_watch_resolves_retry_2_run_and_attempt_and_distinguishes_checks_unavailable() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let fail_checks = Arc::new(AtomicBool::new(false));
        let fail_flag = fail_checks.clone();

        let app = axum::Router::new()
            .route(
                "/repos/acme/shop/pulls/12",
                axum::routing::get(|| async {
                    Json(json!({
                        "number": 12,
                        "head": { "sha": "deadbeef1234567890" },
                        "base": { "ref": "main" }
                    }))
                }),
            )
            .route(
                "/repos/acme/shop/branches/main/protection/required_status_checks",
                axum::routing::get(|| async {
                    Json(json!({ "contexts": ["CI / test", "external/lint"] }))
                }),
            )
            .route(
                "/repos/acme/shop/actions/runs",
                axum::routing::get(|| async {
                    Json(json!({
                        "workflow_runs": [
                            { "id": 9001, "run_attempt": 2, "head_sha": "deadbeef1234567890" }
                        ]
                    }))
                }),
            )
            .route(
                "/repos/acme/shop/commits/deadbeef1234567890/check-runs",
                axum::routing::get(move || {
                    let flag = fail_flag.clone();
                    async move {
                        if flag.load(Ordering::SeqCst) {
                            return (
                                axum::http::StatusCode::BAD_GATEWAY,
                                Json(json!({ "message": "upstream check-runs error" })),
                            );
                        }
                        (
                            axum::http::StatusCode::OK,
                            Json(json!({
                                "check_runs": [
                                    {
                                        "id": 55502,
                                        "name": "CI / test",
                                        "head_sha": "deadbeef1234567890",
                                        "status": "completed",
                                        "conclusion": "success",
                                        "details_url": "https://github.com/acme/shop/actions/runs/9001/job/55502"
                                    },
                                    {
                                        "id": 88801,
                                        "name": "external/lint",
                                        "head_sha": "deadbeef1234567890",
                                        "status": "completed",
                                        "conclusion": "success",
                                        "details_url": "https://lint.example.com/report/88801"
                                    }
                                ]
                            })),
                        )
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let base = format!("http://{addr}");
        let gh = crate::client::Gh::new(&base, "ghp_test", "k1", "test").unwrap();

        // 1. Retry 2 resolves actual workflow run ID (9001) and attempt (2), NOT check-run ID or attempt 1.
        let (watch, verified, status) = build_pr_watch(&gh, "acme/shop", 12).await;
        assert!(verified);
        assert_eq!(status, "ok");
        let w = watch.expect("pr watch");
        assert_eq!(w.merge_state, "ready");
        let ci_check = w
            .blocking_checks
            .iter()
            .find(|c| c.check_name == "CI / test")
            .unwrap();
        assert_eq!(ci_check.run_id, Some(9001));
        assert_eq!(ci_check.check_run_id, Some(55502));
        assert_eq!(ci_check.attempt, Some(2));
        // External check without Actions run metadata leaves run_id/attempt unknown (None).
        let ext_check = w
            .blocking_checks
            .iter()
            .find(|c| c.check_name == "external/lint")
            .unwrap();
        assert_eq!(ext_check.run_id, None);
        assert_eq!(ext_check.attempt, None);

        // 2. When check-runs retrieval fails, status MUST be "checks_unavailable" (NOT "no_required_checks").
        fail_checks.store(true, Ordering::SeqCst);
        let (watch_err, verified_err, status_err) = build_pr_watch(&gh, "acme/shop", 12).await;
        assert!(watch_err.is_none());
        assert!(!verified_err);
        assert_eq!(status_err, "checks_unavailable");
        server.abort();
    }
}
