//! Release-to-release security comparison with provenance-aware delta attribution.
//!
//! Distinguishes genuine code changes from scanner binary upgrades, rule-pack
//! changes, dropped rules (lost coverage), and advisory database updates:
//! - Rescanning identical code after dropping a rule reports **lost coverage**
//!   separately and refuses to count the old finding as fixed.
//! - New findings introduced on identical code by a scanner upgrade, rule-pack
//!   bump, or Trivy DB update are attributed to `scanner_or_rule_change` or
//!   `db_update` rather than misattributed as code regressions.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use otto_core::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    Check, EngineNote, EngineProvenance, EngineRun, EngineVersion, Finding, FindingAnnotations,
    ScanDetail, ScanMetrics, ScanMode, ScanStatus, ScanSummary, ScanTrigger, Severity,
    VcsProvenance, WorkingTreeStatus,
};

/// Root-cause category assigned to each delta between baseline and target scans.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeltaAttribution {
    /// Code changed while scanner version, rule pack, active rule coverage, and
    /// advisory database stayed identical.
    CodeChange,
    /// Scanner binary version, rule-pack revision, or active rule set changed
    /// (including dropped rules or missing/failed engines).
    ScannerOrRuleChange,
    /// Advisory vulnerability database timestamp or digest updated while the
    /// scanner binary and rule pack remained unchanged.
    DbUpdate,
    /// Both code revision and scanner/rule/DB provenance changed while the rule
    /// remained active, so the delta cannot be attributed purely to code.
    MixedCodeAndToolChange,
}

/// Lifecycle disposition of a single finding across baseline -> target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingDisposition {
    /// Finding exists in both baseline and target scans.
    Persisted,
    /// Finding disappeared with verified active rule/engine coverage and without
    /// a tool/DB-only explanation on identical code.
    Fixed,
    /// Finding disappeared because its rule was dropped, its engine was missing
    /// or failed, its root was removed, or the target scan was incomplete.
    /// Never counted in `fixed`.
    LostCoverage,
    /// Finding disappeared on identical code while scanner version, rule pack,
    /// or advisory DB changed. Never counted as a code fix.
    DisappearedOnToolOrDbChange,
    /// New finding introduced by a code change.
    Introduced,
    /// New finding introduced by a scanner upgrade, rule-pack change, advisory
    /// DB update, or mixed code+tool change (never misattributed as a pure code
    /// regression).
    IntroducedByToolOrDbChange,
}

/// Per-engine provenance & rule-coverage changes detected between two scans.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoverageChange {
    pub engine: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dropped_rules: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added_rules: Vec<String>,
    pub engine_missing_or_failed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_changed: Option<(String, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_pack_changed: Option<(Option<String>, Option<String>)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub db_changed: Option<(Option<String>, Option<String>)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dropped_roots: Vec<String>,
}

impl CoverageChange {
    fn has_any_change(&self) -> bool {
        !self.dropped_rules.is_empty()
            || !self.added_rules.is_empty()
            || self.engine_missing_or_failed
            || self.version_changed.is_some()
            || self.rule_pack_changed.is_some()
            || self.db_changed.is_some()
            || !self.dropped_roots.is_empty()
    }
}

/// One classified finding delta between baseline and target scans.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeltaEntry {
    pub fingerprint: String,
    pub rule: String,
    pub engine: String,
    pub check: Check,
    pub severity: Severity,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    pub disposition: FindingDisposition,
    pub attribution: DeltaAttribution,
    pub reason: String,
}

/// Aggregate counters separating verified code fixes/regressions from lost
/// coverage and tool/rule/DB-driven deltas.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseComparisonSummary {
    /// `Some(true)` when both scans share identical clean Git revision(s),
    /// `Some(false)` when revisions differ or either checkout is dirty,
    /// `None` when Git provenance is unavailable on either scan.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identical_code: Option<bool>,
    pub persisted: usize,
    /// Verified fixes ONLY — strictly excludes `lost_coverage` and
    /// `disappeared_on_tool_or_db_change`.
    pub fixed: usize,
    /// Baseline findings whose rule, engine, or root lost coverage in target.
    pub lost_coverage: usize,
    /// Baseline findings that vanished on identical code after a scanner, rule,
    /// or advisory DB change (refused to be counted as fixed).
    pub disappeared_on_tool_or_db_change: usize,
    /// New findings attributed purely to `code_change`.
    pub introduced_code_change: usize,
    /// New findings attributed to `scanner_or_rule_change`.
    pub introduced_scanner_or_rule_change: usize,
    /// New findings attributed to `db_update`.
    pub introduced_db_update: usize,
    /// New findings where both code and scanner/rule/DB changed.
    pub introduced_mixed: usize,
    pub by_attribution: BTreeMap<DeltaAttribution, usize>,
}

/// Full release-comparison result across two scans or SARIF 2.1.0 documents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseComparison {
    pub baseline_scan_id: String,
    pub target_scan_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub baseline_vcs: Vec<VcsProvenance>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub target_vcs: Vec<VcsProvenance>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub coverage_changes: Vec<CoverageChange>,
    pub summary: ReleaseComparisonSummary,
    /// Explicit list of findings with lost coverage so callers never conflate
    /// them with fixed findings.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lost_coverage_findings: Vec<DeltaEntry>,
    pub deltas: Vec<DeltaEntry>,
}

