//! Inventory completeness, advisory DB snapshot provenance, reachability
//! epistemic certainty, maintainer fallback routing, confirmed-to-verified
//! resolution time tracking, and uncommitted-changes highlighting
//! (OT-18.14, OT-18.15, OT-18.16, OT-18.17, OT-18.18, OT-18.19).

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::report_quality::{
    detect_duplicate_links, trace_ref_for_finding, ReportTraceRef, TraceDisposition,
};
use crate::{Check, EngineNote, Finding, ReachState, ScanDetail, WorkingTreeStatus};

// ---------------------------------------------------------------------------
// OT-18.14: Expose incomplete manifests behind a partial inventory
// ---------------------------------------------------------------------------

/// Status of a workspace manifest/lockfile pair contributing to inventory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestHealthInput {
    pub workspace: String,
    pub manifest_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lockfile_path: Option<String>,
    pub lockfile_present: bool,
    pub parsed_ok: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unpinned_specs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parse_error: Option<String>,
}

/// Specific manifest/coverage defect causing a partial inventory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ManifestIssueKind {
    MissingLockfile,
    ParseFailure,
    UnpinnedDependencyRange,
    SkippedOrFailedScanner,
    TruncatedScan,
}

/// Exposed defect behind a partial dependency inventory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IncompleteManifestIssue {
    pub workspace: String,
    pub manifest_path: String,
    pub kind: ManifestIssueKind,
    pub detail: String,
}

/// Partial inventory assessment tying incomplete manifests to report findings (OT-18.14).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartialInventoryReport {
    pub report_id: String,
    pub complete: bool,
    pub total_manifests: usize,
    pub complete_manifests: usize,
    pub coverage_percent: u8,
    pub incomplete_workspaces: Vec<String>,
    pub issues: Vec<IncompleteManifestIssue>,
    pub affected_traces: Vec<ReportTraceRef>,
}

/// Expose incomplete manifests, missing lockfiles, unpinned ranges, and
/// skipped/truncated scan conditions behind a partial inventory (OT-18.14).
pub fn expose_incomplete_manifests(
    scan: &ScanDetail,
    manifests: &[ManifestHealthInput],
) -> PartialInventoryReport {
    let dup_links = detect_duplicate_links(scan);
    let mut issues = Vec::new();
    let mut incomplete_workspaces = BTreeSet::new();
    let mut complete_manifests = 0usize;

    for m in manifests {
        let mut manifest_ok = true;
        if !m.lockfile_present {
            manifest_ok = false;
            incomplete_workspaces.insert(m.workspace.clone());
            issues.push(IncompleteManifestIssue {
                workspace: m.workspace.clone(),
                manifest_path: m.manifest_path.clone(),
                kind: ManifestIssueKind::MissingLockfile,
                detail: format!(
                    "Manifest '{}' has no lockfile ({}); transitive inventory is partial.",
                    m.manifest_path,
                    m.lockfile_path.as_deref().unwrap_or("expected lockfile")
                ),
            });
        }
        if !m.parsed_ok {
            manifest_ok = false;
            incomplete_workspaces.insert(m.workspace.clone());
            issues.push(IncompleteManifestIssue {
                workspace: m.workspace.clone(),
                manifest_path: m.manifest_path.clone(),
                kind: ManifestIssueKind::ParseFailure,
                detail: m
                    .parse_error
                    .clone()
                    .unwrap_or_else(|| format!("Failed to parse '{}'", m.manifest_path)),
            });
        }
        if !m.unpinned_specs.is_empty() {
            manifest_ok = false;
            incomplete_workspaces.insert(m.workspace.clone());
            issues.push(IncompleteManifestIssue {
                workspace: m.workspace.clone(),
                manifest_path: m.manifest_path.clone(),
                kind: ManifestIssueKind::UnpinnedDependencyRange,
                detail: format!(
                    "Unpinned dependency ranges in '{}': {}",
                    m.manifest_path,
                    m.unpinned_specs.join(", ")
                ),
            });
        }
        if manifest_ok {
            complete_manifests += 1;
        }
    }

    for skipped in &scan.scan.skipped {
        issues.push(IncompleteManifestIssue {
            workspace: "scan".to_owned(),
            manifest_path: skipped.engine.clone(),
            kind: ManifestIssueKind::SkippedOrFailedScanner,
            detail: format!(
                "Engine '{}' did not complete: {}",
                skipped.engine, skipped.reason
            ),
        });
    }

    if scan.truncated || scan.scan.truncated {
        issues.push(IncompleteManifestIssue {
            workspace: "scan".to_owned(),
            manifest_path: scan.scan.id.clone(),
            kind: ManifestIssueKind::TruncatedScan,
            detail: "Report findings were truncated; inventory is partial.".to_owned(),
        });
    }

    let total_manifests = manifests.len();
    let coverage_percent = match (complete_manifests * 100).checked_div(total_manifests) {
        Some(percent) => percent.min(100) as u8,
        None if issues.is_empty() => 100,
        None => 0,
    };

    let affected_traces: Vec<ReportTraceRef> = scan
        .findings
        .iter()
        .map(|f| trace_ref_for_finding(scan, f, &dup_links))
        .collect();

    PartialInventoryReport {
        report_id: scan.scan.id.clone(),
        complete: issues.is_empty(),
        total_manifests,
        complete_manifests,
        coverage_percent,
        incomplete_workspaces: incomplete_workspaces.into_iter().collect(),
        issues,
        affected_traces,
    }
}

