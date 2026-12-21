//! Report quality intelligence covering traceability, waiver hygiene, dependency
//! ownership & upgrade planning, provenance & governance, and review/policy audits
//! (Pass 5: OT-18.04 through OT-18.25).
//!
//! Every analyzer preserves explicit traceability (`ReportTraceRef`) back to the
//! originating report ID, finding fingerprint, evidence location, and disposition
//! — including duplicate items (linked to their canonical finding via
//! `duplicate_of`) and resolved items (never silently discarded).

pub mod dependencies_and_upgrades;
pub mod policy_and_review;
pub mod provenance_and_governance;
pub mod waivers_and_severity;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::triage::ReviewState;
use crate::{Finding, ReviewOutcome, ScanDetail, Severity};

pub use dependencies_and_upgrades::*;
pub use policy_and_review::*;
pub use provenance_and_governance::*;
pub use waivers_and_severity::*;

/// Canonical disposition recorded on a finding in the originating report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TraceDisposition {
    Open,
    InProgress,
    Duplicate,
    Resolved,
    AcceptedRisk,
    Deferred,
    FalsePositive,
    Suppressed,
}

impl TraceDisposition {
    /// True when the finding is resolved, suppressed, false positive, or accepted risk
    /// (i.e. no longer requires active remediation work).
    pub fn is_closed(self) -> bool {
        matches!(
            self,
            Self::Resolved | Self::AcceptedRisk | Self::FalsePositive | Self::Suppressed
        )
    }
}

/// Immutable traceability anchor linking any derived analysis back to its
/// originating security report, evidence location, and recorded disposition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportTraceRef {
    pub report_id: String,
    pub finding_fingerprint: String,
    pub rule: String,
    pub engine: String,
    pub severity: Severity,
    pub disposition: TraceDisposition,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duplicate_of: Option<String>,
    pub evidence_root: String,
    pub evidence_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_line: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_version: Option<String>,
}

/// Resolve the effective [`TraceDisposition`] for a finding from a saved scan's
/// annotations and inline policy suppressions.
pub fn resolve_disposition(scan: &ScanDetail, finding: &Finding) -> TraceDisposition {
    if let Some(outcome) = scan.annotations.outcomes.get(&finding.fingerprint) {
        match outcome {
            ReviewOutcome::Duplicate => return TraceDisposition::Duplicate,
            ReviewOutcome::AcceptedRisk => return TraceDisposition::AcceptedRisk,
            ReviewOutcome::Deferred => return TraceDisposition::Deferred,
            ReviewOutcome::Confirmed => {
                return match scan.annotations.review_state(&finding.fingerprint) {
                    ReviewState::InProgress => TraceDisposition::InProgress,
                    ReviewState::FalsePositive => TraceDisposition::FalsePositive,
                    ReviewState::NotRelevant => TraceDisposition::Resolved,
                    ReviewState::Open => TraceDisposition::Open,
                };
            }
            ReviewOutcome::Open => {}
        }
    }
    match scan.annotations.review_state(&finding.fingerprint) {
        ReviewState::InProgress => TraceDisposition::InProgress,
        ReviewState::FalsePositive => TraceDisposition::FalsePositive,
        ReviewState::NotRelevant => {
            if let Some(reason) = scan.annotations.suppressions.get(&finding.fingerprint) {
                let lower = reason.to_ascii_lowercase();
                if lower.contains("duplicate") {
                    return TraceDisposition::Duplicate;
                }
                if lower.contains("resolved")
                    || lower.contains("fixed")
                    || lower.contains("remediat")
                {
                    return TraceDisposition::Resolved;
                }
            }
            TraceDisposition::Suppressed
        }
        ReviewState::Open => {
            if finding.is_policy_suppressed() {
                TraceDisposition::Suppressed
            } else {
                TraceDisposition::Open
            }
        }
    }
}

/// Build a canonical map from duplicate finding fingerprints to their primary
/// (canonical) finding fingerprint within `scan`.
pub fn detect_duplicate_links(scan: &ScanDetail) -> BTreeMap<String, String> {
    let mut primary_by_key: BTreeMap<(String, String, Option<String>), String> = BTreeMap::new();
    let mut links = BTreeMap::new();

    for finding in &scan.findings {
        let disp = resolve_disposition(scan, finding);
        let key = (
            finding.rule.to_ascii_lowercase(),
            finding.path.clone(),
            finding
                .package_name
                .as_ref()
                .map(|p| p.to_ascii_lowercase()),
        );
        if disp != TraceDisposition::Duplicate {
            primary_by_key
                .entry(key)
                .or_insert_with(|| finding.fingerprint.clone());
        }
    }

    for finding in &scan.findings {
        let disp = resolve_disposition(scan, finding);
        let key = (
            finding.rule.to_ascii_lowercase(),
            finding.path.clone(),
            finding
                .package_name
                .as_ref()
                .map(|p| p.to_ascii_lowercase()),
        );
        if disp == TraceDisposition::Duplicate {
            if let Some(primary) = primary_by_key.get(&key) {
                if primary != &finding.fingerprint {
                    links.insert(finding.fingerprint.clone(), primary.clone());
                }
            } else if let Some(primary) = scan
                .findings
                .iter()
                .find(|f| f.fingerprint != finding.fingerprint && f.rule == finding.rule)
            {
                links.insert(finding.fingerprint.clone(), primary.fingerprint.clone());
            }
        }
    }
    links
}

/// Construct a [`ReportTraceRef`] for `finding` within `scan`.
pub fn trace_ref_for_finding(
    scan: &ScanDetail,
    finding: &Finding,
    duplicate_links: &BTreeMap<String, String>,
) -> ReportTraceRef {
    ReportTraceRef {
        report_id: scan.scan.id.clone(),
        finding_fingerprint: finding.fingerprint.clone(),
        rule: finding.rule.clone(),
        engine: finding.engine.clone(),
        severity: finding.severity,
        disposition: resolve_disposition(scan, finding),
        duplicate_of: duplicate_links.get(&finding.fingerprint).cloned(),
        evidence_root: finding.root.clone(),
        evidence_path: finding.path.clone(),
        evidence_line: finding.line,
        package_name: finding.package_name.clone(),
        installed_version: finding.installed_version.clone(),
    }
}

/// Parse a simple semantic version `(major, minor, patch)` prefix for ordering
/// and compatibility comparisons.
pub(crate) fn parse_semver_triple(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw
        .trim()
        .trim_start_matches(['v', 'V', '^', '~', '=', '>', '<', ' ']);
    let core = trimmed.split(['-', '+', ' ', ',']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts
        .next()
        .and_then(|p| p.parse::<u64>().ok())
        .unwrap_or(0);
    let patch = parts
        .next()
        .and_then(|p| p.parse::<u64>().ok())
        .unwrap_or(0);
    Some((major, minor, patch))
}

/// Deterministic severity ordinal for comparisons (`Critical` = 4 .. `Unknown` = 0).
pub(crate) fn severity_rank(severity: Severity) -> u8 {
    match severity {
        Severity::Critical => 4,
        Severity::High => 3,
        Severity::Medium => 2,
        Severity::Low => 1,
        Severity::Unknown => 0,
    }
}

#[cfg(test)]
mod tests;