/// Compare a `baseline` scan against a `target` scan, separating code changes
/// from scanner upgrades, rule-pack changes, dropped-rule lost coverage, and
/// advisory database updates.
pub fn compare_releases(baseline: &ScanDetail, target: &ScanDetail) -> ReleaseComparison {
    let identical_code =
        determine_identical_code(&baseline.scan.vcs_provenance, &target.scan.vcs_provenance);

    let base_engines: HashMap<&str, &EngineRun> = baseline
        .scan
        .engines
        .iter()
        .map(|e| (e.name.as_str(), e))
        .collect();
    let target_engines: HashMap<&str, &EngineRun> = target
        .scan
        .engines
        .iter()
        .map(|e| (e.name.as_str(), e))
        .collect();
    let target_failed_or_skipped: BTreeSet<&str> = target
        .scan
        .skipped
        .iter()
        .map(|n| n.engine.as_str())
        .collect();

    let target_roots: BTreeSet<&str> = target
        .scan
        .scanned_roots
        .iter()
        .map(String::as_str)
        .collect();
    let dropped_roots: Vec<String> = baseline
        .scan
        .scanned_roots
        .iter()
        .filter(|r| !target_roots.is_empty() && !target_roots.contains(r.as_str()))
        .cloned()
        .collect();
    let dropped_root_set: BTreeSet<&str> = dropped_roots.iter().map(String::as_str).collect();

    let mut all_engine_names: BTreeSet<&str> = BTreeSet::new();
    all_engine_names.extend(base_engines.keys().copied());
    all_engine_names.extend(target_engines.keys().copied());
    for f in baseline.findings.iter().chain(target.findings.iter()) {
        all_engine_names.insert(f.engine.as_str());
    }

    let mut coverage_by_engine: HashMap<String, CoverageChange> = HashMap::new();
    for engine_name in all_engine_names {
        let base_run = base_engines.get(engine_name).copied();
        let tgt_run = target_engines.get(engine_name).copied();

        let base_rules = active_rule_set(base_run);
        let tgt_rules = active_rule_set(tgt_run);

        let mut dropped_rules = Vec::new();
        let mut added_rules = Vec::new();
        if let Some(ref tr) = tgt_rules {
            if let Some(ref br) = base_rules {
                for r in br {
                    if !tr.contains(r) {
                        dropped_rules.push(r.clone());
                    }
                }
                for r in tr {
                    if !br.contains(r) {
                        added_rules.push(r.clone());
                    }
                }
            } else {
                // Baseline did not record its full active rule set, but target
                // explicitly did: any baseline finding's rule missing from
                // target's active rule set is provably dropped coverage.
                let base_finding_rules: BTreeSet<&str> = baseline
                    .findings
                    .iter()
                    .filter(|f| f.engine == engine_name)
                    .map(|f| f.rule.as_str())
                    .collect();
                for r in base_finding_rules {
                    if !tr.contains(r) {
                        dropped_rules.push(r.to_owned());
                    }
                }
            }
        }
        dropped_rules.sort();
        added_rules.sort();

        let engine_missing_or_failed = (base_run.is_some()
            || baseline.findings.iter().any(|f| f.engine == engine_name))
            && (tgt_run.is_none() || target_failed_or_skipped.contains(engine_name));

        let version_changed = match (base_run, tgt_run) {
            (Some(b), Some(t)) if b.version.version != t.version.version => {
                Some((b.version.version.clone(), t.version.version.clone()))
            }
            _ => None,
        };

        let base_pack = base_run
            .and_then(|e| e.provenance.as_ref())
            .and_then(|p| p.rule_pack_revision.clone());
        let tgt_pack = tgt_run
            .and_then(|e| e.provenance.as_ref())
            .and_then(|p| p.rule_pack_revision.clone());
        let rule_pack_changed = match (&base_pack, &tgt_pack) {
            (Some(b), Some(t)) if b != t => Some((Some(b.clone()), Some(t.clone()))),
            (None, Some(t)) => Some((None, Some(t.clone()))),
            (Some(b), None) => Some((Some(b.clone()), None)),
            _ => None,
        };

        let base_db = db_marker(base_run);
        let tgt_db = db_marker(tgt_run);
        let db_changed = match (&base_db, &tgt_db) {
            (Some(b), Some(t)) if b != t => Some((Some(b.clone()), Some(t.clone()))),
            (None, Some(t)) => Some((None, Some(t.clone()))),
            (Some(b), None) => Some((Some(b.clone()), None)),
            _ => None,
        };

        coverage_by_engine.insert(
            engine_name.to_owned(),
            CoverageChange {
                engine: engine_name.to_owned(),
                dropped_rules,
                added_rules,
                engine_missing_or_failed,
                version_changed,
                rule_pack_changed,
                db_changed,
                dropped_roots: dropped_roots.clone(),
            },
        );
    }

    let base_map: BTreeMap<String, &Finding> = baseline
        .findings
        .iter()
        .map(|f| (finding_comparison_key(f), f))
        .collect();
    let target_map: BTreeMap<String, &Finding> = target
        .findings
        .iter()
        .map(|f| (finding_comparison_key(f), f))
        .collect();

    let target_scan_incomplete =
        target.scan.status != ScanStatus::Completed || target.truncated || target.scan.truncated;

    let mut summary = ReleaseComparisonSummary {
        identical_code,
        ..Default::default()
    };
    let mut deltas = Vec::new();
    let mut lost_coverage_findings = Vec::new();

    // 1. Persisted & disappeared findings (present in baseline).
    for (key, base_finding) in &base_map {
        if target_map.contains_key(key) {
            summary.persisted += 1;
            continue;
        }
        let cov = coverage_by_engine.get(&base_finding.engine);
        let rule_dropped = cov.is_some_and(|c| c.dropped_rules.contains(&base_finding.rule));
        let engine_lost = cov.is_some_and(|c| c.engine_missing_or_failed);
        let root_dropped = dropped_root_set.contains(base_finding.root.as_str());

        if rule_dropped || engine_lost || root_dropped || target_scan_incomplete {
            let reason = if rule_dropped {
                format!(
                    "Rule '{}' was dropped from engine '{}' active rules; reported as lost coverage and not counted as fixed.",
                    base_finding.rule, base_finding.engine
                )
            } else if engine_lost {
                format!(
                    "Engine '{}' did not complete in target scan; reported as lost coverage and not counted as fixed.",
                    base_finding.engine
                )
            } else if root_dropped {
                format!(
                    "Repository root '{}' was omitted from target scan; reported as lost coverage and not counted as fixed.",
                    base_finding.root
                )
            } else {
                "Target scan was incomplete or truncated; reported as lost coverage and not counted as fixed."
                    .into()
            };
            let entry = make_delta(
                base_finding,
                FindingDisposition::LostCoverage,
                DeltaAttribution::ScannerOrRuleChange,
                reason,
            );
            summary.lost_coverage += 1;
            *summary
                .by_attribution
                .entry(DeltaAttribution::ScannerOrRuleChange)
                .or_insert(0) += 1;
            lost_coverage_findings.push(entry.clone());
            deltas.push(entry);
            continue;
        }

        let version_or_pack_changed =
            cov.is_some_and(|c| c.version_changed.is_some() || c.rule_pack_changed.is_some());
        let db_changed = base_finding.check == Check::Vulnerability
            && cov.is_some_and(|c| c.db_changed.is_some());

        if identical_code == Some(true) && (version_or_pack_changed || db_changed) {
            let (attribution, reason) = if db_changed && !version_or_pack_changed {
                (
                    DeltaAttribution::DbUpdate,
                    format!(
                        "Identical code revision; advisory database changed for engine '{}', so disappearance is not counted as a code fix.",
                        base_finding.engine
                    ),
                )
            } else {
                (
                    DeltaAttribution::ScannerOrRuleChange,
                    format!(
                        "Identical code revision; scanner version or rule pack changed for engine '{}', so disappearance is not counted as a code fix.",
                        base_finding.engine
                    ),
                )
            };
            let entry = make_delta(
                base_finding,
                FindingDisposition::DisappearedOnToolOrDbChange,
                attribution,
                reason,
            );
            summary.disappeared_on_tool_or_db_change += 1;
            *summary.by_attribution.entry(attribution).or_insert(0) += 1;
            deltas.push(entry);
            continue;
        }

        let (attribution, reason) = if version_or_pack_changed || db_changed {
            (
                DeltaAttribution::MixedCodeAndToolChange,
                format!(
                    "Finding resolved across code change with concurrent scanner/rule/DB update in '{}'.",
                    base_finding.engine
                ),
            )
        } else {
            (
                DeltaAttribution::CodeChange,
                format!(
                    "Finding no longer reported under identical scanner, rule pack, and active coverage for '{}'.",
                    base_finding.engine
                ),
            )
        };
        let entry = make_delta(base_finding, FindingDisposition::Fixed, attribution, reason);
        summary.fixed += 1;
        *summary.by_attribution.entry(attribution).or_insert(0) += 1;
        deltas.push(entry);
    }

    // 2. Newly appeared findings (present in target only).
    for (key, tgt_finding) in &target_map {
        if base_map.contains_key(key) {
            continue;
        }
        let cov = coverage_by_engine.get(&tgt_finding.engine);
        let rule_added = cov.is_some_and(|c| c.added_rules.contains(&tgt_finding.rule));
        let version_or_pack_changed =
            cov.is_some_and(|c| c.version_changed.is_some() || c.rule_pack_changed.is_some());
        let db_changed = tgt_finding.check == Check::Vulnerability
            && cov.is_some_and(|c| c.db_changed.is_some());
        let engine_newly_added =
            !base_engines.is_empty() && !base_engines.contains_key(tgt_finding.engine.as_str());

        let (disposition, attribution, reason) = if rule_added || engine_newly_added {
            let reason = if rule_added {
                format!(
                    "Rule '{}' was newly enabled in engine '{}'; attributed to scanner/rule change rather than a code regression.",
                    tgt_finding.rule, tgt_finding.engine
                )
            } else {
                format!(
                    "Engine '{}' was newly added in target scan; attributed to scanner/rule change rather than a code regression.",
                    tgt_finding.engine
                )
            };
            (
                FindingDisposition::IntroducedByToolOrDbChange,
                DeltaAttribution::ScannerOrRuleChange,
                reason,
            )
        } else if identical_code == Some(true) {
            if db_changed && !version_or_pack_changed {
                (
                    FindingDisposition::IntroducedByToolOrDbChange,
                    DeltaAttribution::DbUpdate,
                    format!(
                        "Identical code revision; newly reported after advisory database update in '{}'.",
                        tgt_finding.engine
                    ),
                )
            } else if version_or_pack_changed || db_changed {
                (
                    FindingDisposition::IntroducedByToolOrDbChange,
                    DeltaAttribution::ScannerOrRuleChange,
                    format!(
                        "Identical code revision; newly reported after scanner or rule-pack update in '{}'.",
                        tgt_finding.engine
                    ),
                )
            } else {
                (
                    FindingDisposition::Introduced,
                    DeltaAttribution::CodeChange,
                    format!(
                        "Newly reported under identical scanner and rule pack in '{}'.",
                        tgt_finding.engine
                    ),
                )
            }
        } else if db_changed && !version_or_pack_changed && identical_code.is_none() {
            (
                FindingDisposition::IntroducedByToolOrDbChange,
                DeltaAttribution::DbUpdate,
                format!(
                    "Advisory database updated in '{}' with no VCS code change recorded.",
                    tgt_finding.engine
                ),
            )
        } else if version_or_pack_changed || db_changed {
            (
                FindingDisposition::IntroducedByToolOrDbChange,
                DeltaAttribution::MixedCodeAndToolChange,
                format!(
                    "Both code revision and scanner/rule/DB changed for '{}'; not attributed purely to a code regression.",
                    tgt_finding.engine
                ),
            )
        } else {
            (
                FindingDisposition::Introduced,
                DeltaAttribution::CodeChange,
                format!(
                    "Introduced by code change under identical scanner, rule pack, and advisory DB in '{}'.",
                    tgt_finding.engine
                ),
            )
        };

        match attribution {
            DeltaAttribution::CodeChange => summary.introduced_code_change += 1,
            DeltaAttribution::ScannerOrRuleChange => summary.introduced_scanner_or_rule_change += 1,
            DeltaAttribution::DbUpdate => summary.introduced_db_update += 1,
            DeltaAttribution::MixedCodeAndToolChange => summary.introduced_mixed += 1,
        }
        *summary.by_attribution.entry(attribution).or_insert(0) += 1;
        deltas.push(make_delta(tgt_finding, disposition, attribution, reason));
    }

    let mut coverage_changes: Vec<CoverageChange> = coverage_by_engine
        .into_values()
        .filter(CoverageChange::has_any_change)
        .collect();
    coverage_changes.sort_by(|a, b| a.engine.cmp(&b.engine));

    ReleaseComparison {
        baseline_scan_id: baseline.scan.id.clone(),
        target_scan_id: target.scan.id.clone(),
        baseline_vcs: baseline.scan.vcs_provenance.clone(),
        target_vcs: target.scan.vcs_provenance.clone(),
        coverage_changes,
        summary,
        lost_coverage_findings,
        deltas,
    }
}

