//! Consolidated defensive security scan report rendering (Markdown and JSON).

use std::collections::BTreeMap;

use serde_json::{json, Value};

use crate::routes_discovery::RouteDiscoveryReport;
use crate::triage::ReviewState;
use crate::{Check, Finding, FindingRelevance, ScanDetail, Severity, SeverityCounts};

fn severity_label(severity: Severity) -> &'static str {
    match severity {
        Severity::Critical => "Critical",
        Severity::High => "High",
        Severity::Medium => "Medium",
        Severity::Low => "Low",
        Severity::Unknown => "Unknown",
    }
}

fn check_label(check: Check) -> &'static str {
    match check {
        Check::Vulnerability => "Dependencies",
        Check::Sast => "Source analysis",
        Check::Secret => "Secrets",
        Check::Misconfiguration => "Misconfiguration",
        Check::License => "Licenses",
        Check::Dast => "DAST",
        Check::Edge => "Edge / WAF",
    }
}

fn repo_basename(root: &str) -> &str {
    root.trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(root)
}

#[derive(Default, serde::Serialize)]
struct ReviewCounts {
    open: u32,
    in_progress: u32,
    not_relevant: u32,
    false_positives: u32,
}

impl ReviewCounts {
    fn record(&mut self, state: ReviewState) {
        match state {
            ReviewState::Open => self.open += 1,
            ReviewState::InProgress => self.in_progress += 1,
            ReviewState::NotRelevant => self.not_relevant += 1,
            ReviewState::FalsePositive => {
                self.not_relevant += 1;
                self.false_positives += 1;
            }
        }
    }
}

fn escape_md_cell(raw: &str) -> String {
    raw.replace('|', "\\|").replace(['\r', '\n'], " ")
}

