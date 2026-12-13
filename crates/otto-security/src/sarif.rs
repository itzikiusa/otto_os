use std::collections::HashMap;
use std::path::{Path, PathBuf};

use otto_core::redact::redact_text;
use otto_core::{Error, Result};
use otto_state::DbPool;
use percent_encoding::{percent_decode_str, utf8_percent_encode, NON_ALPHANUMERIC};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::report::{
    extract_cve_ids, extract_cwe_ids, relative_path, sanitize_references, text, MAX_FINDINGS,
    MAX_REFERENCES,
};
use crate::store::{db_error, encode, now};
use crate::{Check, Finding, ScanDetail, Severity};

fn artifact_location(path: &str, base: &str) -> Value {
    let uri = path
        .split('/')
        .map(|part| utf8_percent_encode(part, NON_ALPHANUMERIC).to_string())
        .collect::<Vec<_>>()
        .join("/");
    json!({"uri": uri, "uriBaseId": base})
}

pub fn export(scan: &ScanDetail, roots: &[PathBuf]) -> Value {
    let root_index: HashMap<&Path, usize> = roots
        .iter()
        .enumerate()
        .map(|(idx, root)| (root.as_path(), idx))
        .collect();
    let uri_base_ids: Vec<String> = (0..roots.len()).map(|i| format!("ROOT_{i}")).collect();
    let mut results = Vec::with_capacity(scan.findings.len());
    for finding in &scan.findings {
        let Some(&root) = root_index.get(Path::new(&finding.root)) else {
            continue;
        };
        let artifact = if matches!(finding.check, Check::Dast | Check::Edge) {
            json!({"uri": finding.path})
        } else {
            artifact_location(&finding.path, &uri_base_ids[root])
        };
        let mut physical = json!({"artifactLocation": artifact});
        if let Some(line) = finding.line {
            let mut region = json!({"startLine": line});
            if let Some(end_line) = finding.end_line {
                region["endLine"] = json!(end_line);
            }
            physical["region"] = region;
        }
        let level = match finding.severity {
            Severity::Critical | Severity::High => "error",
            Severity::Medium => "warning",
            Severity::Low | Severity::Unknown => "note",
        };
        let mut props =
            json!({"check": finding.check, "engine": finding.engine, "fix": finding.fix});
        if let Some(original) = finding.original_severity {
            props["original_severity"] = json!(original);
        }
        if let Some(reach) = &finding.reachability {
            props["reachability"] = json!(reach);
        }
        if !finding.cve_ids.is_empty() {
            props["cve_ids"] = json!(finding.cve_ids);
        }
        if !finding.cwe_ids.is_empty() {
            props["cwe_ids"] = json!(finding.cwe_ids);
        }
        let mut item = json!({
            "ruleId": finding.rule, "level": level,
            "message": {"text": finding.description},
            "locations": [{"physicalLocation": physical}],
            "partialFingerprints": {"otto/v1": finding.fingerprint},
            "properties": props,
        });
        // Never present a clipped trace as a complete SARIF path.
        if let Some(reach) = finding
            .reachability
            .as_ref()
            .filter(|r| r.state == crate::ReachState::FlowReported && !r.truncated)
        {
            let locations = reach.steps.iter().map(|step| {
                let artifact = artifact_location(step.path.as_deref()?, &uri_base_ids[root]);
                let line = step.line?;
                Some(json!({"location":{"physicalLocation":{"artifactLocation":artifact,"region":{"startLine":line}}}}))
            }).collect::<Option<Vec<_>>>();
            if let Some(sites) = locations.filter(|v| v.len() >= 2) {
                item["codeFlows"] = json!([{"threadFlows":[{"locations":sites}]}]);
            }
        }
        if let Some(reason) = scan.annotations.suppressions.get(&finding.fingerprint) {
            item["suppressions"] = json!([{"kind": "external", "justification": reason}]);
        }
        results.push(item);
    }
    json!({
        "version": "2.1.0",
        "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
        "runs": [{"tool": {"driver": {"name": "Otto"}}, "results": results}],
    })
}

pub async fn import(
    pool: &DbPool,
    project: &str,
    roots: &[PathBuf],
    payload: Value,
) -> Result<String> {
    let findings = parse(&payload, roots)?;
    let id = otto_core::new_id();
    let timestamp = now();
    let scanned_roots: Vec<String> = roots
        .iter()
        .map(|r| r.to_string_lossy().into_owned())
        .collect();
    sqlx::query(
        "INSERT INTO ide_security_scans (id, project_id, status, created_at, finished_at, findings, count, scanned_roots)
         VALUES (?, ?, 'completed', ?, ?, ?, ?, ?)",
    ).bind(&id).bind(project).bind(&timestamp).bind(&timestamp).bind(encode(&findings)?)
        .bind(findings.len() as u32).bind(encode(&scanned_roots)?).execute(pool).await.map_err(db_error)?;
    Ok(id)
}