/// Compare two exported SARIF 2.1.0 documents with full provenance and
/// active-rule coverage analysis.
pub fn compare_sarif_releases(
    baseline_sarif: &Value,
    target_sarif: &Value,
) -> Result<ReleaseComparison> {
    let baseline = sarif_to_scan_detail(baseline_sarif)?;
    let target = sarif_to_scan_detail(target_sarif)?;
    Ok(compare_releases(&baseline, &target))
}

fn sarif_to_scan_detail(doc: &Value) -> Result<ScanDetail> {
    if doc["version"].as_str() != Some("2.1.0") {
        return Err(Error::Invalid(
            "Release comparison requires SARIF 2.1.0 documents.".into(),
        ));
    }
    let runs = doc["runs"]
        .as_array()
        .filter(|r| !r.is_empty())
        .ok_or_else(|| Error::Invalid("SARIF document contains no runs.".into()))?;

    let mut scan_id = String::from("sarif");
    let mut status = ScanStatus::Completed;
    let mut truncated = false;
    let mut engines = Vec::new();
    let mut skipped = Vec::new();
    let mut vcs_provenance = Vec::new();
    let mut findings = Vec::new();

    for (run_idx, run) in runs.iter().enumerate() {
        if let Some(id) = run["properties"]["ottoScanId"].as_str() {
            scan_id = id.to_owned();
        }
        if let Some(st) = run["properties"]["ottoScanStatus"].as_str() {
            status = match st {
                "failed" => ScanStatus::Failed,
                "cancelled" => ScanStatus::Cancelled,
                "running" => ScanStatus::Running,
                "queued" => ScanStatus::Queued,
                _ => ScanStatus::Completed,
            };
        }
        if run["properties"]["ottoIncomplete"] == true {
            truncated = true;
        }
        if let Some(invocations) = run["invocations"].as_array() {
            for inv in invocations {
                if inv["executionSuccessful"] == false {
                    status = ScanStatus::Failed;
                }
                if let Some(notes) = inv["toolExecutionNotifications"].as_array() {
                    for note in notes {
                        if let Some(eng) = note["properties"]["ottoEngine"].as_str() {
                            skipped.push(EngineNote {
                                engine: eng.to_owned(),
                                reason: note["message"]["text"]
                                    .as_str()
                                    .unwrap_or("scanner note")
                                    .to_owned(),
                                failed: note["properties"]["ottoEngineFailed"] == true,
                            });
                        }
                    }
                }
            }
        }
        if let Some(vcs_arr) = run["versionControlProvenance"].as_array() {
            for item in vcs_arr {
                let dirty_status = match item["properties"]["ottoWorkingTreeStatus"].as_str() {
                    Some("clean") => Some(WorkingTreeStatus::Clean),
                    Some("dirty") => Some(WorkingTreeStatus::Dirty),
                    Some("unavailable") => Some(WorkingTreeStatus::Unavailable),
                    _ => None,
                };
                let dirty = item["properties"]["ottoWorkingTreeDirty"] == true
                    || dirty_status == Some(WorkingTreeStatus::Dirty);
                vcs_provenance.push(VcsProvenance {
                    repository_uri: item["repositoryUri"].as_str().map(str::to_owned),
                    revision_id: item["revisionId"].as_str().map(|s| s.to_ascii_lowercase()),
                    branch: item["branch"].as_str().map(str::to_owned),
                    dirty,
                    dirty_status,
                });
            }
        }

        let driver = &run["tool"]["driver"];
        let driver_name = driver["name"].as_str().unwrap_or("sarif");
        let driver_version = driver["semanticVersion"]
            .as_str()
            .or_else(|| driver["version"].as_str())
            .unwrap_or("unknown");
        let driver_rules: Vec<String> = driver["rules"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|r| r["id"].as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();

        if let Some(exts) = run["tool"]["extensions"].as_array() {
            for ext in exts {
                let Some(name) = ext["name"].as_str() else {
                    continue;
                };
                let ver = ext["version"]
                    .as_str()
                    .or_else(|| ext["semanticVersion"].as_str())
                    .unwrap_or("unknown")
                    .to_owned();
                let props = &ext["properties"];
                let rule_pack_revision = props["ottoRulePackRevision"].as_str().map(str::to_owned);
                let db_updated_at = props["ottoDbUpdatedAt"].as_str().map(str::to_owned);
                let db_digest = props["ottoDbDigest"].as_str().map(str::to_owned);
                let active_rules_recorded = props["ottoActiveRules"].is_array();
                let active_rules: Vec<String> = props["ottoActiveRules"]
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                let has_prov = rule_pack_revision.is_some()
                    || db_updated_at.is_some()
                    || db_digest.is_some()
                    || active_rules_recorded
                    || !active_rules.is_empty();
                engines.push(EngineRun {
                    name: name.to_owned(),
                    version: EngineVersion {
                        version: ver,
                        updated_at: props["ottoUpdatedAt"]
                            .as_str()
                            .unwrap_or_default()
                            .to_owned(),
                        checked_at: String::new(),
                    },
                    metrics: ScanMetrics::default(),
                    mode: ScanMode::Full,
                    provenance: has_prov.then_some(EngineProvenance {
                        rule_pack_revision,
                        db_updated_at,
                        db_digest,
                        active_rules,
                        active_rules_recorded,
                        ..Default::default()
                    }),
                });
            }
        } else {
            let props = &driver["properties"];
            let rule_pack_revision = props["ottoRulePackRevision"].as_str().map(str::to_owned);
            let db_updated_at = props["ottoDbUpdatedAt"].as_str().map(str::to_owned);
            let db_digest = props["ottoDbDigest"].as_str().map(str::to_owned);
            let active_rules_recorded = props["ottoActiveRules"].is_array();
            let active_rules: Vec<String> = props["ottoActiveRules"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_else(|| driver_rules.clone());
            engines.push(EngineRun {
                name: driver_name.to_owned(),
                version: EngineVersion {
                    version: driver_version.to_owned(),
                    updated_at: String::new(),
                    checked_at: String::new(),
                },
                metrics: ScanMetrics::default(),
                mode: ScanMode::Full,
                provenance: Some(EngineProvenance {
                    rule_pack_revision,
                    db_updated_at,
                    db_digest,
                    active_rules,
                    active_rules_recorded,
                    ..Default::default()
                }),
            });
        }

        if let Some(results) = run["results"].as_array() {
            for (idx, item) in results.iter().enumerate() {
                if matches!(
                    item["kind"].as_str(),
                    Some("pass" | "notApplicable" | "informational")
                ) || item["baselineState"] == "absent"
                {
                    continue;
                }
                let rule = item["ruleId"]
                    .as_str()
                    .or_else(|| {
                        item["ruleIndex"]
                            .as_u64()
                            .and_then(|i| driver_rules.get(i as usize).map(String::as_str))
                    })
                    .unwrap_or("sarif")
                    .to_owned();
                let engine = item["properties"]["engine"]
                    .as_str()
                    .unwrap_or(driver_name)
                    .to_owned();
                let check = serde_json::from_value::<Check>(item["properties"]["check"].clone())
                    .unwrap_or(Check::Sast);
                let severity = match item["level"].as_str() {
                    Some("error") => Severity::High,
                    Some("warning") => Severity::Medium,
                    Some("note") => Severity::Low,
                    _ => Severity::Unknown,
                };
                let phys = &item["locations"][0]["physicalLocation"];
                let path = phys["artifactLocation"]["uri"]
                    .as_str()
                    .unwrap_or("")
                    .to_owned();
                let root = phys["artifactLocation"]["uriBaseId"]
                    .as_str()
                    .unwrap_or("ROOT_0")
                    .to_owned();
                let line = phys["region"]["startLine"].as_u64();
                let fingerprint = item["partialFingerprints"]["otto/v1"]
                    .as_str()
                    .or_else(|| item["partialFingerprints"]["primaryLocationLineHash"].as_str())
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("sarif-{run_idx}-{idx}-{engine}-{rule}-{path}"));
                findings.push(Finding {
                    sarif_source: None,
                    fingerprint,
                    engine,
                    check,
                    severity,
                    root,
                    path,
                    line,
                    end_line: phys["region"]["endLine"].as_u64(),
                    title: rule.clone(),
                    rule,
                    description: item["message"]["text"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                    fix: String::new(),
                    cve_ids: Vec::new(),
                    cwe_ids: Vec::new(),
                    package_name: item["properties"]["package_name"]
                        .as_str()
                        .map(str::to_owned),
                    installed_version: item["properties"]["installed_version"]
                        .as_str()
                        .map(str::to_owned),
                    fixed_version: item["properties"]["fixed_version"]
                        .as_str()
                        .map(str::to_owned),
                    references: Vec::new(),
                    original_severity: None,
                    relevance: None,
                    mitigation_reason: None,
                    reachability: None,
                    suppressions: Vec::new(),
                });
            }
        }
    }

    Ok(ScanDetail {
        scan: ScanSummary {
            id: scan_id,
            status,
            created_at: String::new(),
            started_at: None,
            finished_at: None,
            engine: None,
            metrics: None,
            error: None,
            count: findings.len() as u32,
            engines,
            trigger: ScanTrigger::Manual,
            skipped,
            scanned_roots: Vec::new(),
            truncated,
            progress: None,
            vcs_provenance,
            workspace_graph_digest: None,
            manifest_health: Vec::new(),
            workspaces: Vec::new(),
            installed_packages: None,
        },
        findings,
        annotations: FindingAnnotations::default(),
        progress: None,
        truncated,
        by_severity: None,
        finding_count: None,
        remediation_proofs: Vec::new(),
    })
}

/// Collect sanitized Git `versionControlProvenance` directly from `.git`
/// metadata for each scanned root (supports standard checkouts and worktrees).
/// Always preserves a 1-to-1 status entry per scanned root so a root without
/// readable Git metadata is recorded as [`WorkingTreeStatus::Unavailable`]
/// rather than silently dropped (OT-18.19). Never exposes credentials or
/// workstation-local paths. This runs Git synchronously, so async callers must
/// dispatch it to the blocking pool.
pub fn collect_git_provenance(roots: &[PathBuf]) -> Vec<VcsProvenance> {
    roots
        .iter()
        .map(|root| {
            read_git_provenance_for_root(root).unwrap_or(VcsProvenance {
                repository_uri: None,
                revision_id: None,
                branch: None,
                dirty: false,
                dirty_status: Some(WorkingTreeStatus::Unavailable),
            })
        })
        .collect()
}

fn normalized_repo_uri_key(raw: &str) -> String {
    raw.trim()
        .trim_end_matches('/')
        .trim_end_matches(".git")
        .to_ascii_lowercase()
}

fn git_repo_contains_commit(root: &Path, revision_id: &str) -> bool {
    if !is_full_git_sha(revision_id) {
        return false;
    }
    let spec = format!("{revision_id}^{{commit}}");
    #[expect(
        clippy::disallowed_methods,
        reason = "Git object check runs in the scan blocking pool or a synchronous test"
    )]
    std::process::Command::new("git")
        .arg("--no-optional-locks")
        .arg("-C")
        .arg(root)
        .args(["cat-file", "-e", &spec])
        .env("GIT_TERMINAL_PROMPT", "0")
        .status()
        .is_ok_and(|s| s.success())
}