/// Inspect workspace roots on disk to collect manifest/lockfile completeness
/// health for a saved inventory (OT-18.14).
pub fn collect_manifest_health(roots: &[PathBuf]) -> Vec<ManifestHealthInput> {
    const MANIFEST_LOCKFILES: &[(&str, &[&str])] = &[
        (
            "package.json",
            &[
                "package-lock.json",
                "npm-shrinkwrap.json",
                "pnpm-lock.yaml",
                "yarn.lock",
                "bun.lock",
                "bun.lockb",
            ],
        ),
        ("Cargo.toml", &["Cargo.lock"]),
        ("go.mod", &["go.sum"]),
        ("pyproject.toml", &["poetry.lock", "uv.lock", "pdm.lock"]),
    ];

    let mut out = Vec::new();
    for root in roots {
        let Ok(root_canon) = std::fs::canonicalize(root) else {
            continue;
        };
        let walker = ignore::WalkBuilder::new(&root_canon)
            .hidden(false)
            .follow_links(false)
            .filter_entry(|entry| {
                let name = entry.file_name().to_str().unwrap_or("");
                !(entry.file_type().is_some_and(|ft| ft.is_dir())
                    && crate::engine::BASE_EXCLUDED_DIRS.contains(&name))
            })
            .build();
        for entry in walker.flatten() {
            if !entry.file_type().is_some_and(|ft| ft.is_file()) {
                continue;
            }
            let Some(fname) = entry.file_name().to_str() else {
                continue;
            };
            let Some((_, candidates)) = MANIFEST_LOCKFILES
                .iter()
                .find(|(m, _)| m.eq_ignore_ascii_case(fname))
            else {
                continue;
            };
            let Ok(rel) = entry.path().strip_prefix(&root_canon) else {
                continue;
            };
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            let parent = entry.path().parent().unwrap_or(&root_canon);
            let mut found_lock: Option<String> = None;
            let mut dir = Some(parent);
            while let Some(d) = dir {
                for cand in *candidates {
                    let p = d.join(cand);
                    if p.is_file() {
                        found_lock = p
                            .strip_prefix(&root_canon)
                            .ok()
                            .map(|r| r.to_string_lossy().replace('\\', "/"));
                        break;
                    }
                }
                if found_lock.is_some() || d == root_canon {
                    break;
                }
                dir = d.parent();
            }
            let raw = std::fs::read_to_string(entry.path());
            let (parsed_ok, parse_error, unpinned_specs) = match raw {
                Ok(text) if fname == "package.json" => {
                    match serde_json::from_str::<serde_json::Value>(&text) {
                        Ok(val) => {
                            let mut unpinned = Vec::new();
                            for section in
                                ["dependencies", "devDependencies", "optionalDependencies"]
                            {
                                if let Some(obj) = val.get(section).and_then(|v| v.as_object()) {
                                    for (k, v) in obj {
                                        if let Some(spec) = v.as_str() {
                                            let trimmed = spec.trim();
                                            if trimmed == "*"
                                                || trimmed.eq_ignore_ascii_case("latest")
                                            {
                                                unpinned.push(format!("{k}@{trimmed}"));
                                            }
                                        }
                                    }
                                }
                            }
                            (true, None, unpinned)
                        }
                        Err(err) => (
                            false,
                            Some(format!("Invalid JSON in {rel_str}: {err}")),
                            Vec::new(),
                        ),
                    }
                }
                Ok(_) => (true, None, Vec::new()),
                Err(err) => (
                    false,
                    Some(format!("Unable to read {rel_str}: {err}")),
                    Vec::new(),
                ),
            };
            let workspace = rel
                .parent()
                .and_then(|p| p.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("root")
                .replace('\\', "/");
            out.push(ManifestHealthInput {
                workspace,
                manifest_path: rel_str,
                lockfile_path: found_lock
                    .clone()
                    .or_else(|| candidates.first().map(|c| (*c).to_owned())),
                lockfile_present: found_lock.is_some(),
                parsed_ok,
                unpinned_specs,
                parse_error,
            });
        }
    }
    out.sort_by(|a, b| a.manifest_path.cmp(&b.manifest_path));
    out
}

// ---------------------------------------------------------------------------
// OT-18.15: Display the database snapshot date used by a saved report
// ---------------------------------------------------------------------------

/// Advisory database snapshot recorded for one engine in a saved report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineDatabaseSnapshot {
    pub engine: String,
    pub engine_version: String,
    /// Engine installation/update date, kept strictly separate from
    /// `db_snapshot_date` so engine dates are never mislabeled as advisory DB snapshots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine_updated_at: Option<String>,
    /// Advisory database snapshot timestamp (ONLY populated from recorded
    /// `provenance.db_updated_at`, never from `version.updated_at`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub db_snapshot_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub db_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_pack_revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub age_hours_at_report: Option<i64>,
    pub stale: bool,
    pub traces: Vec<ReportTraceRef>,
}

