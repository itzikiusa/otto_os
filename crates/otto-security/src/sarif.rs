mod source;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use otto_core::redact::redact_text;
use otto_core::{Error, Result};
use otto_state::DbPool;
use percent_encoding::{percent_decode_str, utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::report::{
    extract_cve_ids, extract_cwe_ids, relative_path, sanitize_references, text, MAX_FINDINGS,
    MAX_REFERENCES,
};
use crate::store::{db_error, encode, now};
use crate::{
    Check, EngineNote, Finding, FindingSuppression, ReachState, ReachStep, Reachability,
    SarifColumnKind, SarifSource, ScanDetail, ScanStatus, ScanSummary, Severity,
};

const MAX_IMPORTED_SUPPRESSIONS: usize = 16;

/// Deterministic SARIF v2.1.0 `primaryLocationLineHash` over relative location,
/// line, rule, and package (never includes workstation root paths or secret text).
pub fn primary_location_line_hash(finding: &Finding) -> String {
    let mut hasher = Sha256::new();
    hasher.update(finding.path.as_bytes());
    hasher.update(b"\0");
    if let Some(line) = finding.line {
        hasher.update(line.to_string().as_bytes());
    }
    hasher.update(b"\0");
    hasher.update(finding.rule.as_bytes());
    hasher.update(b"\0");
    if let Some(pkg) = &finding.package_name {
        hasher.update(pkg.as_bytes());
    }
    hex::encode(hasher.finalize())
}

/// RFC 3986 unreserved characters stay literal (`app.js`, not `app%2Ejs`);
/// import decodes either form. A dot segment is still escaped so no consumer
/// resolves it as a parent directory.
const URI_SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

fn artifact_location(path: &str, base: &str) -> Value {
    let uri = path
        .split('/')
        .map(|part| {
            let set = if matches!(part, "." | "..") {
                NON_ALPHANUMERIC
            } else {
                URI_SEGMENT
            };
            utf8_percent_encode(part, set).to_string()
        })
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
    let mut rules: Vec<Value> = Vec::new();
    let mut rule_index: HashMap<&str, usize> = HashMap::new();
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
            if let Some(source) = &finding.sarif_source {
                if let Some(start) = source.start_column {
                    region["startColumn"] = json!(start);
                }
                if let Some(end) = source.end_column {
                    region["endColumn"] = json!(end);
                }
            }
            physical["region"] = region;
        }
        let level = sarif_level(finding.severity);
        let rule = *rule_index.entry(finding.rule.as_str()).or_insert_with(|| {
            rules.push(rule_descriptor(finding, level));
            rules.len() - 1
        });
        let mut props =
            json!({"check": finding.check, "engine": finding.engine, "fix": finding.fix});
        if let Some(source) = &finding.sarif_source {
            if let Some(index) = source.run_index {
                props["ottoSourceRunIndex"] = json!(index);
            }
            if let Some(kind) = &source.column_kind {
                props["ottoColumnKind"] = json!(kind);
            }
            if let Some(name) = &source.name {
                props["ottoSource"] = json!({"name":name});
                if let Some(version) = &source.version {
                    props["ottoSource"]["version"] = json!(version);
                }
            }
        }
        if let Some(original) = finding.original_severity {
            props["original_severity"] = json!(original);
        }
        // The project may have reordered or removed a root since import.
        // Never silently reassign a step to a different directory.
        let exported = finding.reachability.as_ref().and_then(|reach| {
            let mut mapped = reach.clone();
            for step in &mut mapped.steps {
                if let Some(index) = step.root_index {
                    let path = scan.scan.scanned_roots.get(index)?;
                    step.root_index = Some(*root_index.get(Path::new(path))?);
                }
            }
            Some(mapped)
        });
        if let Some(reach) = &exported {
            props["reachability"] = json!(reach);
        }
        if !finding.cve_ids.is_empty() {
            props["cve_ids"] = json!(finding.cve_ids);
        }
        if !finding.cwe_ids.is_empty() {
            props["cwe_ids"] = json!(finding.cwe_ids);
        }
        if let Some(pkg) = &finding.package_name {
            props["package_name"] = json!(pkg);
        }
        if let Some(installed) = &finding.installed_version {
            props["installed_version"] = json!(installed);
        }
        if let Some(fixed) = &finding.fixed_version {
            props["fixed_version"] = json!(fixed);
        }
        let mut item = json!({
            "ruleId": finding.rule, "ruleIndex": rule, "level": level,
            "message": {"text": finding.description},
            "locations": [{"physicalLocation": physical}],
            "partialFingerprints": {
                "otto/v1": finding.fingerprint,
                "primaryLocationLineHash": primary_location_line_hash(finding),
            },
            "properties": props,
        });
        let fix_text = redact_text(finding.fix.trim()).value;
        if !fix_text.is_empty() {
            let mut fix_obj = json!({
                "description": {"text": fix_text},
                "artifactChanges": [{
                    "artifactLocation": artifact,
                    "replacements": [],
                }],
            });
            if finding.package_name.is_some()
                || finding.installed_version.is_some()
                || finding.fixed_version.is_some()
            {
                let mut fprops = serde_json::Map::new();
                if let Some(pkg) = &finding.package_name {
                    fprops.insert("packageName".into(), json!(pkg));
                }
                if let Some(installed) = &finding.installed_version {
                    fprops.insert("installedVersion".into(), json!(installed));
                }
                if let Some(fixed) = &finding.fixed_version {
                    fprops.insert("fixedVersion".into(), json!(fixed));
                }
                fix_obj["properties"] = Value::Object(fprops);
            }
            item["fixes"] = json!([fix_obj]);
        }
        // Never present a clipped trace as a complete SARIF path.
        if let Some(reach) = exported
            .as_ref()
            .filter(|r| r.state == crate::ReachState::FlowReported && !r.truncated)
        {
            let locations = reach.steps.iter().map(|step| {
                let target = step.root_index.unwrap_or(root);
                let artifact = artifact_location(step.path.as_deref()?, &uri_base_ids[target]);
                let line = step.line?;
                Some(json!({"location":{"physicalLocation":{"artifactLocation":artifact,"region":{"startLine":line}}}}))
            }).collect::<Option<Vec<_>>>();
            if let Some(sites) = locations.filter(|v| v.len() >= 2) {
                item["codeFlows"] = json!([{"threadFlows":[{"locations":sites}]}]);
            }
        }
        let review = scan.annotations.review_state(&finding.fingerprint);
        item["properties"]["ottoReview"] = json!(review);
        if let Some(outcome) = scan.annotations.outcomes.get(&finding.fingerprint) {
            item["properties"]["ottoReviewOutcome"] = json!(outcome);
        }
        let mut sarif_suppressions: Vec<Value> = Vec::new();
        for sup in &finding.suppressions {
            let mut obj = json!({
                "kind": sup.kind,
                "status": sup.status.as_deref().unwrap_or("accepted"),
            });
            if let Some(just) = &sup.justification {
                obj["justification"] = json!(redact_text(just).value);
            }
            let mut sprops = serde_json::Map::new();
            if let Some(exp) = &sup.expires_at {
                sprops.insert("expiresAt".into(), json!(exp));
            }
            if let Some(src) = &sup.source_file {
                sprops.insert("sourceFile".into(), json!(src));
            }
            if let Some(author) = &sup.author {
                sprops.insert("author".into(), json!(redact_text(author).value));
            }
            if !sprops.is_empty() {
                obj["properties"] = Value::Object(sprops);
            }
            sarif_suppressions.push(obj);
        }
        if matches!(
            review,
            crate::triage::ReviewState::NotRelevant | crate::triage::ReviewState::FalsePositive
        ) {
            let reason = redact_text(&scan.annotations.suppressions[&finding.fingerprint]).value;
            let already = sarif_suppressions.iter().any(|s| {
                s["kind"] == "external" && s["justification"].as_str() == Some(reason.as_str())
            });
            if !already {
                sarif_suppressions.push(json!({
                    "kind": "external",
                    "status": "accepted",
                    "justification": reason,
                }));
            }
        }
        if !sarif_suppressions.is_empty() {
            item["suppressions"] = json!(sarif_suppressions);
        }
        results.push(item);
    }
    let mut run_obj = json!({
        "tool": tool(&scan.scan, rules),
        "invocations": [invocation(&scan.scan)],
        "results": results,
        "properties": {"ottoScanId": scan.scan.id, "ottoScanStatus": scan.scan.status},
    });
    let vcs_entries: Vec<Value> = scan
        .scan
        .vcs_provenance
        .iter()
        .filter_map(sarif_vcs_entry)
        .collect();
    if !vcs_entries.is_empty() {
        run_obj["versionControlProvenance"] = json!(vcs_entries);
    }
    let mut report = json!({
        "version": "2.1.0",
        "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
        "runs": [run_obj],
    });
    if scan.truncated
        || scan.scan.truncated
        || !scan.scan.skipped.is_empty()
        || scan.scan.status != ScanStatus::Completed
        || results.len() != scan.findings.len()
    {
        report["runs"][0]["properties"]["ottoIncomplete"] = json!(true);
    }
    report
}

