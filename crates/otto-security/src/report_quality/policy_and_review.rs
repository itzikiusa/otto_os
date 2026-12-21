//! Sanitized export removal previews, repository-move link relocation, policy
//! threshold outcome comparisons, decisive CI exceptions, independent reviewer
//! confidence, and maintainer-attached internal remediation guidance
//! (OT-18.20, OT-18.21, OT-18.22, OT-18.23, OT-18.24, OT-18.25).

use std::collections::{BTreeMap, BTreeSet};

use otto_core::redact::redact_text;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::report_quality::{
    detect_duplicate_links, trace_ref_for_finding, ReportTraceRef, TraceDisposition,
};
use crate::{ScanDetail, Severity};

// ---------------------------------------------------------------------------
// OT-18.20: Preview data removed from a sanitized report export
// ---------------------------------------------------------------------------

/// Category of sensitive data stripped during sanitized export.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RedactionCategory {
    WorkstationPath,
    SecretOrCredential,
    ReviewerIdentityOrNote,
    InternalRepositoryUri,
}

/// One itemized datum removed or masked during sanitized export preview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SanitizedRemovalItem {
    pub field_path: String,
    pub category: RedactionCategory,
    pub reason: String,
    pub masked_original: String,
    pub replacement: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace: Option<ReportTraceRef>,
}

/// Non-destructive sanitized export preview plus complete removal manifest (OT-18.20).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SanitizedExportPreview {
    pub report_id: String,
    pub sanitized_payload: Value,
    pub removed_items: Vec<SanitizedRemovalItem>,
    pub total_removed: usize,
}

fn mask_preview(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() <= 8 {
        return "***".to_owned();
    }
    let start: String = trimmed.chars().take(4).collect();
    let end: String = trimmed
        .chars()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("{start}…{end}")
}

fn looks_like_abs_path(raw: &str) -> bool {
    raw.starts_with('/')
        || (raw.len() >= 3
            && raw.as_bytes()[1] == b':'
            && (raw.as_bytes()[2] == b'\\' || raw.as_bytes()[2] == b'/'))
}

