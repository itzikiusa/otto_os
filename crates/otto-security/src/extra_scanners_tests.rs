use super::*;

fn sample_go_vuln(
    root: &str,
    rule: &str,
    severity: Severity,
    relevance: Option<FindingRelevance>,
) -> Finding {
    Finding {
        fingerprint: format!("fp-{rule}"),
        engine: "trivy".into(),
        check: Check::Vulnerability,
        severity,
        root: root.into(),
        path: "go.mod".into(),
        line: None,
        end_line: None,
        sarif_source: None,
        rule: rule.into(),
        title: format!("Vuln {rule}"),
        description: "Go dependency vulnerability".into(),
        fix: "Upgrade module".into(),
        cve_ids: vec![rule.into()],
        cwe_ids: Vec::new(),
        package_name: Some("golang.org/x/net".into()),
        installed_version: Some("v0.10.0".into()),
        fixed_version: Some("v0.23.0".into()),
        references: Vec::new(),
        original_severity: None,
        relevance,
        mitigation_reason: None,
        reachability: None,
        suppressions: Vec::new(),
    }
}

#[test]
fn govulncheck_lowers_uncalled_one_level_and_preserves_called_and_mitigated() {
    let stream = br#"
{
  "config": { "protocol_version": "v1.0.0", "scan_level":"symbol", "scan_mode":"source" }
}
{
  "osv": {
"id": "GO-2024-2687",
"aliases": ["CVE-2023-45288", "GHSA-4v7x-pqxf-cx7m"]
  }
}
{
  "osv": {
"id": "GO-2024-3000",
"aliases": ["CVE-2024-9999"]
  }
}
{
  "osv": {
"id": "GO-2024-3001",
"aliases": ["CVE-2024-8888"]
  }
}
{
  "finding": {
"osv": "GO-2024-2687",
"trace": [
  { "module": "golang.org/x/net", "version": "v0.10.0", "package": "golang.org/x/net/http2" }
]
  }
}
{
  "finding": {
"osv": "GO-2024-3000",
"trace": [
  { "module": "golang.org/x/net", "version": "v0.10.0" }
]
  }
}
{
  "finding": {
"osv": "GO-2024-3000",
"trace": [
  { "module": "golang.org/x/net", "package": "golang.org/x/net/http2", "function": "Server.ServeConn" }
]
  }
}
{
  "finding": {
"osv": "GO-2024-3001",
"trace": [
  { "module": "golang.org/x/net", "version": "v0.10.0" }
]
  }
}
"#;
    let report = parse_govulncheck_stream(stream);
    assert!(report.complete);

    let root = Path::new("/ws/api");
    let mut findings = vec![
        sample_go_vuln(
            "/ws/api",
            "CVE-2023-45288",
            Severity::Critical,
            Some(FindingRelevance::Applicable),
        ),
        sample_go_vuln(
            "/ws/api",
            "CVE-2024-9999",
            Severity::High,
            Some(FindingRelevance::Applicable),
        ),
        sample_go_vuln(
            "/ws/api",
            "CVE-2024-8888",
            Severity::Low,
            Some(FindingRelevance::RuntimeMitigated),
        ),
    ];

    let downgraded = apply_govulncheck_reachability(&mut findings, root, &report);
    assert_eq!(downgraded, 1);

    // Still actionable: absence in one build is not proof of unreachability.
    assert_eq!(findings[0].severity, Severity::High);
    assert_eq!(findings[0].original_severity, Some(Severity::Critical));
    assert_eq!(findings[0].relevance, Some(FindingRelevance::Applicable));
    assert_eq!(
        findings[0].reachability.as_ref().unwrap().state,
        crate::ReachState::NoCallFound
    );
    assert_eq!(
        findings[1].reachability.as_ref().unwrap().state,
        crate::ReachState::Called
    );
    assert!(findings[0]
        .mitigation_reason
        .as_deref()
        .unwrap()
        .contains("govulncheck"));

    // Symbol-called CVE remains High & Applicable.
    assert_eq!(findings[1].severity, Severity::High);
    assert_eq!(findings[1].original_severity, None);
    assert_eq!(findings[1].relevance, Some(FindingRelevance::Applicable));

    // RuntimeMitigated finding is NOT overwritten.
    assert_eq!(
        findings[2].relevance,
        Some(FindingRelevance::RuntimeMitigated)
    );

    // A subsequent NoCallFound report must NEVER downgrade an already-Called finding.
    let no_call_stream = br#"{"config":{"protocol_version":"v1.0.0","scanner_name":"govulncheck","scanner_version":"v1.1.4","scan_level":"symbol","scan_mode":"source"}}
{"osv":{"id":"GO-2024-2222","aliases":["CVE-2024-2222"]}}
{"finding":{"osv":"GO-2024-2222","trace":[{"module":"github.com/example/called","version":"v2.0.0"}]}}"#;
    let no_call_report = parse_govulncheck_stream(no_call_stream);
    let downgraded2 = apply_govulncheck_reachability(&mut findings, root, &no_call_report);
    assert_eq!(downgraded2, 0);
    assert_eq!(
        findings[1].reachability.as_ref().unwrap().state,
        crate::ReachState::Called,
        "NoCallFound must never overwrite Called"
    );
    assert_eq!(findings[1].severity, Severity::High);
    assert_eq!(findings[1].original_severity, None);
}

