//! Pass 5 GitHub Actions workflow & CI operations engines:
//! - OT-25.09: Keep attempt-specific logs after rerunning a matrix entry
//! - OT-25.10: Explain conditional jobs skipped by event filters
//! - OT-25.11: Highlight changes to pipeline definitions since the last green build
//! - OT-25.12: Compare sanitized parameters between manual and triggered builds
//! - OT-25.13: Show inherited workflow inputs from reusable definitions
//! - OT-25.14: Estimate concurrency consumed by a proposed matrix change
//! - OT-25.15: Link a waiting job to the approval or resource it needs
//! - OT-25.20: Offer artifact expiry reminders for unresolved investigations
//! - OT-25.23: Let users watch just the checks blocking one PR

use std::collections::{BTreeMap, BTreeSet};

use otto_core::redact::redact_data_text;
use otto_jenkins::p5_insights::AttemptRevisionBinding;
use serde::{Deserialize, Serialize};
use serde_yaml::Value as YamlValue;

use crate::runs::{Job, Pending, RunSummary};

// ---------------------------------------------------------------------------
// OT-25.09: Attempt-specific matrix log archive
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatrixAttemptLogKey {
    pub repo: String,
    pub run_id: i64,
    pub attempt: i64,
    pub matrix_entry: String,
    pub revision: String,
}

