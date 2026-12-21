//! Unit tests verifying all 22 Pass 5 security report quality capabilities
//! (OT-18.04 .. OT-18.25) on synthetic reports containing open, duplicate, and
//! resolved findings, confirming evidence and disposition traceability to the
//! original report.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};

use super::*;
use crate::{
    Check, EngineNote, EngineProvenance, EngineRun, EngineVersion, Finding, FindingAnnotations,
    FindingRelevance, FindingSuppression, ReachState, ReachStep, Reachability, ReviewOutcome,
    ScanDetail, ScanMetrics, ScanMode, ScanStatus, ScanSummary, ScanTrigger, Severity,
    VcsProvenance, WorkingTreeStatus,
};

fn ts(raw: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(raw)
        .expect("valid rfc3339")
        .with_timezone(&Utc)
}

fn synthetic_report() -> ScanDetail {
    let mut annotations = FindingAnnotations::default();
    annotations
        .outcomes
        .insert("fp-dup".to_owned(), ReviewOutcome::Duplicate);
    annotations
        .suppressions
        .insert("fp-dup".to_owned(), "Duplicate of fp-open".to_owned());
    annotations
        .outcomes
        .insert("fp-resolved".to_owned(), ReviewOutcome::Confirmed);
    annotations
        .suppressions
        .insert("fp-resolved".to_owned(), "Resolved in PR #42".to_owned());
    annotations
        .outcomes
        .insert("fp-waived".to_owned(), ReviewOutcome::AcceptedRisk);
    annotations.suppressions.insert(
        "fp-waived".to_owned(),
        "Temporary risk acceptance pending Q1 upgrade".to_owned(),
    );

    let findings = vec![
        Finding {
            sarif_source: None,
            fingerprint: "fp-open".to_owned(),
            engine: "trivy".to_owned(),
            check: Check::Vulnerability,
            severity: Severity::High,
            root: "/Users/dev/acme-monorepo".to_owned(),
            path: "packages/api/package-lock.json".to_owned(),
            line: Some(120),
            end_line: Some(125),
            rule: "CVE-2026-1001".to_owned(),
            title: "Prototype pollution in lodash".to_owned(),
            description:
                "Vulnerable lodash copy with leaked token ghp_ABCDEFGHIJKLMNOPQRSTUVWXYZ1234567890"
                    .to_owned(),
            fix: "Upgrade lodash to 4.17.21".to_owned(),
            cve_ids: vec!["CVE-2026-1001".to_owned()],
            cwe_ids: vec!["CWE-1321".to_owned()],
            package_name: Some("lodash".to_owned()),
            installed_version: Some("4.17.19".to_owned()),
            fixed_version: Some("4.17.21".to_owned()),
            references: vec!["https://nvd.nist.gov/vuln/detail/CVE-2026-1001".to_owned()],
            original_severity: Some(Severity::Critical),
            relevance: Some(FindingRelevance::RuntimeMitigated),
            mitigation_reason: Some("Input sanitizer blocks __proto__ keys".to_owned()),
            reachability: Some(Reachability {
                state: ReachState::DependencyOnly,
                steps: vec![
                    ReachStep {
                        root_index: Some(0),
                        symbol: Some("api@1.0.0".to_owned()),
                        path: Some("packages/api/package.json".to_owned()),
                        line: Some(10),
                    },
                    ReachStep {
                        root_index: Some(0),
                        symbol: Some("express@4.18.2".to_owned()),
                        path: Some("packages/api/package-lock.json".to_owned()),
                        line: Some(50),
                    },
                    ReachStep {
                        root_index: Some(0),
                        symbol: Some("lodash@4.17.19".to_owned()),
                        path: Some("packages/api/package-lock.json".to_owned()),
                        line: Some(120),
                    },
                ],
                truncated: false,
            }),
            suppressions: vec![],
        },
        Finding {
            sarif_source: None,
            fingerprint: "fp-dup".to_owned(),
            engine: "trivy".to_owned(),
            check: Check::Vulnerability,
            severity: Severity::High,
            root: "/Users/dev/acme-monorepo".to_owned(),
            path: "packages/api/package-lock.json".to_owned(),
            line: Some(210),
            end_line: Some(215),
            rule: "CVE-2026-1001".to_owned(),
            title: "Prototype pollution in lodash (duplicate copy)".to_owned(),
            description: "Second nested copy of lodash".to_owned(),
            fix: "Upgrade lodash to 4.17.21".to_owned(),
            cve_ids: vec!["CVE-2026-1001".to_owned()],
            cwe_ids: vec!["CWE-1321".to_owned()],
            package_name: Some("lodash".to_owned()),
            installed_version: Some("4.17.20".to_owned()),
            fixed_version: Some("4.17.21".to_owned()),
            references: vec![],
            original_severity: None,
            relevance: Some(FindingRelevance::Applicable),
            mitigation_reason: None,
            reachability: Some(Reachability {
                state: ReachState::NoCallFound,
                steps: vec![],
                truncated: false,
            }),
            suppressions: vec![FindingSuppression {
                kind: "inSource".to_owned(),
                status: Some("accepted".to_owned()),
                justification: Some("Covered by lodash waiver".to_owned()),
                expires_at: Some("2026-12-23T00:00:00Z".to_owned()),
                source_file: Some(".ottoignore".to_owned()),
                author: Some("alice@acme.test".to_owned()),
            }],
        },
        Finding {
            sarif_source: None,
            fingerprint: "fp-resolved".to_owned(),
            engine: "trivy".to_owned(),
            check: Check::Vulnerability,
            severity: Severity::Medium,
            root: "/Users/dev/acme-monorepo".to_owned(),
            path: "packages/web/package-lock.json".to_owned(),
            line: Some(44),
            end_line: None,
            rule: "CVE-2026-2002".to_owned(),
            title: "ReDoS in legacy-parser".to_owned(),
            description: "Resolved after removing legacy-parser".to_owned(),
            fix: "Upgrade legacy-parser to 2.1.0".to_owned(),
            cve_ids: vec!["CVE-2026-2002".to_owned()],
            cwe_ids: vec!["CWE-1333".to_owned()],
            package_name: Some("legacy-parser".to_owned()),
            installed_version: Some("1.4.0".to_owned()),
            fixed_version: Some("2.1.0".to_owned()),
            references: vec![],
            original_severity: None,
            relevance: Some(FindingRelevance::Applicable),
            mitigation_reason: None,
            reachability: None,
            suppressions: vec![FindingSuppression {
                kind: "inSource".to_owned(),
                status: Some("accepted".to_owned()),
                justification: Some("Temporary waiver before removal".to_owned()),
                expires_at: Some("2026-12-22T12:00:00Z".to_owned()),
                source_file: Some(".ottoignore".to_owned()),
                author: Some("bob@acme.test".to_owned()),
            }],
        },
        Finding {
            sarif_source: None,
            fingerprint: "fp-waived".to_owned(),
            engine: "trivy".to_owned(),
            check: Check::Vulnerability,
            severity: Severity::Critical,
            root: "/Users/dev/acme-monorepo".to_owned(),
            path: "packages/shared/package-lock.json".to_owned(),
            line: Some(88),
            end_line: None,
            rule: "CVE-2026-3003".to_owned(),
            title: "RCE in direct-http".to_owned(),
            description: "Critical vulnerability in direct-http".to_owned(),
            fix: "Upgrade direct-http to 3.0.1".to_owned(),
            cve_ids: vec!["CVE-2026-3003".to_owned()],
            cwe_ids: vec!["CWE-94".to_owned()],
            package_name: Some("direct-http".to_owned()),
            installed_version: Some("2.9.0".to_owned()),
            fixed_version: Some("3.0.1".to_owned()),
            references: vec![],
            original_severity: None,
            relevance: Some(FindingRelevance::Applicable),
            mitigation_reason: None,
            reachability: Some(Reachability {
                state: ReachState::Called,
                steps: vec![
                    ReachStep {
                        root_index: Some(0),
                        symbol: Some("shared@1.0.0".to_owned()),
                        path: Some("packages/shared/src/client.ts".to_owned()),
                        line: Some(15),
                    },
                    ReachStep {
                        root_index: Some(0),
                        symbol: Some("direct-http@2.9.0".to_owned()),
                        path: Some("packages/shared/package-lock.json".to_owned()),
                        line: Some(88),
                    },
                ],
                truncated: false,
            }),
            suppressions: vec![FindingSuppression {
                kind: "inSource".to_owned(),
                status: Some("accepted".to_owned()),
                justification: Some("Compensating WAF rule active".to_owned()),
                expires_at: Some("2026-12-21T12:00:00Z".to_owned()),
                source_file: Some(".snyk".to_owned()),
                author: Some("carol@acme.test".to_owned()),
            }],
        },
    ];

    ScanDetail {
        scan: ScanSummary {
            id: "scan-p5-synthetic-001".to_owned(),
            status: ScanStatus::Completed,
            created_at: "2026-12-20T18:00:00Z".to_owned(),
            started_at: Some("2026-12-20T17:58:00Z".to_owned()),
            finished_at: Some("2026-12-20T18:00:00Z".to_owned()),
            engine: None,
            metrics: Some(ScanMetrics::default()),
            error: None,
            count: findings.len() as u32,
            engines: vec![EngineRun {
                name: "trivy".to_owned(),
                version: EngineVersion {
                    version: "0.77.0".to_owned(),
                    updated_at: "2026-12-10T00:00:00Z".to_owned(),
                    checked_at: "2026-12-20T17:58:00Z".to_owned(),
                },
                metrics: ScanMetrics::default(),
                mode: ScanMode::Full,
                provenance: Some(EngineProvenance {
                    rule_pack_revision: Some("trivy-rules-2026.12".to_owned()),
                    db_updated_at: Some("2026-12-10T00:00:00Z".to_owned()),
                    db_digest: Some("sha256:abc123def456".to_owned()),
                    active_rules: vec!["CVE-2026-1001".to_owned()],
                    active_rules_recorded: true,
                    ..Default::default()
                }),
            }],
            trigger: ScanTrigger::Manual,
            skipped: vec![EngineNote {
                engine: "govulncheck".to_owned(),
                reason: "go binary not installed".to_owned(),
                failed: false,
            }],
            scanned_roots: vec!["/Users/dev/acme-monorepo".to_owned()],
            truncated: false,
            progress: None,
            vcs_provenance: vec![VcsProvenance {
                repository_uri: Some("https://git.internal.local/acme/monorepo.git".to_owned()),
                revision_id: Some("a".repeat(40)),
                branch: Some("feat/security-pass5".to_owned()),
                dirty: true,
                dirty_status: Some(WorkingTreeStatus::Dirty),
            }],
            workspace_graph_digest: None,
            manifest_health: Vec::new(),
            workspaces: Vec::new(),
            installed_packages: None,
        },
        findings,
        annotations,
        progress: None,
        truncated: false,
        by_severity: None,
        finding_count: Some(4),
        remediation_proofs: Vec::new(),
    }
}