#[cfg(unix)]
#[tokio::test]
async fn govulncheck_retries_a_build_that_only_loads_for_linux_or_without_tests() {
    use std::os::unix::fs::PermissionsExt;
    let run = |script: &'static str| async move {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("govulncheck");
        std::fs::write(&bin, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let settings = ScanSettings::default();
        let hints = RuntimeHints::default();
        let cancel = CancellationToken::new();
        let (mut findings, mut skipped) = (Vec::new(), Vec::new());
        let mut ctx = ExtraScannerCtx {
            settings: &settings,
            hints: &hints,
            timeout: Duration::from_secs(60),
            findings: &mut findings,
            skipped: &mut skipped,
            progress: None,
            cancel: &cancel,
            truncated: false,
        };
        let mut stats = ToolRunStats::default();
        let args = ["-json".to_owned(), "-test".to_owned(), "./...".to_owned()];
        run_govulncheck_for_root(&bin, &args, dir.path(), dir.path(), &mut ctx, &mut stats)
            .await
            .unwrap();
        (stats.any_ok, skipped.len())
    };
    const REPORT: &str =
        r#"echo '{"config":{"scan_mode":"source","scan_level":"symbol"}}'; exit 0"#;
    let ok = (true, 0);
    assert_eq!(run(REPORT).await, ok);
    assert_eq!(
        run(
            r#"[ "$GOOS" = linux ] || { echo "undefined: linux.ProcFS" >&2; exit 1; }
echo '{"config":{"scan_mode":"source","scan_level":"symbol"}}'"#
        )
        .await,
        ok
    );
    assert_eq!(
        run(r#"for a in "$@"; do [ "$a" = -test ] && { echo "a_test.go: undefined: Set" >&2; exit 1; }; done
echo '{"config":{"scan_mode":"source","scan_level":"symbol"}}'"#)
        .await,
        ok
    );
    // Still broken: one note, not one per attempt.
    assert_eq!(run("echo broken >&2; exit 1").await, (false, 1));
    // A missing C library fails every build, so nothing else is tried: a second run would pass.
    assert_eq!(
        run(r##"[ -e ran ] && { echo '{"config":{"scan_mode":"source","scan_level":"symbol"}}'; exit 0; }
    touch ran; echo "# [pkg-config --cflags -- vips]" >&2; exit 1"##)
        .await,
        (false, 1)
    );
    // Only the tests are broken: the next build drops them instead of changing the target.
    assert_eq!(
        run(
            r#"[ "$GOOS" = linux ] && touch linux; [ -e linux ] && exit 1
for a in "$@"; do [ "$a" = -test ] && { echo "a_test.go: undefined: Set" >&2; exit 1; }; done
echo '{"config":{"scan_mode":"source","scan_level":"symbol"}}'"#
        )
        .await,
        ok
    );
}

#[test]
fn discover_go_module_roots_finds_nested_modules_and_honors_excludes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("go.mod"), "module root\n").unwrap();
    std::fs::write(root.join(".gitignore"), "ignored_mod/\n").unwrap();
    for sub in [
        "services/api",
        "testdata/fixture",
        "ignored_mod",
        "excluded_mod",
    ] {
        let p = root.join(sub);
        std::fs::create_dir_all(&p).unwrap();
        std::fs::write(p.join("go.mod"), format!("module {sub}\n")).unwrap();
    }
    let settings = ScanSettings {
        excludes: vec!["excluded_mod/**".into()],
        ..Default::default()
    };
    let discovered = discover_go_module_roots(&[root.to_path_buf()], &settings);
    let mod_rels: Vec<String> = discovered
        .iter()
        .map(|(r, m)| {
            assert_eq!(r, root);
            m.strip_prefix(r)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/")
        })
        .collect();
    assert!(
        mod_rels.contains(&String::new()),
        "root module missing: {mod_rels:?}"
    );
    assert!(
        mod_rels.contains(&"services/api".to_owned()),
        "nested module missing: {mod_rels:?}"
    );
    assert!(!mod_rels.iter().any(|p| p.contains("testdata")));
    assert!(!mod_rels.iter().any(|p| p.contains("ignored_mod")));
    assert!(!mod_rels.iter().any(|p| p.contains("excluded_mod")));
}