/// Build a sanitized export payload and itemized manifest of every removed or
/// masked datum while keeping finding identities and dispositions traceable
/// to the original report (OT-18.20).
pub fn preview_sanitized_export(scan: &ScanDetail) -> SanitizedExportPreview {
    let dup_links = detect_duplicate_links(scan);
    let mut removed_items = Vec::new();
    let mut sanitized_findings = Vec::with_capacity(scan.findings.len());

    for (idx, root) in scan.scan.scanned_roots.iter().enumerate() {
        if looks_like_abs_path(root) {
            removed_items.push(SanitizedRemovalItem {
                field_path: format!("scan.scanned_roots[{idx}]"),
                category: RedactionCategory::WorkstationPath,
                reason: "Workstation absolute path stripped for external export.".to_owned(),
                masked_original: mask_preview(root),
                replacement: format!("ROOT_{idx}"),
                trace: None,
            });
        }
    }

    for (idx, vcs) in scan.scan.vcs_provenance.iter().enumerate() {
        if let Some(uri) = &vcs.repository_uri {
            if uri.contains('@') || uri.contains("internal") || uri.contains(".local") {
                removed_items.push(SanitizedRemovalItem {
                    field_path: format!("scan.vcs_provenance[{idx}].repository_uri"),
                    category: RedactionCategory::InternalRepositoryUri,
                    reason: "Internal or credentialed repository URI redacted.".to_owned(),
                    masked_original: mask_preview(uri),
                    replacement: "[redacted-repository-uri]".to_owned(),
                    trace: None,
                });
            }
        }
    }

    for (idx, finding) in scan.findings.iter().enumerate() {
        let trace = trace_ref_for_finding(scan, finding, &dup_links);
        let sanitized_root = if looks_like_abs_path(&finding.root) {
            let root_slot = scan
                .scan
                .scanned_roots
                .iter()
                .position(|r| r == &finding.root)
                .map(|i| format!("ROOT_{i}"))
                .unwrap_or_else(|| "ROOT_0".to_owned());
            removed_items.push(SanitizedRemovalItem {
                field_path: format!("findings[{idx}].root"),
                category: RedactionCategory::WorkstationPath,
                reason: "Absolute filesystem root replaced with portable ROOT_n base ID."
                    .to_owned(),
                masked_original: mask_preview(&finding.root),
                replacement: root_slot.clone(),
                trace: Some(trace.clone()),
            });
            root_slot
        } else {
            finding.root.clone()
        };

        let redacted_desc = redact_text(&finding.description).value;
        if redacted_desc != finding.description {
            removed_items.push(SanitizedRemovalItem {
                field_path: format!("findings[{idx}].description"),
                category: RedactionCategory::SecretOrCredential,
                reason: "Secret or credential pattern redacted from finding description."
                    .to_owned(),
                masked_original: mask_preview(&finding.description),
                replacement: "[redacted]".to_owned(),
                trace: Some(trace.clone()),
            });
        }

        for (s_idx, sup) in finding.suppressions.iter().enumerate() {
            if let Some(author) = &sup.author {
                removed_items.push(SanitizedRemovalItem {
                    field_path: format!("findings[{idx}].suppressions[{s_idx}].author"),
                    category: RedactionCategory::ReviewerIdentityOrNote,
                    reason: "Internal reviewer/author identifier stripped from sanitized export."
                        .to_owned(),
                    masked_original: mask_preview(author),
                    replacement: "[redacted-author]".to_owned(),
                    trace: Some(trace.clone()),
                });
            }
        }

        if let Some(note) = scan.annotations.suppressions.get(&finding.fingerprint) {
            removed_items.push(SanitizedRemovalItem {
                field_path: format!("annotations.suppressions[{}]", finding.fingerprint),
                category: RedactionCategory::ReviewerIdentityOrNote,
                reason: "Internal free-text review rationale omitted from sanitized export."
                    .to_owned(),
                masked_original: mask_preview(note),
                replacement: "[omitted]".to_owned(),
                trace: Some(trace.clone()),
            });
        }

        sanitized_findings.push(json!({
            "fingerprint": finding.fingerprint,
            "rule": finding.rule,
            "engine": finding.engine,
            "severity": finding.severity,
            "root": sanitized_root,
            "path": finding.path,
            "line": finding.line,
            "disposition": trace.disposition,
            "duplicate_of": trace.duplicate_of,
            "description": redacted_desc,
        }));
    }

    let total_removed = removed_items.len();
    let sanitized_payload = json!({
        "report_id": scan.scan.id,
        "created_at": scan.scan.created_at,
        "sanitized": true,
        "findings": sanitized_findings,
    });

    SanitizedExportPreview {
        report_id: scan.scan.id.clone(),
        sanitized_payload,
        removed_items,
        total_removed,
    }
}

// ---------------------------------------------------------------------------
// OT-18.21: Keep evidence links valid after moving a repository
// ---------------------------------------------------------------------------

/// Mapping describing a repository relocation (local root and/or remote URI).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoMoveMapping {
    pub old_root: String,
    pub new_root: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_repo_uri: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_repo_uri: Option<String>,
}

/// Evidence link rebased after a repository move with validation status (OT-18.21).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelocatedEvidenceLink {
    pub trace: ReportTraceRef,
    pub original_root: String,
    pub relocated_root: String,
    pub relative_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relocated_repo_uri: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permalink: Option<String>,
    pub relocated_step_paths: Vec<String>,
    pub valid: bool,
}

fn norm_dir(raw: &str) -> &str {
    raw.trim_end_matches('/')
}

