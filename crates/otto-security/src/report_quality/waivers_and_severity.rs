//! Severity divergence explanations and waiver / suppression hygiene
//! (OT-18.04, OT-18.05, OT-18.06, OT-18.07).

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::report_quality::{
    detect_duplicate_links, severity_rank, trace_ref_for_finding, ReportTraceRef, TraceDisposition,
};
use crate::{FindingRelevance, ReachState, ScanDetail, Severity};

// ---------------------------------------------------------------------------
// OT-18.04: Explain why a severity differs between two reporting sources
// ---------------------------------------------------------------------------

/// External or secondary reporting source assessment for a finding/CVE.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceSeverityAssessment {
    pub source_name: String,
    pub severity: Severity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cvss_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cvss_score: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cvss_vector: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sarif_level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_note: Option<String>,
}

/// Categorized cause explaining why two reporting sources assign different severities.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SeverityDivergenceCause {
    CvssVersionDifference,
    CvssVectorMetricDifference,
    RuntimeMitigationDowngrade,
    ReachabilityDowngrade,
    VendorOrDistroScoringPolicy,
    SarifLevelMappingLoss,
    UnexplainedSourceDisagreement,
}

/// Traceable explanation of why two reporting sources disagree on severity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SeverityDivergenceExplanation {
    pub trace: ReportTraceRef,
    pub primary_source: SourceSeverityAssessment,
    pub secondary_source: SourceSeverityAssessment,
    pub differs: bool,
    pub causes: Vec<SeverityDivergenceCause>,
    pub summary: String,
}

fn cvss_metric_diffs(left: &str, right: &str) -> Vec<String> {
    let parse_vec = |v: &str| -> BTreeMap<String, String> {
        v.split('/')
            .filter_map(|part| {
                let (k, val) = part.split_once(':')?;
                if k.starts_with("CVSS") {
                    None
                } else {
                    Some((k.to_owned(), val.to_owned()))
                }
            })
            .collect()
    };
    let lmap = parse_vec(left);
    let rmap = parse_vec(right);
    let mut diffs = Vec::new();
    for (k, lv) in &lmap {
        if let Some(rv) = rmap.get(k) {
            if lv != rv {
                diffs.push(format!("{k}: {lv} vs {rv}"));
            }
        }
    }
    diffs
}