/// Render a human-readable Markdown report for a security scan and optional discovered routes.
pub fn render_markdown(
    project_name: &str,
    scan: &ScanDetail,
    routes: Option<&RouteDiscoveryReport>,
) -> String {
    let mut md = String::with_capacity(8 * 1024);
    let mut review = ReviewCounts::default();

    let mut actionable_counts = SeverityCounts::default();
    let mut by_check: BTreeMap<&'static str, u32> = BTreeMap::new();
    let mut by_engine: BTreeMap<&str, u32> = BTreeMap::new();
    let mut cwe_counts: BTreeMap<&str, u32> = BTreeMap::new();
    let mut mitigated_count = 0u32;
    let mut unreachable_count = 0u32;
    let mut low_confidence_count = 0u32;

    for finding in &scan.findings {
        let mut state = scan.annotations.review_state(&finding.fingerprint);
        if state == ReviewState::Open && finding.is_policy_suppressed() {
            state = ReviewState::NotRelevant;
        }
        review.record(state);
        if state != ReviewState::Open {
            continue;
        }
        match finding.relevance.unwrap_or(FindingRelevance::Applicable) {
            FindingRelevance::Applicable => {
                actionable_counts.add(finding.severity);
                *by_check.entry(check_label(finding.check)).or_insert(0) += 1;
                *by_engine.entry(finding.engine.as_str()).or_insert(0) += 1;
                for cwe in &finding.cwe_ids {
                    *cwe_counts.entry(cwe.as_str()).or_insert(0) += 1;
                }
            }
            FindingRelevance::RuntimeMitigated => mitigated_count += 1,
            FindingRelevance::Unreachable => unreachable_count += 1,
            FindingRelevance::LowConfidence => low_confidence_count += 1,
        }
    }

    let total_actionable = actionable_counts.critical
        + actionable_counts.high
        + actionable_counts.medium
        + actionable_counts.low
        + actionable_counts.unknown;

    md.push_str(&format!("# Security Scan Report — {project_name}\n\n"));
    md.push_str(&format!("- **Scan ID:** `{}`\n", scan.scan.id));
    md.push_str(&format!("- **Status:** `{:?}`\n", scan.scan.status));
    md.push_str(&format!("- **Created:** {}\n", scan.scan.created_at));
    if let Some(finished) = &scan.scan.finished_at {
        md.push_str(&format!("- **Finished:** {finished}\n"));
    }
    if !scan.scan.scanned_roots.is_empty() {
        let names: Vec<&str> = scan
            .scan
            .scanned_roots
            .iter()
            .map(|r| repo_basename(r))
            .collect();
        md.push_str(&format!("- **Repositories:** {}\n", names.join(", ")));
    }
    if !scan.scan.engines.is_empty() {
        let engines: Vec<String> = scan
            .scan
            .engines
            .iter()
            .map(|e| {
                let mut extras = Vec::new();
                if let Some(prov) = &e.provenance {
                    if let Some(rev) = &prov.rule_pack_revision {
                        extras.push(format!("rules:{rev}"));
                    }
                    if let Some(db_ts) = &prov.db_updated_at {
                        extras.push(format!("db:{db_ts}"));
                    }
                }
                if extras.is_empty() {
                    format!("{} ({})", e.name, e.version.version)
                } else {
                    format!("{} ({}; {})", e.name, e.version.version, extras.join(", "))
                }
            })
            .collect();
        md.push_str(&format!("- **Scanners run:** {}\n", engines.join(", ")));
    }
    if !scan.scan.vcs_provenance.is_empty() {
        let revs: Vec<String> = scan
            .scan
            .vcs_provenance
            .iter()
            .filter_map(|v| {
                let rev = v.revision_id.as_deref()?;
                let short = &rev[..rev.len().min(12)];
                let wt = match v.effective_working_tree_status() {
                    crate::WorkingTreeStatus::Dirty => Some("dirty"),
                    crate::WorkingTreeStatus::Unavailable => {
                        Some("working-tree status unavailable")
                    }
                    crate::WorkingTreeStatus::Clean => None,
                };
                let suffix = match (&v.branch, wt) {
                    (Some(b), Some(w)) => format!(" ({b}, {w})"),
                    (Some(b), None) => format!(" ({b})"),
                    (None, Some(w)) => format!(" ({w})"),
                    (None, None) => String::new(),
                };
                Some(format!("`{short}`{suffix}"))
            })
            .collect();
        if !revs.is_empty() {
            md.push_str(&format!("- **Git provenance:** {}\n", revs.join(", ")));
        }
    }
    let db_summary = crate::report_quality::extract_database_snapshots(scan, 72);
    let db_snapshots: Vec<String> = db_summary
        .engines
        .iter()
        .filter_map(|e| {
            let db_ts = e.db_snapshot_date.as_deref()?;
            Some(format!("{} ({db_ts})", e.engine))
        })
        .collect();
    if !db_snapshots.is_empty() {
        md.push_str(&format!(
            "- **Advisory database snapshot:** {}\n",
            db_snapshots.join(", ")
        ));
    }
    md.push('\n');
    let uncommitted = crate::report_quality::assess_uncommitted_report(scan);
    if uncommitted.has_uncommitted_changes {
        md.push_str(&format!(
            "> **Uncommitted changes.** {}\n\n",
            uncommitted.banner_detail
        ));
    } else if !uncommitted.eligible_for_clean_release_proof && !scan.scan.vcs_provenance.is_empty()
    {
        md.push_str(&format!(
            "> **Working-tree status unavailable.** {}\n\n",
            uncommitted.banner_detail
        ));
    }
    if let Some(warning) = incomplete_notice(scan) {
        md.push_str(&format!("> **Incomplete scan.** {warning}\n\n"));
    }
    let root_paths: Vec<std::path::PathBuf> = scan
        .scan
        .scanned_roots
        .iter()
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_dir())
        .collect();
    let partial_remediations =
        crate::remediation_proof::assess_partial_dependency_remediations(&root_paths, scan);
    if partial_remediations.iter().any(|p| p.keep_open) {
        md.push_str("## Partial Dependency Remediations Still Open\n\n");
        for proof in partial_remediations.iter().filter(|p| p.keep_open) {
            md.push_str(&format!("- {}\n", proof.summary));
        }
        md.push('\n');
    }

    md.push_str("## Executive Summary\n\n");
    md.push_str("| Metric | Count |\n|---|---:|\n");
    md.push_str(&format!("| Actionable findings | {total_actionable} |\n"));
    md.push_str(&format!("| Critical | {} |\n", actionable_counts.critical));
    md.push_str(&format!("| High | {} |\n", actionable_counts.high));
    md.push_str(&format!("| Medium | {} |\n", actionable_counts.medium));
    md.push_str(&format!("| Low | {} |\n", actionable_counts.low));
    md.push_str(&format!("| Runtime-mitigated | {mitigated_count} |\n"));
    md.push_str(&format!(
        "| Unreachable (govulncheck) | {unreachable_count} |\n"
    ));
    md.push_str(&format!("| Low confidence | {low_confidence_count} |\n"));
    md.push_str(&format!("| Open for review | {} |\n", review.open));
    md.push_str(&format!("| In progress | {} |\n", review.in_progress));
    md.push_str(&format!("| Suppressed | {} |\n", review.not_relevant));
    md.push_str(&format!(
        "| False positives within suppressed | {} |\n\n",
        review.false_positives
    ));

    if !by_check.is_empty() {
        md.push_str("### Actionable Findings by Category\n\n");
        md.push_str("| Category | Findings |\n|---|---:|\n");
        for (cat, count) in &by_check {
            md.push_str(&format!("| {cat} | {count} |\n"));
        }
        md.push('\n');
    }

    if !by_engine.is_empty() {
        md.push_str("### Actionable Findings by Scanner\n\n");
        md.push_str("| Scanner | Findings |\n|---|---:|\n");
        for (engine, count) in &by_engine {
            md.push_str(&format!("| `{engine}` | {count} |\n"));
        }
        md.push('\n');
    }

    if !cwe_counts.is_empty() {
        let mut top_cwes: Vec<(&&str, &u32)> = cwe_counts.iter().collect();
        top_cwes.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
        md.push_str("### Top CWE Categories\n\n");
        md.push_str("| CWE | Findings |\n|---|---:|\n");
        for (cwe, count) in top_cwes.into_iter().take(15) {
            md.push_str(&format!("| `{cwe}` | {count} |\n"));
        }
        md.push('\n');
    }

    if !scan.scan.skipped.is_empty() {
        md.push_str("### Scanner Notes\n\n");
        for note in &scan.scan.skipped {
            let status = if note.failed { "failed" } else { "skipped" };
            md.push_str(&format!(
                "- **{}** ({status}): {}\n",
                note.engine, note.reason
            ));
        }
        md.push('\n');
    }

    md.push_str("## Actionable Findings\n\n");
    let actionable: Vec<&Finding> = scan
        .findings
        .iter()
        .filter(|f| {
            scan.annotations.review_state(&f.fingerprint) == ReviewState::Open
                && !f.is_policy_suppressed()
                && matches!(f.relevance, None | Some(FindingRelevance::Applicable))
        })
        .collect();
    if actionable.is_empty() && scan.scan.status != crate::ScanStatus::Completed {
        md.push_str("_No findings were recorded, but the scan did not finish. This is not a clean result._\n\n");
    } else if actionable.is_empty() {
        md.push_str("_No actionable findings recorded in this scan._\n\n");
    } else {
        md.push_str(
            "| Priority | Original severity | Reachability | Category | Scanner | Location | Rule / IDs | Title | Remediation |\n",
        );
        md.push_str("|---|---|---|---|---|---|---|---|---|\n");
        for finding in actionable.iter().take(500) {
            let loc = match finding.line {
                Some(line) => format!("{}/{}:{}", repo_basename(&finding.root), finding.path, line),
                None => format!("{}/{}", repo_basename(&finding.root), finding.path),
            };
            let mut ids = vec![finding.rule.as_str()];
            for cve in finding.cve_ids.iter().take(2) {
                if !ids.contains(&cve.as_str()) {
                    ids.push(cve.as_str());
                }
            }
            for cwe in finding.cwe_ids.iter().take(2) {
                if !ids.contains(&cwe.as_str()) {
                    ids.push(cwe.as_str());
                }
            }
            let fix =
                if let (Some(pkg), Some(fixed)) = (&finding.package_name, &finding.fixed_version) {
                    format!("Upgrade `{pkg}` to `{fixed}`")
                } else {
                    finding.fix.clone()
                };
            md.push_str(&format!(
                "| {} | {} | {} | {} | `{}` | `{}` | `{}` | {} | {} |\n",
                severity_label(finding.severity),
                severity_label(finding.original_severity.unwrap_or(finding.severity)),
                match finding.reachability.as_ref().map(|r| r.state) {
                    Some(crate::ReachState::Called) => "Symbol called",
                    Some(crate::ReachState::NoCallFound) => "No call in build",
                    Some(crate::ReachState::FlowReported) => "Flow reported",
                    Some(crate::ReachState::DependencyOnly) => "Dependency only",
                    None => "Not assessed",
                },
                check_label(finding.check),
                finding.engine,
                escape_md_cell(&loc),
                escape_md_cell(&ids.join(", ")),
                escape_md_cell(&finding.title),
                escape_md_cell(&fix),
            ));
        }
        if actionable.len() > 500 {
            md.push_str(&format!(
                "\n_Showing first 500 of {} actionable findings. Export JSON or SARIF for the complete list._\n",
                actionable.len()
            ));
        }
        md.push('\n');
    }

    if let Some(routes) = routes {
        md.push_str("## Discovered HTTP Routes / API Surface\n\n");
        md.push_str(&format!(
            "- **Repositories inspected:** {}\n- **Existing OpenAPI specs:** {}\n- **Discovered endpoints:** {}\n\n",
            routes.roots_scanned.len(),
            routes.openapi_files.len(),
            routes.endpoints.len()
        ));
        if !routes.endpoints.is_empty() {
            md.push_str("| Method | Path | Framework | Repo & Source | Auth Hint |\n");
            md.push_str("|---|---|---|---|---|\n");
            for ep in routes.endpoints.iter().take(300) {
                let src = match ep.line {
                    Some(line) => format!("{}/{}:{}", ep.repo, ep.file, line),
                    None => format!("{}/{}", ep.repo, ep.file),
                };
                md.push_str(&format!(
                    "| `{}` | `{}` | {} | `{}` | {} |\n",
                    ep.method,
                    escape_md_cell(&ep.path),
                    ep.framework,
                    escape_md_cell(&src),
                    ep.auth_hint.as_deref().unwrap_or("—"),
                ));
            }
            if routes.endpoints.len() > 300 {
                md.push_str(&format!(
                    "\n_Showing first 300 of {} discovered endpoints._\n",
                    routes.endpoints.len()
                ));
            }
            md.push('\n');
        }
    }

    md
}