/// Rebase all finding evidence links and trace steps across repository moves
/// while validating link safety (rejecting path traversal) and preserving
/// traceability for open, duplicate, and resolved findings (OT-18.21).
pub fn relocate_evidence_links(
    scan: &ScanDetail,
    mappings: &[RepoMoveMapping],
) -> Vec<RelocatedEvidenceLink> {
    let dup_links = detect_duplicate_links(scan);

    let vcs_for_root = |root: &str| {
        let norm = norm_dir(root);
        let idx = scan
            .scan
            .scanned_roots
            .iter()
            .position(|r| norm_dir(r) == norm);
        match idx {
            Some(i) => scan.scan.vcs_provenance.get(i),
            None if scan.scan.vcs_provenance.len() == 1 => scan.scan.vcs_provenance.first(),
            None => None,
        }
    };

    let map_root = |root: &str| -> String {
        mappings
            .iter()
            .find(|m| norm_dir(&m.old_root) == norm_dir(root))
            .map(|m| m.new_root.clone())
            .unwrap_or_else(|| root.to_owned())
    };

    scan.findings
        .iter()
        .map(|finding| {
            let trace = trace_ref_for_finding(scan, finding, &dup_links);
            let root_vcs = vcs_for_root(&finding.root);
            let commit = root_vcs.and_then(|v| v.revision_id.as_deref());
            let matched = mappings
                .iter()
                .find(|m| norm_dir(&m.old_root) == norm_dir(&finding.root));
            let relocated_root = matched
                .map(|m| m.new_root.clone())
                .unwrap_or_else(|| finding.root.clone());
            let relocated_repo_uri = matched
                .and_then(|m| m.new_repo_uri.clone())
                .or_else(|| root_vcs.and_then(|v| v.repository_uri.clone()));

            let rel = finding.path.trim_start_matches("./").to_owned();
            let safe_rel =
                !rel.is_empty() && !rel.starts_with('/') && !rel.split('/').any(|seg| seg == "..");
            let permalink = match (relocated_repo_uri.as_deref(), commit, safe_rel) {
                (Some(uri), Some(sha), true) => {
                    let base = uri.trim_end_matches('/').trim_end_matches(".git");
                    let line_frag = finding.line.map(|l| format!("#L{l}")).unwrap_or_default();
                    Some(format!("{base}/blob/{sha}/{rel}{line_frag}"))
                }
                _ => None,
            };

            let relocated_step_paths = finding
                .reachability
                .as_ref()
                .map(|r| {
                    r.steps
                        .iter()
                        .filter_map(|s| {
                            let clean = s.path.as_deref()?.trim_start_matches("./");
                            if clean.is_empty() {
                                return None;
                            }
                            let step_root_orig = s
                                .root_index
                                .and_then(|i| scan.scan.scanned_roots.get(i))
                                .map(String::as_str)
                                .unwrap_or(&finding.root);
                            let step_root_relocated = map_root(step_root_orig);
                            Some(format!("{}/{}", norm_dir(&step_root_relocated), clean))
                        })
                        .collect()
                })
                .unwrap_or_default();

            RelocatedEvidenceLink {
                trace,
                original_root: finding.root.clone(),
                relocated_root,
                relative_path: rel,
                line: finding.line,
                relocated_repo_uri,
                permalink,
                relocated_step_paths,
                valid: safe_rel,
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// OT-18.22: Compare policy outcomes under a proposed threshold change
// ---------------------------------------------------------------------------

/// Policy threshold configuration for CI gate evaluation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyThresholds {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_critical: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_high: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_medium: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_open: Option<usize>,
}

/// Evaluation of one threshold check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThresholdCheckOutcome {
    pub metric: String,
    pub actual: usize,
    pub limit: usize,
    pub passed: bool,
}

/// Evaluation outcome of a policy on a report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyEvaluation {
    pub policy_name: String,
    pub passed: bool,
    pub exit_code: i32,
    pub checks: Vec<ThresholdCheckOutcome>,
    pub counted_traces: Vec<ReportTraceRef>,
    pub excluded_traces: Vec<ReportTraceRef>,
}

/// Comparison between current and proposed threshold policies (OT-18.22).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyThresholdComparison {
    pub report_id: String,
    pub current: PolicyEvaluation,
    pub proposed: PolicyEvaluation,
    pub outcome_changed: bool,
    pub transition: String,
    pub newly_failing_metrics: Vec<String>,
    pub newly_passing_metrics: Vec<String>,
    pub decisive_traces: Vec<ReportTraceRef>,
}