/// Compare each finding's severity in `scan` against secondary reporting source
/// assessments keyed by finding fingerprint, CVE ID, or rule ID (OT-18.04).
pub fn explain_severity_divergences(
    scan: &ScanDetail,
    secondary_by_key: &BTreeMap<String, SourceSeverityAssessment>,
    primary_metadata: &BTreeMap<String, SourceSeverityAssessment>,
) -> Vec<SeverityDivergenceExplanation> {
    let dup_links = detect_duplicate_links(scan);
    let mut out = Vec::new();

    for finding in &scan.findings {
        let secondary = secondary_by_key
            .get(&finding.fingerprint)
            .or_else(|| finding.cve_ids.iter().find_map(|c| secondary_by_key.get(c)))
            .or_else(|| secondary_by_key.get(&finding.rule));
        let Some(secondary) = secondary else {
            continue;
        };

        let primary = primary_metadata
            .get(&finding.fingerprint)
            .cloned()
            .unwrap_or_else(|| SourceSeverityAssessment {
                source_name: finding
                    .sarif_source
                    .as_ref()
                    .and_then(|s| s.name.clone())
                    .unwrap_or_else(|| finding.engine.clone()),
                severity: finding.severity,
                cvss_version: None,
                cvss_score: None,
                cvss_vector: None,
                sarif_level: None,
                vendor_note: finding.mitigation_reason.clone(),
            });

        let differs = primary.severity != secondary.severity
            || finding
                .original_severity
                .is_some_and(|orig| orig != finding.severity);
        let mut causes = Vec::new();
        let mut details = Vec::new();

        if let Some(orig) = finding.original_severity {
            if orig != finding.severity {
                if finding.relevance == Some(FindingRelevance::RuntimeMitigated) {
                    causes.push(SeverityDivergenceCause::RuntimeMitigationDowngrade);
                    details.push(format!(
                        "runtime mitigation adjusted severity from {:?} to {:?}{}",
                        orig,
                        finding.severity,
                        finding
                            .mitigation_reason
                            .as_deref()
                            .map(|r| format!(" ({r})"))
                            .unwrap_or_default()
                    ));
                } else if finding
                    .reachability
                    .as_ref()
                    .is_some_and(|r| r.state == ReachState::NoCallFound)
                {
                    causes.push(SeverityDivergenceCause::ReachabilityDowngrade);
                    details.push(format!(
                        "call-graph reachability downgraded priority from {:?} to {:?}",
                        orig, finding.severity
                    ));
                }
            }
        }

        if let (Some(lv), Some(rv)) = (&primary.cvss_version, &secondary.cvss_version) {
            if lv != rv {
                causes.push(SeverityDivergenceCause::CvssVersionDifference);
                details.push(format!(
                    "{} uses CVSS {lv} while {} uses CVSS {rv}",
                    primary.source_name, secondary.source_name
                ));
            }
        }

        if let (Some(lvec), Some(rvec)) = (&primary.cvss_vector, &secondary.cvss_vector) {
            let diffs = cvss_metric_diffs(lvec, rvec);
            if !diffs.is_empty() {
                causes.push(SeverityDivergenceCause::CvssVectorMetricDifference);
                details.push(format!("CVSS vector differs on {}", diffs.join(", ")));
            }
        }

        if primary.sarif_level.is_some() != secondary.sarif_level.is_some()
            || (primary.sarif_level.is_some()
                && primary.sarif_level == secondary.sarif_level
                && primary.severity != secondary.severity)
        {
            causes.push(SeverityDivergenceCause::SarifLevelMappingLoss);
            details.push("SARIF level mapping collapses Critical/High into 'error'".into());
        }

        if (primary.vendor_note.is_some() || secondary.vendor_note.is_some())
            && primary.severity != secondary.severity
        {
            causes.push(SeverityDivergenceCause::VendorOrDistroScoringPolicy);
            if let Some(note) = secondary
                .vendor_note
                .as_deref()
                .or(primary.vendor_note.as_deref())
            {
                details.push(format!("source advisory policy: {note}"));
            }
        }

        if differs && causes.is_empty() {
            causes.push(SeverityDivergenceCause::UnexplainedSourceDisagreement);
            details.push(format!(
                "{} reported {:?} whereas {} reported {:?} without published CVSS vector delta",
                primary.source_name, primary.severity, secondary.source_name, secondary.severity
            ));
        }

        let summary = if !differs {
            format!(
                "{} and {} agree on {:?} severity.",
                primary.source_name, secondary.source_name, primary.severity
            )
        } else {
            let direction = if severity_rank(primary.severity) > severity_rank(secondary.severity) {
                "higher"
            } else if severity_rank(primary.severity) < severity_rank(secondary.severity) {
                "lower"
            } else {
                "adjusted"
            };
            format!(
                "{} ({:?}) is {direction} than {} ({:?}): {}.",
                primary.source_name,
                primary.severity,
                secondary.source_name,
                secondary.severity,
                details.join("; ")
            )
        };

        out.push(SeverityDivergenceExplanation {
            trace: trace_ref_for_finding(scan, finding, &dup_links),
            primary_source: primary,
            secondary_source: secondary.clone(),
            differs,
            causes,
            summary,
        });
    }

    out
}

// ---------------------------------------------------------------------------
// OT-18.05: Show when a waiver applies to multiple dependency versions
// ---------------------------------------------------------------------------

/// Configured waiver/suppression descriptor evaluated across dependency versions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaiverDescriptor {
    pub waiver_id: String,
    pub source_file: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_version: Option<String>,
    /// Optional workspace/path prefix scoping this waiver (OT-18.05).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path_prefix: Option<String>,
    pub justification: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
}

/// One matched dependency version covered by a multi-version waiver.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaiverVersionMatch {
    pub installed_version: String,
    pub traces: Vec<ReportTraceRef>,
}