/// Report-level advisory database snapshot summary (OT-18.15).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseSnapshotSummary {
    pub report_id: String,
    pub report_created_at: String,
    pub engines: Vec<EngineDatabaseSnapshot>,
    pub any_snapshot_recorded: bool,
    pub any_stale: bool,
}

/// Extract per-engine advisory database snapshot dates, digests, and staleness
/// for a saved report, linking every finding (including duplicates & resolved)
/// back to the engine snapshot that produced it (OT-18.15).
/// Never falls back to engine installation time when `db_updated_at` is absent.
pub fn extract_database_snapshots(
    scan: &ScanDetail,
    stale_after_hours: i64,
) -> DatabaseSnapshotSummary {
    let dup_links = detect_duplicate_links(scan);
    let report_dt = DateTime::parse_from_rfc3339(&scan.scan.created_at)
        .ok()
        .map(|d| d.with_timezone(&Utc));
    let mut engines = Vec::new();
    let mut any_snapshot_recorded = false;
    let mut any_stale = false;

    for run in &scan.scan.engines {
        let engine_updated_at = {
            let trimmed = run.version.updated_at.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        };
        let db_date = run
            .provenance
            .as_ref()
            .and_then(|p| p.db_updated_at.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let db_digest = run.provenance.as_ref().and_then(|p| p.db_digest.clone());
        let rule_pack_revision = run
            .provenance
            .as_ref()
            .and_then(|p| p.rule_pack_revision.clone());

        if db_date.is_some() {
            any_snapshot_recorded = true;
        }

        let age_hours_at_report = match (
            report_dt,
            db_date
                .as_deref()
                .and_then(|d| DateTime::parse_from_rfc3339(d).ok())
                .map(|d| d.with_timezone(&Utc)),
        ) {
            (Some(rep), Some(snap)) => Some((rep - snap).num_hours().max(0)),
            _ => None,
        };
        let stale = age_hours_at_report.is_some_and(|h| h > stale_after_hours.max(1));
        if stale {
            any_stale = true;
        }

        let traces: Vec<ReportTraceRef> = scan
            .findings
            .iter()
            .filter(|f| f.engine.eq_ignore_ascii_case(&run.name))
            .map(|f| trace_ref_for_finding(scan, f, &dup_links))
            .collect();

        engines.push(EngineDatabaseSnapshot {
            engine: run.name.clone(),
            engine_version: run.version.version.clone(),
            engine_updated_at,
            db_snapshot_date: db_date,
            db_digest,
            rule_pack_revision,
            age_hours_at_report,
            stale,
            traces,
        });
    }

    DatabaseSnapshotSummary {
        report_id: scan.scan.id.clone(),
        report_created_at: scan.scan.created_at.clone(),
        engines,
        any_snapshot_recorded,
        any_stale,
    }
}

// ---------------------------------------------------------------------------
// OT-18.16: Distinguish unavailable reachability data from confirmed lack of use
// ---------------------------------------------------------------------------

/// Epistemic reachability classification that never conflates missing
/// reachability analysis with confirmed non-use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReachabilityCertainty {
    ConfirmedReachable,
    ConfirmedNotUsed,
    FlowReportedUnverified,
    ReachabilityUnavailable,
}