fn evaluate_policy(
    scan: &ScanDetail,
    policy: &PolicyThresholds,
    honor_exceptions: bool,
) -> PolicyEvaluation {
    let dup_links = detect_duplicate_links(scan);
    let mut counted_traces = Vec::new();
    let mut excluded_traces = Vec::new();
    let mut crit = 0usize;
    let mut high = 0usize;
    let mut med = 0usize;
    let mut open = 0usize;

    for finding in &scan.findings {
        let trace = trace_ref_for_finding(scan, finding, &dup_links);
        // Never double-count duplicates or count already-resolved items.
        if trace.disposition == TraceDisposition::Duplicate
            || trace.disposition == TraceDisposition::Resolved
        {
            excluded_traces.push(trace);
            continue;
        }
        let suppressed_by_exception = matches!(
            trace.disposition,
            TraceDisposition::AcceptedRisk
                | TraceDisposition::Deferred
                | TraceDisposition::FalsePositive
                | TraceDisposition::Suppressed
        ) || finding.is_policy_suppressed();

        if honor_exceptions && suppressed_by_exception {
            excluded_traces.push(trace);
            continue;
        }

        open += 1;
        match finding.severity {
            Severity::Critical => crit += 1,
            Severity::High => high += 1,
            Severity::Medium => med += 1,
            Severity::Low | Severity::Unknown => {}
        }
        counted_traces.push(trace);
    }

    let mut checks = Vec::new();
    if let Some(limit) = policy.max_critical {
        checks.push(ThresholdCheckOutcome {
            metric: "max_critical".to_owned(),
            actual: crit,
            limit,
            passed: crit <= limit,
        });
    }
    if let Some(limit) = policy.max_high {
        checks.push(ThresholdCheckOutcome {
            metric: "max_high".to_owned(),
            actual: high,
            limit,
            passed: high <= limit,
        });
    }
    if let Some(limit) = policy.max_medium {
        checks.push(ThresholdCheckOutcome {
            metric: "max_medium".to_owned(),
            actual: med,
            limit,
            passed: med <= limit,
        });
    }
    if let Some(limit) = policy.max_open {
        checks.push(ThresholdCheckOutcome {
            metric: "max_open".to_owned(),
            actual: open,
            limit,
            passed: open <= limit,
        });
    }

    let passed = checks.iter().all(|c| c.passed);
    PolicyEvaluation {
        policy_name: policy.name.clone(),
        passed,
        exit_code: if passed { 0 } else { 1 },
        checks,
        counted_traces,
        excluded_traces,
    }
}

/// Compare CI policy outcomes under `current_policy` vs `proposed_policy`,
/// excluding resolved items and avoiding duplicate double-counting while
/// retaining full report traceability (OT-18.22).
pub fn compare_policy_thresholds(
    scan: &ScanDetail,
    current_policy: &PolicyThresholds,
    proposed_policy: &PolicyThresholds,
) -> PolicyThresholdComparison {
    let current = evaluate_policy(scan, current_policy, true);
    let proposed = evaluate_policy(scan, proposed_policy, true);
    let outcome_changed = current.passed != proposed.passed;
    let transition = match (current.passed, proposed.passed) {
        (true, false) => "pass_to_fail".to_owned(),
        (false, true) => "fail_to_pass".to_owned(),
        (true, true) => "pass_unchanged".to_owned(),
        (false, false) => "fail_unchanged".to_owned(),
    };

    let cur_map: BTreeMap<&str, bool> = current
        .checks
        .iter()
        .map(|c| (c.metric.as_str(), c.passed))
        .collect();
    let mut newly_failing = Vec::new();
    let mut newly_passing = Vec::new();
    for check in &proposed.checks {
        let prev = cur_map.get(check.metric.as_str()).copied().unwrap_or(true);
        if prev && !check.passed {
            newly_failing.push(check.metric.clone());
        } else if !prev && check.passed {
            newly_passing.push(check.metric.clone());
        }
    }

    let failing_set: BTreeSet<&str> = newly_failing.iter().map(String::as_str).collect();
    let decisive_traces: Vec<ReportTraceRef> = proposed
        .counted_traces
        .iter()
        .filter(|t| {
            failing_set.contains("max_open")
                || (failing_set.contains("max_critical") && t.severity == Severity::Critical)
                || (failing_set.contains("max_high") && t.severity == Severity::High)
                || (failing_set.contains("max_medium") && t.severity == Severity::Medium)
        })
        .cloned()
        .collect();

    PolicyThresholdComparison {
        report_id: scan.scan.id.clone(),
        current,
        proposed,
        outcome_changed,
        transition,
        newly_failing_metrics: newly_failing,
        newly_passing_metrics: newly_passing,
        decisive_traces,
    }
}

// ---------------------------------------------------------------------------
// OT-18.23: Show which exceptions changed the CI exit result
// ---------------------------------------------------------------------------

/// One active exception/waiver that altered the CI gate exit code (OT-18.23).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisiveException {
    pub trace: ReportTraceRef,
    pub source_file: String,
    pub justification: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    pub flipped_metrics: Vec<String>,
}