fn synthetic_workspaces() -> Vec<WorkspaceDefinition> {
    vec![
        WorkspaceDefinition {
            workspace_id: "ws-shared".to_owned(),
            name: "shared".to_owned(),
            path_prefix: "packages/shared".to_owned(),
            owner_team: "platform-team".to_owned(),
            build_targets: vec!["shared:build".to_owned()],
            test_command: Some("npm test --workspace packages/shared".to_owned()),
            dependencies: vec!["lodash".to_owned(), "direct-http".to_owned()],
        },
        WorkspaceDefinition {
            workspace_id: "ws-api".to_owned(),
            name: "api".to_owned(),
            path_prefix: "packages/api".to_owned(),
            owner_team: "api-team".to_owned(),
            build_targets: vec!["api:build".to_owned(), "api:docker".to_owned()],
            test_command: Some("npm test --workspace packages/api".to_owned()),
            dependencies: vec!["shared".to_owned(), "lodash".to_owned()],
        },
        WorkspaceDefinition {
            workspace_id: "ws-web".to_owned(),
            name: "web".to_owned(),
            path_prefix: "packages/web".to_owned(),
            owner_team: "web-team".to_owned(),
            build_targets: vec!["web:bundle".to_owned()],
            test_command: Some("npm test --workspace packages/web".to_owned()),
            dependencies: vec!["api".to_owned(), "legacy-parser".to_owned()],
        },
    ]
}

#[test]
fn ot_18_04_explain_severity_divergence_with_duplicate_and_resolved() {
    let scan = synthetic_report();
    let mut secondary = BTreeMap::new();
    secondary.insert(
        "CVE-2026-1001".to_owned(),
        SourceSeverityAssessment {
            source_name: "NVD".to_owned(),
            severity: Severity::Critical,
            cvss_version: Some("3.1".to_owned()),
            cvss_score: Some(9.8),
            cvss_vector: Some("CVSS:3.1/AV:N/AC:L/PR:N/UI:N/S:U/C:H/I:H/A:H".to_owned()),
            sarif_level: None,
            vendor_note: None,
        },
    );
    secondary.insert(
        "CVE-2026-2002".to_owned(),
        SourceSeverityAssessment {
            source_name: "GHSA".to_owned(),
            severity: Severity::High,
            cvss_version: Some("4.0".to_owned()),
            cvss_score: Some(7.5),
            cvss_vector: None,
            sarif_level: None,
            vendor_note: Some("GHSA scores public parser inputs as High".to_owned()),
        },
    );
    let mut primary = BTreeMap::new();
    primary.insert(
        "fp-open".to_owned(),
        SourceSeverityAssessment {
            source_name: "Trivy".to_owned(),
            severity: Severity::High,
            cvss_version: Some("3.1".to_owned()),
            cvss_score: Some(7.4),
            cvss_vector: Some("CVSS:3.1/AV:N/AC:H/PR:N/UI:R/S:U/C:H/I:H/A:N".to_owned()),
            sarif_level: None,
            vendor_note: None,
        },
    );

    let res = explain_severity_divergences(&scan, &secondary, &primary);
    assert_eq!(res.len(), 3);
    let open = res
        .iter()
        .find(|r| r.trace.finding_fingerprint == "fp-open")
        .unwrap();
    assert!(open.differs);
    assert!(open
        .causes
        .contains(&SeverityDivergenceCause::RuntimeMitigationDowngrade));
    assert!(open
        .causes
        .contains(&SeverityDivergenceCause::CvssVectorMetricDifference));
    assert_eq!(open.trace.report_id, "scan-p5-synthetic-001");

    let dup = res
        .iter()
        .find(|r| r.trace.finding_fingerprint == "fp-dup")
        .unwrap();
    assert_eq!(dup.trace.disposition, TraceDisposition::Duplicate);
    assert_eq!(dup.trace.duplicate_of.as_deref(), Some("fp-open"));

    let resolved = res
        .iter()
        .find(|r| r.trace.finding_fingerprint == "fp-resolved")
        .unwrap();
    assert_eq!(resolved.trace.disposition, TraceDisposition::Resolved);
    assert!(resolved.differs);
}

#[test]
fn ot_18_05_multi_version_waiver_detection() {
    let scan = synthetic_report();
    let waivers = vec![WaiverDescriptor {
        waiver_id: "waiver-lodash-all".to_owned(),
        source_file: ".ottoignore".to_owned(),
        rule: Some("CVE-2026-1001".to_owned()),
        package_name: Some("lodash".to_owned()),
        pinned_version: None,
        path_prefix: None,
        justification: "Sanitizer blocks prototype keys".to_owned(),
        author: Some("alice@acme.test".to_owned()),
        expires_at: Some("2026-12-23T00:00:00Z".to_owned()),
    }];

    let matches = detect_multi_version_waivers(&scan, &waivers);
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].distinct_version_count, 2);
    assert!(matches[0].version_unpinned);
    let versions: Vec<&str> = matches[0]
        .matched_versions
        .iter()
        .map(|v| v.installed_version.as_str())
        .collect();
    assert_eq!(versions, vec!["4.17.19", "4.17.20"]);
    assert_eq!(
        matches[0].matched_versions[1].traces[0].disposition,
        TraceDisposition::Duplicate
    );
}