/// Traceable reachability certainty assessment for a finding (OT-18.16).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReachabilityAssessment {
    pub trace: ReportTraceRef,
    pub certainty: ReachabilityCertainty,
    pub confirmed_unused: bool,
    pub analyzer_available: bool,
    pub explanation: String,
}

fn norm_root_str(raw: &str) -> String {
    raw.trim()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_owned()
}

fn root_basename(norm_root: &str) -> &str {
    norm_root.rsplit('/').next().unwrap_or(norm_root)
}

fn text_mentions_root(reason_lower: &str, norm_root: &str) -> bool {
    if norm_root.is_empty() {
        return false;
    }
    let root_lower = norm_root.to_ascii_lowercase();
    if reason_lower.contains(&root_lower) {
        return true;
    }
    let base = root_basename(&root_lower);
    if base.len() < 2 {
        return false;
    }
    // Check boundary-delimited mention of the root basename (e.g. `root-b:` or `/root-b`).
    for (idx, _) in reason_lower.match_indices(base) {
        let before_ok = idx == 0
            || !reason_lower.as_bytes()[idx - 1].is_ascii_alphanumeric()
                && reason_lower.as_bytes()[idx - 1] != b'-'
                && reason_lower.as_bytes()[idx - 1] != b'_';
        let end = idx + base.len();
        let after_ok = end == reason_lower.len()
            || !reason_lower.as_bytes()[end].is_ascii_alphanumeric()
                && reason_lower.as_bytes()[end] != b'-'
                && reason_lower.as_bytes()[end] != b'_';
        if before_ok && after_ok {
            return true;
        }
    }
    false
}

fn skipped_note_affects_finding_reachability(
    finding: &Finding,
    note: &EngineNote,
    scanned_roots: &[String],
) -> bool {
    let note_eng = note.engine.trim().to_ascii_lowercase();
    let find_eng = finding.engine.trim().to_ascii_lowercase();
    let path_lower = finding.path.to_ascii_lowercase();
    let is_go_finding = path_lower.ends_with("go.mod")
        || path_lower.ends_with("go.sum")
        || path_lower.ends_with(".go")
        || finding.rule.to_ascii_uppercase().starts_with("GO-");
    let reason_lower = note.reason.to_ascii_lowercase();

    let analyzer_matches = note_eng == find_eng
        || (note_eng == "govulncheck" && is_go_finding)
        || (note_eng == "otto-reachability" && finding.check == Check::Vulnerability)
        || (finding.check == Check::Vulnerability
            && note_eng == "osv-scanner"
            && (find_eng == "osv-scanner"
                || reason_lower.contains("reachability")
                || reason_lower.contains("call-graph")));
    if !analyzer_matches {
        return false;
    }

    // Scope incomplete evidence to the affected root when the note identifies a
    // specific root so a failure in root B does not invalidate confirmed
    // reachability in root A (OT-18.16).
    let find_root = norm_root_str(&finding.root);
    if !find_root.is_empty() && text_mentions_root(&reason_lower, &find_root) {
        return true;
    }
    let mentions_other_root = scanned_roots.iter().any(|r| {
        let nr = norm_root_str(r);
        !nr.is_empty() && nr != find_root && text_mentions_root(&reason_lower, &nr)
    });
    if mentions_other_root {
        return false;
    }
    true
}