#[test]
fn gosec_parses_issues_maps_cwe_confidence_and_never_persists_code_snippets() {
    let json = br#"{
      "Issues": [
        {
          "severity": "HIGH",
          "confidence": "HIGH",
          "cwe": { "id": "89", "url": "https://cwe.mitre.org/data/definitions/89.html" },
          "rule_id": "G201",
          "details": "SQL string formatting",
          "file": "/ws/api/internal/dao/user.go",
          "code": "db.Query(\"SELECT * FROM users WHERE name = \" + secretSqlToken)",
          "line": "42-45",
          "column": "10"
        },
        {
          "severity": "MEDIUM",
          "confidence": "LOW",
          "cwe": { "id": "CWE-327", "url": "javascript:alert(1)" },
          "rule_id": "G401",
          "details": "Use of weak cryptographic primitive",
          "file": "/ws/api/internal/crypto/hash.go",
          "code": "md5.New()",
          "line": "18"
        },
        {
          "severity": "HIGH",
          "confidence": "HIGH",
          "rule_id": "G101",
          "details": "Outside root",
          "file": "/other/repo/leak.go",
          "line": "1"
        }
      ]
    }"#;

    let findings = parse_gosec_report(json, Path::new("/ws/api")).unwrap();
    assert_eq!(findings.len(), 2);

    assert_eq!(findings[0].engine, "gosec");
    assert_eq!(findings[0].check, Check::Sast);
    assert_eq!(findings[0].rule, "G201");
    assert_eq!(findings[0].severity, Severity::High);
    assert_eq!(findings[0].path, "internal/dao/user.go");
    assert_eq!(findings[0].line, Some(42));
    assert_eq!(findings[0].end_line, Some(45));
    assert_eq!(findings[0].cwe_ids, vec!["CWE-89"]);
    assert_eq!(findings[0].relevance, None);
    assert_eq!(
        findings[0].references,
        vec!["https://cwe.mitre.org/data/definitions/89.html"]
    );
    let serialized = serde_json::to_string(&findings).unwrap();
    assert!(!serialized.contains("secretSqlToken"));
    assert!(!serialized.contains("md5.New"));

    assert_eq!(findings[1].rule, "G401");
    assert_eq!(findings[1].cwe_ids, vec!["CWE-327"]);
    assert_eq!(findings[1].relevance, Some(FindingRelevance::LowConfidence));
    assert!(findings[1].references.is_empty());
}