#[test]
fn ot_18_06_notify_owners_before_temporary_exception_expires() {
    let scan = synthetic_report();
    let now = ts("2026-12-20T18:00:00Z");
    let owners = BTreeMap::new();
    let notes = plan_expiry_notifications(&scan, now, 7, &owners, "repo-maintainer@acme.test");

    assert_eq!(notes.len(), 3);
    assert_eq!(notes[0].trace.finding_fingerprint, "fp-waived");
    assert_eq!(notes[0].urgency, ExpiryUrgency::Critical24h);
    assert_eq!(notes[0].recipient, "carol@acme.test");

    let resolved_note = notes
        .iter()
        .find(|n| n.trace.finding_fingerprint == "fp-resolved")
        .unwrap();
    assert_eq!(resolved_note.trace.disposition, TraceDisposition::Resolved);
    assert!(resolved_note.retire_instead_of_renew);

    let dup_note = notes
        .iter()
        .find(|n| n.trace.finding_fingerprint == "fp-dup")
        .unwrap();
    assert_eq!(dup_note.trace.disposition, TraceDisposition::Duplicate);
    assert_eq!(dup_note.trace.duplicate_of.as_deref(), Some("fp-open"));
}

#[test]
fn ot_18_07_flag_suppressions_orphaned_by_package_removal() {
    let scan = synthetic_report();
    let configured = vec![
        ConfiguredSuppression {
            suppression_id: "sup-legacy".to_owned(),
            source_file: ".ottoignore".to_owned(),
            line: Some(12),
            package_name: "legacy-parser".to_owned(),
            rule: Some("CVE-2026-2002".to_owned()),
            justification: "Temporary waiver before removal".to_owned(),
        },
        ConfiguredSuppression {
            suppression_id: "sup-lodash".to_owned(),
            source_file: ".ottoignore".to_owned(),
            line: Some(20),
            package_name: "lodash".to_owned(),
            rule: Some("CVE-2026-1001".to_owned()),
            justification: "Active waiver".to_owned(),
        },
    ];
    let active: BTreeSet<String> = ["lodash".to_owned(), "direct-http".to_owned()]
        .into_iter()
        .collect();

    let orphaned = detect_orphaned_suppressions(&scan, &configured, &active);
    assert_eq!(orphaned.len(), 1);
    assert_eq!(orphaned[0].removed_package, "legacy-parser");
    assert_eq!(orphaned[0].historical_traces.len(), 1);
    assert_eq!(
        orphaned[0].historical_traces[0].disposition,
        TraceDisposition::Resolved
    );
}

#[test]
fn ot_18_08_separate_direct_and_transitive_responsibilities() {
    let scan = synthetic_report();
    let direct: BTreeSet<String> = ["direct-http".to_owned()].into_iter().collect();
    let breakdown = separate_direct_and_transitive(&scan, &direct);

    assert_eq!(breakdown.direct.len(), 1);
    assert_eq!(breakdown.direct[0].trace.finding_fingerprint, "fp-waived");
    assert!(breakdown
        .transitive
        .iter()
        .any(|e| e.trace.finding_fingerprint == "fp-open"
            && e.direct_parent.as_deref() == Some("express")));
    assert!(breakdown
        .transitive
        .iter()
        .any(|e| e.trace.finding_fingerprint == "fp-dup"
            && e.trace.disposition == TraceDisposition::Duplicate));
    assert!(breakdown
        .transitive
        .iter()
        .any(|e| e.trace.finding_fingerprint == "fp-resolved"
            && e.trace.disposition == TraceDisposition::Resolved));
}

#[test]
fn ot_18_09_map_packages_to_owning_workspace() {
    let scan = synthetic_report();
    let workspaces = synthetic_workspaces();
    let mapped = map_packages_to_workspaces(&scan, &workspaces);

    let api = mapped.iter().find(|w| w.workspace_id == "ws-api").unwrap();
    assert_eq!(api.owner_team, "api-team");
    assert_eq!(api.affected_packages, vec!["lodash"]);
    assert_eq!(api.traces.len(), 2);
    assert!(api
        .traces
        .iter()
        .any(|t| t.disposition == TraceDisposition::Duplicate));

    let web = mapped.iter().find(|w| w.workspace_id == "ws-web").unwrap();
    assert_eq!(web.owner_team, "web-team");
    assert_eq!(web.traces[0].disposition, TraceDisposition::Resolved);
}

#[test]
fn ot_18_10_preview_affected_builds_before_shared_constraint_change() {
    let scan = synthetic_report();
    let workspaces = synthetic_workspaces();
    let preview =
        preview_shared_constraint_change(&scan, &workspaces, "lodash", "^4.17.19", "^5.0.0");

    assert_eq!(preview.semver_risk, SemverRisk::MajorBreaking);
    assert!(preview
        .affected_workspaces
        .contains(&"ws-shared".to_owned()));
    assert!(preview.affected_workspaces.contains(&"ws-api".to_owned()));
    assert!(preview.affected_workspaces.contains(&"ws-web".to_owned()));
    assert!(preview
        .affected_build_targets
        .contains(&"web:bundle".to_owned()));
    assert_eq!(preview.impacted_traces.len(), 2);
    assert!(preview
        .impacted_traces
        .iter()
        .any(|t| t.disposition == TraceDisposition::Duplicate));
}

#[test]
fn ot_18_11_group_remediation_by_compatible_upgrade_sets() {
    let scan = synthetic_report();
    let sets = group_compatible_upgrade_sets(&scan);

    let lodash = sets.iter().find(|s| s.package_name == "lodash").unwrap();
    assert_eq!(lodash.recommended_version, "4.17.21");
    assert_eq!(lodash.semver_risk, SemverRisk::Patch);
    assert_eq!(lodash.actionable_traces.len(), 1);
    assert_eq!(lodash.duplicate_traces.len(), 1);

    let legacy = sets
        .iter()
        .find(|s| s.package_name == "legacy-parser")
        .unwrap();
    assert_eq!(legacy.resolved_traces.len(), 1);
    assert_eq!(legacy.actionable_traces.len(), 0);
}

#[test]
fn ot_18_12_estimate_downstream_test_scope() {
    let scan = synthetic_report();
    let workspaces = synthetic_workspaces();
    let scope = estimate_downstream_test_scope(&scan, &workspaces, "direct-http", "2.9.0", "3.0.1");

    assert_eq!(scope.semver_risk, SemverRisk::MajorBreaking);
    assert_eq!(scope.blast_radius, TestBlastRadius::Broad);
    assert_eq!(scope.directly_affected_workspaces, vec!["ws-shared"]);
    assert!(scope
        .transitively_affected_workspaces
        .contains(&"ws-api".to_owned()));
    assert!(scope
        .transitively_affected_workspaces
        .contains(&"ws-web".to_owned()));
    assert_eq!(scope.recommended_test_commands.len(), 3);
}

#[test]
fn ot_18_13_show_license_decisions_inherited_from_parent_packages() {
    let scan = synthetic_report();
    let decisions = vec![PackageLicenseDecision {
        package_name: "express".to_owned(),
        spdx_id: "MIT".to_owned(),
        decision: "allowed".to_owned(),
        decided_by: "legal-team".to_owned(),
        rationale: "Permissive MIT approved for web services".to_owned(),
    }];
    let mut chains = BTreeMap::new();
    chains.insert(
        "lodash".to_owned(),
        vec!["api".to_owned(), "express".to_owned(), "lodash".to_owned()],
    );

    let inherited = trace_inherited_license_decisions(&scan, &decisions, &chains);
    assert_eq!(inherited.len(), 2);
    assert_eq!(inherited[0].inherited_from, "express");
    assert!(!inherited[0].locally_overridden);
    assert!(inherited
        .iter()
        .any(|i| i.trace.disposition == TraceDisposition::Duplicate));
}