fn canonical_path_str(path: &Path) -> String {
    std::fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .trim_end_matches('/')
        .to_owned()
}

/// Resolve verified repository relocations in `scan` against `current_roots`
/// before visibility filtering and trace-root mapping (OT-18.21).
///
/// Only remaps a saved `scanned_roots[idx]` that is no longer in `current_roots`
/// when a **unique** current root verifies the same Git repository identity
/// (matching sanitized `repository_uri` and/or containing the recorded
/// `revision_id` commit). Unrelated folders are never matched, and downstream
/// callers still enforce current project authorization via `retain_visible_rows`.
pub fn reconcile_relocated_roots(scan: &mut ScanDetail, current_roots: &[PathBuf]) {
    if scan.scan.scanned_roots.is_empty() || current_roots.is_empty() {
        return;
    }
    let current_canon: Vec<(PathBuf, String)> = current_roots
        .iter()
        .map(|p| {
            let canon = std::fs::canonicalize(p).unwrap_or_else(|_| p.clone());
            let key = canon.to_string_lossy().trim_end_matches('/').to_owned();
            (canon, key)
        })
        .collect();
    let current_set: BTreeSet<&str> = current_canon.iter().map(|(_, k)| k.as_str()).collect();
    let mut claimed: BTreeSet<String> = scan
        .scan
        .scanned_roots
        .iter()
        .map(|r| canonical_path_str(Path::new(r)))
        .filter(|k| current_set.contains(k.as_str()))
        .collect();

    let mut cand_prov: Vec<(String, Option<VcsProvenance>)> = Vec::new();
    let mut remaps: Vec<(String, String)> = Vec::new();

    for idx in 0..scan.scan.scanned_roots.len() {
        let orig = scan.scan.scanned_roots[idx].clone();
        let orig_canon = canonical_path_str(Path::new(&orig));
        if current_set.contains(orig_canon.as_str()) {
            continue;
        }
        let Some(recorded) = scan.scan.vcs_provenance.get(idx) else {
            continue;
        };
        let want_uri = recorded
            .repository_uri
            .as_deref()
            .map(normalized_repo_uri_key)
            .filter(|s| !s.is_empty());
        let want_rev = recorded
            .revision_id
            .as_deref()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| is_full_git_sha(s));
        if want_uri.is_none() && want_rev.is_none() {
            continue;
        }

        if cand_prov.is_empty() {
            for (path, key) in &current_canon {
                cand_prov.push((key.clone(), read_git_provenance_for_root(path)));
            }
        }

        let mut matches: Vec<String> = Vec::new();
        for ((path, key), (_, prov)) in current_canon.iter().zip(cand_prov.iter()) {
            if claimed.contains(key) {
                continue;
            }
            let Some(prov) = prov else {
                continue;
            };
            let uri_matches = match (&want_uri, &prov.repository_uri) {
                (Some(w), Some(c)) => normalized_repo_uri_key(c) == *w,
                _ => false,
            };
            let rev_matches = match &want_rev {
                Some(w) => {
                    prov.revision_id
                        .as_deref()
                        .is_some_and(|c| c.eq_ignore_ascii_case(w))
                        || git_repo_contains_commit(path, w)
                }
                None => false,
            };
            // When both URI and revision are recorded, require neither to contradict
            // a different repository: matching revision or matching URI verifies identity.
            let uri_conflict = match (&want_uri, &prov.repository_uri) {
                (Some(w), Some(c)) => normalized_repo_uri_key(c) != *w,
                _ => false,
            };
            if (rev_matches || uri_matches) && (!uri_conflict || rev_matches) {
                matches.push(key.clone());
            }
        }

        if matches.len() == 1 {
            let replacement = matches.remove(0);
            claimed.insert(replacement.clone());
            scan.scan.scanned_roots[idx] = replacement.clone();
            remaps.push((orig, replacement));
        }
    }

    if remaps.is_empty() {
        return;
    }
    for finding in &mut scan.findings {
        let f_trim = finding.root.trim_end_matches('/');
        for (old, new_root) in &remaps {
            if f_trim == old.trim_end_matches('/') {
                finding.root = new_root.clone();
                break;
            }
        }
    }
}