#[test]
fn gitleaks_parses_workspace_and_history_findings_and_never_persists_secrets() {
    let json = br#"[
      {
        "RuleID": "aws-access-token",
        "Description": "AWS Access Token",
        "File": "config/prod.env",
        "StartLine": 12,
        "EndLine": 12,
        "Secret": "AKIAIOSFODNN7EXAMPLE_SUPER_SECRET",
        "Match": "AWS_ACCESS_KEY_ID=AKIAIOSFODNN7EXAMPLE_SUPER_SECRET",
        "Commit": "a1b2c3d4e5f6789012345678901234567890abcd"
      },
      {
        "RuleID": "generic-api-key",
        "Description": "Generic API Key",
        "File": "src/client.go",
        "StartLine": 7,
        "EndLine": 7,
        "Secret": "sk_live_never_persist_this_token",
        "Match": "apiKey := \"sk_live_never_persist_this_token\"",
        "Commit": ""
      }
    ]"#;

    let findings = parse_gitleaks_report(json, Path::new("/ws/api")).unwrap();
    assert_eq!(findings.len(), 2);

    assert_eq!(findings[0].engine, "gitleaks");
    assert_eq!(findings[0].check, Check::Secret);
    assert_eq!(findings[0].severity, Severity::High);
    assert_eq!(findings[0].rule, "aws-access-token");
    assert_eq!(findings[0].path, "config/prod.env");
    assert_eq!(findings[0].line, Some(12));
    assert!(findings[0].description.contains("commit a1b2c3d4"));

    assert_eq!(findings[1].rule, "generic-api-key");
    assert!(findings[1].description.contains("workspace"));

    let serialized = serde_json::to_string(&findings).unwrap();
    assert!(!serialized.contains("AKIAIOSFODNN7EXAMPLE_SUPER_SECRET"));
    assert!(!serialized.contains("sk_live_never_persist_this_token"));
}

#[test]
fn parse_govulncheck_version_extracts_semver_or_falls_back() {
    let out = b"Go: go1.23.4\nScanner: govulncheck@v1.1.4\nDB: https://vuln.go.dev\n";
    assert_eq!(parse_govulncheck_version_output(out), "1.1.4");
    assert_eq!(parse_govulncheck_version_output(b""), "managed");
}

#[tokio::test]
async fn govulncheck_status_reads_managed_engine_json_when_binary_is_executable() {
    let dir = tempfile::tempdir().unwrap();
    assert!(govulncheck_status(dir.path()).await.is_none());

    let bin = govulncheck_managed_binary(dir.path());
    tokio::fs::create_dir_all(bin.parent().unwrap())
        .await
        .unwrap();
    tokio::fs::write(&bin, b"#!/bin/sh\nexit 0\n")
        .await
        .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700))
            .await
            .unwrap();
    }
    let expected = local_engine_version("1.1.4");
    write_json(&govulncheck_dir(dir.path()).join("engine.json"), &expected)
        .await
        .unwrap();

    let status = govulncheck_status(dir.path()).await.expect("status");
    assert_eq!(status.version, "1.1.4");
}

#[test]
fn gosec_and_gitleaks_engine_kinds_use_expected_macos_tarballs() {
    let tools = tempfile::tempdir().unwrap();
    let gosec = Engine::new(tools.path(), crate::engine::EngineKind::Gosec);
    let gitleaks = Engine::new(tools.path(), crate::engine::EngineKind::Gitleaks);
    assert!(gosec.dir().ends_with("security-gosec"));
    assert!(gitleaks.dir().ends_with("security-gitleaks"));
    assert_eq!(crate::engine::EngineKind::Gosec.name(), "gosec");
    assert_eq!(crate::engine::EngineKind::Gitleaks.name(), "gitleaks");
}