#[test]
fn ot_18_14_expose_incomplete_manifests_behind_partial_inventory() {
    let scan = synthetic_report();
    let manifests = vec![
        ManifestHealthInput {
            workspace: "ws-api".to_owned(),
            manifest_path: "packages/api/package.json".to_owned(),
            lockfile_path: Some("packages/api/package-lock.json".to_owned()),
            lockfile_present: true,
            parsed_ok: true,
            unpinned_specs: vec![],
            parse_error: None,
        },
        ManifestHealthInput {
            workspace: "ws-web".to_owned(),
            manifest_path: "packages/web/package.json".to_owned(),
            lockfile_path: Some("packages/web/package-lock.json".to_owned()),
            lockfile_present: false,
            parsed_ok: true,
            unpinned_specs: vec!["legacy-parser@*".to_owned()],
            parse_error: None,
        },
    ];

    let inv = expose_incomplete_manifests(&scan, &manifests);
    assert!(!inv.complete);
    assert_eq!(inv.coverage_percent, 50);
    assert!(inv
        .issues
        .iter()
        .any(|i| i.kind == ManifestIssueKind::MissingLockfile));
    assert!(inv
        .issues
        .iter()
        .any(|i| i.kind == ManifestIssueKind::UnpinnedDependencyRange));
    assert!(inv
        .issues
        .iter()
        .any(|i| i.kind == ManifestIssueKind::SkippedOrFailedScanner));
    assert_eq!(inv.affected_traces.len(), 4);
}

#[test]
fn ot_18_15_display_database_snapshot_date_used_by_saved_report() {
    let scan = synthetic_report();
    let snaps = extract_database_snapshots(&scan, 72);

    assert!(snaps.any_snapshot_recorded);
    assert!(snaps.any_stale);
    assert_eq!(snaps.engines.len(), 1);
    assert_eq!(
        snaps.engines[0].db_snapshot_date.as_deref(),
        Some("2026-12-10T00:00:00Z")
    );
    assert_eq!(snaps.engines[0].age_hours_at_report, Some(258));
    assert_eq!(snaps.engines[0].traces.len(), 4);
}

#[test]
fn ot_18_16_distinguish_unavailable_reachability_from_confirmed_not_used() {
    let scan = synthetic_report();
    let assessed = assess_reachability_certainty(&scan);

    let open = assessed
        .iter()
        .find(|a| a.trace.finding_fingerprint == "fp-open")
        .unwrap();
    assert_eq!(
        open.certainty,
        ReachabilityCertainty::ReachabilityUnavailable
    );
    assert!(!open.confirmed_unused);

    let dup = assessed
        .iter()
        .find(|a| a.trace.finding_fingerprint == "fp-dup")
        .unwrap();
    assert_eq!(dup.certainty, ReachabilityCertainty::ConfirmedNotUsed);
    assert!(dup.confirmed_unused);
    assert_eq!(dup.trace.disposition, TraceDisposition::Duplicate);

    let resolved = assessed
        .iter()
        .find(|a| a.trace.finding_fingerprint == "fp-resolved")
        .unwrap();
    assert_eq!(
        resolved.certainty,
        ReachabilityCertainty::ReachabilityUnavailable
    );
    assert!(!resolved.confirmed_unused);

    let waived = assessed
        .iter()
        .find(|a| a.trace.finding_fingerprint == "fp-waived")
        .unwrap();
    assert_eq!(waived.certainty, ReachabilityCertainty::ConfirmedReachable);
}

#[test]
fn ot_18_17_route_unresolved_ownership_to_repository_maintainer() {
    let scan = synthetic_report();
    let rules = vec![
        OwnershipRule {
            path_prefix: "packages/api".to_owned(),
            owner: "@api-team".to_owned(),
            active: true,
        },
        OwnershipRule {
            path_prefix: "packages/web".to_owned(),
            owner: "@former-web-owner".to_owned(),
            active: false,
        },
    ];

    let routed = route_unresolved_ownership(&scan, &rules, "@repo-maintainer");
    let api = routed
        .iter()
        .find(|r| r.trace.finding_fingerprint == "fp-open")
        .unwrap();
    assert_eq!(api.assigned_owner, "@api-team");
    assert!(!api.routed_to_maintainer);

    let web = routed
        .iter()
        .find(|r| r.trace.finding_fingerprint == "fp-resolved")
        .unwrap();
    assert_eq!(web.assigned_owner, "@repo-maintainer");
    assert!(web.routed_to_maintainer);
    assert_eq!(web.trace.disposition, TraceDisposition::Resolved);

    let shared = routed
        .iter()
        .find(|r| r.trace.finding_fingerprint == "fp-waived")
        .unwrap();
    assert_eq!(shared.assigned_owner, "@repo-maintainer");
    assert!(shared.routed_to_maintainer);
}

#[test]
fn ot_18_18_track_time_from_confirmed_issue_to_verified_resolution() {
    let scan = synthetic_report();
    let now = ts("2026-12-20T18:00:00Z");
    let lifecycles = vec![
        FindingLifecycleInput {
            finding_fingerprint: "fp-open".to_owned(),
            first_detected_at: "2026-12-15T18:00:00Z".to_owned(),
            confirmed_at: Some("2026-12-16T18:00:00Z".to_owned()),
            verified_resolved_at: None,
            resolution_verified: false,
        },
        FindingLifecycleInput {
            finding_fingerprint: "fp-resolved".to_owned(),
            first_detected_at: "2026-12-10T18:00:00Z".to_owned(),
            confirmed_at: Some("2026-12-11T18:00:00Z".to_owned()),
            verified_resolved_at: Some("2026-12-13T18:00:00Z".to_owned()),
            resolution_verified: true,
        },
    ];

    let summary = track_resolution_timelines(&scan, &lifecycles, now, 7 * 86_400);
    assert_eq!(summary.verified_resolved_count, 1);
    assert_eq!(summary.open_confirmed_count, 1);
    assert_eq!(summary.median_confirmed_to_verified_secs, Some(2 * 86_400));

    let dup = summary
        .entries
        .iter()
        .find(|e| e.trace.finding_fingerprint == "fp-dup")
        .unwrap();
    assert_eq!(dup.trace.disposition, TraceDisposition::Duplicate);
    assert_eq!(dup.elapsed_open_since_confirmed_secs, Some(4 * 86_400));
}

#[test]
fn ot_18_19_highlight_reports_created_against_uncommitted_changes() {
    let scan = synthetic_report();
    let assessment = assess_uncommitted_report(&scan);

    assert!(assessment.has_uncommitted_changes);
    assert!(!assessment.eligible_for_clean_release_proof);
    assert_eq!(assessment.dirty_branches, vec!["feat/security-pass5"]);
    assert_eq!(assessment.traces.len(), 4);
    assert!(assessment
        .traces
        .iter()
        .any(|t| t.disposition == TraceDisposition::Duplicate));
    assert!(assessment
        .traces
        .iter()
        .any(|t| t.disposition == TraceDisposition::Resolved));
}

#[test]
fn ot_18_20_preview_data_removed_from_sanitized_report_export() {
    let scan = synthetic_report();
    let preview = preview_sanitized_export(&scan);

    assert!(preview.total_removed > 0);
    assert!(preview
        .removed_items
        .iter()
        .any(|i| i.category == RedactionCategory::WorkstationPath));
    assert!(preview
        .removed_items
        .iter()
        .any(|i| i.category == RedactionCategory::SecretOrCredential));
    assert!(preview
        .removed_items
        .iter()
        .any(|i| i.category == RedactionCategory::ReviewerIdentityOrNote));
    assert!(preview
        .removed_items
        .iter()
        .any(|i| i.category == RedactionCategory::InternalRepositoryUri));
    let payload_str = preview.sanitized_payload.to_string();
    assert!(!payload_str.contains("/Users/dev/acme-monorepo"));
    assert!(!payload_str.contains("ghp_ABCDEFGHIJKLMNOPQRSTUVWXYZ1234567890"));
}