fn read_git_provenance_for_root(root: &Path) -> Option<VcsProvenance> {
    let git_dir = resolve_git_dir(root)?;
    let head_raw = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let head = head_raw.trim();

    let (branch, revision_id) = if let Some(ref_path) = head.strip_prefix("ref:") {
        let ref_rel = ref_path.trim();
        let branch = ref_rel.strip_prefix("refs/heads/").map(str::to_owned);
        let rev = resolve_git_ref(&git_dir, ref_rel);
        (branch, rev)
    } else if is_full_git_sha(head) {
        (None, Some(head.to_ascii_lowercase()))
    } else {
        (None, None)
    };

    let common_dir = resolve_common_git_dir(&git_dir);
    let repository_uri = std::fs::read_to_string(common_dir.join("config"))
        .ok()
        .and_then(|cfg| extract_origin_url(&cfg))
        .and_then(|url| sanitize_repository_uri(&url));

    if repository_uri.is_none() && revision_id.is_none() {
        return None;
    }

    let dirty_status = read_git_working_tree_status(root);
    let dirty = dirty_status == WorkingTreeStatus::Dirty;

    Some(VcsProvenance {
        repository_uri,
        revision_id,
        branch,
        dirty,
        dirty_status: Some(dirty_status),
    })
}

/// Inspect actual Git working-tree and index status for `root` without
/// executing repository hooks or acquiring optional index locks (OT-18.19).
/// Returns [`WorkingTreeStatus::Unavailable`] when git status cannot be
/// verified so unknown cleanliness is never certified as clean.
fn read_git_working_tree_status(root: &Path) -> WorkingTreeStatus {
    #[expect(
        clippy::disallowed_methods,
        reason = "Git status runs in the scan blocking pool or a synchronous test"
    )]
    let output = otto_git_cmd::hardened_std_command()
        .arg("--no-optional-locks")
        .arg("-c")
        .arg("core.fsmonitor=false")
        .arg("-c")
        .arg("core.untrackedCache=false")
        .arg("-C")
        .arg(root)
        .args(["status", "--porcelain=v1", "--untracked-files=normal"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .output();
    match output {
        Ok(out) if out.status.success() => {
            if out.stdout.iter().any(|b| !b.is_ascii_whitespace()) {
                WorkingTreeStatus::Dirty
            } else {
                WorkingTreeStatus::Clean
            }
        }
        _ => WorkingTreeStatus::Unavailable,
    }
}

fn resolve_git_dir(root: &Path) -> Option<PathBuf> {
    let dot_git = root.join(".git");
    if dot_git.is_dir() {
        return Some(dot_git);
    }
    if dot_git.is_file() {
        let text = std::fs::read_to_string(&dot_git).ok()?;
        let target = text.trim().strip_prefix("gitdir:")?.trim();
        let candidate = PathBuf::from(target);
        let resolved = if candidate.is_absolute() {
            candidate
        } else {
            root.join(candidate)
        };
        if resolved.is_dir() {
            return Some(resolved);
        }
    }
    None
}

fn resolve_common_git_dir(git_dir: &Path) -> PathBuf {
    let commondir_file = git_dir.join("commondir");
    if let Ok(raw) = std::fs::read_to_string(commondir_file) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            let path = PathBuf::from(trimmed);
            let resolved = if path.is_absolute() {
                path
            } else {
                git_dir.join(path)
            };
            if resolved.is_dir() {
                return resolved;
            }
        }
    }
    git_dir.to_path_buf()
}

fn resolve_git_ref(git_dir: &Path, ref_rel: &str) -> Option<String> {
    if ref_rel.contains("..") || ref_rel.starts_with('/') {
        return None;
    }
    for base in [git_dir.to_path_buf(), resolve_common_git_dir(git_dir)] {
        let loose = base.join(ref_rel);
        if let Ok(raw) = std::fs::read_to_string(loose) {
            let trimmed = raw.trim();
            if is_full_git_sha(trimmed) {
                return Some(trimmed.to_ascii_lowercase());
            }
        }
        let packed = base.join("packed-refs");
        if let Ok(raw) = std::fs::read_to_string(packed) {
            for line in raw.lines() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') || line.starts_with('^') {
                    continue;
                }
                let mut parts = line.split_whitespace();
                if let (Some(sha), Some(name)) = (parts.next(), parts.next()) {
                    if name == ref_rel && is_full_git_sha(sha) {
                        return Some(sha.to_ascii_lowercase());
                    }
                }
            }
        }
    }
    None
}

fn extract_origin_url(config: &str) -> Option<String> {
    let mut in_origin = false;
    for raw_line in config.lines() {
        let line = raw_line.trim();
        if line.starts_with('[') && line.ends_with(']') {
            let section = line[1..line.len() - 1].trim();
            in_origin = section == r#"remote "origin""#;
            continue;
        }
        if !in_origin {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            if k.trim().eq_ignore_ascii_case("url") {
                let val = v.trim();
                if !val.is_empty() {
                    return Some(val.to_owned());
                }
            }
        }
    }
    None
}

/// Sanitize a Git remote URL for SARIF `versionControlProvenance.repositoryUri`:
/// strips credentials, query/fragment components, and `.git` suffix, converts
/// SCP-style SSH URLs (`git@host:org/repo.git`) to `https://host/org/repo`, and
/// rejects workstation-local paths.
pub fn sanitize_repository_uri(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return None;
    }
    // Reject local filesystem paths and `file://` URIs.
    if trimmed.starts_with('/')
        || trimmed.starts_with("file://")
        || trimmed.contains('\\')
        || trimmed.starts_with('.')
    {
        return None;
    }
    // Convert SCP-style SSH URL (`git@github.com:org/repo.git`) into clean HTTPS URI.
    if !trimmed.contains("://") {
        let after_at = trimmed.split_once('@').map_or(trimmed, |(_, r)| r);
        let (host, path) = after_at.split_once(':')?;
        if host.is_empty() || path.is_empty() || host.contains('/') {
            return None;
        }
        let clean_path = path
            .trim_start_matches('/')
            .trim_end_matches('/')
            .trim_end_matches(".git");
        if clean_path.is_empty() || clean_path.contains(['@', '?', '#', '%']) {
            return None;
        }
        return Some(format!("https://{host}/{clean_path}"));
    }

    let parsed = reqwest::Url::parse(trimmed).ok()?;
    if !matches!(parsed.scheme(), "https" | "http" | "ssh") {
        return None;
    }
    let host = parsed.host_str()?;
    let path = parsed
        .path()
        .trim_start_matches('/')
        .trim_end_matches('/')
        .trim_end_matches(".git");
    if path.is_empty() || path.contains(['@', '?', '#', '%']) {
        return None;
    }
    let scheme = if parsed.scheme() == "http" {
        "http"
    } else {
        "https"
    };
    Some(format!("{scheme}://{host}/{path}"))
}