#[test]
fn discover_go_module_roots_includes_top_level_and_nested_monorepo_modules() {
    let dir = tempfile::tempdir().unwrap();
    let top = dir.path().join("top");
    let nested_only = dir.path().join("monorepo");
    std::fs::create_dir_all(&top).unwrap();
    std::fs::create_dir_all(nested_only.join("services/api")).unwrap();
    std::fs::write(top.join("go.mod"), "module example.com/top\n").unwrap();
    std::fs::write(
        nested_only.join("services/api/go.mod"),
        "module example.com/api\n",
    )
    .unwrap();

    let roots = vec![top.clone(), nested_only.clone()];
    // Both govulncheck and gosec discover top-level AND nested monorepo `**/go.mod` modules.
    let discovered = discover_go_module_roots(&roots, &ScanSettings::default());
    assert!(discovered.iter().any(|(r, m)| r == &top && m == &top));
    assert!(discovered
        .iter()
        .any(|(r, m)| r == &nested_only && m == &nested_only.join("services/api")));
}

#[test]
fn parse_osv_scanner_report_extracts_aliases_fixed_version_and_severity() {
    let json = br#"{
      "results": [
        {
          "source": { "path": "/repo/ui/package-lock.json", "type": "lockfile" },
          "packages": [
            {
              "package": { "name": "fflate", "version": "0.8.3", "ecosystem": "npm" },
              "vulnerabilities": [
                {
                  "id": "GHSA-9999-aaaa-bbbb",
                  "aliases": ["CVE-2025-1234"],
                  "summary": "Denial of service in fflate",
                  "details": "Crafted archive causes excessive memory allocation.",
                  "database_specific": {
                    "severity": "HIGH",
                    "cwe_ids": ["CWE-400"]
                  },
                  "affected": [
                    {
                      "package": { "name": "fflate", "ecosystem": "npm" },
                      "ranges": [
                        { "events": [{ "introduced": "0" }, { "fixed": "0.8.4" }] }
                      ]
                    }
                  ],
                  "references": [
                    { "url": "https://github.com/advisories/GHSA-9999-aaaa-bbbb" }
                  ]
                }
              ],
              "groups": [
                { "ids": ["GHSA-9999-aaaa-bbbb"], "max_severity": "7.5" }
              ]
            }
          ]
        }
      ]
    }"#;

    let findings = parse_osv_scanner_report(json, Path::new("/repo")).unwrap();
    assert_eq!(findings.len(), 1);
    let f = &findings[0];
    assert_eq!(f.engine, "osv-scanner");
    assert_eq!(f.check, Check::Vulnerability);
    assert_eq!(f.severity, Severity::High);
    assert_eq!(f.path, "ui/package-lock.json");
    assert_eq!(f.rule, "CVE-2025-1234");
    assert_eq!(f.cve_ids, vec!["CVE-2025-1234", "GHSA-9999-aaaa-bbbb"]);
    assert_eq!(f.cwe_ids, vec!["CWE-400"]);
    assert_eq!(f.package_name.as_deref(), Some("fflate"));
    assert_eq!(f.installed_version.as_deref(), Some("0.8.3"));
    assert_eq!(f.fixed_version.as_deref(), Some("0.8.4"));
    assert_eq!(f.references.len(), 1);
}