/// Why a report must not be read as a clean result: the scan did not finish,
/// or a scanner failed. `None` for a completed scan whose engines all ran.
fn incomplete_notice(scan: &ScanDetail) -> Option<String> {
    use crate::ScanStatus;
    let error = scan
        .scan
        .error
        .as_deref()
        .unwrap_or("No reason was recorded.");
    match scan.scan.status {
        ScanStatus::Failed => Some(format!(
            "The scan failed: {error} Findings below are not a complete result."
        )),
        ScanStatus::Cancelled => Some(
            "The scan was cancelled before it finished. Findings below are not a complete result."
                .into(),
        ),
        ScanStatus::Queued | ScanStatus::Running => {
            Some("The scan has not finished. Findings below are not a complete result.".into())
        }
        ScanStatus::Completed => {
            let failed: Vec<&str> = scan
                .scan
                .skipped
                .iter()
                .filter(|note| note.failed)
                .map(|note| note.engine.as_str())
                .collect();
            (!failed.is_empty()).then(|| {
                format!(
                    "These scanners failed and contributed no findings: {}.",
                    failed.join(", ")
                )
            })
        }
    }
}

/// Render a structured JSON report combining scan details, summaries, and optional discovered routes.
pub fn render_json(
    project_name: &str,
    scan: &ScanDetail,
    routes: Option<&RouteDiscoveryReport>,
) -> Value {
    let mut review = ReviewCounts::default();
    let mut actionable_by_severity = SeverityCounts::default();
    let mut by_check: BTreeMap<String, u32> = BTreeMap::new();
    let mut by_engine: BTreeMap<String, u32> = BTreeMap::new();
    let mut mitigated_count = 0u32;
    let mut unreachable_count = 0u32;
    let mut low_confidence_count = 0u32;

    for finding in &scan.findings {
        let mut state = scan.annotations.review_state(&finding.fingerprint);
        if state == ReviewState::Open && finding.is_policy_suppressed() {
            state = ReviewState::NotRelevant;
        }
        review.record(state);
        if state != ReviewState::Open {
            continue;
        }
        match finding.relevance.unwrap_or(FindingRelevance::Applicable) {
            FindingRelevance::Applicable => {
                actionable_by_severity.add(finding.severity);
                *by_check
                    .entry(
                        serde_json::to_value(finding.check)
                            .ok()
                            .and_then(|v| v.as_str().map(str::to_owned))
                            .unwrap_or_else(|| "other".into()),
                    )
                    .or_insert(0) += 1;
                *by_engine.entry(finding.engine.clone()).or_insert(0) += 1;
            }
            FindingRelevance::RuntimeMitigated => mitigated_count += 1,
            FindingRelevance::Unreachable => unreachable_count += 1,
            FindingRelevance::LowConfidence => low_confidence_count += 1,
        }
    }

    let uncommitted = crate::report_quality::assess_uncommitted_report(scan);
    let has_uncommitted_changes = uncommitted.has_uncommitted_changes;
    let working_tree_status = if has_uncommitted_changes {
        "dirty"
    } else if uncommitted.eligible_for_clean_release_proof {
        "clean"
    } else {
        "unavailable"
    };
    let db_summary = crate::report_quality::extract_database_snapshots(scan, 72);
    let database_snapshots: Vec<Value> = db_summary
        .engines
        .iter()
        .filter_map(|e| {
            let db_ts = e.db_snapshot_date.as_deref()?;
            Some(json!({
                "engine": e.engine,
                "version": e.engine_version,
                "db_snapshot_date": db_ts,
                "db_digest": e.db_digest,
                "engine_updated_at": e.engine_updated_at,
                "stale": e.stale,
            }))
        })
        .collect();
    let reachability_certainty = crate::report_quality::assess_reachability_certainty(scan);
    let root_paths: Vec<std::path::PathBuf> = scan
        .scan
        .scanned_roots
        .iter()
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_dir())
        .collect();
    let manifest_health = if !scan.scan.manifest_health.is_empty() {
        scan.scan.manifest_health.clone()
    } else {
        crate::report_quality::collect_manifest_health(&root_paths)
    };
    let partial_inventory = if manifest_health.is_empty() {
        None
    } else {
        Some(crate::report_quality::expose_incomplete_manifests(
            scan,
            &manifest_health,
        ))
    };
    let partial_remediations =
        crate::remediation_proof::assess_partial_dependency_remediations(&root_paths, scan);

    json!({
        "format": "otto-security-report/v1",
        "generated_at": crate::store::now(),
        "project_name": project_name,
        "complete": incomplete_notice(scan).is_none(),
        "incomplete_reason": incomplete_notice(scan),
        "has_uncommitted_changes": has_uncommitted_changes,
        "working_tree_status": working_tree_status,
        "eligible_for_clean_release_proof": uncommitted.eligible_for_clean_release_proof,
        "database_snapshots": database_snapshots,
        "reachability_certainty": reachability_certainty,
        "partial_inventory": partial_inventory,
        "partial_remediations": partial_remediations,
        "scan": scan.scan,
        "summary": {
            "total_findings": scan.findings.len(),
            "actionable_by_severity": actionable_by_severity,
            "actionable_by_check": by_check,
            "actionable_by_engine": by_engine,
            "runtime_mitigated": mitigated_count,
            "unreachable": unreachable_count,
            "low_confidence": low_confidence_count,
            "suppressed": review.not_relevant,
            "review": review,
        },
        "findings": scan.findings,
        "annotations": scan.annotations,
        "routes": routes,
    })
}