/// Classify reachability certainty for every finding in `scan`, strictly
/// distinguishing `ReachabilityUnavailable` from `ConfirmedNotUsed` and scoping
/// incomplete analyzer notes to the affected analyzer and root (OT-18.16).
pub fn assess_reachability_certainty(scan: &ScanDetail) -> Vec<ReachabilityAssessment> {
    let dup_links = detect_duplicate_links(scan);

    scan.findings
        .iter()
        .map(|finding| {
            let trace = trace_ref_for_finding(scan, finding, &dup_links);
            let (certainty, confirmed_unused, analyzer_available, explanation) =
                match finding.reachability.as_ref().map(|r| r.state) {
                    Some(ReachState::Called) => (
                        ReachabilityCertainty::ConfirmedReachable,
                        false,
                        true,
                        "Call-graph analysis confirmed a reachable path to the affected symbol."
                            .to_owned(),
                    ),
                    Some(ReachState::NoCallFound) => {
                        let analyzer_skipped = scan.scan.skipped.iter().any(|note| {
                            skipped_note_affects_finding_reachability(
                                finding,
                                note,
                                &scan.scan.scanned_roots,
                            )
                        });
                        if analyzer_skipped {
                            (
                                ReachabilityCertainty::ReachabilityUnavailable,
                                false,
                                false,
                                "Reachability analyzer did not complete for this root; absence of calls is NOT confirmed."
                                    .to_owned(),
                            )
                        } else {
                            (
                                ReachabilityCertainty::ConfirmedNotUsed,
                                true,
                                true,
                                "Symbol-level call-graph analysis ran and found no call in this build."
                                    .to_owned(),
                            )
                        }
                    }
                    Some(ReachState::FlowReported) => (
                        ReachabilityCertainty::FlowReportedUnverified,
                        false,
                        true,
                        "Static analyzer reported a candidate flow; runtime reachability is unverified."
                            .to_owned(),
                    ),
                    Some(ReachState::DependencyOnly) | None => {
                        let reason = if finding.check == Check::Vulnerability {
                            "Reachability data is unavailable (dependency-only match); do not treat as confirmed unused."
                        } else {
                            "No call-graph reachability analysis was performed for this finding; treat usage as unknown."
                        };
                        (
                            ReachabilityCertainty::ReachabilityUnavailable,
                            false,
                            false,
                            reason.to_owned(),
                        )
                    }
                };

            ReachabilityAssessment {
                trace,
                certainty,
                confirmed_unused,
                analyzer_available,
                explanation,
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// OT-18.17: Route unresolved ownership to the repository maintainer
// ---------------------------------------------------------------------------

/// Path/package ownership rule (e.g. from CODEOWNERS or workspace metadata).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnershipRule {
    pub path_prefix: String,
    pub owner: String,
    pub active: bool,
}

/// Ownership routing decision for a finding, falling back to the repository
/// maintainer when no active owner matches (OT-18.17).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnershipRoutingResult {
    pub trace: ReportTraceRef,
    pub assigned_owner: String,
    pub routed_to_maintainer: bool,
    pub routing_reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_rule: Option<String>,
}

/// Route every finding to its most specific active owner, deterministically
/// routing unresolved or inactive/orphaned ownership to `repository_maintainer`
/// (OT-18.17).
pub fn route_unresolved_ownership(
    scan: &ScanDetail,
    rules: &[OwnershipRule],
    repository_maintainer: &str,
) -> Vec<OwnershipRoutingResult> {
    let dup_links = detect_duplicate_links(scan);
    scan.findings
        .iter()
        .map(|finding| {
            let trace = trace_ref_for_finding(scan, finding, &dup_links);
            let norm_path = finding.path.trim_start_matches("./");
            let mut best: Option<(&OwnershipRule, usize)> = None;
            for rule in rules {
                let prefix = rule.path_prefix.trim().trim_start_matches("./").trim_end_matches('/');
                let matched = prefix.is_empty()
                    || norm_path == prefix
                    || norm_path.starts_with(&format!("{prefix}/"));
                if matched && best.is_none_or(|(_, len)| prefix.len() > len) {
                    best = Some((rule, prefix.len()));
                }
            }

            match best {
                Some((rule, _)) if rule.active && !rule.owner.trim().is_empty() => {
                    OwnershipRoutingResult {
                        trace,
                        assigned_owner: rule.owner.clone(),
                        routed_to_maintainer: false,
                        routing_reason: format!("Matched active ownership rule '{}'", rule.path_prefix),
                        matched_rule: Some(rule.path_prefix.clone()),
                    }
                }
                Some((rule, _)) => OwnershipRoutingResult {
                    trace,
                    assigned_owner: repository_maintainer.to_owned(),
                    routed_to_maintainer: true,
                    routing_reason: format!(
                        "Matched owner '{}' for '{}' is inactive/orphaned; routed to repository maintainer '{}'.",
                        rule.owner, rule.path_prefix, repository_maintainer
                    ),
                    matched_rule: Some(rule.path_prefix.clone()),
                },
                None => OwnershipRoutingResult {
                    trace,
                    assigned_owner: repository_maintainer.to_owned(),
                    routed_to_maintainer: true,
                    routing_reason: format!(
                        "No ownership rule matched '{}'; routed to repository maintainer '{}'.",
                        finding.path, repository_maintainer
                    ),
                    matched_rule: None,
                },
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// OT-18.18: Track time from confirmed issue to verified resolution
// ---------------------------------------------------------------------------

/// Lifecycle timestamps recorded for a finding across reports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FindingLifecycleInput {
    pub finding_fingerprint: String,
    pub first_detected_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_resolved_at: Option<String>,
    pub resolution_verified: bool,
}

/// Measured lifecycle timing from confirmed issue to verified resolution (OT-18.18).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolutionTimelineEntry {
    pub trace: ReportTraceRef,
    pub confirmed_at: Option<String>,
    pub verified_resolved_at: Option<String>,
    pub resolution_verified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_to_confirm_secs: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_to_verified_secs: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elapsed_open_since_confirmed_secs: Option<i64>,
    pub within_sla: Option<bool>,
}

/// Aggregate summary of confirmed-to-verified resolution durations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolutionTimelineSummary {
    pub report_id: String,
    pub verified_resolved_count: usize,
    pub open_confirmed_count: usize,
    pub unverified_closure_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub median_confirmed_to_verified_secs: Option<i64>,
    pub entries: Vec<ResolutionTimelineEntry>,
}

/// Track time from confirmed issue to verified resolution for every finding in
/// `scan`, refusing to credit unverified closures and preserving duplicate &
/// resolved traceability (OT-18.18).
pub fn track_resolution_timelines(
    scan: &ScanDetail,
    lifecycles: &[FindingLifecycleInput],
    now: DateTime<Utc>,
    sla_secs: i64,
) -> ResolutionTimelineSummary {
    let dup_links = detect_duplicate_links(scan);
    let by_fp: BTreeMap<&str, &FindingLifecycleInput> = lifecycles
        .iter()
        .map(|l| (l.finding_fingerprint.as_str(), l))
        .collect();

    let mut entries = Vec::new();
    let mut verified_durations = Vec::new();
    let mut open_confirmed_count = 0usize;
    let mut unverified_closure_count = 0usize;

    for finding in &scan.findings {
        let trace = trace_ref_for_finding(scan, finding, &dup_links);
        let lc = by_fp
            .get(finding.fingerprint.as_str())
            .copied()
            .or_else(|| {
                trace
                    .duplicate_of
                    .as_deref()
                    .and_then(|canon| by_fp.get(canon).copied())
            });
        let Some(lc) = lc else {
            continue;
        };

        let detected_dt = DateTime::parse_from_rfc3339(&lc.first_detected_at)
            .ok()
            .map(|d| d.with_timezone(&Utc));
        let confirmed_dt = lc
            .confirmed_at
            .as_deref()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|d| d.with_timezone(&Utc));
        let resolved_dt = lc
            .verified_resolved_at
            .as_deref()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|d| d.with_timezone(&Utc));

        let time_to_confirm_secs = match (detected_dt, confirmed_dt) {
            (Some(d), Some(c)) if c >= d => Some((c - d).num_seconds()),
            _ => None,
        };

        let mut effective_verified = lc.resolution_verified;
        let (confirmed_to_verified_secs, elapsed_open_since_confirmed_secs, within_sla) =
            if lc.resolution_verified {
                if let (Some(c), Some(r)) = (confirmed_dt, resolved_dt) {
                    if r >= c {
                        let secs = (r - c).num_seconds();
                        if trace.disposition != TraceDisposition::Duplicate {
                            verified_durations.push(secs);
                        }
                        (Some(secs), None, Some(secs <= sla_secs))
                    } else {
                        // Reject reversed timestamp ordering instead of clamping to 0s (OT-18.18).
                        effective_verified = false;
                        unverified_closure_count += 1;
                        (None, None, None)
                    }
                } else {
                    (None, None, None)
                }
            } else {
                if resolved_dt.is_some() {
                    unverified_closure_count += 1;
                }
                if let Some(c) = confirmed_dt {
                    if now >= c {
                        let open_secs = (now - c).num_seconds();
                        if trace.disposition != TraceDisposition::Duplicate {
                            open_confirmed_count += 1;
                        }
                        (None, Some(open_secs), Some(open_secs <= sla_secs))
                    } else {
                        (None, None, None)
                    }
                } else {
                    (None, None, None)
                }
            };

        entries.push(ResolutionTimelineEntry {
            trace,
            confirmed_at: lc.confirmed_at.clone(),
            verified_resolved_at: if effective_verified {
                lc.verified_resolved_at.clone()
            } else {
                None
            },
            resolution_verified: effective_verified,
            time_to_confirm_secs,
            confirmed_to_verified_secs,
            elapsed_open_since_confirmed_secs,
            within_sla,
        });
    }

    verified_durations.sort_unstable();
    let median_confirmed_to_verified_secs = if verified_durations.is_empty() {
        None
    } else {
        Some(verified_durations[verified_durations.len() / 2])
    };

    ResolutionTimelineSummary {
        report_id: scan.scan.id.clone(),
        verified_resolved_count: verified_durations.len(),
        open_confirmed_count,
        unverified_closure_count,
        median_confirmed_to_verified_secs,
        entries,
    }
}

// ---------------------------------------------------------------------------
// OT-18.19: Highlight reports created against uncommitted changes
// ---------------------------------------------------------------------------

/// Assessment highlighting whether a saved report was created against a dirty
/// working tree with uncommitted changes (OT-18.19).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UncommittedReportAssessment {
    pub report_id: String,
    pub has_uncommitted_changes: bool,
    pub eligible_for_clean_release_proof: bool,
    pub dirty_branches: Vec<String>,
    pub dirty_revisions: Vec<String>,
    pub banner_title: String,
    pub banner_detail: String,
    pub traces: Vec<ReportTraceRef>,
}