/// Waiver that spans two or more distinct dependency versions (OT-18.05).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MultiVersionWaiverMatch {
    pub waiver_id: String,
    pub source_file: String,
    pub package_name: String,
    pub justification: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    pub version_unpinned: bool,
    pub matched_versions: Vec<WaiverVersionMatch>,
    pub distinct_version_count: usize,
    pub summary: String,
}

/// Identify waivers/suppressions applying to two or more distinct installed
/// versions of a dependency (from either explicit `waivers` or inline finding
/// `suppressions`) while keeping every matched finding traceable (OT-18.05).
pub fn detect_multi_version_waivers(
    scan: &ScanDetail,
    waivers: &[WaiverDescriptor],
) -> Vec<MultiVersionWaiverMatch> {
    let dup_links = detect_duplicate_links(scan);
    let mut results = Vec::new();
    let mut seen_keys: BTreeSet<(String, String)> = BTreeSet::new();

    for waiver in waivers {
        let mut by_pkg_ver: BTreeMap<String, BTreeMap<String, Vec<ReportTraceRef>>> =
            BTreeMap::new();
        for finding in &scan.findings {
            let Some(pkg) = finding.package_name.as_deref() else {
                continue;
            };
            let Some(ver) = finding.installed_version.as_deref() else {
                continue;
            };
            let pkg_match = waiver
                .package_name
                .as_deref()
                .is_none_or(|p| p.eq_ignore_ascii_case(pkg));
            let rule_match = waiver.rule.as_deref().is_none_or(|r| {
                finding.rule.eq_ignore_ascii_case(r)
                    || finding.cve_ids.iter().any(|c| c.eq_ignore_ascii_case(r))
            });
            let ver_match = waiver.pinned_version.as_deref().is_none_or(|pv| pv == ver);
            let path_match = waiver
                .path_prefix
                .as_deref()
                .map(|p| p.trim().trim_start_matches("./").trim_end_matches('/'))
                .filter(|p| !p.is_empty())
                .is_none_or(|prefix| {
                    let fp = finding.path.trim().trim_start_matches("./");
                    fp == prefix || fp.starts_with(&format!("{prefix}/"))
                });
            if pkg_match && rule_match && ver_match && path_match {
                by_pkg_ver
                    .entry(pkg.to_owned())
                    .or_default()
                    .entry(ver.to_owned())
                    .or_default()
                    .push(trace_ref_for_finding(scan, finding, &dup_links));
            }
        }

        for (pkg, versions) in by_pkg_ver {
            if versions.len() < 2 {
                continue;
            }
            seen_keys.insert((waiver.waiver_id.clone(), pkg.to_ascii_lowercase()));
            let matched_versions: Vec<WaiverVersionMatch> = versions
                .into_iter()
                .map(|(installed_version, traces)| WaiverVersionMatch {
                    installed_version,
                    traces,
                })
                .collect();
            let ver_joined = matched_versions
                .iter()
                .map(|v| v.installed_version.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let count = matched_versions.len();
            results.push(MultiVersionWaiverMatch {
                waiver_id: waiver.waiver_id.clone(),
                source_file: waiver.source_file.clone(),
                package_name: pkg.clone(),
                justification: waiver.justification.clone(),
                author: waiver.author.clone(),
                expires_at: waiver.expires_at.clone(),
                version_unpinned: waiver.pinned_version.is_none(),
                matched_versions,
                distinct_version_count: count,
                summary: format!(
                    "Waiver '{}' covers {count} distinct versions of {pkg} ({ver_joined}). Pin to a specific version if unintended.",
                    waiver.waiver_id
                ),
            });
        }
    }

    // Also inspect inline SARIF / .ottoignore FindingSuppression records sharing
    // the same source_file + justification across multiple package versions.
    type InlineKey = (String, String, String);
    struct InlineGroup {
        author: Option<String>,
        expires_at: Option<String>,
        versions: BTreeMap<String, Vec<ReportTraceRef>>,
    }
    let mut inline_groups: BTreeMap<InlineKey, InlineGroup> = BTreeMap::new();
    for finding in &scan.findings {
        let (Some(pkg), Some(ver)) = (
            finding.package_name.as_deref(),
            finding.installed_version.as_deref(),
        ) else {
            continue;
        };
        for sup in &finding.suppressions {
            let src = sup.source_file.clone().unwrap_or_else(|| sup.kind.clone());
            let just = sup.justification.clone().unwrap_or_default();
            let key = (src, just, pkg.to_owned());
            let entry = inline_groups.entry(key).or_insert_with(|| InlineGroup {
                author: sup.author.clone(),
                expires_at: sup.expires_at.clone(),
                versions: BTreeMap::new(),
            });
            entry
                .versions
                .entry(ver.to_owned())
                .or_default()
                .push(trace_ref_for_finding(scan, finding, &dup_links));
        }
    }

    for (
        (src, just, pkg),
        InlineGroup {
            author,
            expires_at,
            versions,
        },
    ) in inline_groups
    {
        if versions.len() < 2 {
            continue;
        }
        let synth_id = format!("{src}:{pkg}");
        if seen_keys.contains(&(synth_id.clone(), pkg.to_ascii_lowercase())) {
            continue;
        }
        let matched_versions: Vec<WaiverVersionMatch> = versions
            .into_iter()
            .map(|(installed_version, traces)| WaiverVersionMatch {
                installed_version,
                traces,
            })
            .collect();
        let ver_joined = matched_versions
            .iter()
            .map(|v| v.installed_version.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let count = matched_versions.len();
        results.push(MultiVersionWaiverMatch {
            waiver_id: synth_id,
            source_file: src,
            package_name: pkg.clone(),
            justification: just,
            author,
            expires_at,
            version_unpinned: true,
            matched_versions,
            distinct_version_count: count,
            summary: format!(
                "Suppression applies across {count} versions of {pkg} ({ver_joined})."
            ),
        });
    }

    results
}

// ---------------------------------------------------------------------------
// OT-18.06: Notify owners before a temporary exception expires
// ---------------------------------------------------------------------------

/// Urgency tier for an expiring temporary exception notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExpiryUrgency {
    Expired,
    Critical24h,
    Soon7d,
    Upcoming14d,
}

/// Owner notification emitted ahead of (or upon) temporary exception expiry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExpiryNotification {
    pub trace: ReportTraceRef,
    pub recipient: String,
    pub recipient_source: String,
    pub source_file: String,
    pub expires_at: String,
    pub hours_remaining: i64,
    pub urgency: ExpiryUrgency,
    pub retire_instead_of_renew: bool,
    pub message: String,
}