#[test]
fn ot_18_21_keep_evidence_links_valid_after_moving_repository() {
    let scan = synthetic_report();
    let mappings = vec![RepoMoveMapping {
        old_root: "/Users/dev/acme-monorepo".to_owned(),
        new_root: "/srv/workspaces/acme-platform".to_owned(),
        old_repo_uri: Some("https://git.internal.local/acme/monorepo.git".to_owned()),
        new_repo_uri: Some("https://github.com/acme-org/acme-platform".to_owned()),
    }];

    let links = relocate_evidence_links(&scan, &mappings);
    assert_eq!(links.len(), 4);
    assert!(links.iter().all(|l| l.valid));
    let open = links
        .iter()
        .find(|l| l.trace.finding_fingerprint == "fp-open")
        .unwrap();
    assert_eq!(open.relocated_root, "/srv/workspaces/acme-platform");
    assert!(open
        .permalink
        .as_deref()
        .unwrap()
        .starts_with("https://github.com/acme-org/acme-platform/blob/"));
    assert!(open
        .permalink
        .as_deref()
        .unwrap()
        .ends_with("packages/api/package-lock.json#L120"));
}

#[test]
fn ot_18_22_compare_policy_outcomes_under_proposed_threshold_change() {
    let scan = synthetic_report();
    let current = PolicyThresholds {
        name: "current".to_owned(),
        max_critical: Some(0),
        max_high: Some(2),
        max_medium: Some(5),
        max_open: Some(5),
    };
    let proposed = PolicyThresholds {
        name: "proposed-strict".to_owned(),
        max_critical: Some(0),
        max_high: Some(0),
        max_medium: Some(5),
        max_open: Some(5),
    };

    let cmp = compare_policy_thresholds(&scan, &current, &proposed);
    assert!(cmp.current.passed);
    assert!(!cmp.proposed.passed);
    assert!(cmp.outcome_changed);
    assert_eq!(cmp.transition, "pass_to_fail");
    assert_eq!(cmp.newly_failing_metrics, vec!["max_high"]);
    // Duplicate and resolved findings are excluded from counted totals and remain traceable.
    assert_eq!(cmp.proposed.counted_traces.len(), 1);
    assert_eq!(
        cmp.proposed.counted_traces[0].finding_fingerprint,
        "fp-open"
    );
    assert!(cmp
        .proposed
        .excluded_traces
        .iter()
        .any(|t| t.disposition == TraceDisposition::Duplicate));
    assert!(cmp
        .proposed
        .excluded_traces
        .iter()
        .any(|t| t.disposition == TraceDisposition::Resolved));
}

#[test]
fn ot_18_23_show_which_exceptions_changed_ci_exit_result() {
    let scan = synthetic_report();
    let policy = PolicyThresholds {
        name: "release-gate".to_owned(),
        max_critical: Some(0),
        max_high: Some(2),
        max_medium: None,
        max_open: None,
    };

    let impact = identify_decisive_exceptions(&scan, &policy);
    assert_eq!(impact.exit_code_without_exceptions, 1);
    assert_eq!(impact.exit_code_with_exceptions, 0);
    assert!(impact.exit_result_changed);
    assert_eq!(impact.decisive_exceptions.len(), 1);
    assert_eq!(
        impact.decisive_exceptions[0].trace.finding_fingerprint,
        "fp-waived"
    );
    assert_eq!(
        impact.decisive_exceptions[0].flipped_metrics,
        vec!["max_critical"]
    );
}

#[test]
fn ot_18_24_record_reviewer_confidence_independently_from_impact_severity() {
    let scan = synthetic_report();
    let inputs = vec![
        ConfidenceInput {
            finding_fingerprint: "fp-open".to_owned(),
            reviewer_confidence: ReviewerConfidence::Low,
            reviewer: "sec-reviewer@acme.test".to_owned(),
            recorded_at: "2026-12-20T18:10:00Z".to_owned(),
            rationale: "Needs runtime verification".to_owned(),
        },
        ConfidenceInput {
            finding_fingerprint: "fp-dup".to_owned(),
            reviewer_confidence: ReviewerConfidence::High,
            reviewer: "sec-reviewer@acme.test".to_owned(),
            recorded_at: "2026-12-20T18:11:00Z".to_owned(),
            rationale: "Confirmed duplicate".to_owned(),
        },
        ConfidenceInput {
            finding_fingerprint: "fp-resolved".to_owned(),
            reviewer_confidence: ReviewerConfidence::High,
            reviewer: "sec-reviewer@acme.test".to_owned(),
            recorded_at: "2026-12-20T18:12:00Z".to_owned(),
            rationale: "Verified fix in PR #42".to_owned(),
        },
    ];

    let assessed = record_reviewer_confidence(&scan, &inputs);
    assert_eq!(assessed.len(), 3);
    let open = assessed
        .iter()
        .find(|a| a.trace.finding_fingerprint == "fp-open")
        .unwrap();
    // Low reviewer confidence does NOT alter High impact severity.
    assert_eq!(open.impact_severity, Severity::High);
    assert_eq!(open.reviewer_confidence, ReviewerConfidence::Low);
    assert_eq!(scan.findings[0].severity, Severity::High);
}

#[test]
fn ot_18_25_attach_internal_remediation_guidance_to_repeated_issues() {
    let scan = synthetic_report();
    let library = vec![InternalRemediationGuidance {
        guidance_id: "guide-proto-pollution".to_owned(),
        title: "Use @acme/safe-merge instead of lodash.merge".to_owned(),
        match_rule: None,
        match_cwe: Some("CWE-1321".to_owned()),
        match_package: Some("lodash".to_owned()),
        owner_team: "appsec".to_owned(),
        author: "staff-sec@acme.test".to_owned(),
        updated_at: "2026-12-19T12:00:00Z".to_owned(),
        steps: vec![
            "Replace lodash.merge with @acme/safe-merge".to_owned(),
            "Pin lodash >= 4.17.21 in root overrides".to_owned(),
        ],
        approved_alternative: Some("@acme/safe-merge@^2.0.0".to_owned()),
    }];

    let matched = attach_internal_remediation_guidance(&scan, &library);
    assert_eq!(matched.len(), 1);
    assert_eq!(matched[0].occurrence_count, 2);
    assert_eq!(matched[0].open_count, 1);
    assert_eq!(matched[0].duplicate_count, 1);
    assert!(
        matched[0]
            .traces
            .iter()
            .any(|t| t.finding_fingerprint == "fp-dup"
                && t.duplicate_of.as_deref() == Some("fp-open"))
    );
}