fn sarif_level(severity: Severity) -> &'static str {
    match severity {
        Severity::Critical | Severity::High => "error",
        Severity::Medium => "warning",
        Severity::Low | Severity::Unknown => "note",
    }
}

/// The first row of a rule names it; consumers such as code scanning need
/// `tool.driver.rules` to show a title and default level per rule.
fn rule_descriptor(finding: &Finding, level: &str) -> Value {
    let mut rule = json!({
        "id": finding.rule,
        "shortDescription": {"text": finding.title},
        "defaultConfiguration": {"level": level},
        "properties": {"check": finding.check, "engine": finding.engine},
    });
    if !finding.cwe_ids.is_empty() {
        rule["properties"]["tags"] = json!(finding.cwe_ids);
    }
    rule
}

/// Otto is the driver; every scanner that ran is an extension with its own
/// version and optional rule-pack / advisory-DB provenance, so a reader can
/// distinguish code changes from scanner, rule, or DB changes.
fn tool(scan: &ScanSummary, rules: Vec<Value>) -> Value {
    let extensions: Vec<Value> = scan
        .engines
        .iter()
        .map(|run| {
            let mut props = json!({
                "ottoMode": run.mode,
                "ottoUpdatedAt": run.version.updated_at,
            });
            if let Some(prov) = &run.provenance {
                if let Some(rev) = &prov.rule_pack_revision {
                    props["ottoRulePackRevision"] = json!(rev);
                }
                if let Some(db_ts) = &prov.db_updated_at {
                    props["ottoDbUpdatedAt"] = json!(db_ts);
                }
                if let Some(db_digest) = &prov.db_digest {
                    props["ottoDbDigest"] = json!(db_digest);
                }
                if !prov.active_rules.is_empty() || prov.active_rules_recorded {
                    props["ottoActiveRules"] = json!(prov.active_rules);
                }
            }
            json!({
                "name": run.name,
                "version": run.version.version,
                "properties": props,
            })
        })
        .collect();
    let mut tool = json!({"driver": {
        "name": "Otto",
        "version": env!("CARGO_PKG_VERSION"),
        "rules": rules,
    }});
    if !extensions.is_empty() {
        tool["extensions"] = json!(extensions);
    }
    tool
}