/// Evaluate temporary exceptions in `scan` against `now` and emit owner
/// notifications within `lead_days` before expiry (OT-18.06).
pub fn plan_expiry_notifications(
    scan: &ScanDetail,
    now: DateTime<Utc>,
    lead_days: i64,
    owner_by_fingerprint: &BTreeMap<String, String>,
    fallback_maintainer: &str,
) -> Vec<ExpiryNotification> {
    let dup_links = detect_duplicate_links(scan);
    let max_hours = lead_days.max(1) * 24;
    let mut notes = Vec::new();

    for finding in &scan.findings {
        let trace = trace_ref_for_finding(scan, finding, &dup_links);
        for sup in &finding.suppressions {
            let Some(exp_raw) = sup.expires_at.as_deref() else {
                continue;
            };
            let Ok(exp_dt) = DateTime::parse_from_rfc3339(exp_raw) else {
                continue;
            };
            let exp_utc = exp_dt.with_timezone(&Utc);
            let secs_remaining = (exp_utc - now).num_seconds();
            let is_expired = secs_remaining <= 0;
            let hours_remaining = if is_expired {
                (exp_utc - now).num_hours()
            } else {
                // Round up sub-hour remaining windows (e.g. 30 min -> 1h) so a
                // soon-expiring waiver is NEVER misclassified as expired.
                (secs_remaining + 3599) / 3600
            };
            if hours_remaining > max_hours {
                continue;
            }
            let urgency = if is_expired {
                ExpiryUrgency::Expired
            } else if hours_remaining <= 24 {
                ExpiryUrgency::Critical24h
            } else if hours_remaining <= 7 * 24 {
                ExpiryUrgency::Soon7d
            } else {
                ExpiryUrgency::Upcoming14d
            };

            let (recipient, recipient_source) = if let Some(owner) =
                owner_by_fingerprint.get(&finding.fingerprint)
            {
                (owner.clone(), "finding_owner".to_owned())
            } else if let Some(author) = sup.author.as_deref().filter(|a| !a.trim().is_empty()) {
                (author.to_owned(), "waiver_author".to_owned())
            } else {
                (
                    fallback_maintainer.to_owned(),
                    "repository_maintainer".to_owned(),
                )
            };

            let retire_instead_of_renew = trace.disposition == TraceDisposition::Resolved;
            let action_hint = if retire_instead_of_renew {
                "Finding is already resolved; retire this temporary exception instead of renewing."
            } else if trace.disposition == TraceDisposition::Duplicate {
                "Duplicate finding; align expiry with its canonical issue."
            } else if hours_remaining <= 0 {
                "Temporary exception has expired; remediate or re-approve immediately."
            } else {
                "Review and remediate or renew before expiry."
            };

            notes.push(ExpiryNotification {
                trace: trace.clone(),
                recipient: recipient.clone(),
                recipient_source,
                source_file: sup
                    .source_file
                    .clone()
                    .unwrap_or_else(|| sup.kind.clone()),
                expires_at: exp_raw.to_owned(),
                hours_remaining,
                urgency,
                retire_instead_of_renew,
                message: format!(
                    "Notify {recipient}: exception on {} ({}) {} ({hours_remaining}h). {action_hint}",
                    finding.rule,
                    finding.path,
                    if hours_remaining <= 0 {
                        "expired"
                    } else {
                        "expires soon"
                    }
                ),
            });
        }
    }

    notes.sort_by_key(|n| (n.urgency, n.hours_remaining));
    notes
}