#[test]
fn round2_regressions_expiry_subhour_constraint_bfs_upgrade_order_db_fallback_reachability_scope_and_relocation(
) {
    // OT-18.06: Waiver expiring in 30 minutes is Critical24h, NOT Expired.
    let mut scan = synthetic_report();
    let now = ts("2026-12-21T11:30:00Z"); // 30 minutes before fp-waived expiry (12:00:00Z)
    let notes = plan_expiry_notifications(&scan, now, 7, &BTreeMap::new(), "maintainer@acme.test");
    let waived = notes
        .iter()
        .find(|n| n.trace.finding_fingerprint == "fp-waived")
        .expect("waived reminder");
    assert_eq!(waived.urgency, ExpiryUrgency::Critical24h);
    assert_eq!(waived.hours_remaining, 1);

    // OT-18.10: Transitive finding in ws-a with NO direct declaration still propagates to ws-b depending on ws-a.
    let ws_chain = vec![
        WorkspaceDefinition {
            workspace_id: "ws-a".into(),
            name: "pkg-a".into(),
            path_prefix: "packages/api".into(),
            owner_team: "api-team".into(),
            build_targets: vec!["api:build".into()],
            test_command: Some("npm test -w api".into()),
            dependencies: vec![], // no direct lodash declaration
        },
        WorkspaceDefinition {
            workspace_id: "ws-b".into(),
            name: "pkg-b".into(),
            path_prefix: "packages/web".into(),
            owner_team: "web-team".into(),
            build_targets: vec!["web:bundle".into()],
            test_command: Some("npm test -w web".into()),
            dependencies: vec!["ws-a".into()],
        },
    ];
    let preview =
        preview_shared_constraint_change(&scan, &ws_chain, "lodash", "^4.17.19", "^4.17.21");
    assert_eq!(preview.affected_workspaces, vec!["ws-a", "ws-b"]);
    assert!(preview
        .affected_build_targets
        .contains(&"web:bundle".to_owned()));

    // OT-18.11: Upgrade risk across [2.0.0, 1.0.0] -> 2.0.1 is identical in both input orders.
    let mut fwd = synthetic_report();
    fwd.findings = vec![fwd.findings[0].clone(), fwd.findings[1].clone()];
    fwd.findings[0].installed_version = Some("2.0.0".into());
    fwd.findings[0].fixed_version = Some("2.0.1".into());
    fwd.findings[1].installed_version = Some("1.0.0".into());
    fwd.findings[1].fixed_version = Some("2.0.1".into());
    let mut rev = fwd.clone();
    rev.findings.reverse();
    let set_fwd = group_compatible_upgrade_sets(&fwd);
    let set_rev = group_compatible_upgrade_sets(&rev);
    assert_eq!(set_fwd, set_rev);
    assert_eq!(set_fwd[0].semver_risk, SemverRisk::MajorBreaking);

    // OT-18.15: Missing db_updated_at never falls back to engine.version.updated_at.
    let mut legacy = synthetic_report();
    legacy.scan.engines[0].provenance = None;
    let snaps = extract_database_snapshots(&legacy, 72);
    assert!(!snaps.any_snapshot_recorded);
    assert_eq!(snaps.engines[0].db_snapshot_date, None);
    assert_eq!(
        snaps.engines[0].engine_updated_at.as_deref(),
        Some("2026-12-10T00:00:00Z")
    );

    // OT-18.16: osv-scanner failure on root B does not invalidate no_call_found in root A.
    let mut multi = synthetic_report();
    multi.scan.scanned_roots = vec!["/ws/root-a".into(), "/ws/root-b".into()];
    multi.scan.skipped = vec![EngineNote {
        engine: "osv-scanner".into(),
        reason: "osv-scanner failed in /ws/root-b: exit status 1".into(),
        failed: true,
    }];
    let mut fa = multi.findings[1].clone();
    fa.fingerprint = "fp-root-a".into();
    fa.engine = "osv-scanner".into();
    fa.root = "/ws/root-a".into();
    fa.reachability = Some(Reachability {
        state: ReachState::NoCallFound,
        steps: vec![],
        truncated: false,
    });
    let mut fb = fa.clone();
    fb.fingerprint = "fp-root-b".into();
    fb.root = "/ws/root-b".into();
    multi.findings = vec![fa, fb];
    let reach = assess_reachability_certainty(&multi);
    assert_eq!(reach[0].certainty, ReachabilityCertainty::ConfirmedNotUsed);
    assert_eq!(
        reach[1].certainty,
        ReachabilityCertainty::ReachabilityUnavailable
    );

    // OT-18.18: Reversed resolution timestamp is rejected rather than clamped to 0s.
    let tl = track_resolution_timelines(
        &scan,
        &[FindingLifecycleInput {
            finding_fingerprint: "fp-resolved".into(),
            first_detected_at: "2026-12-18T10:00:00Z".into(),
            confirmed_at: Some("2026-12-19T10:00:00Z".into()),
            verified_resolved_at: Some("2026-12-19T08:00:00Z".into()),
            resolution_verified: true,
        }],
        ts("2026-12-20T18:00:00Z"),
        7 * 86400,
    );
    assert_eq!(tl.verified_resolved_count, 0);
    assert_eq!(tl.unverified_closure_count, 1);
    assert!(!tl.entries[0].resolution_verified);
    assert_eq!(tl.entries[0].confirmed_to_verified_secs, None);

    // OT-18.19: Unavailable git status is never certified clean.
    scan.scan.vcs_provenance[0].dirty = false;
    scan.scan.vcs_provenance[0].dirty_status = Some(WorkingTreeStatus::Unavailable);
    let unc = assess_uncommitted_report(&scan);
    assert!(!unc.has_uncommitted_changes);
    assert!(!unc.eligible_for_clean_release_proof);

    // OT-18.21: Moved second root uses second root's revision and rebases cross-root steps per step root.
    let mut two_roots = synthetic_report();
    two_roots.scan.scanned_roots = vec!["/old/repo-a".into(), "/old/repo-b".into()];
    two_roots.scan.vcs_provenance = vec![
        VcsProvenance {
            repository_uri: Some("https://github.com/acme/repo-a".into()),
            revision_id: Some("1".repeat(40)),
            branch: Some("main".into()),
            dirty: false,
            dirty_status: Some(WorkingTreeStatus::Clean),
        },
        VcsProvenance {
            repository_uri: Some("https://github.com/acme/repo-b".into()),
            revision_id: Some("2".repeat(40)),
            branch: Some("main".into()),
            dirty: false,
            dirty_status: Some(WorkingTreeStatus::Clean),
        },
    ];
    let mut f2 = two_roots.findings[0].clone();
    f2.root = "/old/repo-b".into();
    f2.path = "src/b.ts".into();
    f2.line = Some(42);
    f2.reachability = Some(Reachability {
        state: ReachState::Called,
        steps: vec![
            ReachStep {
                root_index: Some(0),
                path: Some("src/a.ts".into()),
                line: Some(10),
                symbol: Some("callB".into()),
            },
            ReachStep {
                root_index: Some(1),
                path: Some("src/b.ts".into()),
                line: Some(42),
                symbol: Some("sink".into()),
            },
        ],
        truncated: false,
    });
    two_roots.findings = vec![f2];
    let reloc = relocate_evidence_links(
        &two_roots,
        &[RepoMoveMapping {
            old_root: "/old/repo-b".into(),
            new_root: "/new/repo-b".into(),
            old_repo_uri: Some("https://github.com/acme/repo-b".into()),
            new_repo_uri: Some("https://github.com/acme/repo-b-moved".into()),
        }],
    );
    assert_eq!(reloc[0].relocated_root, "/new/repo-b");
    assert_eq!(
        reloc[0].permalink.as_deref(),
        Some(
            format!(
                "https://github.com/acme/repo-b-moved/blob/{}/src/b.ts#L42",
                "2".repeat(40)
            )
            .as_str()
        )
    );
    assert_eq!(
        reloc[0].relocated_step_paths,
        vec!["/old/repo-a/src/a.ts", "/new/repo-b/src/b.ts"]
    );
}

