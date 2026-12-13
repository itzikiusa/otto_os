//! Consolidated defensive security scan report rendering (Markdown and JSON).

use std::collections::BTreeMap;

use serde_json::{json, Value};

use crate::routes_discovery::RouteDiscoveryReport;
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

fn is_actionable(finding: &Finding, suppressed: bool) -> bool {
    if suppressed {
        return false;
    }
    matches!(
        finding.relevance.unwrap_or(FindingRelevance::Applicable),
        FindingRelevance::Applicable
    )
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
    let suppressions = &scan.annotations.suppressions;

    let mut actionable_counts = SeverityCounts::default();
    let mut by_check: BTreeMap<&'static str, u32> = BTreeMap::new();
    let mut by_engine: BTreeMap<&str, u32> = BTreeMap::new();
    let mut cwe_counts: BTreeMap<&str, u32> = BTreeMap::new();
    let mut suppressed_count = 0u32;
    let mut mitigated_count = 0u32;
    let mut unreachable_count = 0u32;
    let mut low_confidence_count = 0u32;

    for finding in &scan.findings {
        let suppressed = suppressions.contains_key(&finding.fingerprint);
        if suppressed {
            suppressed_count += 1;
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
            .map(|e| format!("{} ({})", e.name, e.version.version))
            .collect();
        md.push_str(&format!("- **Scanners run:** {}\n", engines.join(", ")));
    }
    md.push('\n');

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
    md.push_str(&format!("| Suppressed | {suppressed_count} |\n\n"));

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
        .filter(|f| is_actionable(f, suppressions.contains_key(&f.fingerprint)))
        .collect();
    if actionable.is_empty() {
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

/// Render a structured JSON report combining scan details, summaries, and optional discovered routes.
pub fn render_json(
    project_name: &str,
    scan: &ScanDetail,
    routes: Option<&RouteDiscoveryReport>,
) -> Value {
    let suppressions = &scan.annotations.suppressions;
    let mut actionable_by_severity = SeverityCounts::default();
    let mut by_check: BTreeMap<String, u32> = BTreeMap::new();
    let mut by_engine: BTreeMap<String, u32> = BTreeMap::new();
    let mut suppressed_count = 0u32;
    let mut mitigated_count = 0u32;
    let mut unreachable_count = 0u32;
    let mut low_confidence_count = 0u32;

    for finding in &scan.findings {
        if suppressions.contains_key(&finding.fingerprint) {
            suppressed_count += 1;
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

    json!({
        "format": "otto-security-report/v1",
        "generated_at": crate::store::now(),
        "project_name": project_name,
        "scan": scan.scan,
        "summary": {
            "total_findings": scan.findings.len(),
            "actionable_by_severity": actionable_by_severity,
            "actionable_by_check": by_check,
            "actionable_by_engine": by_engine,
            "runtime_mitigated": mitigated_count,
            "unreachable": unreachable_count,
            "low_confidence": low_confidence_count,
            "suppressed": suppressed_count,
        },
        "findings": scan.findings,
        "annotations": scan.annotations,
        "routes": routes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FindingAnnotations, ScanStatus, ScanSummary, ScanTrigger};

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
            },
            findings: vec![finding],
            annotations: FindingAnnotations::default(),
            progress: None,
            truncated: false,
            by_severity: None,
            finding_count: Some(1),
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
}