// ---------------------------------------------------------------------------
// OT-18.07: Flag suppressions orphaned by package removal
// ---------------------------------------------------------------------------

/// Configured suppression rule inspected for orphan status against current inventory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfiguredSuppression {
    pub suppression_id: String,
    pub source_file: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    pub package_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<String>,
    pub justification: String,
}

/// Suppression flagged as orphaned because its target package was removed (OT-18.07).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrphanedSuppression {
    pub suppression_id: String,
    pub source_file: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    pub removed_package: String,
    pub justification: String,
    pub historical_traces: Vec<ReportTraceRef>,
    pub recommendation: String,
}

/// Flag configured suppressions targeting packages no longer present in
/// `active_packages`, preserving traceable links to any prior report findings
/// (including duplicates and resolved items) (OT-18.07).
pub fn detect_orphaned_suppressions(
    scan: &ScanDetail,
    configured: &[ConfiguredSuppression],
    active_packages: &BTreeSet<String>,
) -> Vec<OrphanedSuppression> {
    let dup_links = detect_duplicate_links(scan);
    let active_lower: BTreeSet<String> = active_packages
        .iter()
        .map(|p| p.to_ascii_lowercase())
        .collect();
    let mut orphaned = Vec::new();

    for rule in configured {
        let pkg_lower = rule.package_name.to_ascii_lowercase();
        if active_lower.contains(&pkg_lower) {
            continue;
        }
        let historical_traces: Vec<ReportTraceRef> = scan
            .findings
            .iter()
            .filter(|f| {
                f.package_name
                    .as_deref()
                    .is_some_and(|p| p.eq_ignore_ascii_case(&rule.package_name))
                    && rule.rule.as_deref().is_none_or(|r| {
                        f.rule.eq_ignore_ascii_case(r)
                            || f.cve_ids.iter().any(|c| c.eq_ignore_ascii_case(r))
                    })
            })
            .map(|f| trace_ref_for_finding(scan, f, &dup_links))
            .collect();

        orphaned.push(OrphanedSuppression {
            suppression_id: rule.suppression_id.clone(),
            source_file: rule.source_file.clone(),
            line: rule.line,
            removed_package: rule.package_name.clone(),
            justification: rule.justification.clone(),
            historical_traces,
            recommendation: format!(
                "Package '{}' is no longer in the active dependency inventory; remove orphaned suppression '{}' from {}.",
                rule.package_name, rule.suppression_id, rule.source_file
            ),
        });
    }

    orphaned
}