#[tokio::test]
async fn ot_18_02_post_r2_disappeared_finding_emits_service_b_proof_through_service_and_export() {
    let pool = otto_state::db::test_pool().await;
    let ws = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(ws.path()).unwrap();
    let root_str = root.to_string_lossy().into_owned();
    sqlx::query("INSERT INTO ide_named_projects (id, primary_root) VALUES ('proj-r2', ?)")
        .bind(&root_str)
        .execute(&pool)
        .await
        .unwrap();

    let mk_lock = |ver: &str| {
        format!(
            r#"{{
  "name": "svc",
  "version": "1.0.0",
  "lockfileVersion": 3,
  "packages": {{
    "": {{ "name": "svc", "version": "1.0.0", "dependencies": {{ "lodash": "{ver}" }} }},
    "node_modules/lodash": {{ "version": "{ver}" }}
  }}
}}"#
        )
    };
    std::fs::create_dir_all(root.join("service-a")).unwrap();
    std::fs::create_dir_all(root.join("service-b")).unwrap();
    // Initial state: both service-a and service-b are vulnerable (4.17.19).
    std::fs::write(root.join("service-a/package-lock.json"), mk_lock("4.17.19")).unwrap();
    std::fs::write(root.join("service-b/package-lock.json"), mk_lock("4.17.19")).unwrap();

    let baseline_finding = Finding {
        fingerprint: "a".repeat(64),
        engine: "trivy".into(),
        check: Check::Vulnerability,
        severity: Severity::High,
        root: root_str.clone(),
        path: "service-a/package-lock.json".into(),
        line: Some(8),
        end_line: None,
        sarif_source: None,
        rule: "CVE-2026-1001".into(),
        title: "Prototype pollution in lodash".into(),
        description: "Vulnerable lodash".into(),
        fix: "Upgrade lodash to 4.17.21".into(),
        cve_ids: vec!["CVE-2026-1001".into()],
        cwe_ids: vec!["CWE-1321".into()],
        package_name: Some("lodash".into()),
        installed_version: Some("4.17.19".into()),
        fixed_version: Some("4.17.21".into()),
        references: Vec::new(),
        original_severity: None,
        relevance: Some(FindingRelevance::Applicable),
        mitigation_reason: None,
        reachability: None,
        suppressions: Vec::new(),
    };

    // Update ONLY service-a to 4.17.21; service-b stays vulnerable at 4.17.19.
    std::fs::write(root.join("service-a/package-lock.json"), mk_lock("4.17.21")).unwrap();
    let intended_digest =
        crate::remediation_proof::compute_workspace_graph_digest(std::slice::from_ref(&root))
            .combined_graph_digest;

    let clean_vcs = vec![VcsProvenance {
        repository_uri: Some("https://github.com/acme/mono".into()),
        revision_id: Some("b".repeat(40)),
        branch: Some("main".into()),
        dirty: false,
        dirty_status: Some(WorkingTreeStatus::Clean),
    }];
    let mk_engines = |digest: Option<String>| {
        vec![EngineRun {
            name: "trivy".into(),
            version: EngineVersion {
                version: "0.77.0".into(),
                updated_at: "2026-12-10T00:00:00Z".into(),
                checked_at: "2026-12-20T00:00:00Z".into(),
            },
            metrics: ScanMetrics::default(),
            mode: ScanMode::Full,
            provenance: Some(EngineProvenance {
                vcs_provenance: clean_vcs.clone(),
                workspace_graph_digest: digest,
                ..Default::default()
            }),
        }]
    };

    let roots_json = serde_json::to_string(&vec![root_str.clone()]).unwrap();
    let base_findings_json = serde_json::to_string(&vec![baseline_finding]).unwrap();
    let base_engines_json = serde_json::to_string(&mk_engines(None)).unwrap();
    let target_engines_json =
        serde_json::to_string(&mk_engines(Some(intended_digest.clone()))).unwrap();

    sqlx::query(
        "INSERT INTO ide_security_scans
         (id, project_id, status, created_at, finished_at, count, findings, engines, trigger, scanned_roots, truncated)
         VALUES ('scan-base', 'proj-r2', 'completed', '2026-12-20T10:00:00Z', '2026-12-20T10:01:00Z', 1, ?, ?, 'manual', ?, 0)",
    )
    .bind(&base_findings_json)
    .bind(&base_engines_json)
    .bind(&roots_json)
    .execute(&pool)
    .await
    .unwrap();

    // Target rescan has ZERO findings (service-a finding disappeared!).
    sqlx::query(
        "INSERT INTO ide_security_scans
         (id, project_id, status, created_at, finished_at, count, findings, engines, trigger, scanned_roots, truncated)
         VALUES ('scan-rescan', 'proj-r2', 'completed', '2026-12-20T11:00:00Z', '2026-12-20T11:01:00Z', 0, '[]', ?, 'manual', ?, 0)",
    )
    .bind(&target_engines_json)
    .bind(&roots_json)
    .execute(&pool)
    .await
    .unwrap();

    let svc = crate::SecurityScans::new(&ws.path().join("data"));
    let detail = svc.detail(&pool, "proj-r2", "scan-rescan").await.unwrap();

    assert_eq!(detail.findings.len(), 0);
    assert_eq!(detail.remediation_proofs.len(), 1);
    let proof = &detail.remediation_proofs[0];
    assert_eq!(
        proof.status,
        crate::remediation_proof::RemediationStatus::StillOpenPartialFix
    );
    assert!(proof.keep_open);
    assert_eq!(
        proof.build_proof.intended_graph_digest.as_deref(),
        Some(intended_digest.as_str())
    );
    assert!(
        proof
            .remaining_copies
            .iter()
            .any(|c| c.lockfile_path == "service-b/package-lock.json"
                && c.installed_version == "4.17.19"),
        "disappeared service-a finding must still emit service-b proof: {proof:?}"
    );

    // Report exports (JSON + Markdown) both carry the service-b proof!
    let exported_json = crate::report_export::render_json("Mono", &detail, None);
    let rem = exported_json["partial_remediations"].as_array().unwrap();
    assert_eq!(rem.len(), 1);
    assert_eq!(rem[0]["keep_open"], true);
    assert_eq!(
        rem[0]["remaining_copies"][0]["lockfile_path"],
        "service-b/package-lock.json"
    );
    let exported_md = crate::report_export::render_markdown("Mono", &detail, None);
    assert!(exported_md.contains("service-b/package-lock.json"));
    assert!(exported_md.contains("Keeping CVE-2026-1001 open"));

    // Without an independently recorded intended digest, upgrading service-b too must NOT self-certify.
    std::fs::write(root.join("service-b/package-lock.json"), mk_lock("4.17.21")).unwrap();
    let no_digest_engines = serde_json::to_string(&mk_engines(None)).unwrap();
    sqlx::query(
        "INSERT INTO ide_security_scans
         (id, project_id, status, created_at, finished_at, count, findings, engines, trigger, scanned_roots, truncated)
         VALUES ('scan-no-digest', 'proj-r2', 'completed', '2026-12-20T12:00:00Z', '2026-12-20T12:01:00Z', 0, '[]', ?, 'manual', ?, 0)",
    )
    .bind(&no_digest_engines)
    .bind(&roots_json)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO ide_security_baselines (project_id, scan_id) VALUES ('proj-r2', 'scan-base')",
    )
    .execute(&pool)
    .await
    .unwrap();
    let unverified = svc
        .detail(&pool, "proj-r2", "scan-no-digest")
        .await
        .unwrap();
    assert_eq!(unverified.remediation_proofs.len(), 1);
    assert_eq!(
        unverified.remediation_proofs[0].status,
        crate::remediation_proof::RemediationStatus::StillOpenUnverified
    );
    assert!(unverified.remediation_proofs[0].keep_open);
}

#[tokio::test]
async fn ot_18_23_post_r2_inline_only_suppression_counts_open_in_saved_review_status() {
    let pool = otto_state::db::test_pool().await;
    sqlx::query("INSERT INTO ide_named_projects (id) VALUES ('proj-inline')")
        .execute(&pool)
        .await
        .unwrap();

    let mut finding = synthetic_report().findings[0].clone();
    finding.root = "/ws/inline".into();
    finding.suppressions = vec![FindingSuppression {
        kind: "inSource".into(),
        status: Some("accepted".into()),
        justification: Some("Inline .ottoignore suppression only".into()),
        expires_at: None,
        source_file: Some(".ottoignore".into()),
        author: Some("dev@acme.test".into()),
    }];
    let findings_json = serde_json::to_string(&vec![finding]).unwrap();
    let roots_json = serde_json::to_string(&vec!["/ws/inline"]).unwrap();

    sqlx::query(
        "INSERT INTO ide_security_scans
         (id, project_id, status, created_at, finished_at, count, findings, engines, trigger, scanned_roots, truncated)
         VALUES ('scan-inline', 'proj-inline', 'completed', '2026-12-20T10:00:00Z', '2026-12-20T10:01:00Z', 1, ?, '[]', 'manual', ?, 0)",
    )
    .bind(&findings_json)
    .bind(&roots_json)
    .execute(&pool)
    .await
    .unwrap();

    let status = crate::triage::review_status(
        &pool,
        "proj-inline",
        "scan-inline",
        &[std::path::PathBuf::from("/ws/inline")],
    )
    .await
    .unwrap();
    assert_eq!(status.total, 1);
    assert_eq!(status.open, 1);
    assert_eq!(status.not_relevant, 0);
    assert_eq!(status.skipped_engines, 0);
    assert!(!status.truncated);
}