fn parse(data: &Value, roots: &[PathBuf]) -> Result<Vec<Finding>> {
    if data["version"].as_str() != Some("2.1.0") {
        return Err(Error::Invalid("Import a SARIF 2.1.0 report.".into()));
    }
    let runs = data["runs"]
        .as_array()
        .ok_or_else(|| Error::Invalid("The SARIF report has no runs.".into()))?;
    let estimated: usize = runs
        .iter()
        .filter_map(|run| run["results"].as_array().map(Vec::len))
        .sum();
    let mut findings = Vec::with_capacity(estimated.min(MAX_FINDINGS));
    for item in runs
        .iter()
        .filter_map(|run| run["results"].as_array())
        .flatten()
    {
        if findings.len() >= MAX_FINDINGS {
            return Err(Error::PayloadTooLarge(
                "The SARIF report exceeds 10,000 findings.".into(),
            ));
        }
        if let Some(finding) = import_finding(item, roots) {
            findings.push(finding);
        }
    }
    findings.sort_unstable_by(|a, b| {
        a.severity
            .cmp(&b.severity)
            .then_with(|| a.fingerprint.cmp(&b.fingerprint))
    });
    findings.dedup_by(|a, b| a.fingerprint == b.fingerprint);
    Ok(findings)
}

fn import_finding(item: &Value, roots: &[PathBuf]) -> Option<Finding> {
    let physical = &item["locations"][0]["physicalLocation"];
    let artifact = &physical["artifactLocation"];
    let base = artifact["uriBaseId"]
        .as_str()
        .and_then(|value| value.strip_prefix("ROOT_"))
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(0);
    let root = roots.get(base)?;
    let read_check = serde_json::from_value::<Check>(item["properties"]["check"].clone()).ok();
    let raw_uri = artifact["uri"].as_str()?;
    let path = if read_check == Some(Check::Dast) {
        crate::passive::parse_url(raw_uri).ok()?.0.to_string()
    } else if read_check == Some(Check::Edge) {
        if raw_uri.is_empty() || raw_uri.len() > 512 || raw_uri.chars().any(char::is_control) {
            return None;
        }
        raw_uri.to_owned()
    } else {
        let uri = percent_decode_str(raw_uri).decode_utf8().ok()?;
        if Path::new(uri.as_ref()).is_absolute()
            || uri.contains([':', '\\'])
            || uri.chars().any(char::is_control)
        {
            return None;
        }
        relative_path(&uri, root)?
    };
    let root = root.to_string_lossy().into_owned();
    let rule = text(item["ruleId"].as_str().unwrap_or("sarif"), 180);
    let rule_id = rule.to_ascii_lowercase().replace('_', "-");
    let secret = read_check == Some(Check::Secret)
        || [
            "secret",
            "credential",
            "token",
            "password",
            "access-key",
            "api-key",
            "private-key",
        ]
        .iter()
        .any(|word| rule_id.contains(word))
        || rule_id
            .split(|ch: char| !ch.is_ascii_alphanumeric())
            .any(|part| part == "pat");
    let check = if secret {
        Check::Secret
    } else {
        read_check.unwrap_or(Check::Sast)
    };
    let line = physical["region"]["startLine"]
        .as_u64()
        .filter(|line| *line > 0);
    let end_line = physical["region"]["endLine"]
        .as_u64()
        .filter(|line| *line > 0);
    let identity = format!("sarif\\0{root}\\0{path}\\0{rule}\\0{line:?}");
    let severity = match item["level"].as_str() {
        Some("error") => Severity::High,
        Some("warning") => Severity::Medium,
        Some("note") => Severity::Low,
        _ => Severity::Unknown,
    };
    let (description, fix) = if secret {
        (
            "Potential secret. The matched text is masked.".into(),
            "Remove the credential, rotate it if real, and use a secret store.".into(),
        )
    } else {
        (
            text(
                &redact_text(
                    item["message"]["text"]
                        .as_str()
                        .unwrap_or("Review the reported location."),
                )
                .value,
                900,
            ),
            text(
                &redact_text(
                    item["properties"]["fix"]
                        .as_str()
                        .unwrap_or("Review the rule guidance."),
                )
                .value,
                600,
            ),
        )
    };
    let mut id_sources: Vec<&str> = vec![rule.as_str()];
    if !secret {
        id_sources.push(description.as_str());
    }
    let props = &item["properties"];
    for key in ["tags", "cwe", "cve", "cwe_ids", "cve_ids"] {
        match &props[key] {
            Value::String(s) => id_sources.push(s.as_str()),
            Value::Array(items) => {
                for entry in items {
                    if let Some(s) = entry.as_str() {
                        id_sources.push(s);
                    }
                }
            }
            _ => {}
        }
    }
    let cve_ids = extract_cve_ids(&id_sources);
    let cwe_ids = extract_cwe_ids(&id_sources);
    let references = if secret {
        Vec::new()
    } else {
        let mut raw_refs = Vec::new();
        for key in ["references", "helpUri"] {
            match &props[key] {
                Value::String(s) => raw_refs.push(s.as_str()),
                Value::Array(items) => {
                    for entry in items {
                        if let Some(s) = entry.as_str() {
                            raw_refs.push(s);
                        }
                    }
                }
                _ => {}
            }
        }
        sanitize_references(raw_refs, MAX_REFERENCES)
    };
    let reachability = if matches!(check, Check::Sast | Check::Vulnerability) {
        crate::reachability::sarif(item, Path::new(&root), base)
    } else {
        None
    };
    Some(Finding {
        fingerprint: hex::encode(Sha256::digest(identity.as_bytes())),
        engine: "sarif".into(),
        check,
        severity,
        root,
        path,
        line,
        end_line,
        title: rule.clone(),
        rule,
        description,
        fix,
        cve_ids,
        cwe_ids,
        package_name: None,
        installed_version: None,
        fixed_version: None,
        references,
        original_severity: None,
        relevance: None,
        mitigation_reason: None,
        reachability,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_filters_outside_locations_and_discards_secret_text() {
        let data = json!({"version":"2.1.0", "runs":[{"results":[
            {"ruleId":"secret", "message":{"text":"raw credential"}, "locations":[
                {"physicalLocation":{"artifactLocation":{"uri":"src%20config.env"}, "region":{"startLine":8}}}]},
            {"ruleId":"escape", "locations":[{"physicalLocation":{"artifactLocation":{"uri":"%2e%2e/private"}}}]}
        ]}]});
        let findings = parse(&data, &[PathBuf::from("/project")]).unwrap();
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].path, "src config.env");
        assert_eq!(findings[0].line, Some(8));
        assert!(!encode(&findings).unwrap().contains("raw credential"));
    }

    #[test]
    fn import_masks_external_secret_rules_and_recognized_keys_in_other_text() {
        let roots = [PathBuf::from("/project")];
        let location = json!([{"physicalLocation":{"artifactLocation":{"uri":"src/config"}}}]);
        for rule in [
            "aws-access-key-id",
            "github-pat",
            "private-key",
            "generic-api-key",
        ] {
            let finding = import_finding(
                &json!({"ruleId":rule, "message":{"text":"opaque-value"},
                    "properties":{"fix":"remove opaque-value"}, "locations":location}),
                &roots,
            )
            .unwrap();
            assert_eq!(finding.check, Check::Secret, "{rule}");
            assert!(!encode(&finding).unwrap().contains("opaque-value"));
        }

        let key = "ghp_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let finding = import_finding(
            &json!({"ruleId":"pattern", "message":{"text":format!("Observed {key}")},
                "properties":{"fix":format!("Remove {key}")}, "locations":location}),
            &roots,
        )
        .unwrap();
        assert_eq!(finding.check, Check::Sast);
        assert_eq!(finding.description, "Observed [redacted]");
        assert_eq!(finding.fix, "Remove [redacted]");

        let rich = import_finding(
            &json!({
                "ruleId": "CVE-2025-66630",
                "level": "error",
                "message": {"text": "Vulnerability in parser"},
                "properties": {"tags": ["external/cwe/cwe-338", "security"]},
                "locations": [{"physicalLocation": {
                    "artifactLocation": {"uri": "go.mod"},
                    "region": {"startLine": 10, "endLine": 14}
                }}]
            }),
            &roots,
        )
        .unwrap();
        assert_eq!(rich.line, Some(10));
        assert_eq!(rich.end_line, Some(14));
        assert_eq!(rich.cve_ids, vec!["CVE-2025-66630"]);
        assert_eq!(rich.cwe_ids, vec!["CWE-338"]);
    }
}