/// Audit showing whether and which active exceptions changed the CI exit code (OT-18.23).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiExceptionImpact {
    pub report_id: String,
    pub exit_code_without_exceptions: i32,
    pub exit_code_with_exceptions: i32,
    pub exit_result_changed: bool,
    pub decisive_exceptions: Vec<DecisiveException>,
    pub summary: String,
}

/// Evaluate `policy` with and without active exceptions and return the exact
/// exceptions that changed the CI exit result, traceable to original findings
/// and dispositions (OT-18.23).
pub fn identify_decisive_exceptions(
    scan: &ScanDetail,
    policy: &PolicyThresholds,
) -> CiExceptionImpact {
    let without = evaluate_policy(scan, policy, false);
    let with = evaluate_policy(scan, policy, true);
    let exit_result_changed = without.exit_code != with.exit_code;

    let flipped_metrics: Vec<String> = without
        .checks
        .iter()
        .zip(with.checks.iter())
        .filter(|(a, b)| !a.passed && b.passed)
        .map(|(a, _)| a.metric.clone())
        .collect();

    let with_excluded_fps: BTreeSet<&str> = with
        .excluded_traces
        .iter()
        .map(|t| t.finding_fingerprint.as_str())
        .collect();
    let without_counted_fps: BTreeSet<&str> = without
        .counted_traces
        .iter()
        .map(|t| t.finding_fingerprint.as_str())
        .collect();

    let dup_links = detect_duplicate_links(scan);
    let mut decisive = Vec::new();
    if exit_result_changed {
        for finding in &scan.findings {
            let fp = finding.fingerprint.as_str();
            if !(with_excluded_fps.contains(fp) && without_counted_fps.contains(fp)) {
                continue;
            }
            let matching_metrics: Vec<String> = flipped_metrics
                .iter()
                .filter(|m| match m.as_str() {
                    "max_open" => true,
                    "max_critical" => finding.severity == Severity::Critical,
                    "max_high" => finding.severity == Severity::High,
                    "max_medium" => finding.severity == Severity::Medium,
                    _ => false,
                })
                .cloned()
                .collect();
            if matching_metrics.is_empty() {
                continue;
            }
            let sup = finding.suppressions.first();
            let justification = sup
                .and_then(|s| s.justification.clone())
                .or_else(|| scan.annotations.suppressions.get(fp).cloned())
                .unwrap_or_else(|| "Active exception".to_owned());
            decisive.push(DecisiveException {
                trace: trace_ref_for_finding(scan, finding, &dup_links),
                source_file: sup
                    .and_then(|s| s.source_file.clone())
                    .unwrap_or_else(|| "review_decision".to_owned()),
                justification,
                author: sup.and_then(|s| s.author.clone()),
                expires_at: sup.and_then(|s| s.expires_at.clone()),
                flipped_metrics: matching_metrics,
            });
        }
    }

    let summary = if exit_result_changed {
        format!(
            "CI exit code changed from {} to {} because of {} active exception(s) ({}).",
            without.exit_code,
            with.exit_code,
            decisive.len(),
            flipped_metrics.join(", ")
        )
    } else {
        format!(
            "Active exceptions did not change the CI exit code (remained {}).",
            with.exit_code
        )
    };

    CiExceptionImpact {
        report_id: scan.scan.id.clone(),
        exit_code_without_exceptions: without.exit_code,
        exit_code_with_exceptions: with.exit_code,
        exit_result_changed,
        decisive_exceptions: decisive,
        summary,
    }
}

// ---------------------------------------------------------------------------
// OT-18.24: Record reviewer confidence independently from impact severity
// ---------------------------------------------------------------------------

/// Reviewer confidence level, strictly orthogonal to vulnerability impact severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewerConfidence {
    High,
    Medium,
    Low,
    Uncertain,
}

/// Independent reviewer confidence record bound to a finding (OT-18.24).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfidenceAssessment {
    pub trace: ReportTraceRef,
    pub impact_severity: Severity,
    pub reviewer_confidence: ReviewerConfidence,
    pub reviewer: String,
    pub recorded_at: String,
    pub rationale: String,
}