fn sarif_vcs_entry(vcs: &crate::VcsProvenance) -> Option<Value> {
    let mut obj = serde_json::Map::new();
    if let Some(repo) = vcs.repository_uri.as_deref().map(str::trim).filter(|v| {
        !v.is_empty()
            && v.len() <= 2048
            && !v.contains(['@', '?', '#', '%', '\\'])
            && !v.chars().any(char::is_control)
            && !Path::new(v).is_absolute()
    }) {
        obj.insert("repositoryUri".into(), json!(repo));
    }
    if let Some(rev) =
        vcs.revision_id.as_deref().map(str::trim).filter(|v| {
            (v.len() == 40 || v.len() == 64) && v.bytes().all(|b| b.is_ascii_hexdigit())
        })
    {
        obj.insert("revisionId".into(), json!(rev.to_ascii_lowercase()));
    }
    if let Some(branch) = vcs
        .branch
        .as_deref()
        .map(str::trim)
        .filter(|b| !b.is_empty() && b.len() <= 256 && !b.chars().any(char::is_control))
    {
        obj.insert("branch".into(), json!(branch));
    }
    if obj.is_empty() {
        return None;
    }
    let mut vcs_props = serde_json::Map::new();
    if vcs.dirty {
        vcs_props.insert("ottoWorkingTreeDirty".into(), json!(true));
    }
    if let Some(status) = vcs.dirty_status {
        vcs_props.insert("ottoWorkingTreeStatus".into(), json!(status));
    }
    if !vcs_props.is_empty() {
        obj.insert("properties".into(), Value::Object(vcs_props));
    }
    Some(Value::Object(obj))
}

/// SARIF 2.1 §3.20: a failed, cancelled or unfinished scan must not read as
/// a clean run with no results. Engine notes become execution notifications.
fn invocation(scan: &ScanSummary) -> Value {
    let mut notes = Vec::new();
    let status = match scan.status {
        ScanStatus::Completed => None,
        ScanStatus::Failed => Some(format!(
            "The scan failed, so its results are incomplete. {}",
            scan.error
                .as_deref()
                .map(|e| redact_text(e).value)
                .unwrap_or_else(|| "No reason was recorded.".into())
        )),
        ScanStatus::Cancelled => {
            Some("The scan was cancelled before it finished, so its results are incomplete.".into())
        }
        ScanStatus::Queued | ScanStatus::Running => Some(
            "The scan had not finished when this report was exported, so its results are incomplete."
                .into(),
        ),
    };
    if let Some(text) = status {
        notes.push(json!({
            "level": "error",
            "message": {"text": text},
            "properties": {"ottoScanStatus": scan.status},
        }));
    }
    for note in &scan.skipped {
        notes.push(json!({
            "level": if note.failed { "error" } else { "warning" },
            "message": {"text": redact_text(&note.reason).value},
            "properties": {"ottoEngine": note.engine, "ottoEngineFailed": note.failed},
        }));
    }
    let successful =
        scan.status == ScanStatus::Completed && !scan.skipped.iter().any(|note| note.failed);
    let mut invocation = json!({"executionSuccessful": successful});
    if let Some(start) = &scan.started_at {
        invocation["startTimeUtc"] = json!(start);
    }
    if let Some(end) = &scan.finished_at {
        invocation["endTimeUtc"] = json!(end);
    }
    if !notes.is_empty() {
        invocation["toolExecutionNotifications"] = json!(notes);
    }
    invocation
}

/// Export a previously loaded document with its optional reported source.
/// Scope the lookup to the same project and record as the original read.
pub async fn export_saved(
    pool: &DbPool,
    project: &str,
    scan: &ScanDetail,
    roots: &[PathBuf],
) -> Result<Value> {
    let raw: Option<String> = sqlx::query_scalar(
        "SELECT reported_source FROM ide_security_scans WHERE project_id = ? AND id = ?",
    )
    .bind(project)
    .bind(&scan.scan.id)
    .fetch_one(pool)
    .await
    .map_err(db_error)?;
    let mut report = export(scan, roots);
    if report["runs"][0].get("versionControlProvenance").is_none() {
        if let Some(source) = raw
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok())
            .and_then(source::Source::validated)
        {
            report["runs"][0]["properties"]["ottoReportedSource"] = json!(source);
        }
    }
    Ok(report)
}

#[derive(Debug, Default, serde::Serialize)]
pub struct ImportCounts {
    pub received: usize,
    pub saved: usize,
    pub duplicates: usize,
    pub non_findings: usize,
    pub unsupported_locations: usize,
    pub incomplete_runs: usize,
}

impl ImportCounts {
    fn notes(&self) -> Vec<EngineNote> {
        if self.unsupported_locations == 0 && self.incomplete_runs == 0 {
            return Vec::new();
        }
        let mut reason = format!(
            "Partial SARIF import. Saved {} of {} results. Merged {} duplicates and excluded {} non-findings.",
            self.saved, self.received, self.duplicates, self.non_findings
        );
        if self.unsupported_locations > 0 {
            reason.push_str(&format!(
                " Could not place {} results. Use project-relative paths and valid project root indices.",
                self.unsupported_locations
            ));
        }
        if self.incomplete_runs > 0 {
            reason.push_str(&format!(
                " Found {} incomplete runs. Check the original report for unsuccessful runs or missing results.",
                self.incomplete_runs
            ));
        }
        vec![EngineNote {
            engine: "sarif".into(),
            reason,
            failed: true,
        }]
    }
}

