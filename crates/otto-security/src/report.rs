use std::path::{Component, Path};

use otto_core::{Error, Result};
use reqwest::Url;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::{Check, Finding, FindingRelevance, Severity};

pub(crate) const MAX_FINDINGS: usize = 10_000;
pub(crate) const MAX_REFERENCES: usize = 5;
const MAX_RAW_PARSE_FINDINGS: usize = 50_000;

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Report {
    #[serde(default)]
    results: Vec<Target>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Target {
    target: String,
    #[serde(default)]
    vulnerabilities: Vec<Issue>,
    #[serde(default)]
    misconfigurations: Vec<Issue>,
    #[serde(default)]
    secrets: Vec<Issue>,
    #[serde(default)]
    licenses: Vec<Issue>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
struct Issue {
    #[serde(rename = "VulnerabilityID", alias = "ID", alias = "RuleID")]
    rule: String,
    severity: String,
    title: String,
    description: String,
    pkg_name: String,
    installed_version: String,
    fixed_version: String,
    start_line: u64,
    end_line: u64,
    cause_metadata: Location,
    resolution: String,
    name: String,
    file_path: String,
    #[serde(rename = "CweIDs")]
    cwe_ids: Vec<String>,
    #[serde(rename = "PrimaryURL")]
    primary_url: String,
    references: Vec<String>,
    /// The advisory's other ids (GHSA, GO-, RUSTSEC-, …) when `VulnerabilityID` is a CVE.
    #[serde(rename = "VendorIDs")]
    vendor_ids: Vec<String>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
struct Location {
    start_line: u64,
    end_line: u64,
}

pub(crate) fn parse_report(data: &[u8], root: &Path) -> Result<Vec<Finding>> {
    let report: Report = serde_json::from_slice(data)
        .map_err(|_| Error::internal_public("Trivy returned an unreadable report."))?;
    let mut findings = Vec::new();
    for target in report.results {
        for (check, issues) in [
            (Check::Vulnerability, target.vulnerabilities),
            (Check::Misconfiguration, target.misconfigurations),
            (Check::Secret, target.secrets),
            (Check::License, target.licenses),
        ] {
            for issue in issues {
                let source = if issue.file_path.is_empty() {
                    &target.target
                } else {
                    &issue.file_path
                };
                if let Some(path) = relative_path(source, root) {
                    findings.push(normalize(root, &path, check, issue));
                    if findings.len() >= MAX_RAW_PARSE_FINDINGS {
                        sort_and_truncate_findings(&mut findings, MAX_FINDINGS + 1);
                    }
                }
            }
        }
    }
    Ok(findings)
}

pub(crate) fn relative_path(raw: &str, root: &Path) -> Option<String> {
    let path = Path::new(raw);
    let path = if path.is_absolute() {
        path.strip_prefix(root).ok()?
    } else {
        path
    };
    let mut segments = Vec::new();
    for part in path.components() {
        match part {
            Component::Normal(name) => segments.push(name.to_str()?),
            Component::CurDir => {}
            _ => return None,
        }
    }
    (!segments.is_empty()).then(|| segments.join("/"))
}

fn normalize(root: &Path, path: &str, check: Check, issue: Issue) -> Finding {
    let severity = match issue.severity.as_str() {
        "CRITICAL" => Severity::Critical,
        "HIGH" => Severity::High,
        "MEDIUM" => Severity::Medium,
        "LOW" => Severity::Low,
        _ => Severity::Unknown,
    };
    let line = Some(issue.start_line.max(issue.cause_metadata.start_line)).filter(|n| *n > 0);
    let end_line = Some(if issue.end_line > 0 {
        issue.end_line
    } else {
        issue.cause_metadata.end_line
    })
    .filter(|n| *n > 0);
    let rule = text(
        if check == Check::License {
            &issue.name
        } else {
            &issue.rule
        },
        180,
    );
    let root = root.to_string_lossy().into_owned();
    let identity = format!(
        "{root}\0{path}\0{check:?}\0{rule}\0{}\0{line:?}",
        issue.pkg_name
    );
    let fingerprint = hex::encode(Sha256::digest(identity.as_bytes()));
    let (title, description, fix) = match check {
        Check::Secret => (
            "Potential secret".into(),
            "Trivy matched a credential pattern. The matched text is masked.".into(),
            "Remove the credential from the file, rotate it if real, and use a secret store."
                .into(),
        ),
        Check::Vulnerability => (
            text(&issue.title, 240),
            text(
                &format!(
                    "{} {}. {}",
                    issue.pkg_name, issue.installed_version, issue.description
                ),
                900,
            ),
            if issue.fixed_version.is_empty() {
                "Check for a patched version, a mitigation, or a replacement dependency.".into()
            } else {
                format!(
                    "Update {} to {}.",
                    text(&issue.pkg_name, 160),
                    text(&issue.fixed_version, 160)
                )
            },
        ),
        Check::Misconfiguration => (
            text(&issue.title, 240),
            text(&issue.description, 900),
            text(&issue.resolution, 600),
        ),
        Check::Sast | Check::Dast | Check::Edge => {
            unreachable!("Trivy reports its own scan findings")
        }
        Check::License => (
            format!("{} license", text(&issue.name, 160)),
            format!(
                "Trivy detected this license for {}.",
                text(&issue.pkg_name, 160)
            ),
            "Check the license requirements against your project's distribution policy.".into(),
        ),
    };

    // Never persist secret payload text in metadata fields.
    let (cve_ids, cwe_ids, package_name, installed_version, fixed_version, references) =
        if check == Check::Secret {
            let cwe_refs: Vec<&str> = issue.cwe_ids.iter().map(String::as_str).collect();
            (
                Vec::new(),
                extract_cwe_ids(&cwe_refs),
                None,
                None,
                None,
                Vec::new(),
            )
        } else {
            let cve_ids = if check == Check::Vulnerability {
                // Vulnerability advisories routinely mention *earlier, already-fixed* CVEs in
                // prose ("incomplete fix for CVE-XXXX-YYYY"). Populate advisory IDs strictly from
                // Trivy's structured VulnerabilityID + VendorIDs fields so historical references in
                // descriptions never create false-positive advisory matches.
                let mut ids = extract_cve_ids(&[&rule]);
                let rule_id = std::iter::once(rule.as_str());
                merge_advisory_ids(
                    &mut ids,
                    rule_id.chain(issue.vendor_ids.iter().map(String::as_str)),
                );
                ids
            } else {
                extract_cve_ids(&[&rule, &issue.title, &issue.description])
            };
            let cwe_refs: Vec<&str> = issue.cwe_ids.iter().map(String::as_str).collect();
            let cwe_ids = extract_cwe_ids(&cwe_refs);
            let package_name = trimmed_non_empty(&issue.pkg_name, 180);
            let installed_version = trimmed_non_empty(&issue.installed_version, 120);
            let fixed_version = trimmed_non_empty(&issue.fixed_version, 120);
            let references = sanitize_references(
                std::iter::once(issue.primary_url).chain(issue.references),
                MAX_REFERENCES,
            );
            (
                cve_ids,
                cwe_ids,
                package_name,
                installed_version,
                fixed_version,
                references,
            )
        };

    let unresolved = check == Check::Vulnerability
        && installed_version
            .as_deref()
            .is_some_and(is_unresolved_version);
    Finding {
        fingerprint,
        engine: "trivy".into(),
        check,
        severity,
        root,
        path: path.into(),
        line,
        end_line,
        sarif_source: None,
        title: if title.is_empty() {
            rule.clone()
        } else {
            title
        },
        rule,
        description,
        fix,
        cve_ids,
        cwe_ids,
        package_name,
        installed_version,
        fixed_version,
        references,
        original_severity: None,
        relevance: unresolved.then_some(FindingRelevance::LowConfidence),
        mitigation_reason: unresolved.then(|| UNRESOLVED_VERSION_REASON.into()),
        reachability: (check == Check::Vulnerability).then_some(crate::Reachability {
            state: crate::ReachState::DependencyOnly,
            steps: Vec::new(),
            truncated: false,
        }),
        suppressions: Vec::new(),
    }
}

const UNRESOLVED_VERSION_REASON: &str =
    "The manifest has a template or placeholder instead of a version, so the installed version is unknown.";

/// A manifest template (`@project.version@`, `${avro.version}`, `\\1.2.3`) that a scanner
/// compared as if it were a version number.
fn is_unresolved_version(version: &str) -> bool {
    version.starts_with(['\\', '@']) || version.contains("${") || version.contains("{{")
}

pub(crate) fn text(raw: &str, max: usize) -> String {
    raw.chars()
        .filter(|c| !c.is_control() || *c == '\n')
        .take(max)
        .collect()
}

pub(crate) fn trimmed_non_empty(raw: &str, max: usize) -> Option<String> {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(max)
        .collect();
    let trimmed = cleaned.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// Upper bound on the advisory ids kept on one dependency finding.
const MAX_ADVISORY_IDS: usize = 16;

/// Adds every id an advisory is known by. One vulnerability usually has a CVE, a
/// GHSA and an ecosystem id (GO-, RUSTSEC-, PYSEC-, …); Trivy reports one as
/// `VulnerabilityID` and the rest as `VendorIDs`. Keeping all of them lets a user,
/// an SBOM, a ticket or another scanner find the finding by whichever id it uses.
/// Existing ids (the CVEs) stay first: the UI labels a finding with the first id.
pub(crate) fn merge_advisory_ids<'a>(
    ids: &mut Vec<String>,
    extra: impl IntoIterator<Item = &'a str>,
) {
    for raw in extra {
        if ids.len() >= MAX_ADVISORY_IDS {
            break;
        }
        let Some(id) = advisory_id(raw) else {
            continue;
        };
        if !ids.iter().any(|known| known.eq_ignore_ascii_case(&id)) {
            ids.push(id);
        }
    }
}

/// An advisory id shaped `PREFIX-REST` (`CVE-2024-1`, `GHSA-xxxx-xxxx-xxxx`,
/// `GO-2024-2592`, `RUSTSEC-2021-0001`, `NSWG-ECO-1`), with the prefix uppercased.
/// Free text, URLs and anything longer than an id are rejected.
fn advisory_id(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let (prefix, rest) = raw.split_once('-')?;
    let valid = (2..=16).contains(&prefix.len())
        && prefix.bytes().all(|b| b.is_ascii_alphabetic())
        && (1..=64).contains(&rest.len())
        && rest.bytes().any(|b| b.is_ascii_alphanumeric())
        && rest
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'));
    valid.then(|| format!("{}-{rest}", prefix.to_ascii_uppercase()))
}

/// Extracts deduplicated uppercase `CVE-YYYY-NNNN...` identifiers from text slices.
pub(crate) fn extract_cve_ids(texts: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for &input in texts {
        let bytes = input.as_bytes();
        let mut i = 0;
        while i + 13 <= bytes.len() {
            let prefix_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
            if prefix_ok
                && bytes[i].eq_ignore_ascii_case(&b'c')
                && bytes[i + 1].eq_ignore_ascii_case(&b'v')
                && bytes[i + 2].eq_ignore_ascii_case(&b'e')
                && bytes[i + 3] == b'-'
                && bytes[i + 4..i + 8].iter().all(|b| b.is_ascii_digit())
                && bytes[i + 8] == b'-'
            {
                let mut end = i + 9;
                while end < bytes.len() && bytes[end].is_ascii_digit() {
                    end += 1;
                }
                let seq_len = end - (i + 9);
                let suffix_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
                if seq_len >= 4 && suffix_ok {
                    let id = input[i..end].to_ascii_uppercase();
                    if !out.contains(&id) {
                        out.push(id);
                    }
                    i = end;
                    continue;
                }
            }
            i += 1;
        }
    }
    out
}

/// Extracts deduplicated uppercase `CWE-NNN` identifiers from text slices.
pub(crate) fn extract_cwe_ids(texts: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for &input in texts {
        let bytes = input.as_bytes();
        let mut i = 0;
        while i + 5 <= bytes.len() {
            let prefix_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
            if prefix_ok
                && bytes[i].eq_ignore_ascii_case(&b'c')
                && bytes[i + 1].eq_ignore_ascii_case(&b'w')
                && bytes[i + 2].eq_ignore_ascii_case(&b'e')
                && bytes[i + 3] == b'-'
                && bytes[i + 4].is_ascii_digit()
            {
                let mut end = i + 4;
                while end < bytes.len() && bytes[end].is_ascii_digit() {
                    end += 1;
                }
                let suffix_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
                if suffix_ok {
                    let id = input[i..end].to_ascii_uppercase();
                    if !out.contains(&id) {
                        out.push(id);
                    }
                    i = end;
                    continue;
                }
            }
            i += 1;
        }
    }
    out
}

/// Keeps only valid `http://`/`https://` URLs (without embedded credentials or
/// control chars), deduplicated and capped at `cap`.
pub(crate) fn sanitize_references<I, S>(urls: I, cap: usize) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut out = Vec::new();
    for raw in urls {
        if out.len() >= cap {
            break;
        }
        let candidate = raw.as_ref().trim();
        if candidate.is_empty() || candidate.len() > 512 || candidate.chars().any(char::is_control)
        {
            continue;
        }
        let Ok(parsed) = Url::parse(candidate) else {
            continue;
        };
        if !matches!(parsed.scheme(), "http" | "https") {
            continue;
        }
        if !parsed.username().is_empty() || parsed.password().is_some() {
            continue;
        }
        let normalized = parsed.to_string();
        if !out.contains(&normalized) {
            out.push(normalized);
        }
    }
    out
}

fn relevance_rank(relevance: Option<FindingRelevance>) -> u8 {
    match relevance {
        None | Some(FindingRelevance::Applicable) => 0,
        Some(FindingRelevance::LowConfidence) => 1,
        Some(FindingRelevance::Unreachable) => 2,
        Some(FindingRelevance::RuntimeMitigated) => 3,
    }
}

/// Deterministically sorts findings: non-mitigated before mitigated, highest
/// severity first, then fingerprint; deduplicates by fingerprint.
pub(crate) fn sort_findings(findings: &mut Vec<Finding>) {
    findings.sort_unstable_by(|a, b| {
        relevance_rank(a.relevance)
            .cmp(&relevance_rank(b.relevance))
            .then_with(|| a.severity.cmp(&b.severity))
            .then_with(|| a.fingerprint.cmp(&b.fingerprint))
    });
    findings.dedup_by(|a, b| a.fingerprint == b.fingerprint);
}

/// Sorts, deduplicates, and truncates findings to `max`, keeping highest-severity
/// non-mitigated findings first. Returns `true` if any findings were dropped.
pub(crate) fn sort_and_truncate_findings(findings: &mut Vec<Finding>, max: usize) -> bool {
    sort_findings(findings);
    if findings.len() > max {
        findings.truncate(max);
        true
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Check, Severity};

    #[test]
    fn normalizes_findings_and_drops_all_secret_payload_fields() {
        let data = br#"{"Results":[
          {"Target":"Cargo.lock","Vulnerabilities":[{"VulnerabilityID":"CVE-2025-10000",
            "PkgName":"library","InstalledVersion":"1.0.0","FixedVersion":"1.0.1",
            "Severity":"HIGH","Title":"Library issue (CVE-2025-10000)","Description":"A dependency needs an update.",
            "CweIDs":["CWE-338","cwe-79: XSS"],"PrimaryURL":"https://avd.aquasec.com/nvd/cve-2025-10000",
            "References":["https://example.org/advisory","javascript:alert(1)","file:///etc/passwd",
                          "https://example.org/2","https://example.org/3","https://example.org/4",
                          "https://example.org/5","https://example.org/6"]}]},
          {"Target":"infra/Dockerfile","Misconfigurations":[{"ID":"DS001","Severity":"MEDIUM",
            "Title":"Run as non-root","Description":"Avoid running as root.",
            "Resolution":"Add a USER instruction.","CauseMetadata":{"StartLine":4,"EndLine":9}}]},
          {"Target":"src/config.js","Secrets":[{"RuleID":"sample-rule","Severity":"CRITICAL",
            "StartLine":5,"EndLine":6,"Title":"RAW_SAMPLE","Match":"RAW_SAMPLE",
            "PrimaryURL":"https://evil.example/RAW_SAMPLE",
            "Code":{"Lines":[{"Content":"RAW_SAMPLE"}]}}]}
        ]}"#;
        let findings = parse_report(data, Path::new("/work/project")).unwrap();
        assert_eq!(findings.len(), 3);
        let vuln = &findings[0];
        assert_eq!(vuln.check, Check::Vulnerability);
        assert_eq!(vuln.severity, Severity::High);
        assert!(vuln.fix.contains("1.0.1"));
        assert_eq!(vuln.cve_ids, vec!["CVE-2025-10000"]);
        assert_eq!(vuln.cwe_ids, vec!["CWE-338", "CWE-79"]);
        assert_eq!(vuln.package_name.as_deref(), Some("library"));
        assert_eq!(vuln.installed_version.as_deref(), Some("1.0.0"));
        assert_eq!(vuln.fixed_version.as_deref(), Some("1.0.1"));
        assert_eq!(vuln.references.len(), 5);
        assert_eq!(
            vuln.references[0],
            "https://avd.aquasec.com/nvd/cve-2025-10000"
        );
        assert!(vuln.references.iter().all(|u| u.starts_with("https://")));
        assert_eq!(findings[1].line, Some(4));
        assert_eq!(findings[1].end_line, Some(9));
        assert_eq!(findings[2].check, Check::Secret);
        assert_eq!(findings[2].line, Some(5));
        assert_eq!(findings[2].end_line, Some(6));
        assert!(findings[2].references.is_empty());
        assert!(!serde_json::to_string(&findings)
            .unwrap()
            .contains("RAW_SAMPLE"));
    }

    #[test]
    fn a_dependency_without_a_real_version_is_low_confidence() {
        let relevance = |version: &str| {
            let data = serde_json::json!({"Results":[{"Target":"pom.xml","Vulnerabilities":[
                {"VulnerabilityID":"CVE-2024-47561","PkgName":"org.apache.avro:avro",
                 "InstalledVersion":version,"Severity":"CRITICAL"}]}]});
            let raw = serde_json::to_vec(&data).unwrap();
            let found = parse_report(&raw, Path::new("/repo")).unwrap();
            assert_eq!(found.len(), 1, "{version}");
            (found[0].relevance, found[0].mitigation_reason.is_some())
        };
        for template in [
            "\\",
            "\\1.2.3",
            "@project.version@",
            "${avro.version}",
            "${revision}-SNAPSHOT",
        ] {
            assert_eq!(
                relevance(template),
                (Some(FindingRelevance::LowConfidence), true),
                "{template}"
            );
        }
        for real in [
            "1.2.3",
            "v0.47.0",
            "9.4.56.v20240826",
            "2.0.0-beta.1",
            "1:2.3-4",
            "31.1-jre",
            "",
        ] {
            assert_ne!(
                relevance(real).0,
                Some(FindingRelevance::LowConfidence),
                "{real}"
            );
        }
    }

    #[test]
    fn dependency_findings_keep_every_advisory_alias() {
        let data = br#"{"Results":[{"Target":"Cargo.lock","Vulnerabilities":[
          {"VulnerabilityID":"CVE-2026-44471","VendorIDs":["GHSA-f89h-2fjh-2r9q","RUSTSEC-2026-0001","cve-2026-44471"],
           "PkgName":"gix-fs","InstalledVersion":"0.11.0"},
          {"VulnerabilityID":"GHSA-hwjf-4667-gqwx","VendorIDs":["GO-2024-2592","not an id","https://x.example/GO-1"],
           "PkgName":"example.com/mod","InstalledVersion":"1.0.0"},
          {"VulnerabilityID":"RUSTSEC-2021-0001","PkgName":"crate","InstalledVersion":"0.1.0"}]},
          {"Target":"infra/Dockerfile","Misconfigurations":[{"ID":"DS-0001","Title":"Root user"}]}
        ]}"#;
        let findings = parse_report(data, Path::new("/work/project")).unwrap();
        // CVE first (the UI's label), then the vendor ids; duplicates fold case-insensitively.
        assert_eq!(
            findings[0].cve_ids,
            vec!["CVE-2026-44471", "GHSA-f89h-2fjh-2r9q", "RUSTSEC-2026-0001"]
        );
        // A GHSA-keyed finding keeps its own id and its Go alias; free text and URLs are dropped.
        assert_eq!(
            findings[1].cve_ids,
            vec!["GHSA-hwjf-4667-gqwx", "GO-2024-2592"]
        );
        assert_eq!(findings[2].cve_ids, vec!["RUSTSEC-2021-0001"]);
        // Only dependency findings carry advisory ids; a misconfiguration rule is not one.
        assert_eq!(findings[3].check, Check::Misconfiguration);
        assert!(findings[3].cve_ids.is_empty());
    }

    #[test]
    fn vulnerability_findings_ignore_historical_cves_mentioned_in_prose_description() {
        let data = br#"{"Results":[{"Target":"pom.xml","Vulnerabilities":[
          {"VulnerabilityID":"CVE-2026-41409","VendorIDs":["GHSA-xxxx-yyyy-zzzz"],
           "PkgName":"mina-core","InstalledVersion":"2.2.4","FixedVersion":"2.2.5",
           "Title":"Incomplete fix for CVE-2024-52046",
           "Description":"The fix for CVE-2024-52046 in Apache MINA was incomplete.",
           "Severity":"HIGH"}
        ]}]}"#;
        let findings = parse_report(data, Path::new("/repo")).unwrap();
        assert_eq!(findings.len(), 1);
        assert_eq!(
            findings[0].cve_ids,
            vec!["CVE-2026-41409", "GHSA-xxxx-yyyy-zzzz"]
        );
    }

    #[test]
    fn advisory_ids_are_bounded_and_id_shaped() {
        let mut ids = vec!["CVE-2024-0001".to_string()];
        let many: Vec<String> = (0..40).map(|n| format!("GHSA-{n:04}-aaaa-bbbb")).collect();
        merge_advisory_ids(&mut ids, many.iter().map(String::as_str));
        assert_eq!(ids.len(), MAX_ADVISORY_IDS);
        assert_eq!(ids[0], "CVE-2024-0001");
        let lower = advisory_id(" go-2022-0517 ");
        assert_eq!(lower.as_deref(), Some("GO-2022-0517"));
        for bad in [
            "", "CVE", "-1", "C-1", "CVE-", "CVE 20", "a/b-1", "GHSA-x y",
        ] {
            assert_eq!(advisory_id(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn keeps_paths_relative_to_the_project() {
        let data = br#"{"Results":[
          {"Target":"/work/project/src/conf","Secrets":[{"RuleID":"ok"}]},
          {"Target":"/work/other/src/conf","Secrets":[{"RuleID":"outside"}]},
          {"Target":"../private.txt","Secrets":[{"RuleID":"escape"}]}
        ]}"#;
        let findings = parse_report(data, Path::new("/work/project")).unwrap();
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].path, "src/conf");
    }

    #[test]
    fn graceful_truncation_keeps_highest_severity_non_mitigated_findings() {
        let make = |fp: &str, severity: Severity, relevance: Option<FindingRelevance>| Finding {
            fingerprint: fp.into(),
            engine: "trivy".into(),
            check: Check::Vulnerability,
            severity,
            root: "/repo".into(),
            path: "go.mod".into(),
            line: None,
            end_line: None,
            sarif_source: None,
            rule: fp.into(),
            title: fp.into(),
            description: String::new(),
            fix: String::new(),
            cve_ids: Vec::new(),
            cwe_ids: Vec::new(),
            package_name: None,
            installed_version: None,
            fixed_version: None,
            references: Vec::new(),
            original_severity: None,
            relevance,
            mitigation_reason: None,
            reachability: None,
            suppressions: Vec::new(),
        };
        let mut findings = vec![
            make(
                "mitigated-low",
                Severity::Low,
                Some(FindingRelevance::RuntimeMitigated),
            ),
            make(
                "applicable-low",
                Severity::Low,
                Some(FindingRelevance::Applicable),
            ),
            make(
                "applicable-crit",
                Severity::Critical,
                Some(FindingRelevance::Applicable),
            ),
            make(
                "applicable-high",
                Severity::High,
                Some(FindingRelevance::Applicable),
            ),
        ];
        let truncated = sort_and_truncate_findings(&mut findings, 2);
        assert!(truncated);
        assert_eq!(findings.len(), 2);
        assert_eq!(findings[0].fingerprint, "applicable-crit");
        assert_eq!(findings[1].fingerprint, "applicable-high");
    }
}