/// Input submitted by a reviewer to record confidence without altering severity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfidenceInput {
    pub finding_fingerprint: String,
    pub reviewer_confidence: ReviewerConfidence,
    pub reviewer: String,
    pub recorded_at: String,
    pub rationale: String,
}

/// Record reviewer confidence independently from impact severity for findings
/// in `scan`. Guarantees `impact_severity` always reflects the finding's own
/// severity and is never mutated by confidence updates (OT-18.24).
pub fn record_reviewer_confidence(
    scan: &ScanDetail,
    inputs: &[ConfidenceInput],
) -> Vec<ConfidenceAssessment> {
    let dup_links = detect_duplicate_links(scan);
    let by_fp: BTreeMap<&str, &ConfidenceInput> = inputs
        .iter()
        .map(|i| (i.finding_fingerprint.as_str(), i))
        .collect();

    scan.findings
        .iter()
        .filter_map(|finding| {
            let input = by_fp.get(finding.fingerprint.as_str())?;
            Some(ConfidenceAssessment {
                trace: trace_ref_for_finding(scan, finding, &dup_links),
                impact_severity: finding.severity,
                reviewer_confidence: input.reviewer_confidence,
                reviewer: input.reviewer.clone(),
                recorded_at: input.recorded_at.clone(),
                rationale: input.rationale.clone(),
            })
        })
        .collect()
}

// ---------------------------------------------------------------------------
// OT-18.25: Let maintainers attach internal remediation guidance to repeated issues
// ---------------------------------------------------------------------------

/// Maintainer-authored internal remediation runbook/guidance attached to
/// repeated security issues.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InternalRemediationGuidance {
    pub guidance_id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub match_rule: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub match_cwe: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub match_package: Option<String>,
    pub owner_team: String,
    pub author: String,
    pub updated_at: String,
    pub steps: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_alternative: Option<String>,
}

/// Guidance attachment resolved against all repeated occurrences in a report (OT-18.25).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachedGuidanceMatch {
    pub guidance: InternalRemediationGuidance,
    pub occurrence_count: usize,
    pub open_count: usize,
    pub duplicate_count: usize,
    pub resolved_count: usize,
    pub traces: Vec<ReportTraceRef>,
}

/// Match maintainer-authored internal remediation guidance against all
/// occurrences in `scan` (including open, duplicate, and resolved items for
/// precedent) while preserving report traceability (OT-18.25).
pub fn attach_internal_remediation_guidance(
    scan: &ScanDetail,
    library: &[InternalRemediationGuidance],
) -> Vec<AttachedGuidanceMatch> {
    let dup_links = detect_duplicate_links(scan);
    let mut matches = Vec::new();

    for guidance in library {
        let has_matcher = guidance.match_rule.is_some()
            || guidance.match_cwe.is_some()
            || guidance.match_package.is_some();
        if !has_matcher {
            continue;
        }
        let mut traces = Vec::new();
        let mut open_count = 0usize;
        let mut duplicate_count = 0usize;
        let mut resolved_count = 0usize;

        for finding in &scan.findings {
            let rule_ok = guidance.match_rule.as_deref().is_none_or(|r| {
                finding.rule.eq_ignore_ascii_case(r)
                    || finding.cve_ids.iter().any(|c| c.eq_ignore_ascii_case(r))
            });
            let cwe_ok = guidance
                .match_cwe
                .as_deref()
                .is_none_or(|c| finding.cwe_ids.iter().any(|fc| fc.eq_ignore_ascii_case(c)));
            let pkg_ok = guidance.match_package.as_deref().is_none_or(|p| {
                finding
                    .package_name
                    .as_deref()
                    .is_some_and(|fp| fp.eq_ignore_ascii_case(p))
            });
            if !(rule_ok && cwe_ok && pkg_ok) {
                continue;
            }
            let trace = trace_ref_for_finding(scan, finding, &dup_links);
            match trace.disposition {
                TraceDisposition::Duplicate => duplicate_count += 1,
                TraceDisposition::Resolved => resolved_count += 1,
                TraceDisposition::Open | TraceDisposition::InProgress => open_count += 1,
                _ => {}
            }
            traces.push(trace);
        }

        if !traces.is_empty() {
            matches.push(AttachedGuidanceMatch {
                guidance: guidance.clone(),
                occurrence_count: traces.len(),
                open_count,
                duplicate_count,
                resolved_count,
                traces,
            });
        }
    }

    matches
}