fn is_full_git_sha(s: &str) -> bool {
    (s.len() == 40 || s.len() == 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn active_rule_set(run: Option<&EngineRun>) -> Option<BTreeSet<String>> {
    let prov = run?.provenance.as_ref()?;
    (!prov.active_rules.is_empty() || prov.active_rules_recorded)
        .then(|| prov.active_rules.iter().cloned().collect())
}

fn db_marker(run: Option<&EngineRun>) -> Option<String> {
    let prov = run?.provenance.as_ref()?;
    match (&prov.db_digest, &prov.db_updated_at) {
        (Some(d), Some(ts)) => Some(format!("{d}@{ts}")),
        (Some(d), None) => Some(d.clone()),
        (None, Some(ts)) => Some(ts.clone()),
        (None, None) => None,
    }
}

fn determine_identical_code(baseline: &[VcsProvenance], target: &[VcsProvenance]) -> Option<bool> {
    if baseline
        .iter()
        .any(|v| v.effective_working_tree_status() == WorkingTreeStatus::Unavailable)
        || target
            .iter()
            .any(|v| v.effective_working_tree_status() == WorkingTreeStatus::Unavailable)
    {
        return None;
    }
    let base_revs: Vec<(&str, WorkingTreeStatus)> = baseline
        .iter()
        .filter_map(|v| Some((v.revision_id.as_deref()?, v.effective_working_tree_status())))
        .collect();
    let tgt_revs: Vec<(&str, WorkingTreeStatus)> = target
        .iter()
        .filter_map(|v| Some((v.revision_id.as_deref()?, v.effective_working_tree_status())))
        .collect();
    if base_revs.is_empty() || tgt_revs.is_empty() {
        return None;
    }
    if base_revs.len() != tgt_revs.len() {
        return Some(false);
    }
    if base_revs
        .iter()
        .any(|(_, st)| *st == WorkingTreeStatus::Dirty)
        || tgt_revs
            .iter()
            .any(|(_, st)| *st == WorkingTreeStatus::Dirty)
    {
        return Some(false);
    }
    if base_revs
        .iter()
        .any(|(_, st)| *st == WorkingTreeStatus::Unavailable)
        || tgt_revs
            .iter()
            .any(|(_, st)| *st == WorkingTreeStatus::Unavailable)
    {
        return None;
    }
    let same = base_revs
        .iter()
        .zip(tgt_revs.iter())
        .all(|((a, _), (b, _))| a.eq_ignore_ascii_case(b));
    Some(same)
}

fn finding_comparison_key(f: &Finding) -> String {
    if !f.fingerprint.is_empty() {
        return f.fingerprint.clone();
    }
    format!(
        "{}\0{:?}\0{}\0{:?}\0{}\0{}",
        f.engine,
        f.check,
        f.path,
        f.line,
        f.rule,
        f.package_name.as_deref().unwrap_or("")
    )
}

fn make_delta(
    finding: &Finding,
    disposition: FindingDisposition,
    attribution: DeltaAttribution,
    reason: String,
) -> DeltaEntry {
    DeltaEntry {
        fingerprint: finding.fingerprint.clone(),
        rule: finding.rule.clone(),
        engine: finding.engine.clone(),
        check: finding.check,
        severity: finding.severity,
        path: finding.path.clone(),
        line: finding.line,
        disposition,
        attribution,
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_finding(
        fp: &str,
        engine: &str,
        check: Check,
        rule: &str,
        path: &str,
        line: Option<u64>,
    ) -> Finding {
        Finding {
            sarif_source: None,
            fingerprint: fp.into(),
            engine: engine.into(),
            check,
            severity: Severity::High,
            root: "/ws/app".into(),
            path: path.into(),
            line,
            end_line: line,
            rule: rule.into(),
            title: rule.into(),
            description: format!("Finding for {rule}"),
            fix: "Fix issue".into(),
            cve_ids: Vec::new(),
            cwe_ids: Vec::new(),
            package_name: (check == Check::Vulnerability).then(|| "lodash".into()),
            installed_version: (check == Check::Vulnerability).then(|| "4.17.20".into()),
            fixed_version: (check == Check::Vulnerability).then(|| "4.17.21".into()),
            references: Vec::new(),
            original_severity: None,
            relevance: None,
            mitigation_reason: None,
            reachability: None,
            suppressions: Vec::new(),
        }
    }

    fn mk_engine(
        name: &str,
        version: &str,
        rule_pack: Option<&str>,
        active_rules: &[&str],
        db_updated_at: Option<&str>,
        db_digest: Option<&str>,
    ) -> EngineRun {
        EngineRun {
            name: name.into(),
            version: EngineVersion {
                version: version.into(),
                updated_at: "2026-12-01T00:00:00Z".into(),
                checked_at: "2026-12-01T00:00:00Z".into(),
            },
            metrics: ScanMetrics::default(),
            mode: ScanMode::Full,
            provenance: Some(EngineProvenance {
                rule_pack_revision: rule_pack.map(str::to_owned),
                db_updated_at: db_updated_at.map(str::to_owned),
                db_digest: db_digest.map(str::to_owned),
                active_rules: active_rules.iter().map(|s| (*s).to_owned()).collect(),
                active_rules_recorded: !active_rules.is_empty(),
                ..Default::default()
            }),
        }
    }

    fn mk_scan(id: &str, rev: &str, engines: Vec<EngineRun>, findings: Vec<Finding>) -> ScanDetail {
        ScanDetail {
            scan: ScanSummary {
                id: id.into(),
                status: ScanStatus::Completed,
                created_at: "2026-12-20T00:00:00Z".into(),
                started_at: Some("2026-12-20T00:00:01Z".into()),
                finished_at: Some("2026-12-20T00:00:05Z".into()),
                engine: None,
                metrics: None,
                error: None,
                count: findings.len() as u32,
                engines,
                trigger: ScanTrigger::Manual,
                skipped: Vec::new(),
                scanned_roots: vec!["/ws/app".into()],
                truncated: false,
                progress: None,
                vcs_provenance: vec![VcsProvenance {
                    repository_uri: Some("https://github.com/acme/app".into()),
                    revision_id: Some(rev.into()),
                    branch: Some("main".into()),
                    dirty: false,
                    dirty_status: Some(WorkingTreeStatus::Clean),
                }],
                workspace_graph_digest: None,
                manifest_health: Vec::new(),
                workspaces: Vec::new(),
                installed_packages: None,
            },
            findings,
            annotations: FindingAnnotations::default(),
            progress: None,
            truncated: false,
            by_severity: None,
            finding_count: None,
            remediation_proofs: Vec::new(),
        }
    }

    /// OT-18.01 verify: Rescan identical code after dropping a rule. Report
    /// lost coverage separately and refuse to count the old result as fixed.
    #[test]
    fn rescan_identical_code_after_dropping_rule_reports_lost_coverage_and_refuses_fixed() {
        let rev = "a".repeat(40);
        let baseline = mk_scan(
            "scan-1",
            &rev,
            vec![mk_engine(
                "opengrep",
                "1.9.0",
                Some("pack-hash-v1"),
                &["rule-sqli", "rule-xss"],
                None,
                None,
            )],
            vec![
                mk_finding(
                    "fp-sqli",
                    "opengrep",
                    Check::Sast,
                    "rule-sqli",
                    "src/db.ts",
                    Some(12),
                ),
                mk_finding(
                    "fp-xss",
                    "opengrep",
                    Check::Sast,
                    "rule-xss",
                    "src/ui.ts",
                    Some(34),
                ),
            ],
        );
        // Rescan the EXACT SAME commit after dropping `rule-sqli`.
        let target = mk_scan(
            "scan-2",
            &rev,
            vec![mk_engine(
                "opengrep",
                "1.9.0",
                Some("pack-hash-v2"),
                &["rule-xss"],
                None,
                None,
            )],
            vec![mk_finding(
                "fp-xss",
                "opengrep",
                Check::Sast,
                "rule-xss",
                "src/ui.ts",
                Some(34),
            )],
        );

        let cmp = compare_releases(&baseline, &target);
        assert_eq!(cmp.summary.identical_code, Some(true));
        assert_eq!(cmp.summary.persisted, 1);
        assert_eq!(
            cmp.summary.fixed, 0,
            "dropped rule MUST NEVER be counted as fixed"
        );
        assert_eq!(cmp.summary.lost_coverage, 1);
        assert_eq!(cmp.lost_coverage_findings.len(), 1);
        assert_eq!(cmp.lost_coverage_findings[0].rule, "rule-sqli");
        assert_eq!(
            cmp.lost_coverage_findings[0].disposition,
            FindingDisposition::LostCoverage
        );
        assert_eq!(
            cmp.lost_coverage_findings[0].attribution,
            DeltaAttribution::ScannerOrRuleChange
        );
        assert_eq!(cmp.coverage_changes[0].dropped_rules, vec!["rule-sqli"]);
    }

    #[test]
    fn sarif_round_trip_preserves_provenance_and_detects_dropped_rule_as_lost_coverage() {
        let rev = "b".repeat(40);
        let roots = [PathBuf::from("/ws/app")];
        let baseline = mk_scan(
            "scan-a",
            &rev,
            vec![mk_engine(
                "opengrep",
                "1.9.0",
                Some("pack-v1"),
                &["rule-sqli", "rule-xss"],
                None,
                None,
            )],
            vec![mk_finding(
                "fp-sqli",
                "opengrep",
                Check::Sast,
                "rule-sqli",
                "src/db.ts",
                Some(12),
            )],
        );
        let target = mk_scan(
            "scan-b",
            &rev,
            vec![mk_engine(
                "opengrep",
                "1.9.0",
                Some("pack-v2"),
                &["rule-xss"],
                None,
                None,
            )],
            Vec::new(),
        );

        let base_sarif = crate::sarif::export(&baseline, &roots);
        let tgt_sarif = crate::sarif::export(&target, &roots);

        // SARIF 2.1.0 export carries versionControlProvenance and extension rule provenance.
        assert_eq!(
            base_sarif["runs"][0]["versionControlProvenance"][0]["revisionId"],
            rev
        );
        assert_eq!(
            base_sarif["runs"][0]["tool"]["extensions"][0]["properties"]["ottoRulePackRevision"],
            "pack-v1"
        );
        assert!(!base_sarif.to_string().contains("/ws/"));

        let cmp = compare_sarif_releases(&base_sarif, &tgt_sarif).unwrap();
        assert_eq!(cmp.summary.identical_code, Some(true));
        assert_eq!(cmp.summary.fixed, 0);
        assert_eq!(cmp.summary.lost_coverage, 1);
        assert_eq!(cmp.lost_coverage_findings[0].rule, "rule-sqli");
    }

    #[test]
    fn scanner_version_and_rule_pack_bump_on_identical_code_not_misattributed_as_code_regression() {
        let rev = "c".repeat(40);
        let baseline = mk_scan(
            "scan-1",
            &rev,
            vec![mk_engine(
                "opengrep",
                "1.9.0",
                Some("pack-v1"),
                &["rule-a"],
                None,
                None,
            )],
            Vec::new(),
        );
        let target = mk_scan(
            "scan-2",
            &rev,
            vec![mk_engine(
                "opengrep",
                "1.10.0",
                Some("pack-v2"),
                &["rule-a", "rule-b"],
                None,
                None,
            )],
            vec![mk_finding(
                "fp-new",
                "opengrep",
                Check::Sast,
                "rule-b",
                "src/auth.ts",
                Some(20),
            )],
        );

        let cmp = compare_releases(&baseline, &target);
        assert_eq!(cmp.summary.introduced_code_change, 0);
        assert_eq!(cmp.summary.introduced_scanner_or_rule_change, 1);
        assert_eq!(
            cmp.deltas[0].attribution,
            DeltaAttribution::ScannerOrRuleChange
        );
        assert_eq!(
            cmp.deltas[0].disposition,
            FindingDisposition::IntroducedByToolOrDbChange
        );
    }

    #[test]
    fn trivy_db_update_on_identical_code_attributed_to_db_update_not_code_regression() {
        let rev = "d".repeat(40);
        let baseline = mk_scan(
            "scan-1",
            &rev,
            vec![mk_engine(
                "trivy",
                "0.77.0",
                None,
                &[],
                Some("2026-12-01T00:00:00Z"),
                Some("sha256:1111"),
            )],
            Vec::new(),
        );
        let target = mk_scan(
            "scan-2",
            &rev,
            vec![mk_engine(
                "trivy",
                "0.77.0",
                None,
                &[],
                Some("2026-12-20T00:00:00Z"),
                Some("sha256:2222"),
            )],
            vec![mk_finding(
                "fp-cve",
                "trivy",
                Check::Vulnerability,
                "CVE-2026-99999",
                "package-lock.json",
                Some(42),
            )],
        );

        let cmp = compare_releases(&baseline, &target);
        assert_eq!(cmp.summary.identical_code, Some(true));
        assert_eq!(cmp.summary.introduced_code_change, 0);
        assert_eq!(cmp.summary.introduced_db_update, 1);
        assert_eq!(cmp.deltas[0].attribution, DeltaAttribution::DbUpdate);
        assert_eq!(
            cmp.deltas[0].disposition,
            FindingDisposition::IntroducedByToolOrDbChange
        );
    }

    #[test]
    fn genuine_code_change_with_identical_tooling_classified_as_code_change() {
        let rev1 = "1".repeat(40);
        let rev2 = "2".repeat(40);
        let eng = || {
            vec![mk_engine(
                "opengrep",
                "1.9.0",
                Some("pack-v1"),
                &["rule-sqli", "rule-xss"],
                None,
                None,
            )]
        };
        let baseline = mk_scan(
            "scan-1",
            &rev1,
            eng(),
            vec![mk_finding(
                "fp-sqli",
                "opengrep",
                Check::Sast,
                "rule-sqli",
                "src/db.ts",
                Some(12),
            )],
        );
        let target = mk_scan(
            "scan-2",
            &rev2,
            eng(),
            vec![mk_finding(
                "fp-xss",
                "opengrep",
                Check::Sast,
                "rule-xss",
                "src/ui.ts",
                Some(34),
            )],
        );

        let cmp = compare_releases(&baseline, &target);
        assert_eq!(cmp.summary.identical_code, Some(false));
        assert_eq!(cmp.summary.fixed, 1);
        assert_eq!(cmp.summary.lost_coverage, 0);
        assert_eq!(cmp.summary.introduced_code_change, 1);
        assert_eq!(
            cmp.summary
                .by_attribution
                .get(&DeltaAttribution::CodeChange),
            Some(&2)
        );
    }

    #[test]
    fn mixed_code_and_rule_pack_change_never_misattributes_as_pure_code_regression() {
        let rev1 = "3".repeat(40);
        let rev2 = "4".repeat(40);
        let baseline = mk_scan(
            "scan-1",
            &rev1,
            vec![mk_engine(
                "opengrep",
                "1.9.0",
                Some("pack-v1"),
                &["rule-a"],
                None,
                None,
            )],
            Vec::new(),
        );
        let target = mk_scan(
            "scan-2",
            &rev2,
            vec![mk_engine(
                "opengrep",
                "1.10.0",
                Some("pack-v2"),
                &["rule-a"],
                None,
                None,
            )],
            vec![mk_finding(
                "fp-a",
                "opengrep",
                Check::Sast,
                "rule-a",
                "src/a.ts",
                Some(10),
            )],
        );

        let cmp = compare_releases(&baseline, &target);
        assert_eq!(cmp.summary.introduced_code_change, 0);
        assert_eq!(cmp.summary.introduced_mixed, 1);
        assert_eq!(
            cmp.deltas[0].attribution,
            DeltaAttribution::MixedCodeAndToolChange
        );
    }

    #[test]
    fn failed_or_missing_engine_in_target_reports_lost_coverage_not_fixed() {
        let rev1 = "5".repeat(40);
        let rev2 = "6".repeat(40);
        let baseline = mk_scan(
            "scan-1",
            &rev1,
            vec![mk_engine(
                "trivy",
                "0.77.0",
                None,
                &[],
                Some("2026-12-01T00:00:00Z"),
                None,
            )],
            vec![mk_finding(
                "fp-v",
                "trivy",
                Check::Vulnerability,
                "CVE-2025-1234",
                "Cargo.lock",
                Some(10),
            )],
        );
        let mut target = mk_scan("scan-2", &rev2, Vec::new(), Vec::new());
        target.scan.skipped.push(EngineNote {
            engine: "trivy".into(),
            reason: "timeout".into(),
            failed: true,
        });

        let cmp = compare_releases(&baseline, &target);
        assert_eq!(cmp.summary.fixed, 0);
        assert_eq!(cmp.summary.lost_coverage, 1);
        assert_eq!(cmp.lost_coverage_findings[0].fingerprint, "fp-v");
    }

    #[test]
    fn dropping_last_active_rule_to_explicit_empty_set_reports_lost_coverage_not_fixed() {
        let rev = "e".repeat(40);
        let roots = [PathBuf::from("/ws/app")];
        let baseline = mk_scan(
            "scan-1",
            &rev,
            vec![mk_engine(
                "opengrep",
                "1.9.0",
                Some("pack-v1"),
                &["rule-sqli"],
                None,
                None,
            )],
            vec![mk_finding(
                "fp-sqli",
                "opengrep",
                Check::Sast,
                "rule-sqli",
                "src/db.ts",
                Some(12),
            )],
        );
        let mut target_engine = mk_engine("opengrep", "1.9.0", Some("pack-v1"), &[], None, None);
        target_engine
            .provenance
            .as_mut()
            .unwrap()
            .active_rules_recorded = true;
        let target = mk_scan("scan-2", &rev, vec![target_engine], Vec::new());

        let cmp = compare_releases(&baseline, &target);
        assert_eq!(cmp.summary.identical_code, Some(true));
        assert_eq!(
            cmp.summary.fixed, 0,
            "dropping last rule must not count as fixed"
        );
        assert_eq!(cmp.summary.lost_coverage, 1);
        assert_eq!(cmp.coverage_changes[0].dropped_rules, vec!["rule-sqli"]);

        let base_sarif = crate::sarif::export(&baseline, &roots);
        let tgt_sarif = crate::sarif::export(&target, &roots);
        let sarif_cmp = compare_sarif_releases(&base_sarif, &tgt_sarif).unwrap();
        assert_eq!(sarif_cmp.summary.fixed, 0);
        assert_eq!(sarif_cmp.summary.lost_coverage, 1);
        assert_eq!(
            sarif_cmp.coverage_changes[0].dropped_rules,
            vec!["rule-sqli"]
        );
    }

    #[test]
    fn collect_git_provenance_reads_head_branch_and_sanitizes_remote_without_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let git = dir.path().join(".git");
        std::fs::create_dir_all(git.join("refs/heads/release")).unwrap();
        let sha = "abcdef0123456789abcdef0123456789abcdef01";
        std::fs::write(git.join("HEAD"), "ref: refs/heads/release/2026\n").unwrap();
        std::fs::write(git.join("refs/heads/release/2026"), format!("{sha}\n")).unwrap();
        std::fs::write(
            git.join("config"),
            "[remote \"origin\"]\n\turl = https://user:secret-token@github.com/acme/payments.git?foo=1\n",
        )
        .unwrap();

        let prov = collect_git_provenance(&[dir.path().to_path_buf()]);
        assert_eq!(prov.len(), 1);
        assert_eq!(prov[0].revision_id.as_deref(), Some(sha));
        assert_eq!(prov[0].branch.as_deref(), Some("release/2026"));
        assert_eq!(
            prov[0].repository_uri.as_deref(),
            Some("https://github.com/acme/payments")
        );
        // Synthetic .git dir lacks objects/index so git status reports Unavailable (never certified clean).
        assert_eq!(prov[0].dirty_status, Some(WorkingTreeStatus::Unavailable));
        assert_eq!(
            sanitize_repository_uri("git@github.com:acme/payments.git").as_deref(),
            Some("https://github.com/acme/payments")
        );
        assert_eq!(sanitize_repository_uri("/Users/dev/local-repo"), None);
        assert_eq!(
            sanitize_repository_uri("file:///Users/dev/local-repo"),
            None
        );
    }

    #[test]
    fn collect_git_provenance_records_actual_clean_and_dirty_working_tree_status() {
        let dir = tempfile::tempdir().unwrap();
        let run_git = |args: &[&str]| {
            #[expect(clippy::disallowed_methods, reason = "synchronous test fixture setup")]
            let status = otto_git_cmd::hardened_std_command()
                .arg("-C")
                .arg(dir.path())
                .args(args)
                .env("GIT_AUTHOR_NAME", "Otto Test")
                .env("GIT_AUTHOR_EMAIL", "otto@example.test")
                .env("GIT_COMMITTER_NAME", "Otto Test")
                .env("GIT_COMMITTER_EMAIL", "otto@example.test")
                .status()
                .expect("git command should execute");
            assert!(status.success(), "git {:?} failed", args);
        };
        run_git(&["init", "-b", "main"]);
        std::fs::write(dir.path().join("app.rs"), "fn main() {}\n").unwrap();
        run_git(&["add", "app.rs"]);
        run_git(&["commit", "-m", "initial"]);

        let clean = collect_git_provenance(&[dir.path().to_path_buf()]);
        assert_eq!(clean.len(), 1);
        assert!(!clean[0].dirty);
        assert_eq!(clean[0].dirty_status, Some(WorkingTreeStatus::Clean));

        // Modify a tracked file without staging -> must detect dirty working tree.
        std::fs::write(
            dir.path().join("app.rs"),
            "fn main() { println!(\"edited\"); }\n",
        )
        .unwrap();
        let dirty_wt = collect_git_provenance(&[dir.path().to_path_buf()]);
        assert_eq!(dirty_wt.len(), 1);
        assert!(dirty_wt[0].dirty);
        assert_eq!(dirty_wt[0].dirty_status, Some(WorkingTreeStatus::Dirty));

        // Stage the modification -> index change must also be recorded as dirty.
        run_git(&["add", "app.rs"]);
        let dirty_idx = collect_git_provenance(&[dir.path().to_path_buf()]);
        assert_eq!(dirty_idx.len(), 1);
        assert!(dirty_idx[0].dirty);
        assert_eq!(dirty_idx[0].dirty_status, Some(WorkingTreeStatus::Dirty));
    }

    #[test]
    fn collect_git_provenance_preserves_unavailable_status_for_non_git_root_in_mixed_scan() {
        let clean_git = tempfile::tempdir().unwrap();
        let non_git = tempfile::tempdir().unwrap();
        let run_git = |args: &[&str]| {
            #[expect(clippy::disallowed_methods, reason = "synchronous test fixture setup")]
            let status = std::process::Command::new("git")
                .arg("-C")
                .arg(clean_git.path())
                .args(args)
                .env("GIT_AUTHOR_NAME", "Otto Test")
                .env("GIT_AUTHOR_EMAIL", "otto@example.test")
                .env("GIT_COMMITTER_NAME", "Otto Test")
                .env("GIT_COMMITTER_EMAIL", "otto@example.test")
                .status()
                .expect("git command should execute");
            assert!(status.success(), "git {:?} failed", args);
        };
        run_git(&["init", "-b", "main"]);
        std::fs::write(clean_git.path().join("app.rs"), "fn main() {}\n").unwrap();
        run_git(&["add", "app.rs"]);
        run_git(&["commit", "-m", "initial"]);

        let prov =
            collect_git_provenance(&[clean_git.path().to_path_buf(), non_git.path().to_path_buf()]);
        assert_eq!(
            prov.len(),
            2,
            "must preserve one status entry per scanned root"
        );
        assert_eq!(
            prov[0].effective_working_tree_status(),
            WorkingTreeStatus::Clean
        );
        assert_eq!(
            prov[1].effective_working_tree_status(),
            WorkingTreeStatus::Unavailable
        );
        assert!(prov[1].revision_id.is_none());
    }

    #[test]
    fn reconcile_relocated_roots_remaps_verified_moved_repo_and_rejects_unrelated_repo() {
        let repo_a = tempfile::tempdir().unwrap();
        let old_b = tempfile::tempdir().unwrap();
        let new_b = tempfile::tempdir().unwrap();
        let unrelated = tempfile::tempdir().unwrap();
        let init_repo = |dir: &Path, remote: &str, file: &str| {
            let run = |args: &[&str]| {
                #[expect(clippy::disallowed_methods, reason = "synchronous test fixture setup")]
                let status = std::process::Command::new("git")
                    .arg("-C")
                    .arg(dir)
                    .args(args)
                    .env("GIT_AUTHOR_NAME", "Otto Test")
                    .env("GIT_AUTHOR_EMAIL", "otto@example.test")
                    .env("GIT_COMMITTER_NAME", "Otto Test")
                    .env("GIT_COMMITTER_EMAIL", "otto@example.test")
                    .status()
                    .unwrap();
                assert!(status.success(), "git {:?} failed", args);
            };
            run(&["init", "-b", "main"]);
            run(&["remote", "add", "origin", remote]);
            std::fs::write(dir.join(file), "pub fn run() {}\n").unwrap();
            run(&["add", file]);
            run(&["commit", "-m", "init"]);
        };
        init_repo(repo_a.path(), "https://github.com/acme/repo-a.git", "a.rs");
        init_repo(old_b.path(), "https://github.com/acme/repo-b.git", "b.rs");
        init_repo(
            unrelated.path(),
            "https://github.com/acme/unrelated.git",
            "u.rs",
        );
        // Clone old_b into new_b so new_b has the verified repository identity and commit.
        #[expect(clippy::disallowed_methods, reason = "synchronous test fixture setup")]
        let cloned = std::process::Command::new("git")
            .args([
                "clone",
                &old_b.path().to_string_lossy(),
                &new_b.path().to_string_lossy(),
            ])
            .status()
            .unwrap();
        assert!(cloned.success());
        #[expect(clippy::disallowed_methods, reason = "synchronous test fixture setup")]
        let set_url = std::process::Command::new("git")
            .arg("-C")
            .arg(new_b.path())
            .args([
                "remote",
                "set-url",
                "origin",
                "https://github.com/acme/repo-b.git",
            ])
            .status()
            .unwrap();
        assert!(set_url.success());

        let old_roots = vec![repo_a.path().to_path_buf(), old_b.path().to_path_buf()];
        let vcs = collect_git_provenance(&old_roots);
        let old_b_str = canonical_path_str(old_b.path());
        let repo_a_str = canonical_path_str(repo_a.path());
        let new_b_str = canonical_path_str(new_b.path());

        let mut scan = mk_scan(
            "scan-reloc",
            vcs[0].revision_id.as_deref().unwrap(),
            vec![],
            vec![mk_finding(
                "fp-b",
                "trivy",
                Check::Vulnerability,
                "CVE-2026-1",
                "b.rs",
                Some(10),
            )],
        );
        scan.scan.scanned_roots = vec![repo_a_str.clone(), old_b_str.clone()];
        scan.scan.vcs_provenance = vcs;
        scan.findings[0].root = old_b_str.clone();

        // Replacing old_b with unrelated must NOT remap findings to unrelated.
        let mut scan_unrelated = scan.clone();
        reconcile_relocated_roots(
            &mut scan_unrelated,
            &[repo_a.path().to_path_buf(), unrelated.path().to_path_buf()],
        );
        assert_eq!(scan_unrelated.scan.scanned_roots[1], old_b_str);
        assert_eq!(scan_unrelated.findings[0].root, old_b_str);

        // Replacing old_b with verified clone new_b MUST remap scanned_roots[1] and finding.root.
        reconcile_relocated_roots(
            &mut scan,
            &[repo_a.path().to_path_buf(), new_b.path().to_path_buf()],
        );
        assert_eq!(scan.scan.scanned_roots[0], repo_a_str);
        assert_eq!(scan.scan.scanned_roots[1], new_b_str);
        assert_eq!(scan.findings[0].root, new_b_str);
    }
}