impl MatrixAttemptLogKey {
    pub fn canonical_id(&self) -> String {
        format!(
            "{}|{}|a{}|{}|{}",
            self.repo,
            self.run_id,
            self.attempt,
            self.matrix_entry,
            &self.revision[..self.revision.len().min(12)]
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatrixAttemptLogRecord {
    pub key: MatrixAttemptLogKey,
    pub job_id: i64,
    pub conclusion: Option<String>,
    pub log_text: String,
}

/// Preserves attempt-specific logs per matrix entry when a matrix variant is
/// rerun so attempt 1's failure log is never overwritten by attempt 2 (OT-25.09).
#[derive(Debug, Default, Clone)]
pub struct AttemptMatrixLogArchive {
    records: BTreeMap<String, MatrixAttemptLogRecord>,
}

impl AttemptMatrixLogArchive {
    pub fn record(&mut self, entry: MatrixAttemptLogRecord) {
        self.records.insert(entry.key.canonical_id(), entry);
    }

    pub fn get(
        &self,
        repo: &str,
        run_id: i64,
        attempt: i64,
        matrix_entry: &str,
        revision: &str,
    ) -> Option<&MatrixAttemptLogRecord> {
        let key = MatrixAttemptLogKey {
            repo: repo.into(),
            run_id,
            attempt,
            matrix_entry: matrix_entry.into(),
            revision: revision.into(),
        };
        self.records.get(&key.canonical_id())
    }

    pub fn attempts_for_matrix_entry(
        &self,
        repo: &str,
        run_id: i64,
        matrix_entry: &str,
    ) -> Vec<&MatrixAttemptLogRecord> {
        let mut out: Vec<&MatrixAttemptLogRecord> = self
            .records
            .values()
            .filter(|r| {
                r.key.repo == repo && r.key.run_id == run_id && r.key.matrix_entry == matrix_entry
            })
            .collect();
        out.sort_by_key(|r| r.key.attempt);
        out
    }
}

// ---------------------------------------------------------------------------
// OT-25.10: Explain conditional jobs skipped by event filters
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedJobExplanation {
    pub job_key: String,
    pub job_name: String,
    pub category: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub condition_expr: Option<String>,
    pub reason: String,
    pub binding: AttemptRevisionBinding,
}

/// Explain why conditional jobs were skipped by event filters, branch filters,
/// path filters, or upstream dependencies for the selected run attempt and
/// revision (OT-25.10). Causes that cannot be verified from workflow conditions
/// or dependency state are labeled `"unknown"` rather than guessing.
pub fn explain_conditional_skipped_jobs(
    binding: AttemptRevisionBinding,
    workflow_yaml: &str,
    event_name: &str,
    head_branch: Option<&str>,
    jobs: &[Job],
) -> Vec<SkippedJobExplanation> {
    explain_conditional_skipped_jobs_with_paths(
        binding,
        workflow_yaml,
        event_name,
        head_branch,
        &[],
        jobs,
    )
}

fn simple_glob_matches(path: &str, pattern: &str) -> bool {
    let p = pattern.trim();
    if p.is_empty() {
        return false;
    }
    if let Some(prefix) = p.strip_suffix("/**") {
        return path == prefix || path.starts_with(&format!("{prefix}/"));
    }
    if let Some(suffix) = p.strip_prefix("**/") {
        return path == suffix || path.ends_with(&format!("/{suffix}"));
    }
    if p == "*" || p == "**" {
        return true;
    }
    if let Some(ext) = p.strip_prefix("*.") {
        return path.ends_with(&format!(".{ext}"));
    }
    path == p
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConditionEval {
    VerifiedMismatch(&'static str),
    VerifiedMatch,
    Unresolved,
}

fn strip_gh_expr(raw: &str) -> &str {
    let t = raw.trim();
    if let Some(inner) = t.strip_prefix("${{").and_then(|s| s.strip_suffix("}}")) {
        inner.trim()
    } else {
        t
    }
}

fn unquote_gh_literal(raw: &str) -> Option<&str> {
    let t = raw.trim();
    if t.len() >= 2
        && ((t.starts_with('\'') && t.ends_with('\'')) || (t.starts_with('"') && t.ends_with('"')))
    {
        Some(&t[1..t.len() - 1])
    } else {
        None
    }
}

fn expr_handles_failure(expr: &str) -> bool {
    let low = expr.to_ascii_lowercase();
    low.contains("always()") || low.contains("failure()") || low.contains("cancelled()")
}

fn branch_matches_ref(head_branch: &str, lhs: &str, expected: &str) -> bool {
    let clean = head_branch
        .strip_prefix("refs/heads/")
        .unwrap_or(head_branch);
    if lhs == "github.ref" {
        let full = if head_branch.starts_with("refs/") {
            head_branch.to_string()
        } else {
            format!("refs/heads/{clean}")
        };
        full == expected
    } else {
        clean == expected
    }
}

fn eval_single_term(term: &str, event_name: &str, head_branch: Option<&str>) -> ConditionEval {
    let t = term
        .trim()
        .trim_start_matches('(')
        .trim_end_matches(')')
        .trim();
    if t.eq_ignore_ascii_case("success()") {
        return ConditionEval::VerifiedMatch;
    }
    // startsWith(github.ref, 'refs/tags/')
    if let Some(inner) = t
        .strip_prefix("startsWith(")
        .and_then(|s| s.strip_suffix(')'))
    {
        if let Some((lhs, rhs)) = inner.split_once(',') {
            let lhs = lhs.trim();
            if lhs == "github.ref" {
                if let (Some(prefix), Some(br)) = (unquote_gh_literal(rhs), head_branch) {
                    let full = if br.starts_with("refs/") {
                        br.to_string()
                    } else {
                        format!("refs/heads/{br}")
                    };
                    return if full.starts_with(prefix) {
                        ConditionEval::VerifiedMatch
                    } else {
                        ConditionEval::VerifiedMismatch("branch_filter")
                    };
                }
            }
        }
        return ConditionEval::Unresolved;
    }

    let (lhs, op, rhs) = if let Some((l, r)) = t.split_once("==") {
        (l.trim(), "==", r.trim())
    } else if let Some((l, r)) = t.split_once("!=") {
        (l.trim(), "!=", r.trim())
    } else {
        return ConditionEval::Unresolved;
    };

    // Normalize reversed comparisons like `'push' == github.event_name`.
    let (ident, literal) = if let Some(lit) = unquote_gh_literal(rhs) {
        (lhs, lit)
    } else if let Some(lit) = unquote_gh_literal(lhs) {
        (rhs, lit)
    } else {
        return ConditionEval::Unresolved;
    };

    match ident {
        "github.event_name" => {
            let eq = event_name == literal;
            let ok = if op == "==" { eq } else { !eq };
            if ok {
                ConditionEval::VerifiedMatch
            } else {
                ConditionEval::VerifiedMismatch("event_filter")
            }
        }
        "github.ref" | "github.ref_name" | "github.base_ref" => {
            let Some(br) = head_branch.filter(|b| !b.trim().is_empty()) else {
                return ConditionEval::Unresolved;
            };
            let eq = branch_matches_ref(br, ident, literal);
            let ok = if op == "==" { eq } else { !eq };
            if ok {
                ConditionEval::VerifiedMatch
            } else {
                ConditionEval::VerifiedMismatch("branch_filter")
            }
        }
        _ => ConditionEval::Unresolved,
    }
}

fn eval_workflow_condition(
    expr: &str,
    event_name: &str,
    head_branch: Option<&str>,
) -> ConditionEval {
    let body = strip_gh_expr(expr);
    if body.is_empty() || body.contains("||") {
        // Disjunctions are only conservatively marked unresolved unless a single term.
        return ConditionEval::Unresolved;
    }
    let mut all_matched = true;
    for part in body.split("&&") {
        match eval_single_term(part, event_name, head_branch) {
            ConditionEval::VerifiedMismatch(cat) => return ConditionEval::VerifiedMismatch(cat),
            ConditionEval::VerifiedMatch => {}
            ConditionEval::Unresolved => all_matched = false,
        }
    }
    if all_matched {
        ConditionEval::VerifiedMatch
    } else {
        ConditionEval::Unresolved
    }
}

pub fn explain_conditional_skipped_jobs_with_paths(
    binding: AttemptRevisionBinding,
    workflow_yaml: &str,
    event_name: &str,
    head_branch: Option<&str>,
    changed_paths: &[String],
    jobs: &[Job],
) -> Vec<SkippedJobExplanation> {
    let parsed: YamlValue = serde_yaml::from_str(workflow_yaml).unwrap_or(YamlValue::Null);
    let yaml_jobs = parsed.get("jobs").and_then(YamlValue::as_mapping);
    let workflow_path_filters: Vec<String> = parsed
        .get("on")
        .or_else(|| parsed.get(YamlValue::Bool(true)))
        .and_then(|on| on.get(event_name))
        .and_then(|ev| ev.get("paths"))
        .and_then(YamlValue::as_sequence)
        .map(|seq| {
            seq.iter()
                .filter_map(YamlValue::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let failed_nodes: BTreeSet<&str> = jobs
        .iter()
        .filter(|j| {
            matches!(
                j.conclusion.as_deref(),
                Some("failure" | "timed_out" | "startup_failure")
            )
        })
        .filter_map(|j| j.node.as_deref().or(Some(j.name.as_str())))
        .collect();

    let mut out = Vec::new();
    for j in jobs {
        if j.conclusion.as_deref() != Some("skipped") {
            continue;
        }
        let key = j.node.clone().unwrap_or_else(|| j.name.clone());
        let def = yaml_jobs.and_then(|m| m.get(YamlValue::String(key.clone())));
        let if_expr = def
            .and_then(|d| d.get("if"))
            .and_then(YamlValue::as_str)
            .map(str::to_string);
        let needs: Vec<String> = def
            .and_then(|d| d.get("needs"))
            .map(|n| match n {
                YamlValue::String(s) => vec![s.clone()],
                YamlValue::Sequence(seq) => seq
                    .iter()
                    .filter_map(YamlValue::as_str)
                    .map(str::to_string)
                    .collect(),
                _ => Vec::new(),
            })
            .unwrap_or_default();

        let failed_dep = needs
            .iter()
            .find(|d| failed_nodes.contains(d.as_str()))
            .cloned();
        let path_missed = !workflow_path_filters.is_empty()
            && !changed_paths.is_empty()
            && !changed_paths.iter().any(|f| {
                workflow_path_filters
                    .iter()
                    .any(|p| simple_glob_matches(f, p))
            });

        let (category, reason) = if let Some(ref expr) = if_expr {
            match eval_workflow_condition(expr, event_name, head_branch) {
                ConditionEval::VerifiedMismatch("event_filter") => (
                    "event_filter".to_string(),
                    format!(
                        "Event filter `{expr}` did not match run event \"{event_name}\" (attempt {} @ {}).",
                        binding.attempt,
                        &binding.revision[..binding.revision.len().min(8)]
                    ),
                ),
                ConditionEval::VerifiedMismatch("branch_filter") => (
                    "branch_filter".to_string(),
                    format!(
                        "Ref filter `{expr}` did not match branch \"{}\" (attempt {} @ {}).",
                        head_branch.unwrap_or("unknown"),
                        binding.attempt,
                        &binding.revision[..binding.revision.len().min(8)]
                    ),
                ),
                ConditionEval::VerifiedMismatch(cat) => (
                    cat.to_string(),
                    format!("Job condition `{expr}` evaluated to false."),
                ),
                ConditionEval::VerifiedMatch | ConditionEval::Unresolved => {
                    if let Some(dep) = failed_dep.filter(|_| !expr_handles_failure(expr)) {
                        (
                            "upstream_failed".to_string(),
                            format!(
                                "Skipped because required upstream job \"{dep}\" failed (job condition `{expr}` did not override failure handling)."
                            ),
                        )
                    } else if path_missed {
                        (
                            "path_filter".to_string(),
                            format!(
                                "Path filter ({}) did not match any changed file at {}.",
                                workflow_path_filters.join(", "),
                                &binding.revision[..binding.revision.len().min(8)]
                            ),
                        )
                    } else {
                        (
                            "unknown".to_string(),
                            format!(
                                "Job condition `{expr}` could not be verified as a filter mismatch for event \"{event_name}\" on branch \"{}\" (cause unknown).",
                                head_branch.unwrap_or("unknown")
                            ),
                        )
                    }
                }
            }
        } else if let Some(dep) = failed_dep {
            (
                "upstream_failed".to_string(),
                format!("Skipped because required upstream job \"{dep}\" failed."),
            )
        } else if path_missed {
            (
                "path_filter".to_string(),
                format!(
                    "Path filter ({}) did not match any changed file at {}.",
                    workflow_path_filters.join(", "),
                    &binding.revision[..binding.revision.len().min(8)]
                ),
            )
        } else {
            (
                "unknown".to_string(),
                format!(
                    "Skip cause unavailable for trigger \"{event_name}\" on branch \"{}\" (no job condition, path filter, or upstream failure verified).",
                    head_branch.unwrap_or("unknown")
                ),
            )
        };

        out.push(SkippedJobExplanation {
            job_key: key,
            job_name: j.name.clone(),
            category,
            condition_expr: if_expr,
            reason,
            binding: binding.clone(),
        });
    }
    out
}

/// Extract `job_key -> environment_name` from workflow YAML (supports both
/// `environment: production` and `environment: { name: production }`) (OT-25.15).
pub fn extract_job_environments(workflow_yaml: &str) -> BTreeMap<String, String> {
    let parsed: YamlValue = serde_yaml::from_str(workflow_yaml).unwrap_or(YamlValue::Null);
    let mut out = BTreeMap::new();
    let Some(jobs) = parsed.get("jobs").and_then(YamlValue::as_mapping) else {
        return out;
    };
    for (k, v) in jobs {
        let Some(job_key) = k.as_str() else { continue };
        let env_name = match v.get("environment") {
            Some(YamlValue::String(s)) => Some(s.trim().to_string()),
            Some(YamlValue::Mapping(m)) => m
                .get(YamlValue::String("name".into()))
                .and_then(YamlValue::as_str)
                .map(|s| s.trim().to_string()),
            _ => None,
        };
        if let Some(name) = env_name.filter(|s| !s.is_empty()) {
            out.insert(job_key.to_string(), name);
        }
    }
    out
}

/// Extract all `uses:` reusable workflow references from a caller workflow YAML (OT-25.13).
pub fn extract_reusable_workflow_refs(workflow_yaml: &str) -> Vec<String> {
    let parsed: YamlValue = serde_yaml::from_str(workflow_yaml).unwrap_or(YamlValue::Null);
    let mut refs = Vec::new();
    let Some(jobs) = parsed.get("jobs").and_then(YamlValue::as_mapping) else {
        return refs;
    };
    for (_, v) in jobs {
        if let Some(uses) = v.get("uses").and_then(YamlValue::as_str) {
            let trimmed = uses.trim();
            if !trimmed.is_empty() && !refs.iter().any(|r| r == trimmed) {
                refs.push(trimmed.to_string());
            }
        }
    }
    refs
}

/// Extract the first `strategy.matrix` specification from workflow YAML (OT-25.14).
pub fn extract_workflow_matrix(workflow_yaml: &str) -> Option<MatrixSpec> {
    let parsed: YamlValue = serde_yaml::from_str(workflow_yaml).unwrap_or(YamlValue::Null);
    let jobs = parsed.get("jobs").and_then(YamlValue::as_mapping)?;
    for (_, v) in jobs {
        let Some(strat) = v.get("strategy").and_then(YamlValue::as_mapping) else {
            continue;
        };
        let Some(matrix) = strat
            .get(YamlValue::String("matrix".into()))
            .and_then(YamlValue::as_mapping)
        else {
            continue;
        };
        let mut axes = BTreeMap::new();
        let mut include_count = 0usize;
        let mut exclude_count = 0usize;
        for (mk, mv) in matrix {
            let Some(key) = mk.as_str() else { continue };
            if key == "include" {
                include_count = mv.as_sequence().map_or(0, Vec::len);
                continue;
            }
            if key == "exclude" {
                exclude_count = mv.as_sequence().map_or(0, Vec::len);
                continue;
            }
            if let Some(seq) = mv.as_sequence() {
                let vals: Vec<String> = seq.iter().filter_map(yaml_scalar_string).collect();
                if !vals.is_empty() {
                    axes.insert(key.to_string(), vals);
                }
            }
        }
        if !axes.is_empty() || include_count > 0 {
            let max_parallel = strat
                .get(YamlValue::String("max-parallel".into()))
                .and_then(YamlValue::as_u64)
                .map(|n| n as usize);
            return Some(MatrixSpec {
                axes,
                include_count,
                exclude_count,
                max_parallel,
            });
        }
    }
    None
}

/// Extract sanitized workflow_dispatch inputs from the GitHub run payload and
/// (when event is `workflow_dispatch`) any default values declared in workflow YAML
/// (OT-25.03, OT-25.12).
pub fn extract_workflow_dispatch_inputs(
    run_json: &serde_json::Value,
    workflow_yaml: Option<&str>,
) -> Vec<(String, String)> {
    let mut map: BTreeMap<String, String> = BTreeMap::new();
    let event = run_json
        .get("event")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();

    // 1. Defaults declared in workflow_dispatch YAML (only for manual dispatches).
    if event == "workflow_dispatch" {
        if let Some(yaml) = workflow_yaml {
            let parsed: YamlValue = serde_yaml::from_str(yaml).unwrap_or(YamlValue::Null);
            if let Some(inputs) = parsed
                .get("on")
                .or_else(|| parsed.get(YamlValue::Bool(true)))
                .and_then(|o| o.get("workflow_dispatch"))
                .and_then(|wd| wd.get("inputs"))
                .and_then(YamlValue::as_mapping)
            {
                for (k, v) in inputs {
                    let Some(name) = k.as_str() else { continue };
                    if let Some(def) = v.get("default").and_then(yaml_scalar_string) {
                        map.insert(name.to_string(), def);
                    }
                }
            }
        }
    }

    // 2. Explicit inputs carried on the run payload (override defaults).
    if let Some(obj) = run_json
        .get("inputs")
        .and_then(serde_json::Value::as_object)
    {
        for (k, v) in obj {
            let val = match v {
                serde_json::Value::String(s) => s.clone(),
                serde_json::Value::Null => String::new(),
                other => other.to_string(),
            };
            map.insert(k.clone(), val);
        }
    }

    map.into_iter()
        .map(|(k, v)| {
            let safe = if is_secret_param_name(&k) {
                "[redacted]".to_string()
            } else {
                redact_data_text(&v).value
            };
            (k, safe)
        })
        .collect()
}

// ---------------------------------------------------------------------------
// OT-25.11: Highlight changes to pipeline definitions since the last green build
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PipelineChangeHighlight {
    pub line: usize,
    pub kind: String,
    pub category: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PipelineDefinitionDiff {
    pub binding: AttemptRevisionBinding,
    pub last_green_revision: String,
    pub file_path: String,
    pub changed: bool,
    pub added_lines: usize,
    pub removed_lines: usize,
    pub highlights: Vec<PipelineChangeHighlight>,
}

fn classify_pipeline_line(line: &str) -> &'static str {
    let low = line.to_ascii_lowercase();
    if low.contains("runs-on") || low.contains("agent") || low.contains("image:") {
        "runner"
    } else if low.contains("matrix:") || low.contains("max-parallel") || low.contains("strategy:") {
        "matrix"
    } else if low.contains("if:") || low.contains("when ") || low.contains("on:") {
        "condition"
    } else if low.contains("env:") || low.contains("environment") {
        "env"
    } else if low.contains("uses:") || low.contains("run:") || low.contains("sh ") {
        "step"
    } else {
        "config"
    }
}

/// Diff pipeline definition text between the last green build's revision and
/// the currently inspected build's revision (OT-25.11).
pub fn diff_pipeline_definitions_since_green(
    binding: AttemptRevisionBinding,
    last_green_revision: &str,
    file_path: &str,
    last_green_text: &str,
    current_text: &str,
) -> PipelineDefinitionDiff {
    let old_lines: Vec<&str> = last_green_text.lines().collect();
    let new_lines: Vec<&str> = current_text.lines().collect();
    let mut added_lines = 0usize;
    let mut removed_lines = 0usize;
    let mut highlights = Vec::new();
    let max_len = old_lines.len().max(new_lines.len());
    for i in 0..max_len {
        let o = old_lines.get(i).copied();
        let n = new_lines.get(i).copied();
        if o != n {
            if let Some(removed) = o {
                removed_lines += 1;
                highlights.push(PipelineChangeHighlight {
                    line: i + 1,
                    kind: "removed".into(),
                    category: classify_pipeline_line(removed).into(),
                    text: redact_data_text(removed.trim()).value,
                });
            }
            if let Some(added) = n {
                added_lines += 1;
                highlights.push(PipelineChangeHighlight {
                    line: i + 1,
                    kind: "added".into(),
                    category: classify_pipeline_line(added).into(),
                    text: redact_data_text(added.trim()).value,
                });
            }
        }
    }
    PipelineDefinitionDiff {
        binding,
        last_green_revision: last_green_revision.to_string(),
        file_path: file_path.to_string(),
        changed: added_lines > 0 || removed_lines > 0,
        added_lines,
        removed_lines,
        highlights,
    }
}

// ---------------------------------------------------------------------------
// OT-25.12: Compare sanitized parameters between manual and triggered builds
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SanitizedParamDiffRow {
    pub name: String,
    pub manual_value: Option<String>,
    pub triggered_value: Option<String>,
    pub status: String,
    pub redacted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SanitizedParamComparison {
    pub manual_binding: AttemptRevisionBinding,
    pub triggered_binding: AttemptRevisionBinding,
    pub rows: Vec<SanitizedParamDiffRow>,
    pub changed_count: usize,
    pub redacted_count: usize,
}

fn is_secret_param_name(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    [
        "token",
        "secret",
        "password",
        "passwd",
        "api_key",
        "apikey",
        "credential",
        "auth",
        "cookie",
        "bearer",
        "private_key",
    ]
    .iter()
    .any(|k| low.contains(k))
}

/// Compare parameters between a manual build and a triggered build while
/// guaranteeing secrets are never exposed in plaintext (OT-25.12).
pub fn compare_sanitized_build_parameters(
    manual_binding: AttemptRevisionBinding,
    manual_params: &BTreeMap<String, String>,
    triggered_binding: AttemptRevisionBinding,
    triggered_params: &BTreeMap<String, String>,
) -> SanitizedParamComparison {
    let mut keys: BTreeSet<&str> = BTreeSet::new();
    for k in manual_params.keys() {
        keys.insert(k.as_str());
    }
    for k in triggered_params.keys() {
        keys.insert(k.as_str());
    }
    let mut rows = Vec::new();
    let mut changed_count = 0usize;
    let mut redacted_count = 0usize;

    for key in keys {
        let raw_m = manual_params.get(key);
        let raw_t = triggered_params.get(key);
        let secret_key = is_secret_param_name(key);
        let red_m = raw_m.map(|v| redact_data_text(v));
        let red_t = raw_t.map(|v| redact_data_text(v));
        let redacted = secret_key
            || red_m
                .as_ref()
                .is_some_and(|r| r.hits.iter().any(|h| h.count > 0))
            || red_t
                .as_ref()
                .is_some_and(|r| r.hits.iter().any(|h| h.count > 0));
        if redacted {
            redacted_count += 1;
        }
        let shown_m = raw_m.map(|_| {
            if secret_key {
                "[redacted]".to_string()
            } else {
                red_m.as_ref().map(|r| r.value.clone()).unwrap_or_default()
            }
        });
        let shown_t = raw_t.map(|_| {
            if secret_key {
                "[redacted]".to_string()
            } else {
                red_t.as_ref().map(|r| r.value.clone()).unwrap_or_default()
            }
        });
        let status = match (raw_m, raw_t) {
            (Some(_), None) => {
                changed_count += 1;
                "manual_only"
            }
            (None, Some(_)) => {
                changed_count += 1;
                "triggered_only"
            }
            (Some(a), Some(b)) if a != b => {
                changed_count += 1;
                if redacted {
                    "changed_redacted"
                } else {
                    "changed"
                }
            }
            _ => "unchanged",
        };
        rows.push(SanitizedParamDiffRow {
            name: key.to_string(),
            manual_value: shown_m,
            triggered_value: shown_t,
            status: status.into(),
            redacted,
        });
    }

    SanitizedParamComparison {
        manual_binding,
        triggered_binding,
        rows,
        changed_count,
        redacted_count,
    }
}

// ---------------------------------------------------------------------------
// OT-25.13: Show inherited workflow inputs from reusable definitions
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InheritedWorkflowInput {
    pub caller_job: String,
    pub reusable_workflow: String,
    pub name: String,
    pub effective_value: Option<String>,
    pub source: String,
    pub required: bool,
    pub redacted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InheritedWorkflowInputsReport {
    pub binding: AttemptRevisionBinding,
    pub inputs: Vec<InheritedWorkflowInput>,
    pub secrets_inherited: bool,
}

fn yaml_scalar_string(v: &YamlValue) -> Option<String> {
    match v {
        YamlValue::String(s) => Some(s.clone()),
        YamlValue::Bool(b) => Some(b.to_string()),
        YamlValue::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// Resolve inherited inputs from reusable workflow definitions (`uses:` + `with:`
/// merged with `on.workflow_call.inputs`) for one `(revision, attempt)` (OT-25.13).
pub fn resolve_inherited_reusable_inputs(
    binding: AttemptRevisionBinding,
    caller_yaml: &str,
    reusable_files: &BTreeMap<String, String>,
) -> InheritedWorkflowInputsReport {
    let caller: YamlValue = serde_yaml::from_str(caller_yaml).unwrap_or(YamlValue::Null);
    let mut inputs = Vec::new();
    let mut secrets_inherited = false;

    if let Some(jobs) = caller.get("jobs").and_then(YamlValue::as_mapping) {
        for (job_k, job_v) in jobs {
            let Some(job_name) = job_k.as_str() else {
                continue;
            };
            let Some(uses) = job_v.get("uses").and_then(YamlValue::as_str) else {
                continue;
            };
            if job_v.get("secrets").and_then(YamlValue::as_str) == Some("inherit") {
                secrets_inherited = true;
            }
            let normalized_uses = uses.trim_start_matches("./");
            let reusable_yaml = reusable_files
                .get(uses)
                .or_else(|| reusable_files.get(normalized_uses));
            let caller_with = job_v.get("with").and_then(YamlValue::as_mapping);
            let mut seen_names = BTreeSet::new();

            if let Some(ry) = reusable_yaml {
                let parsed: YamlValue = serde_yaml::from_str(ry).unwrap_or(YamlValue::Null);
                let call_inputs = parsed
                    .get("on")
                    .or_else(|| parsed.get(YamlValue::Bool(true)))
                    .and_then(|o| o.get("workflow_call"))
                    .and_then(|wc| wc.get("inputs"))
                    .and_then(YamlValue::as_mapping);
                if let Some(map) = call_inputs {
                    for (ik, iv) in map {
                        let Some(name) = ik.as_str() else {
                            continue;
                        };
                        seen_names.insert(name.to_string());
                        let required = iv
                            .get("required")
                            .and_then(YamlValue::as_bool)
                            .unwrap_or(false);
                        let default_val = iv.get("default").and_then(yaml_scalar_string);
                        let override_val = caller_with
                            .and_then(|w| w.get(YamlValue::String(name.to_string())))
                            .and_then(yaml_scalar_string);
                        let (raw_val, source) = match (override_val, default_val) {
                            (Some(ov), _) => (Some(ov), "caller_override"),
                            (None, Some(dv)) => (Some(dv), "reusable_default"),
                            (None, None) if required => (None, "missing_required"),
                            (None, None) => (None, "unset_optional"),
                        };
                        let redacted = is_secret_param_name(name);
                        let effective_value = raw_val.map(|v| {
                            if redacted {
                                "[redacted]".into()
                            } else {
                                redact_data_text(&v).value
                            }
                        });
                        inputs.push(InheritedWorkflowInput {
                            caller_job: job_name.to_string(),
                            reusable_workflow: uses.to_string(),
                            name: name.to_string(),
                            effective_value,
                            source: source.into(),
                            required,
                            redacted,
                        });
                    }
                }
            }

            if let Some(with_map) = caller_with {
                for (wk, wv) in with_map {
                    let Some(name) = wk.as_str() else {
                        continue;
                    };
                    if seen_names.contains(name) {
                        continue;
                    }
                    let redacted = is_secret_param_name(name);
                    let effective_value = yaml_scalar_string(wv).map(|v| {
                        if redacted {
                            "[redacted]".into()
                        } else {
                            redact_data_text(&v).value
                        }
                    });
                    inputs.push(InheritedWorkflowInput {
                        caller_job: job_name.to_string(),
                        reusable_workflow: uses.to_string(),
                        name: name.to_string(),
                        effective_value,
                        source: "caller_override".into(),
                        required: false,
                        redacted,
                    });
                }
            }
        }
    }

    InheritedWorkflowInputsReport {
        binding,
        inputs,
        secrets_inherited,
    }
}

// ---------------------------------------------------------------------------
// OT-25.14: Estimate concurrency consumed by a proposed matrix change
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatrixSpec {
    pub axes: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub include_count: usize,
    #[serde(default)]
    pub exclude_count: usize,
    #[serde(default)]
    pub max_parallel: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatrixConcurrencyEstimate {
    pub binding: AttemptRevisionBinding,
    pub current_combinations: usize,
    pub proposed_combinations: usize,
    pub current_peak_slots: usize,
    pub proposed_peak_slots: usize,
    pub delta_slots: isize,
    pub estimated_runner_minutes_delta: i64,
    pub exceeds_pool_capacity: bool,
}

fn matrix_total_combinations(spec: &MatrixSpec) -> usize {
    let product = if spec.axes.is_empty() {
        0
    } else {
        spec.axes
            .values()
            .fold(1usize, |acc, vals| acc.saturating_mul(vals.len().max(1)))
    };
    product
        .saturating_sub(spec.exclude_count)
        .saturating_add(spec.include_count)
}

/// Estimate peak concurrency slots and runner-minutes delta for a proposed
/// matrix change weighted by the selected attempt's observed variant duration (OT-25.14).
pub fn estimate_matrix_concurrency_change(
    binding: AttemptRevisionBinding,
    current: &MatrixSpec,
    proposed: &MatrixSpec,
    observed_variant_duration_ms: i64,
    runner_pool_capacity: Option<usize>,
) -> MatrixConcurrencyEstimate {
    let current_combinations = matrix_total_combinations(current);
    let proposed_combinations = matrix_total_combinations(proposed);
    let current_peak_slots = current
        .max_parallel
        .map_or(current_combinations, |m| current_combinations.min(m));
    let proposed_peak_slots = proposed
        .max_parallel
        .map_or(proposed_combinations, |m| proposed_combinations.min(m));
    let delta_slots = (proposed_peak_slots as isize) - (current_peak_slots as isize);
    let combo_delta = (proposed_combinations as i64) - (current_combinations as i64);
    let estimated_runner_minutes_delta =
        (combo_delta * observed_variant_duration_ms.max(0)) / 60_000;
    let exceeds_pool_capacity = runner_pool_capacity.is_some_and(|cap| proposed_peak_slots > cap);

    MatrixConcurrencyEstimate {
        binding,
        current_combinations,
        proposed_combinations,
        current_peak_slots,
        proposed_peak_slots,
        delta_slots,
        estimated_runner_minutes_delta,
        exceeds_pool_capacity,
    }
}

// ---------------------------------------------------------------------------
// OT-25.15: Link a waiting job to the approval or resource it needs
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitingJobBlockerLink {
    pub job_id: String,
    pub job_name: String,
    pub blocker_kind: String,
    pub resource_name: String,
    pub action_label: String,
    pub production: bool,
    pub binding: AttemptRevisionBinding,
}

/// Link waiting/queued jobs to their exact pending deployment approval or
/// needed runner resource label (OT-25.15).
pub fn link_waiting_jobs_to_blockers(
    binding: AttemptRevisionBinding,
    jobs: &[Job],
    pending_deployments: &[Pending],
) -> Vec<WaitingJobBlockerLink> {
    link_waiting_jobs_to_blockers_with_envs(binding, jobs, pending_deployments, &BTreeMap::new())
}

/// Link waiting/queued jobs using workflow YAML `job_environments` (`job_key -> env_name`)
/// so a waiting `publish` job targeting `production` links directly to the matching
/// pending approval under its real `job_id` without producing a synthetic duplicate
/// row (OT-25.15).
pub fn link_waiting_jobs_to_blockers_with_envs(
    binding: AttemptRevisionBinding,
    jobs: &[Job],
    pending_deployments: &[Pending],
    job_environments: &BTreeMap<String, String>,
) -> Vec<WaitingJobBlockerLink> {
    let mut out = Vec::new();
    let mut matched_pending: BTreeSet<i64> = BTreeSet::new();
    let waiting_jobs_count = jobs.iter().filter(|j| j.status == "waiting").count();

    for j in jobs {
        if j.status == "waiting" {
            let env_hint = j
                .node
                .as_deref()
                .and_then(|k| job_environments.get(k))
                .or_else(|| job_environments.get(&j.name));
            let matched = env_hint
                .and_then(|want| {
                    pending_deployments
                        .iter()
                        .find(|p| p.environment.name.eq_ignore_ascii_case(want))
                })
                .or_else(|| {
                    pending_deployments.iter().find(|p| {
                        let env_low = p.environment.name.to_ascii_lowercase();
                        !env_low.is_empty() && j.name.to_ascii_lowercase().contains(&env_low)
                    })
                })
                .or_else(|| {
                    if pending_deployments.len() == 1 && waiting_jobs_count == 1 {
                        Some(&pending_deployments[0])
                    } else {
                        None
                    }
                });

            if let Some(p) = matched {
                matched_pending.insert(p.environment.id);
                out.push(WaitingJobBlockerLink {
                    job_id: j.id.to_string(),
                    job_name: j.name.clone(),
                    blocker_kind: "environment_approval".into(),
                    resource_name: p.environment.name.clone(),
                    action_label: if p.current_user_can_approve {
                        format!(
                            "Review approval for {} (blocks {})",
                            p.environment.name, j.name
                        )
                    } else {
                        format!(
                            "Awaiting authorized reviewer for {} (blocks {})",
                            p.environment.name, j.name
                        )
                    },
                    production: p.production,
                    binding: binding.clone(),
                });
            } else {
                let resource = env_hint
                    .cloned()
                    .or_else(|| j.labels.first().cloned())
                    .unwrap_or_else(|| "unconfirmed".into());
                out.push(WaitingJobBlockerLink {
                    job_id: j.id.to_string(),
                    job_name: j.name.clone(),
                    blocker_kind: "unconfirmed_wait".into(),
                    resource_name: resource,
                    action_label: format!("Waiting on unconfirmed approval or lock for {}", j.name),
                    production: false,
                    binding: binding.clone(),
                });
            }
        } else if j.status == "queued" {
            let label = j
                .labels
                .first()
                .cloned()
                .unwrap_or_else(|| "default-runner".into());
            out.push(WaitingJobBlockerLink {
                job_id: j.id.to_string(),
                job_name: j.name.clone(),
                blocker_kind: "runner_label_capacity".into(),
                resource_name: label.clone(),
                action_label: format!("Waiting for runner label \"{label}\""),
                production: false,
                binding: binding.clone(),
            });
        }
    }

    // Any remaining pending deployments that didn't match a materialized waiting job
    // still appear at the front so approvals are never hidden.
    let mut unmatched_pending = Vec::new();
    for p in pending_deployments {
        if matched_pending.contains(&p.environment.id) {
            continue;
        }
        unmatched_pending.push(WaitingJobBlockerLink {
            job_id: format!("env:{}", p.environment.id),
            job_name: format!("Deploy to {}", p.environment.name),
            blocker_kind: "environment_approval".into(),
            resource_name: p.environment.name.clone(),
            action_label: if p.current_user_can_approve {
                format!("Review approval for {}", p.environment.name)
            } else {
                format!("Awaiting authorized reviewer for {}", p.environment.name)
            },
            production: p.production,
            binding: binding.clone(),
        });
    }
    unmatched_pending.extend(out);
    unmatched_pending
}

// ---------------------------------------------------------------------------
// OT-25.20: Offer artifact expiry reminders for unresolved investigations
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvestigationArtifactInput {
    pub investigation_id: String,
    pub resolved: bool,
    pub artifact_name: String,
    pub expires_at_ms: i64,
    pub revision: String,
    pub attempt: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactExpiryReminder {
    pub investigation_id: String,
    pub artifact_name: String,
    pub urgency: String,
    pub remaining_hours: i64,
    pub revision: String,
    pub attempt: u64,
    pub recommended_action: String,
}

/// Compute expiry reminders for artifacts belonging to unresolved
/// investigations, pinning each reminder to its `(revision, attempt)` (OT-25.20).
pub fn compute_artifact_expiry_reminders(
    items: &[InvestigationArtifactInput],
    now_ms: i64,
) -> Vec<ArtifactExpiryReminder> {
    let mut out = Vec::new();
    for item in items {
        if item.resolved {
            continue;
        }
        let rem_ms = item.expires_at_ms - now_ms;
        let remaining_hours = rem_ms / 3_600_000;
        let (urgency, action) = if rem_ms <= 0 {
            (
                "expired",
                "Artifact already expired; re-run or capture locally.",
            )
        } else if remaining_hours <= 24 {
            (
                "critical",
                "Download & pin artifact before it expires within 24h.",
            )
        } else if remaining_hours <= 72 {
            ("soon", "Download artifact soon; expires within 72h.")
        } else {
            continue;
        };
        out.push(ArtifactExpiryReminder {
            investigation_id: item.investigation_id.clone(),
            artifact_name: item.artifact_name.clone(),
            urgency: urgency.into(),
            remaining_hours,
            revision: item.revision.clone(),
            attempt: item.attempt,
            recommended_action: action.into(),
        });
    }
    out.sort_by_key(|r| r.remaining_hours);
    out
}

// ---------------------------------------------------------------------------
// OT-25.23: Let users watch just the checks blocking one PR
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrBlockingCheckEntry {
    pub check_name: String,
    /// Verified GitHub Actions workflow run ID (`None` when unavailable or non-Actions check).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<i64>,
    /// Underlying GitHub Check Run ID when sourced from the Checks API.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_run_id: Option<i64>,
    /// Verified workflow run attempt (`None` when attempt metadata could not be verified).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<i64>,
    pub revision: String,
    pub status: String,
    pub conclusion: Option<String>,
    pub blocking: bool,
    pub stale_revision: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrBlockingChecksWatch {
    pub pr_number: i64,
    pub pr_head_sha: String,
    pub merge_state: String,
    pub blocking_checks: Vec<PrBlockingCheckEntry>,
    pub ignored_non_blocking: usize,
    pub stale_checks_excluded: usize,
}

/// Filter CI checks down to only the required/blocking checks for one PR at
/// its exact head revision and latest attempt (OT-25.23).
pub fn filter_pr_blocking_checks(
    pr_number: i64,
    pr_head_sha: &str,
    required_check_names: &[String],
    runs_with_jobs: &[(RunSummary, Vec<Job>)],
) -> PrBlockingChecksWatch {
    let required: BTreeSet<String> = required_check_names
        .iter()
        .map(|s| s.to_ascii_lowercase())
        .collect();
    let mut latest_by_name: BTreeMap<String, PrBlockingCheckEntry> = BTreeMap::new();
    let mut ignored_non_blocking = 0usize;
    let mut stale_checks_excluded = 0usize;

    for (run, jobs) in runs_with_jobs {
        let same_rev = run.head_sha == pr_head_sha;
        for j in jobs {
            let is_required = required.contains(&j.name.to_ascii_lowercase())
                || required.contains(&run.name.to_ascii_lowercase());
            if !is_required {
                ignored_non_blocking += 1;
                continue;
            }
            if !same_rev {
                stale_checks_excluded += 1;
                continue;
            }
            let entry = PrBlockingCheckEntry {
                check_name: j.name.clone(),
                run_id: Some(run.id),
                check_run_id: Some(j.id),
                attempt: Some(j.run_attempt),
                revision: run.head_sha.clone(),
                status: j.status.clone(),
                conclusion: j.conclusion.clone(),
                blocking: true,
                stale_revision: false,
            };
            let key = j.name.to_ascii_lowercase();
            let replace = latest_by_name
                .get(&key)
                .is_none_or(|prev| entry.attempt.unwrap_or(0) >= prev.attempt.unwrap_or(0));
            if replace {
                latest_by_name.insert(key, entry);
            }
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
    } else if any_pending || blocking_checks.len() < required.len() {
        "pending"
    } else {
        "ready"
    };

    PrBlockingChecksWatch {
        pr_number,
        pr_head_sha: pr_head_sha.to_string(),
        merge_state: merge_state.into(),
        blocking_checks,
        ignored_non_blocking,
        stale_checks_excluded,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runs::Environment;

    fn mk_binding(id: &str, rev: &str, attempt: u64) -> AttemptRevisionBinding {
        AttemptRevisionBinding {
            build_id: id.into(),
            revision: rev.into(),
            attempt,
        }
    }

    fn mk_job(id: i64, name: &str, status: &str, conclusion: Option<&str>, attempt: i64) -> Job {
        Job {
            id,
            name: name.into(),
            status: status.into(),
            conclusion: conclusion.map(str::to_string),
            created_at: None,
            started_at: None,
            completed_at: None,
            duration_ms: None,
            runner_name: None,
            labels: vec!["ubuntu-24.04".into()],
            html_url: format!("https://github.com/acme/shop/actions/runs/1/job/{id}"),
            run_attempt: attempt,
            steps: vec![],
            log: "available",
            node: Some(name.into()),
        }
    }

    #[test]
    fn matrix_attempt_logs_and_conditional_skips_preserve_attempt_and_revision() {
        let mut archive = AttemptMatrixLogArchive::default();
        let rev_a = "aaaa111122223333444455556666777788889999";
        archive.record(MatrixAttemptLogRecord {
            key: MatrixAttemptLogKey {
                repo: "acme/shop".into(),
                run_id: 500,
                attempt: 1,
                matrix_entry: "test (ubuntu-24.04, 20)".into(),
                revision: rev_a.into(),
            },
            job_id: 1001,
            conclusion: Some("failure".into()),
            log_text: "attempt 1 failed on socket timeout".into(),
        });
        archive.record(MatrixAttemptLogRecord {
            key: MatrixAttemptLogKey {
                repo: "acme/shop".into(),
                run_id: 500,
                attempt: 2,
                matrix_entry: "test (ubuntu-24.04, 20)".into(),
                revision: rev_a.into(),
            },
            job_id: 1002,
            conclusion: Some("success".into()),
            log_text: "attempt 2 passed".into(),
        });
        let attempts =
            archive.attempts_for_matrix_entry("acme/shop", 500, "test (ubuntu-24.04, 20)");
        assert_eq!(attempts.len(), 2);
        assert!(attempts[0].log_text.contains("attempt 1 failed"));
        assert!(attempts[1].log_text.contains("attempt 2 passed"));

        let wf = r#"
name: CI
on: [push, pull_request]
jobs:
  release:
    if: github.event_name == 'push'
    runs-on: ubuntu-24.04
"#;
        let skips = explain_conditional_skipped_jobs(
            mk_binding("500", rev_a, 1),
            wf,
            "pull_request",
            Some("feat/x"),
            &[mk_job(10, "release", "completed", Some("skipped"), 1)],
        );
        assert_eq!(skips.len(), 1);
        assert_eq!(skips[0].category, "event_filter");
        assert!(skips[0].reason.contains("pull_request"));

        // OT-25.10 regression: a push job with `if: github.event_name == 'push'` skipped because
        // `needs: setup` failed must report `upstream_failed`, NOT `event_filter`.
        let wf_dep = r#"
name: CI
on: [push]
jobs:
  setup:
    runs-on: ubuntu-24.04
  deploy:
    needs: setup
    if: github.event_name == 'push'
    runs-on: ubuntu-24.04
  canary:
    if: github.event_name == 'push' && vars.ENABLE_CANARY == '1'
    runs-on: ubuntu-24.04
"#;
        let mut setup_job = mk_job(1, "setup", "completed", Some("failure"), 1);
        setup_job.node = Some("setup".into());
        let mut deploy_job = mk_job(2, "deploy", "completed", Some("skipped"), 1);
        deploy_job.node = Some("deploy".into());
        let mut canary_job = mk_job(3, "canary", "completed", Some("skipped"), 1);
        canary_job.node = Some("canary".into());
        let dep_skips = explain_conditional_skipped_jobs(
            mk_binding("501", rev_a, 1),
            wf_dep,
            "push",
            Some("main"),
            &[setup_job, deploy_job, canary_job],
        );
        let deploy_exp = dep_skips.iter().find(|s| s.job_key == "deploy").unwrap();
        assert_eq!(deploy_exp.category, "upstream_failed");
        assert!(deploy_exp.reason.contains("setup"));

        // Unresolved expression whose event comparison matched must report `unknown`, NOT `event_filter`.
        let canary_exp = dep_skips.iter().find(|s| s.job_key == "canary").unwrap();
        assert_eq!(canary_exp.category, "unknown");
    }

    #[test]
    fn pipeline_diff_sanitized_params_reusable_inputs_and_matrix_concurrency() {
        let b1 = mk_binding("run-1", "aaaa111122223333444455556666777788889999", 1);
        let b2 = mk_binding("run-2", "bbbb111122223333444455556666777788889999", 2);

        let diff = diff_pipeline_definitions_since_green(
            b1.clone(),
            "0000green",
            ".github/workflows/ci.yml",
            "runs-on: ubuntu-22.04\n",
            "runs-on: ubuntu-24.04\n",
        );
        assert!(diff.changed);
        assert_eq!(diff.highlights[0].category, "runner");

        let mut manual = BTreeMap::new();
        manual.insert("env".into(), "staging".into());
        manual.insert(
            "api_token".into(),
            "ghp_secret_manual_value_1234567890".into(),
        );
        let mut triggered = BTreeMap::new();
        triggered.insert("env".into(), "prod".into());
        triggered.insert(
            "api_token".into(),
            "ghp_secret_triggered_value_9999999".into(),
        );
        let cmp = compare_sanitized_build_parameters(b1.clone(), &manual, b2.clone(), &triggered);
        assert_eq!(cmp.changed_count, 2);
        let tok_row = cmp.rows.iter().find(|r| r.name == "api_token").unwrap();
        assert!(tok_row.redacted);
        assert_eq!(tok_row.manual_value.as_deref(), Some("[redacted]"));
        assert_eq!(tok_row.status, "changed_redacted");

        let caller = r#"
jobs:
  call-build:
    uses: ./.github/workflows/reusable.yml
    with:
      node_version: "22"
    secrets: inherit
"#;
        let mut reusables = BTreeMap::new();
        reusables.insert(
            "./.github/workflows/reusable.yml".into(),
            r#"
on:
  workflow_call:
    inputs:
      node_version:
        default: "20"
      cache_mode:
        default: "full"
"#
            .into(),
        );
        let inherited = resolve_inherited_reusable_inputs(b2.clone(), caller, &reusables);
        assert!(inherited.secrets_inherited);
        assert_eq!(inherited.inputs.len(), 2);
        assert!(inherited
            .inputs
            .iter()
            .any(|i| i.name == "cache_mode" && i.source == "reusable_default"));
        assert!(inherited
            .inputs
            .iter()
            .any(|i| i.name == "node_version" && i.source == "caller_override"));

        let cur = MatrixSpec {
            axes: BTreeMap::from([("os".into(), vec!["ubuntu".into(), "macos".into()])]),
            include_count: 0,
            exclude_count: 0,
            max_parallel: None,
        };
        let prop = MatrixSpec {
            axes: BTreeMap::from([
                (
                    "os".into(),
                    vec!["ubuntu".into(), "macos".into(), "windows".into()],
                ),
                ("node".into(), vec!["20".into(), "22".into()]),
            ]),
            include_count: 0,
            exclude_count: 1,
            max_parallel: Some(4),
        };
        let est = estimate_matrix_concurrency_change(b2, &cur, &prop, 120_000, Some(3));
        assert_eq!(est.current_combinations, 2);
        assert_eq!(est.proposed_combinations, 5);
        assert_eq!(est.proposed_peak_slots, 4);
        assert!(est.exceeds_pool_capacity);
    }

    #[test]
    fn waiting_blockers_expiry_reminders_and_pr_blocking_watch() {
        let b = mk_binding("run-9", "cccc111122223333444455556666777788889999", 2);
        let links = link_waiting_jobs_to_blockers(
            b.clone(),
            &[mk_job(55, "deploy-prod", "queued", None, 2)],
            &[Pending {
                environment: Environment {
                    id: 7,
                    name: "production".into(),
                    html_url: None,
                },
                wait_timer: 0,
                wait_timer_started_at: None,
                current_user_can_approve: true,
                reviewers: vec![],
                production: true,
            }],
        );
        assert_eq!(links.len(), 2);
        assert_eq!(links[0].blocker_kind, "environment_approval");
        assert_eq!(links[1].blocker_kind, "runner_label_capacity");

        let now_ms = 1_700_000_000_000i64;
        let reminders = compute_artifact_expiry_reminders(
            &[
                InvestigationArtifactInput {
                    investigation_id: "inv-1".into(),
                    resolved: false,
                    artifact_name: "crash-dump.zip".into(),
                    expires_at_ms: now_ms + 6 * 3_600_000,
                    revision: b.revision.clone(),
                    attempt: 2,
                },
                InvestigationArtifactInput {
                    investigation_id: "inv-2".into(),
                    resolved: true,
                    artifact_name: "old.zip".into(),
                    expires_at_ms: now_ms + 2 * 3_600_000,
                    revision: b.revision.clone(),
                    attempt: 1,
                },
            ],
            now_ms,
        );
        assert_eq!(reminders.len(), 1);
        assert_eq!(reminders[0].urgency, "critical");

        let run_head = RunSummary {
            id: 90,
            repo: "acme/shop".into(),
            workflow_id: 1,
            name: "CI".into(),
            display_title: "PR #42".into(),
            run_number: 90,
            run_attempt: 2,
            event: "pull_request".into(),
            status: "completed".into(),
            conclusion: Some("failure".into()),
            head_branch: Some("feat/pr".into()),
            head_sha: b.revision.clone(),
            actor: None,
            created_at: "2026-04-01T10:00:00Z".into(),
            run_started_at: None,
            updated_at: "2026-04-01T10:05:00Z".into(),
            duration_ms: Some(300_000),
            html_url: "https://github.com/acme/shop/actions/runs/90".into(),
        };
        let run_stale = RunSummary {
            id: 89,
            head_sha: "oldsha0000".into(),
            ..run_head.clone()
        };
        let watch = filter_pr_blocking_checks(
            42,
            &b.revision,
            &["unit-tests".into(), "build".into()],
            &[
                (
                    run_head,
                    vec![
                        mk_job(1, "unit-tests", "completed", Some("failure"), 2),
                        mk_job(2, "build", "completed", Some("success"), 2),
                        mk_job(3, "docs-preview", "completed", Some("success"), 2),
                    ],
                ),
                (
                    run_stale,
                    vec![mk_job(4, "unit-tests", "completed", Some("success"), 1)],
                ),
            ],
        );
        assert_eq!(watch.merge_state, "blocked");
        assert_eq!(watch.blocking_checks.len(), 2);
        assert_eq!(watch.ignored_non_blocking, 1);
        assert_eq!(watch.stale_checks_excluded, 1);
    }

    #[test]
    fn links_waiting_publish_job_directly_to_production_approval_without_duplicates() {
        let b = mk_binding("run-10", "dddd111122223333444455556666777788889999", 1);
        let yaml = r#"
jobs:
  publish:
    environment:
      name: production
    runs-on: ubuntu-latest
"#;
        let envs = extract_job_environments(yaml);
        assert_eq!(envs.get("publish").map(String::as_str), Some("production"));

        let waiting_publish = mk_job(701, "publish", "waiting", None, 1);
        let pending = vec![Pending {
            environment: Environment {
                id: 99,
                name: "production".into(),
                html_url: None,
            },
            wait_timer: 0,
            wait_timer_started_at: None,
            current_user_can_approve: true,
            reviewers: vec![],
            production: true,
        }];
        let links =
            link_waiting_jobs_to_blockers_with_envs(b.clone(), &[waiting_publish], &pending, &envs);
        assert_eq!(
            links.len(),
            1,
            "must not duplicate into synthetic Deploy + generic lock"
        );
        assert_eq!(links[0].job_id, "701");
        assert_eq!(links[0].job_name, "publish");
        assert_eq!(links[0].blocker_kind, "environment_approval");
        assert_eq!(links[0].resource_name, "production");
        assert!(links[0].production);

        // Waiting job without any matching approval is marked unconfirmed_wait.
        let unconfirmed = link_waiting_jobs_to_blockers_with_envs(
            b,
            &[mk_job(702, "orphan-wait", "waiting", None, 1)],
            &[],
            &BTreeMap::new(),
        );
        assert_eq!(unconfirmed.len(), 1);
        assert_eq!(unconfirmed[0].blocker_kind, "unconfirmed_wait");
    }

    #[test]
    fn extracts_workflow_dispatch_inputs_and_redacts_secrets() {
        let yaml = r#"
on:
  workflow_dispatch:
    inputs:
      release_channel:
        default: canary
      deploy_token:
        default: ""
"#;
        let run_json = serde_json::json!({
            "event": "workflow_dispatch",
            "inputs": {
                "release_channel": "stable",
                "deploy_token": "ghp_secretvalue1234567890abcdef"
            }
        });
        let inputs = extract_workflow_dispatch_inputs(&run_json, Some(yaml));
        assert!(inputs.contains(&("release_channel".into(), "stable".into())));
        assert!(inputs.contains(&("deploy_token".into(), "[redacted]".into())));
    }
}