/// Render the exact sanitized JSON export matching [`crate::report_quality::preview_sanitized_export`]
/// so the downloaded sanitized report never diverges from the previewed redactions (OT-18.20).
pub fn render_sanitized_json(scan: &ScanDetail) -> Value {
    let preview = crate::report_quality::preview_sanitized_export(scan);
    json!({
        "format": "otto-security-report-sanitized/v1",
        "generated_at": crate::store::now(),
        "total_removed": preview.total_removed,
        "payload": preview.sanitized_payload,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FindingAnnotations, ScanStatus, ScanSummary, ScanTrigger};

    #[test]
    fn exports_match_review_queue_with_repeated_rows_and_overlapping_legacy_decisions() {
        let mut detail = sample_detail();
        let roots = [std::path::PathBuf::from("/ws/gateway")];
        let fp = detail.findings[0].fingerprint.clone();
        detail.findings.push(detail.findings[0].clone());
        detail
            .annotations
            .suppressions
            .insert(fp.clone(), "Old reason".into());
        detail.annotations.false_positives.insert(fp.clone());
        detail.annotations.in_progress.insert(
            fp.clone(),
            crate::LinkedPr {
                repo_id: "demo".into(),
                number: 72,
            },
        );
        let pending = render_json("Demo", &detail, None);
        assert_eq!(
            pending["summary"]["review"],
            json!({"open":0, "in_progress":2, "not_relevant":0, "false_positives":0})
        );
        assert_eq!(pending["summary"]["actionable_by_severity"]["high"], 0);
        assert_eq!(pending["summary"]["suppressed"], 0);
        let md = render_markdown("Demo", &detail, None);
        assert!(md.contains("| In progress | 2 |"));
        assert!(md.contains("| Actionable findings | 0 |"));
        assert!(!md.contains(&detail.findings[0].title));
        let sarif = crate::sarif::export(&detail, &roots);
        let row = &sarif["runs"][0]["results"][0];
        assert_eq!(row["properties"]["ottoReview"], "in_progress");
        assert!(row.get("suppressions").is_none());
        detail.annotations.in_progress.clear();
        let dismissed = render_json("Demo", &detail, None);
        assert_eq!(
            dismissed["summary"]["review"],
            json!({"open":0, "in_progress":0, "not_relevant":2, "false_positives":2})
        );
        let sarif = crate::sarif::export(&detail, &roots);
        let row = &sarif["runs"][0]["results"][0];
        assert_eq!(row["properties"]["ottoReview"], "false_positive");
        assert_eq!(row["suppressions"][0]["justification"], "Old reason");
        detail.annotations.suppressions.clear();
        let open = render_json("Demo", &detail, None);
        assert_eq!(open["summary"]["review"]["open"], 2);
        assert_eq!(open["summary"]["review"]["false_positives"], 0);
        assert_eq!(open["summary"]["actionable_by_severity"]["high"], 2);
    }

    #[test]
    fn exports_complete_paths_and_priority_without_claiming_clipped_flows() {
        let mut scan = sample_detail();
        let roots = [std::path::PathBuf::from("/ws/gateway")];
        scan.findings[0].original_severity = Some(Severity::Critical);
        scan.findings[0].reachability = Some(crate::Reachability {
            state: crate::ReachState::FlowReported,
            truncated: false,
            steps: ["my entry.go", "internal/dao/query.go"]
                .into_iter()
                .map(|p| crate::ReachStep {
                    root_index: None,
                    path: Some(p.into()),
                    line: Some(42),
                    symbol: None,
                })
                .collect(),
        });
        assert!(
            render_markdown("Sample", &scan, None).contains("| High | Critical | Flow reported |")
        );
        let export = crate::sarif::export(&scan, &roots);
        let result = &export["runs"][0]["results"][0];
        assert_eq!(result["properties"]["original_severity"], "critical");
        assert_eq!(
            crate::reachability::sarif(result, &roots, 0),
            scan.findings[0].reachability
        );
        scan.scan.scanned_roots.push("/ws/library".into());
        scan.findings[0].reachability.as_mut().unwrap().steps[0].root_index = Some(1);
        let reordered = [std::path::PathBuf::from("/ws/library"), roots[0].clone()];
        let multi = crate::sarif::export(&scan, &reordered);
        let item = &multi["runs"][0]["results"][0];
        assert_eq!(
            item["properties"]["reachability"]["steps"][0]["root_index"],
            0
        );
        let trace = crate::reachability::sarif(item, &reordered, 1).unwrap();
        assert_eq!(trace.steps[0].root_index, Some(0));
        assert_eq!(trace.steps[1].root_index, None);
        assert!(!multi.to_string().contains("/ws/"));
        let removed = crate::sarif::export(&scan, &roots);
        let item = &removed["runs"][0]["results"][0];
        assert!(item.get("codeFlows").is_none());
        assert!(item["properties"].get("reachability").is_none());
        scan.findings[0].reachability.as_mut().unwrap().steps[0].root_index = None;
        scan.findings[0].reachability.as_mut().unwrap().truncated = true;
        assert!(crate::sarif::export(&scan, &roots)["runs"][0]["results"][0]
            .get("codeFlows")
            .is_none());
    }

    /// A timed-out scan must never export as the clean `{"runs":[{"tool":
    /// {"driver":{"name":"Otto"}},"results":[]}]}` document.
    #[test]
    fn failed_scan_exports_as_unsuccessful_with_provenance_and_round_trips_as_partial() {
        let mut failed = sample_detail();
        failed.findings.clear();
        failed.scan.count = 0;
        failed.scan.status = ScanStatus::Failed;
        failed.scan.finished_at = Some("2026-12-02T12:03:00Z".into());
        failed.scan.error = Some(
            "The scanner reached the scan time limit (180 s per scanner) before it finished."
                .into(),
        );
        failed.scan.engines.push(crate::EngineRun {
            name: "trivy".into(),
            version: crate::EngineVersion {
                version: "0.77.0".into(),
                updated_at: "2026-12-01T00:00:00Z".into(),
                checked_at: "2026-12-01T00:00:00Z".into(),
            },
            metrics: Default::default(),
            mode: crate::ScanMode::Full,
            provenance: None,
        });
        let roots = [std::path::PathBuf::from("/ws/gateway")];
        let sarif = crate::sarif::export(&failed, &roots);
        let run = &sarif["runs"][0];
        assert_ne!(
            sarif,
            json!({"version":"2.1.0","$schema":"https://json.schemastore.org/sarif-2.1.0.json",
                "runs":[{"tool":{"driver":{"name":"Otto"}},"results":[]}]})
        );
        assert_eq!(run["results"], json!([]));
        let invocation = &run["invocations"][0];
        assert_eq!(invocation["executionSuccessful"], false);
        assert_eq!(invocation["endTimeUtc"], "2026-12-02T12:03:00Z");
        let note = &invocation["toolExecutionNotifications"][0];
        assert_eq!(note["level"], "error");
        assert!(note["message"]["text"]
            .as_str()
            .unwrap()
            .contains("scan time limit (180 s per scanner)"));
        assert_eq!(run["properties"]["ottoScanStatus"], "failed");
        assert_eq!(run["properties"]["ottoIncomplete"], true);
        assert_eq!(run["tool"]["driver"]["name"], "Otto");
        assert_eq!(run["tool"]["driver"]["version"], env!("CARGO_PKG_VERSION"));
        assert!(run["tool"]["driver"]["rules"].is_array());
        assert_eq!(run["tool"]["extensions"][0]["name"], "trivy");
        assert_eq!(run["tool"]["extensions"][0]["version"], "0.77.0");
        let md = render_markdown("Demo", &failed, None);
        assert!(md.contains("> **Incomplete scan.** The scan failed: The scanner reached"));
        assert!(md.contains("This is not a clean result."));
        assert!(!md.contains("_No actionable findings recorded in this scan._"));
        let js = render_json("Demo", &failed, None);
        assert_eq!(js["complete"], false);
        assert!(js["incomplete_reason"]
            .as_str()
            .unwrap()
            .contains("time limit"));

        // Cancelled and unfinished scans are just as incomplete.
        for status in [
            ScanStatus::Cancelled,
            ScanStatus::Running,
            ScanStatus::Queued,
        ] {
            failed.scan.status = status;
            let doc = crate::sarif::export(&failed, &roots);
            assert_eq!(
                doc["runs"][0]["invocations"][0]["executionSuccessful"],
                false
            );
            assert_eq!(render_json("Demo", &failed, None)["complete"], false);
        }
    }

    #[tokio::test]
    async fn reimported_failed_export_is_reported_as_partial() {
        let pool = otto_state::db::test_pool().await;
        sqlx::query("INSERT INTO ide_named_projects (id) VALUES ('project')")
            .execute(&pool)
            .await
            .unwrap();
        let mut failed = sample_detail();
        failed.findings.clear();
        failed.scan.status = ScanStatus::Failed;
        failed.scan.error = Some("The scanner reached the scan time limit.".into());
        let roots = [std::path::PathBuf::from("/ws/gateway")];
        let doc = crate::sarif::export(&failed, &roots);
        let (_, counts) = crate::sarif::import_with_counts(&pool, "project", &roots, doc)
            .await
            .unwrap();
        assert_eq!(counts.incomplete_runs, 1);
        assert_eq!(counts.saved, 0);
    }

    #[test]
    fn completed_scan_exports_successful_invocation_rules_and_readable_uris() {
        let mut done = sample_detail();
        done.findings[0].path = "internal/dao/my query.go".into();
        let roots = [std::path::PathBuf::from("/ws/gateway")];
        let sarif = crate::sarif::export(&done, &roots);
        let run = &sarif["runs"][0];
        assert_eq!(run["invocations"][0]["executionSuccessful"], true);
        assert!(run["invocations"][0]
            .get("toolExecutionNotifications")
            .is_none());
        assert!(run["properties"].get("ottoIncomplete").is_none());
        let rule = &run["tool"]["driver"]["rules"][0];
        assert_eq!(rule["id"], "G201");
        assert_eq!(rule["defaultConfiguration"]["level"], "error");
        assert_eq!(rule["properties"]["tags"], json!(["CWE-89"]));
        let result = &run["results"][0];
        assert_eq!(result["ruleIndex"], 0);
        assert_eq!(
            result["locations"][0]["physicalLocation"]["artifactLocation"]["uri"],
            "internal/dao/my%20query.go"
        );
        assert_eq!(render_json("Demo", &done, None)["complete"], true);
        assert!(!render_markdown("Demo", &done, None).contains("Incomplete scan"));

        // A scanner that failed inside a completed scan is reported, not hidden.
        done.scan.skipped.push(crate::EngineNote {
            engine: "opengrep".into(),
            reason: "The scanner reached the scan time limit.".into(),
            failed: true,
        });
        let sarif = crate::sarif::export(&done, &roots);
        let invocation = &sarif["runs"][0]["invocations"][0];
        assert_eq!(invocation["executionSuccessful"], false);
        assert_eq!(
            invocation["toolExecutionNotifications"][0]["properties"]["ottoEngine"],
            "opengrep"
        );
        assert_eq!(render_json("Demo", &done, None)["complete"], false);
    }

    fn sample_detail() -> ScanDetail {
        let finding = Finding {
            fingerprint: "fp-1".into(),
            engine: "gosec".into(),
            check: Check::Sast,
            severity: Severity::High,
            root: "/ws/gateway".into(),
            path: "internal/dao/query.go".into(),
            line: Some(42),
            end_line: Some(42),
            sarif_source: None,
            rule: "G201".into(),
            title: "SQL string formatting".into(),
            description: "Possible SQL injection via string formatting.".into(),
            fix: "Use parameterized queries.".into(),
            cve_ids: Vec::new(),
            cwe_ids: vec!["CWE-89".into()],
            package_name: None,
            installed_version: None,
            fixed_version: None,
            references: Vec::new(),
            original_severity: None,
            relevance: Some(FindingRelevance::Applicable),
            mitigation_reason: None,
            reachability: None,
            suppressions: Vec::new(),
        };
        ScanDetail {
            scan: ScanSummary {
                id: "scan-123".into(),
                status: ScanStatus::Completed,
                created_at: "2026-12-02T12:00:00Z".into(),
                started_at: Some("2026-12-02T12:00:01Z".into()),
                finished_at: Some("2026-12-02T12:00:10Z".into()),
                engine: None,
                metrics: None,
                error: None,
                count: 1,
                engines: Vec::new(),
                trigger: ScanTrigger::Manual,
                skipped: Vec::new(),
                scanned_roots: vec!["/ws/gateway".into()],
                truncated: false,
                progress: None,
                vcs_provenance: Vec::new(),
                workspace_graph_digest: None,
                manifest_health: Vec::new(),
                workspaces: Vec::new(),
                installed_packages: None,
            },
            findings: vec![finding],
            annotations: FindingAnnotations::default(),
            progress: None,
            truncated: false,
            by_severity: None,
            finding_count: Some(1),
            remediation_proofs: Vec::new(),
        }
    }

    #[test]
    fn renders_markdown_and_json_reports_with_cwe_and_routes() {
        let detail = sample_detail();
        let routes = RouteDiscoveryReport {
            generated_at: "2026-12-02T12:01:00Z".into(),
            roots_scanned: vec!["/ws/gateway".into()],
            files_scanned: 10,
            openapi_files: Vec::new(),
            endpoints: vec![crate::routes_discovery::DiscoveredEndpoint {
                method: "POST".into(),
                path: "/api/v1/deposits".into(),
                root: "/ws/gateway".into(),
                repo: "gateway".into(),
                file: "routes.go".into(),
                line: Some(15),
                framework: "go-fiber".into(),
                auth_hint: Some("auth_middleware_or_annotation".into()),
            }],
            truncated: false,
            openapi_spec: json!({"openapi": "3.0.3", "paths": {}}),
        };

        let md = render_markdown("Casino", &detail, Some(&routes));
        assert!(md.contains("# Security Scan Report — Casino"));
        assert!(md.contains("| Source analysis | 1 |"));
        assert!(md.contains("`CWE-89`"));
        assert!(md.contains("SQL string formatting"));
        assert!(md.contains("/api/v1/deposits"));

        let js = render_json("Casino", &detail, Some(&routes));
        assert_eq!(js["format"], "otto-security-report/v1");
        assert_eq!(js["summary"]["actionable_by_severity"]["high"], 1);
        assert_eq!(js["summary"]["actionable_by_check"]["sast"], 1);
        assert_eq!(js["routes"]["endpoints"][0]["path"], "/api/v1/deposits");
    }

    #[test]
    fn policy_suppressed_findings_count_as_suppressed_and_preserve_sarif_metadata() {
        let mut detail = sample_detail();
        detail.findings[0]
            .suppressions
            .push(crate::FindingSuppression {
                kind: "inSource".into(),
                status: Some("accepted".into()),
                justification: Some("Accepted via .ottoignore".into()),
                expires_at: Some("2027-01-01T00:00:00Z".into()),
                source_file: Some(".ottoignore".into()),
                author: Some("secops".into()),
            });
        let roots = [std::path::PathBuf::from("/ws/gateway")];

        let js = render_json("Casino", &detail, None);
        assert_eq!(js["summary"]["suppressed"], 1);
        assert_eq!(js["summary"]["actionable_by_severity"]["high"], 0);
        assert_eq!(js["findings"][0]["suppressions"][0]["kind"], "inSource");

        let md = render_markdown("Casino", &detail, None);
        assert!(md.contains("| Actionable findings | 0 |"));
        assert!(md.contains("| Suppressed | 1 |"));

        let sarif = crate::sarif::export(&detail, &roots);
        let row = &sarif["runs"][0]["results"][0];
        assert_eq!(row["suppressions"][0]["kind"], "inSource");
        assert_eq!(row["suppressions"][0]["status"], "accepted");
        assert_eq!(
            row["suppressions"][0]["justification"],
            "Accepted via .ottoignore"
        );
        assert!(row["partialFingerprints"]["primaryLocationLineHash"]
            .as_str()
            .is_some_and(|h| h.len() == 64));
        assert_eq!(
            row["fixes"][0]["description"]["text"],
            "Use parameterized queries."
        );
    }
}