#[test]
fn parse_cargo_audit_report_extracts_vulns_and_unsound_unmaintained_yanked() {
    let json = br#"{
      "vulnerabilities": {
        "found": true,
        "count": 1,
        "list": [
          {
            "advisory": {
              "id": "RUSTSEC-2024-0336",
              "title": "rustls infinite loop on malformed message",
              "description": "Peer can trigger infinite loop during handshake.",
              "url": "https://rustsec.org/advisories/RUSTSEC-2024-0336",
              "aliases": ["CVE-2024-32650", "GHSA-6g7w-8wpp-frhj"],
              "cvss": "CVSS:3.1/AV:N/AC:L/PR:N/UI:N/S:U/C:N/I:N/A:H"
            },
            "versions": { "patched": [">=0.23.5", ">=0.22.4"] },
            "package": { "name": "rustls", "version": "0.22.3" }
          }
        ]
      },
      "warnings": {
        "unsound": [
          {
            "kind": "unsound",
            "package": { "name": "bad-crate", "version": "0.1.0" },
            "advisory": {
              "id": "RUSTSEC-2025-0001",
              "title": "Memory unsoundness in bad-crate",
              "description": "Use-after-free in safe API.",
              "aliases": []
            },
            "versions": { "patched": [">=0.2.0"] }
          }
        ],
        "unmaintained": [
          {
            "kind": "unmaintained",
            "package": { "name": "serde_yaml", "version": "0.9.34" },
            "advisory": {
              "id": "RUSTSEC-2024-0320",
              "title": "serde_yaml is deprecated",
              "description": "No longer maintained.",
              "aliases": []
            }
          }
        ],
        "yanked": [
          {
            "kind": "yanked",
            "package": { "name": "yanked-lib", "version": "1.0.1" },
            "advisory": null
          }
        ]
      }
    }"#;

    let findings = parse_cargo_audit_report(json, Path::new("/repo"), "Cargo.lock").unwrap();
    assert_eq!(findings.len(), 4);

    let vuln = findings
        .iter()
        .find(|f| f.rule == "RUSTSEC-2024-0336")
        .expect("rustls vuln");
    assert_eq!(vuln.engine, "cargo-audit");
    assert_eq!(vuln.severity, Severity::High);
    assert_eq!(
        vuln.cve_ids,
        vec!["CVE-2024-32650", "RUSTSEC-2024-0336", "GHSA-6g7w-8wpp-frhj"]
    );
    assert_eq!(vuln.fixed_version.as_deref(), Some(">=0.23.5, >=0.22.4"));

    let unsound = findings
        .iter()
        .find(|f| f.rule == "RUSTSEC-2025-0001")
        .expect("unsound warning");
    assert_eq!(unsound.severity, Severity::High);
    assert!(unsound.title.contains("[unsound]"));

    let unmaint = findings
        .iter()
        .find(|f| f.rule == "RUSTSEC-2024-0320")
        .expect("unmaintained warning");
    assert_eq!(unmaint.severity, Severity::Low);

    let yanked = findings
        .iter()
        .find(|f| f.package_name.as_deref() == Some("yanked-lib"))
        .expect("yanked warning");
    assert_eq!(yanked.severity, Severity::Medium);
    assert_eq!(yanked.rule, "cargo-audit-yanked");
}

#[test]
fn parse_grype_report_extracts_related_cves_fix_versions_and_locations() {
    let json = br#"{
      "matches": [
        {
          "vulnerability": {
            "id": "GHSA-6g7w-8wpp-frhj",
            "severity": "High",
            "description": "rustls handshake DoS",
            "dataSource": "https://github.com/advisories/GHSA-6g7w-8wpp-frhj",
            "urls": ["https://nvd.nist.gov/vuln/detail/CVE-2024-32650"],
            "fix": { "versions": ["0.23.5"], "state": "fixed" }
          },
          "relatedVulnerabilities": [
            {
              "id": "CVE-2024-32650",
              "severity": "High",
              "description": "NVD description",
              "urls": []
            }
          ],
          "artifact": {
            "name": "rustls",
            "version": "0.22.3",
            "locations": [{ "path": "/Cargo.lock" }]
          }
        }
      ]
    }"#;

    let findings = parse_grype_report(json, Path::new("/repo")).unwrap();
    assert_eq!(findings.len(), 1);
    let f = &findings[0];
    assert_eq!(f.engine, "grype");
    assert_eq!(f.check, Check::Vulnerability);
    assert_eq!(f.severity, Severity::High);
    assert_eq!(f.path, "Cargo.lock");
    assert_eq!(f.rule, "CVE-2024-32650");
    assert_eq!(f.cve_ids, vec!["CVE-2024-32650", "GHSA-6g7w-8wpp-frhj"]);
    assert_eq!(f.package_name.as_deref(), Some("rustls"));
    assert_eq!(f.installed_version.as_deref(), Some("0.22.3"));
    assert_eq!(f.fixed_version.as_deref(), Some("0.23.5"));
}