pub async fn import_with_counts(
    pool: &DbPool,
    project: &str,
    roots: &[PathBuf],
    payload: Value,
) -> Result<(String, ImportCounts)> {
    let (findings, counts) = parse(&payload, roots)?;
    let source = source::Source::from_document(&payload)
        .as_ref()
        .map(encode)
        .transpose()?;
    let id = otto_core::new_id();
    let timestamp = now();
    let scanned_roots: Vec<String> = roots
        .iter()
        .map(|r| r.to_string_lossy().into_owned())
        .collect();
    sqlx::query(
        "INSERT INTO ide_security_scans (id, project_id, status, created_at, finished_at, findings, count, scanned_roots, skipped, reported_source)
         VALUES (?, ?, 'completed', ?, ?, ?, ?, ?, ?, ?)",
    ).bind(&id).bind(project).bind(&timestamp).bind(&timestamp).bind(encode(&findings)?)
        .bind(findings.len() as u32).bind(encode(&scanned_roots)?).bind(encode(&counts.notes())?).bind(source)
        .execute(pool).await.map_err(db_error)?;
    Ok((id, counts))
}

pub async fn import(
    pool: &DbPool,
    project: &str,
    roots: &[PathBuf],
    payload: Value,
) -> Result<String> {
    Ok(import_with_counts(pool, project, roots, payload).await?.0)
}

fn parse(data: &Value, roots: &[PathBuf]) -> Result<(Vec<Finding>, ImportCounts)> {
    if data["version"].as_str() != Some("2.1.0") {
        return Err(Error::Invalid("Import a SARIF 2.1.0 report.".into()));
    }
    let runs = data["runs"]
        .as_array()
        .filter(|runs| !runs.is_empty())
        .ok_or_else(|| Error::Invalid("The SARIF report has no runs.".into()))?;
    let estimated: usize = runs
        .iter()
        .filter_map(|run| run["results"].as_array().map(Vec::len))
        .sum();
    let mut counts = ImportCounts {
        received: estimated,
        ..Default::default()
    };
    let mut findings = Vec::with_capacity(estimated.min(MAX_FINDINGS));
    for (run_index, run) in runs.iter().enumerate() {
        let incomplete = run["properties"]["ottoIncomplete"] == true
            || run["invocations"].as_array().is_some_and(|items| {
                items
                    .iter()
                    .any(|item| item["executionSuccessful"] == false)
            });
        if incomplete || !run["results"].is_array() {
            counts.incomplete_runs += 1;
        }
        let Some(results) = run["results"].as_array() else {
            continue;
        };
        let driver = &run["tool"]["driver"];
        let producer = producer_labels(driver);
        let rules = driver["rules"].as_array();
        let defaults: HashMap<_, _> = rules
            .into_iter()
            .flatten()
            .filter_map(|rule| {
                Some((
                    rule["id"].as_str()?,
                    rule["defaultConfiguration"]["level"].as_str()?,
                ))
            })
            .collect();
        for item in results {
            // SARIF 2.1 §3.27.9 also represents successful checks. Preserve
            // review requests and open results, but never invent an alert
            // for a reported pass or an item absent from this revision.
            if matches!(
                item["kind"].as_str(),
                Some("pass" | "notApplicable" | "informational")
            ) || item["baselineState"] == "absent"
            {
                counts.non_findings += 1;
                continue;
            }
            if findings.len() >= MAX_FINDINGS {
                return Err(Error::PayloadTooLarge(
                    "The SARIF report exceeds 10,000 findings.".into(),
                ));
            }
            let original = &item["properties"]["ottoSource"];
            let labels = if driver["name"] == "Otto" && original.is_object() {
                producer_labels(original)
            } else {
                producer.clone()
            };
            let indexed = item["ruleIndex"]
                .as_u64()
                .and_then(|i| rules?.get(usize::try_from(i).ok()?)?["id"].as_str());
            let rule = item["ruleId"].as_str().or(indexed).unwrap_or("sarif");
            let level = item["level"]
                .as_str()
                .or_else(|| defaults.get(rule).copied());
            if let Some(mut finding) = import_result(item, roots, labels, rule, level) {
                if let Some(source) = &mut finding.sarif_source {
                    // One Otto export can contain rows from runs with different
                    // column conventions. Keep metadata separate from row keys.
                    let prior = (driver["name"] == "Otto").then_some(&item["properties"]);
                    source.run_index = prior
                        .and_then(|props| props["ottoSourceRunIndex"].as_u64())
                        .and_then(|index| u32::try_from(index).ok())
                        .or_else(|| u32::try_from(run_index).ok());
                    let kind = prior
                        .and_then(|props| props.get("ottoColumnKind"))
                        .or_else(|| run.get("columnKind"));
                    source.column_kind = Some(match kind {
                        None => SarifColumnKind::Utf16,
                        Some(v) if v == "utf16CodeUnits" => SarifColumnKind::Utf16,
                        Some(v) if v == "unicodeCodePoints" => SarifColumnKind::CodePoints,
                        Some(_) => SarifColumnKind::Unknown,
                    });
                }
                findings.push(finding);
            } else {
                counts.unsupported_locations += 1;
            }
        }
    }
    findings.sort_by(|a, b| {
        a.severity
            .cmp(&b.severity)
            .then_with(|| a.fingerprint.cmp(&b.fingerprint))
    });
    // Duplicate rows with different priorities may be far apart after sorting.
    // Keep the highest priority, breaking ties by the original report order.
    let mut seen = HashSet::with_capacity(findings.len());
    findings.retain(|row| seen.insert(row.fingerprint.clone()));
    counts.saved = findings.len();
    counts.duplicates =
        counts.received - counts.non_findings - counts.unsupported_locations - counts.saved;
    Ok((findings, counts))
}