/// Inspect `scan.scan.vcs_provenance` and highlight reports created against
/// uncommitted local changes, binding every finding trace to the warning
/// (OT-18.19).
pub fn assess_uncommitted_report(scan: &ScanDetail) -> UncommittedReportAssessment {
    let dup_links = detect_duplicate_links(scan);
    let mut dirty_branches = Vec::new();
    let mut dirty_revisions = Vec::new();

    for vcs in &scan.scan.vcs_provenance {
        if vcs.dirty {
            if let Some(b) = &vcs.branch {
                dirty_branches.push(b.clone());
            }
            if let Some(r) = &vcs.revision_id {
                dirty_revisions.push(r.clone());
            }
        }
    }

    let has_uncommitted_changes = scan
        .scan
        .vcs_provenance
        .iter()
        .any(|v| v.effective_working_tree_status() == WorkingTreeStatus::Dirty);
    let has_unavailable_status = scan.scan.vcs_provenance.is_empty()
        || scan.scan.vcs_provenance.len() < scan.scan.scanned_roots.len()
        || scan
            .scan
            .vcs_provenance
            .iter()
            .any(|v| v.effective_working_tree_status() == WorkingTreeStatus::Unavailable);
    let eligible_for_clean_release_proof =
        !has_uncommitted_changes && !has_unavailable_status && !scan.scan.vcs_provenance.is_empty();

    let (banner_title, banner_detail) = if has_uncommitted_changes {
        (
            "Report created against uncommitted changes".to_owned(),
            format!(
                "One or more scanned repositories had a dirty working tree ({}). Findings may not match any committed revision and cannot certify a clean release.",
                if dirty_branches.is_empty() {
                    "working tree modified".to_owned()
                } else {
                    dirty_branches.join(", ")
                }
            ),
        )
    } else if has_unavailable_status || scan.scan.vcs_provenance.is_empty() {
        (
            "Git working-tree cleanliness unavailable".to_owned(),
            "Working-tree status was unavailable or unrecorded for one or more roots; clean-commit release proof cannot be certified."
                .to_owned(),
        )
    } else {
        (
            "Clean committed revision".to_owned(),
            "All scanned repositories were clean at the recorded Git revision.".to_owned(),
        )
    };

    let traces = scan
        .findings
        .iter()
        .map(|f| trace_ref_for_finding(scan, f, &dup_links))
        .collect();

    UncommittedReportAssessment {
        report_id: scan.scan.id.clone(),
        has_uncommitted_changes,
        eligible_for_clean_release_proof,
        dirty_branches,
        dirty_revisions,
        banner_title,
        banner_detail,
        traces,
    }
}