#[tokio::test]
async fn extra_scanner_cache_roundtrips_findings_and_govulncheck_and_invalidates_on_key_change() {
    let dir = tempfile::tempdir().unwrap();
    let tc = dir.path();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();

    let findings_path = extra_cache_path(tc, "gosec", &repo);
    assert!(read_cached_findings(&findings_path, "k1").await.is_none());
    let sample = vec![Finding {
        sarif_source: None,
        fingerprint: "fp1".into(),
        engine: "gosec".into(),
        check: Check::Sast,
        severity: Severity::High,
        root: repo.to_string_lossy().into_owned(),
        path: "main.go".into(),
        line: Some(10),
        end_line: None,
        rule: "G402".into(),
        title: "TLS InsecureSkipVerify".into(),
        description: "desc".into(),
        fix: "fix".into(),
        cve_ids: Vec::new(),
        cwe_ids: vec!["CWE-295".into()],
        package_name: None,
        installed_version: None,
        fixed_version: None,
        references: Vec::new(),
        original_severity: None,
        relevance: None,
        mitigation_reason: None,
        reachability: None,
        suppressions: Vec::new(),
    }];
    write_cached_findings(&findings_path, "k1".into(), &sample).await;
    let hit = read_cached_findings(&findings_path, "k1")
        .await
        .expect("cache hit");
    assert_eq!(hit.len(), 1);
    assert_eq!(hit[0].rule, "G402");
    assert!(read_cached_findings(&findings_path, "k2").await.is_none());

    let gov_path = extra_cache_path(tc, "govulncheck", &repo);
    let raw = br#"{"config":{"scan_mode":"source","scan_level":"symbol"}}"#;
    write_cached_govulncheck(&gov_path, "gk1".into(), raw).await;
    let rep = read_cached_govulncheck(&gov_path, "gk1")
        .await
        .expect("govulncheck cache hit");
    assert!(rep.complete);
    assert!(read_cached_govulncheck(&gov_path, "gk2").await.is_none());

    // Fallback cache roundtrips both non-empty and empty match lists (without setting `complete`).
    let fb_path = extra_cache_path(tc, "govulncheck-fb", &repo);
    write_cached_govulncheck_fallback(&fb_path, "fb1".into(), &[]).await;
    let fb_empty = read_cached_govulncheck(&fb_path, "fb1")
        .await
        .expect("empty fallback cache hit");
    assert!(!fb_empty.complete);
    assert!(read_cached_govulncheck(&fb_path, "fb2").await.is_none());
}

#[test]
fn discover_go_module_roots_skips_nested_fixtures_and_detects_requires() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("e2e/fixtures/go-orders")).unwrap();
    std::fs::write(
        root.join("e2e/fixtures/go-orders/go.mod"),
        "module example.com/orders\n\nrequire github.com/foo/bar v1.0.0\n",
    )
    .unwrap();
    let discovered = discover_go_module_roots(&[root.to_path_buf()], &ScanSettings::default());
    assert!(
        discovered.is_empty(),
        "nested fixtures go.mod must be skipped: {discovered:?}"
    );

    let stdlib_only = root.join("stdlib_mod");
    std::fs::create_dir_all(&stdlib_only).unwrap();
    std::fs::write(
        stdlib_only.join("go.mod"),
        "module example.com/std\n\ngo 1.24\n",
    )
    .unwrap();
    assert!(!go_mod_has_requires(&stdlib_only));
    assert!(go_mod_has_requires(&root.join("e2e/fixtures/go-orders")));
}