type Producer = (Option<String>, Option<String>);

fn producer_labels(driver: &Value) -> Producer {
    let label = |field: &str, max| {
        let value = driver[field].as_str()?;
        if value.len() > 512 {
            return None;
        }
        crate::report::trimmed_non_empty(&redact_text(value).value, max)
    };
    let Some(name) = label("name", 100) else {
        return (None, None);
    };
    (
        Some(name),
        label("semanticVersion", 48).or_else(|| label("version", 48)),
    )
}

#[cfg(test)]
fn import_finding(item: &Value, roots: &[PathBuf]) -> Option<Finding> {
    import_result(
        item,
        roots,
        (None, None),
        item["ruleId"].as_str().unwrap_or("sarif"),
        item["level"].as_str(),
    )
}

fn import_suppressions(item: &Value) -> Vec<FindingSuppression> {
    let Some(entries) = item["suppressions"].as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.iter().take(MAX_IMPORTED_SUPPRESSIONS) {
        let kind = match entry["kind"].as_str() {
            Some("inSource") => "inSource".to_owned(),
            Some("external") | None => "external".to_owned(),
            Some(_) => "external".to_owned(),
        };
        let status = match entry["status"].as_str() {
            Some("underReview") => Some("underReview".to_owned()),
            Some("accepted") | None => Some("accepted".to_owned()),
            Some(_) => Some("accepted".to_owned()),
        };
        let justification = entry["justification"]
            .as_str()
            .map(|j| text(&redact_text(j.trim()).value, 400))
            .filter(|j| !j.is_empty());
        let sprops = &entry["properties"];
        let expires_at = sprops["expiresAt"]
            .as_str()
            .or_else(|| sprops["expires_at"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= 64 && !s.chars().any(char::is_control))
            .map(str::to_owned);
        let source_file = sprops["sourceFile"]
            .as_str()
            .or_else(|| sprops["source_file"].as_str())
            .map(str::trim)
            .filter(|s| {
                !s.is_empty()
                    && s.len() <= 240
                    && !s.contains([':', '\\'])
                    && !s.chars().any(char::is_control)
                    && !Path::new(s).is_absolute()
                    && !s.split('/').any(|seg| seg == "..")
            })
            .map(str::to_owned);
        let author = sprops["author"]
            .as_str()
            .map(|a| text(&redact_text(a.trim()).value, 120))
            .filter(|a| !a.is_empty());
        let sup = FindingSuppression {
            kind,
            status,
            justification,
            expires_at,
            source_file,
            author,
        };
        if !out.contains(&sup) {
            out.push(sup);
        }
    }
    out
}

/// Strictly validate `properties.reachability` when `codeFlows` is absent
/// (for example Otto-exported `Called` / `NoCallFound` / `DependencyOnly` SCA
/// traces), preserving multi-root `root_index` safety.
fn import_properties_reachability(
    item: &Value,
    roots: &[PathBuf],
    base: usize,
    explicit_uri_base: bool,
) -> Option<Reachability> {
    let raw = item["properties"].get("reachability")?;
    let parsed: Reachability = serde_json::from_value(raw.clone()).ok()?;
    if parsed.steps.len() > 24 {
        return None;
    }
    let mut steps = Vec::with_capacity(parsed.steps.len());
    for step in parsed.steps {
        let target_idx = match step.root_index {
            Some(idx) => {
                if !explicit_uri_base || idx >= roots.len() {
                    return None;
                }
                idx
            }
            None => base,
        };
        let target_root = roots.get(target_idx)?;
        let path = match step.path {
            Some(raw_p) => {
                if raw_p.len() > 512
                    || raw_p.contains([':', '\\'])
                    || raw_p.chars().any(char::is_control)
                    || Path::new(&raw_p).is_absolute()
                {
                    return None;
                }
                Some(relative_path(&raw_p, target_root)?)
            }
            None => None,
        };
        let line = step.line.filter(|l| (1..=u32::MAX as u64).contains(l));
        let symbol = step
            .symbol
            .map(|s| text(&redact_text(&s).value, 240))
            .filter(|s| !s.is_empty());
        steps.push(ReachStep {
            root_index: step.root_index,
            symbol,
            path,
            line,
        });
    }
    // Preserve `ReachState::FlowReported` only if it carries >= 2 steps.
    if parsed.state == ReachState::FlowReported && steps.len() < 2 {
        return None;
    }
    Some(Reachability {
        state: parsed.state,
        steps,
        truncated: parsed.truncated,
    })
}

fn import_result(
    item: &Value,
    roots: &[PathBuf],
    (name, version): Producer,
    rule: &str,
    level: Option<&str>,
) -> Option<Finding> {
    let physical = &item["locations"][0]["physicalLocation"];
    let artifact = &physical["artifactLocation"];
    let base = match artifact["uriBaseId"]
        .as_str()
        .and_then(|s| s.strip_prefix("ROOT_"))
    {
        Some(index) => index.parse::<usize>().ok()?,
        None => 0,
    };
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
    let rule = text(rule, 180);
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
    let column = |field: &str| {
        line.and_then(|_| physical["region"][field].as_u64())
            .filter(|c| (1..=u32::MAX as u64).contains(c))
    };
    let start_column = column("startColumn");
    let end_column = column("endColumn")
        .filter(|end| end_line > line || start_column.is_none_or(|start| *end >= start));
    let mut identity = format!("sarif\\0{root}\\0{path}\\0{rule}\\0{line:?}");
    // Keep the historical key for reports that supplied neither a driver nor
    // a column. Tool updates and edits to the message don't move a location.
    if name.is_some() || start_column.is_some() {
        identity.push_str(&format!("\0{:?}\0{start_column:?}", name));
    }
    let sarif_source =
        (name.is_some() || start_column.is_some() || end_column.is_some()).then(|| {
            Box::new(SarifSource {
                run_index: None,
                column_kind: None,
                name,
                version,
                start_column,
                end_column,
            })
        });
    let severity = match level {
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
        let raw_fix = item["fixes"]
            .as_array()
            .and_then(|arr| arr.first())
            .and_then(|f| f["description"]["text"].as_str())
            .or_else(|| item["properties"]["fix"].as_str())
            .unwrap_or("Review the rule guidance.");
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
            text(&redact_text(raw_fix).value, 600),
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
    let fix_props = item["fixes"]
        .as_array()
        .and_then(|arr| arr.first())
        .map(|f| &f["properties"]);
    let read_pkg_field = |prop_key: &str, fix_key: &str, max: usize| -> Option<String> {
        let raw = props[prop_key]
            .as_str()
            .or_else(|| fix_props.and_then(|fp| fp[fix_key].as_str()))?;
        let cleaned = text(&redact_text(raw.trim()).value, max);
        (!cleaned.is_empty()).then_some(cleaned)
    };
    let package_name = if secret {
        None
    } else {
        read_pkg_field("package_name", "packageName", 180)
    };
    let installed_version = if secret {
        None
    } else {
        read_pkg_field("installed_version", "installedVersion", 96)
    };
    let fixed_version = if secret {
        None
    } else {
        read_pkg_field("fixed_version", "fixedVersion", 96)
    };
    let explicit_uri_base = artifact["uriBaseId"] == format!("ROOT_{base}");
    let reachability = if matches!(check, Check::Sast | Check::Vulnerability) {
        if item.get("codeFlows").is_some() {
            crate::reachability::sarif(item, roots, base).filter(|trace| {
                !trace.steps.iter().any(|step| step.root_index.is_some()) || explicit_uri_base
            })
        } else {
            import_properties_reachability(item, roots, base, explicit_uri_base)
        }
    } else {
        None
    };
    let suppressions = import_suppressions(item);
    Some(Finding {
        sarif_source,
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
        package_name,
        installed_version,
        fixed_version,
        references,
        original_severity: None,
        relevance: None,
        mitigation_reason: None,
        reachability,
        suppressions,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_resolves_explicit_project_roots_without_guesses_or_priority_changes() {
        let roots = [PathBuf::from("/app"), PathBuf::from("/shared")];
        let site = |base: &str| json!({"physicalLocation":{"artifactLocation":{"uri":"src/paint.rs","uriBaseId":base},"region":{"startLine":4}}});
        let result = |base: &str| {
            json!({
                "ruleId":"palette", "level":"error","locations":[site("ROOT_0")],
                "properties":{"reachability":{"state":"no_call_found"}},
                "codeFlows":[{"threadFlows":[{"locations":[{"location":site("ROOT_0")},{"location":site(base)}]}]}]
            })
        };
        let f = import_finding(&result("ROOT_1"), &roots).unwrap();
        assert_eq!(f.severity, Severity::High);
        assert_eq!(f.root, "/app");
        let r = f.reachability.unwrap();
        assert_eq!(r.state, crate::ReachState::FlowReported);
        assert_eq!(r.steps[0].root_index, None);
        assert_eq!(r.steps[1].root_index, Some(1));
        for invalid in ["ROOT_2", "ROOT_x", "../shared", ""] {
            assert!(import_finding(&result(invalid), &roots)
                .unwrap()
                .reachability
                .is_none());
        }
        let mut missing_base = result("ROOT_1");
        missing_base["locations"][0]["physicalLocation"]["artifactLocation"]
            .as_object_mut()
            .unwrap()
            .remove("uriBaseId");
        assert!(import_finding(&missing_base, &roots)
            .unwrap()
            .reachability
            .is_none());
        let mut ambiguous = result("ROOT_1");
        ambiguous["codeFlows"][0]["threadFlows"][0]["locations"][0]["location"]["physicalLocation"]
            ["artifactLocation"]
            .as_object_mut()
            .unwrap()
            .remove("uriBaseId");
        assert!(import_finding(&ambiguous, &roots)
            .unwrap()
            .reachability
            .is_none());
    }

    #[tokio::test]
    async fn stored_trace_survives_reordering_and_reimport_with_identical_paths() {
        let pool = otto_state::db::test_pool().await;
        sqlx::query("INSERT INTO ide_named_projects (id) VALUES ('project')")
            .execute(&pool)
            .await
            .unwrap();
        let mut roots = [PathBuf::from("/app"), PathBuf::from("/shared")];
        let site = |base: &str| json!({"physicalLocation":{"artifactLocation":{"uri":"paint.rs","uriBaseId":base},"region":{"startLine":4}}});
        let payload = json!({"version":"2.1.0","runs":[{"results":[{
            "ruleId":"palette", "locations":[site("ROOT_1")],
            "codeFlows":[{"threadFlows":[{"locations":[{"location":site("ROOT_0")},{"location":site("ROOT_1")}]}]}]
        }]}]});
        let id = import(&pool, "project", &roots, payload).await.unwrap();
        roots.swap(0, 1);
        let saved = crate::store::detail(&pool, "project", &id).await.unwrap();
        assert_eq!(saved.scan.scanned_roots, ["/app", "/shared"]);
        let trace = saved.findings[0].reachability.as_ref().unwrap();
        assert_eq!(trace.steps[0].root_index, Some(0));
        let id = import(&pool, "project", &roots, export(&saved, &roots))
            .await
            .unwrap();
        let restored = crate::store::detail(&pool, "project", &id).await.unwrap();
        assert_eq!(restored.scan.scanned_roots, ["/shared", "/app"]);
        assert_eq!(restored.findings[0].root, "/shared");
        let trace = restored.findings[0].reachability.as_ref().unwrap();
        assert_eq!(trace.steps[0].root_index, Some(1));
        assert_eq!(trace.steps[1].root_index, None);
    }

    #[test]
    fn only_current_diagnostics_enter_review_and_indexed_rules_keep_their_identity() {
        let site = json!([{"physicalLocation":{"artifactLocation":{"uri":"labels.ts"},"region":{"startLine":1}}}]);
        let run = json!({
            "tool":{"driver":{"name":"Example","rules":[
                {"id":"format","defaultConfiguration":{"level":"note"}}, {"id":"style"}
            ]}},
            "results":[
                {"kind":"pass","ruleId":"pass","locations":site},
                {"kind":"notApplicable","ruleId":"skip","locations":site},
                {"kind":"informational","ruleId":"info","locations":site},
                {"baselineState":"absent","ruleId":"absent","locations":site},
                {"ruleIndex":0,"locations":site},
                {"ruleIndex":1,"kind":"review","locations":site,"level":"warning"},
                {"ruleId":"other","kind":"open","locations":site}
            ]
        });
        let (saved, counts) = parse(
            &json!({"version":"2.1.0","runs":[run]}),
            &[PathBuf::from("/project")],
        )
        .unwrap();
        assert_eq!(
            (counts.received, counts.saved, counts.non_findings),
            (7, 3, 4)
        );
        assert_eq!(counts.duplicates, 0);
        assert!(counts.notes().is_empty());
        assert_eq!(saved[0].rule, "style");
        assert_eq!(saved[1].rule, "format");
        assert_eq!(saved[1].severity, Severity::Low);
        assert_eq!(saved[2].rule, "other");
    }

    #[test]
    fn broken_runs_and_malformed_root_indices_are_partial_even_with_no_rows() {
        let document = json!({"version":"2.1.0","runs":[
            {"results":[],"invocations":[{"executionSuccessful":false}]},
            {"tool":{"driver":{"name":"Empty"}}},
            {"results":[{"locations":[{"physicalLocation":{"artifactLocation":{"uri":"test","uriBaseId":"ROOT_x"}}}]}]}
        ]});
        let (rows, counts) = parse(&document, &[PathBuf::from("/app")]).unwrap();
        assert!(rows.is_empty());
        assert_eq!(counts.incomplete_runs, 2);
        assert_eq!(counts.unsupported_locations, 1);
        assert_eq!(counts.notes().len(), 1);
    }

    #[test]
    fn import_filters_outside_locations_and_discards_secret_text() {
        let data = json!({"version":"2.1.0", "runs":[{"results":[
            {"ruleId":"secret", "message":{"text":"raw credential"}, "locations":[
                {"physicalLocation":{"artifactLocation":{"uri":"src%20config.env"}, "region":{"startLine":8}}}]},
            {"ruleId":"escape", "locations":[{"physicalLocation":{"artifactLocation":{"uri":"%2e%2e/private"}}}]}
        ]}]});
        let (findings, counts) = parse(&data, &[PathBuf::from("/project")]).unwrap();
        assert_eq!(counts.unsupported_locations, 1);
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

    #[test]
    fn sarif_v210_round_trip_preserves_suppressions_partial_fingerprints_fixes_and_root_index() {
        let root_a = PathBuf::from("/ws/service-a");
        let root_b = PathBuf::from("/ws/service-b");

        let finding = Finding {
            sarif_source: None,
            fingerprint: "fp-sca-1".into(),
            engine: "trivy".into(),
            check: Check::Vulnerability,
            severity: Severity::High,
            root: root_b.to_string_lossy().into_owned(),
            path: "ui/package-lock.json".into(),
            line: Some(4094),
            end_line: Some(4094),
            rule: "CVE-2025-4242".into(),
            title: "Vuln in fflate".into(),
            description: "fflate@0.8.3 is vulnerable".into(),
            fix: "Upgrade direct dependency `@types/three` (or override `fflate` to `0.8.4`)."
                .into(),
            cve_ids: vec!["CVE-2025-4242".into()],
            cwe_ids: vec!["CWE-400".into()],
            package_name: Some("fflate".into()),
            installed_version: Some("0.8.3".into()),
            fixed_version: Some("0.8.4".into()),
            references: Vec::new(),
            original_severity: None,
            relevance: Some(crate::FindingRelevance::Applicable),
            mitigation_reason: None,
            reachability: Some(Reachability {
                state: ReachState::Called,
                truncated: false,
                steps: vec![ReachStep {
                    root_index: Some(1),
                    symbol: Some("fflate.unzipSync".into()),
                    path: Some("ui/src/loader.ts".into()),
                    line: Some(18),
                }],
            }),
            suppressions: vec![FindingSuppression {
                kind: "inSource".into(),
                status: Some("accepted".into()),
                justification: Some("Dev types-only dependency".into()),
                expires_at: Some("2027-06-01T00:00:00Z".into()),
                source_file: Some(".snyk".into()),
                author: Some("secops".into()),
            }],
        };

        let expected_hash = primary_location_line_hash(&finding);
        let detail = ScanDetail {
            scan: ScanSummary {
                id: "scan-rt".into(),
                status: ScanStatus::Completed,
                created_at: "2026-12-18T10:00:00Z".into(),
                started_at: Some("2026-12-18T10:00:01Z".into()),
                finished_at: Some("2026-12-18T10:00:05Z".into()),
                engine: None,
                metrics: None,
                error: None,
                count: 1,
                engines: Vec::new(),
                trigger: crate::ScanTrigger::Manual,
                skipped: Vec::new(),
                scanned_roots: vec![
                    root_a.to_string_lossy().into_owned(),
                    root_b.to_string_lossy().into_owned(),
                ],
                truncated: false,
                progress: None,
                vcs_provenance: Vec::new(),
                workspace_graph_digest: None,
                manifest_health: Vec::new(),
                workspaces: Vec::new(),
                installed_packages: None,
            },
            findings: vec![finding.clone()],
            annotations: crate::FindingAnnotations::default(),
            progress: None,
            truncated: false,
            by_severity: None,
            finding_count: Some(1),
            remediation_proofs: Vec::new(),
        };

        // 1. Export with reordered roots `[root_b, root_a]` -> `root_index` must remap 1 -> 0!
        let reordered = vec![root_b.clone(), root_a.clone()];
        let exported = export(&detail, &reordered);
        let res0 = &exported["runs"][0]["results"][0];

        // Verify partialFingerprints includes deterministic primaryLocationLineHash.
        assert_eq!(
            res0["partialFingerprints"]["primaryLocationLineHash"],
            json!(expected_hash)
        );
        // Verify structured SARIF v2.1.0 `fixes[]`.
        assert_eq!(
            res0["fixes"][0]["description"]["text"],
            json!("Upgrade direct dependency `@types/three` (or override `fflate` to `0.8.4`).")
        );
        assert_eq!(res0["fixes"][0]["properties"]["packageName"], "fflate");
        assert_eq!(res0["fixes"][0]["properties"]["fixedVersion"], "0.8.4");
        // Verify SARIF v2.1.0 `suppressions[]` with kind, status, justification, properties.
        assert_eq!(res0["suppressions"][0]["kind"], "inSource");
        assert_eq!(res0["suppressions"][0]["status"], "accepted");
        assert_eq!(
            res0["suppressions"][0]["justification"],
            "Dev types-only dependency"
        );
        assert_eq!(
            res0["suppressions"][0]["properties"]["expiresAt"],
            "2027-06-01T00:00:00Z"
        );
        assert_eq!(res0["suppressions"][0]["properties"]["sourceFile"], ".snyk");
        // Verify remapped `root_index` == 0 for `root_b` in reordered roots.
        assert_eq!(
            res0["properties"]["reachability"]["steps"][0]["root_index"],
            json!(0)
        );
        assert!(!exported.to_string().contains("/ws/"));

        // 2. Import the exported SARIF back using `reordered` roots!
        let (imported, counts) = parse(&exported, &reordered).unwrap();
        assert_eq!(counts.saved, 1);
        let row = &imported[0];
        assert_eq!(row.root, root_b.to_string_lossy());
        assert_eq!(row.path, "ui/package-lock.json");
        assert_eq!(row.line, Some(4094));
        assert_eq!(row.package_name.as_deref(), Some("fflate"));
        assert_eq!(row.installed_version.as_deref(), Some("0.8.3"));
        assert_eq!(row.fixed_version.as_deref(), Some("0.8.4"));
        assert_eq!(
            row.fix,
            "Upgrade direct dependency `@types/three` (or override `fflate` to `0.8.4`)."
        );
        // Deterministic primaryLocationLineHash MUST be 100% identical after round-trip!
        assert_eq!(primary_location_line_hash(row), expected_hash);
        // Suppressions MUST round-trip with full metadata.
        assert_eq!(row.suppressions, finding.suppressions);
        // Reachability & remapped root_index MUST round-trip safely.
        let reach = row.reachability.as_ref().expect("reachability restored");
        assert_eq!(reach.state, ReachState::Called);
        assert_eq!(reach.steps[0].root_index, Some(0));
        assert_eq!(reach.steps[0].path.as_deref(), Some("ui/src/loader.ts"));
        assert_eq!(reach.steps[0].line, Some(18));

        // 3. Out-of-bounds `root_index` on import MUST be rejected cleanly!
        let mut tampered = exported.clone();
        tampered["runs"][0]["results"][0]["properties"]["reachability"]["steps"][0]["root_index"] =
            json!(99);
        let (tampered_rows, _) = parse(&tampered, &reordered).unwrap();
        assert!(
            tampered_rows[0].reachability.is_none(),
            "out-of-bounds root_index must be dropped on SARIF import"
        );
    }
}