#[test]
fn ot_18_09_10_12_14_19_post_r2_real_workspaces_manifest_health_and_mixed_git_provenance() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join(".github")).unwrap();
    std::fs::write(
        root.join(".github/CODEOWNERS"),
        "packages/shared/ @platform-team\n",
    )
    .unwrap();
    std::fs::create_dir_all(root.join("packages/shared")).unwrap();
    std::fs::create_dir_all(root.join("packages/api")).unwrap();
    std::fs::create_dir_all(root.join("packages/web")).unwrap();
    std::fs::write(
        root.join("packages/shared/package.json"),
        r#"{"name":"shared","dependencies":{"lodash":"^4.17.19","direct-http":"^2.9.0"},"scripts":{"build":"tsc","test":"vitest"}}"#,
    )
    .unwrap();
    std::fs::write(
        root.join("packages/api/package.json"),
        r#"{"name":"api","dependencies":{"shared":"*","lodash":"^4.17.19"},"scripts":{"build":"tsc","docker":"docker build .","test":"vitest"}}"#,
    )
    .unwrap();
    std::fs::write(
        root.join("packages/api/package-lock.json"),
        r#"{"name":"api","lockfileVersion":3,"packages":{"":{}}}"#,
    )
    .unwrap();
    std::fs::write(
        root.join("packages/web/package.json"),
        r#"{"name":"web","dependencies":{"api":"*"},"scripts":{"bundle":"vite build","test":"vitest"}}"#,
    )
    .unwrap();

    // OT-18.09/10/12: Real workspace definitions, CODEOWNERS team, unknown fallback, web:bundle, 3 test cmds.
    let workspaces = collect_workspace_definitions(&[root.to_path_buf()]);
    let shared = workspaces.iter().find(|w| w.name == "shared").unwrap();
    assert_eq!(shared.owner_team, "platform-team");
    let api = workspaces.iter().find(|w| w.name == "api").unwrap();
    assert_eq!(api.owner_team, "unknown");
    let web = workspaces.iter().find(|w| w.name == "web").unwrap();
    assert!(web.build_targets.contains(&"web:bundle".to_owned()));

    let scan = synthetic_report();
    let preview =
        preview_shared_constraint_change(&scan, &workspaces, "lodash", "^4.17.19", "^5.0.0");
    assert!(preview
        .affected_build_targets
        .contains(&"web:bundle".to_owned()));
    let scope = estimate_downstream_test_scope(&scan, &workspaces, "direct-http", "2.9.0", "3.0.1");
    assert_eq!(scope.recommended_test_commands.len(), 3);

    // OT-18.14: Manifest health detects missing packages/web/package-lock.json even with no web finding.
    let health = collect_manifest_health(&[root.to_path_buf()]);
    let mut report_only_api = synthetic_report();
    report_only_api.findings.truncate(1); // only packages/api/package-lock.json finding
    report_only_api.scan.manifest_health = health;
    report_only_api.scan.scanned_roots = vec!["/nonexistent-later".into()];
    let json_report = crate::report_export::render_json("Mono", &report_only_api, None);
    let partial = &json_report["partial_inventory"];
    assert_eq!(partial["complete"], false);
    assert!(partial["issues"]
        .as_array()
        .unwrap()
        .iter()
        .any(|i| i["manifest_path"] == "packages/web/package.json"
            && i["kind"] == "missing_lockfile"));

    // OT-18.19: Mixed clean + unrecorded root in a 2-root report is NEVER certified clean.
    let mut mixed = synthetic_report();
    mixed.scan.scanned_roots = vec!["/ws/clean-git".into(), "/ws/no-git".into()];
    mixed.scan.vcs_provenance = vec![VcsProvenance {
        repository_uri: Some("https://github.com/acme/clean".into()),
        revision_id: Some("c".repeat(40)),
        branch: Some("main".into()),
        dirty: false,
        dirty_status: Some(WorkingTreeStatus::Clean),
    }];
    let uncommitted = assess_uncommitted_report(&mixed);
    assert!(!uncommitted.eligible_for_clean_release_proof);
    assert!(!uncommitted.has_uncommitted_changes);
}

#[tokio::test]
async fn ot_18_21_post_r2_service_detail_resolves_verified_repo_replacement_before_filtering() {
    let pool = otto_state::db::test_pool().await;
    let repo_a = tempfile::tempdir().unwrap();
    let old_b = tempfile::tempdir().unwrap();
    let new_b = tempfile::tempdir().unwrap();
    let init_repo = |dir: &std::path::Path, remote: &str, file: &str| {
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
            assert!(status.success());
        };
        run(&["init", "-b", "main"]);
        run(&["remote", "add", "origin", remote]);
        std::fs::write(dir.join(file), "pub fn run() {}\n").unwrap();
        run(&["add", file]);
        run(&["commit", "-m", "init"]);
    };
    init_repo(repo_a.path(), "https://github.com/acme/repo-a.git", "a.rs");
    init_repo(old_b.path(), "https://github.com/acme/repo-b.git", "b.rs");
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

    let repo_a_canon = std::fs::canonicalize(repo_a.path())
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let old_b_canon = std::fs::canonicalize(old_b.path())
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let new_b_canon = std::fs::canonicalize(new_b.path())
        .unwrap()
        .to_string_lossy()
        .into_owned();

    // Project replaces old_b with new_b in ide_named_projects.
    sqlx::query(
        "INSERT INTO ide_named_projects (id, primary_root, folders_json) VALUES ('proj-move', ?, ?)",
    )
    .bind(&repo_a_canon)
    .bind(serde_json::to_string(&vec![new_b_canon.clone()]).unwrap())
    .execute(&pool)
    .await
    .unwrap();

    let vcs = crate::release_compare::collect_git_provenance(&[
        repo_a.path().to_path_buf(),
        old_b.path().to_path_buf(),
    ]);
    let mut finding = synthetic_report().findings[0].clone();
    finding.root = old_b_canon.clone();
    finding.path = "b.rs".into();
    let engines = vec![EngineRun {
        name: "trivy".into(),
        version: EngineVersion {
            version: "0.77.0".into(),
            updated_at: "2026-12-10T00:00:00Z".into(),
            checked_at: "2026-12-20T00:00:00Z".into(),
        },
        metrics: ScanMetrics::default(),
        mode: ScanMode::Full,
        provenance: Some(EngineProvenance {
            vcs_provenance: vcs,
            ..Default::default()
        }),
    }];
    sqlx::query(
        "INSERT INTO ide_security_scans
         (id, project_id, status, created_at, finished_at, count, findings, engines, trigger, scanned_roots, truncated)
         VALUES ('scan-move', 'proj-move', 'completed', '2026-12-20T10:00:00Z', '2026-12-20T10:01:00Z', 1, ?, ?, 'manual', ?, 0)",
    )
    .bind(serde_json::to_string(&vec![finding]).unwrap())
    .bind(serde_json::to_string(&engines).unwrap())
    .bind(serde_json::to_string(&vec![repo_a_canon.clone(), old_b_canon.clone()]).unwrap())
    .execute(&pool)
    .await
    .unwrap();

    let svc = crate::SecurityScans::new(&repo_a.path().join("data"));
    let reopened = svc.detail(&pool, "proj-move", "scan-move").await.unwrap();
    assert_eq!(reopened.scan.scanned_roots[1], new_b_canon);
    assert_eq!(reopened.findings.len(), 1);
    assert_eq!(reopened.findings[0].root, new_b_canon);
}
