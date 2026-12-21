use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use otto_core::{Error, Result};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::download::{io_error, upstream};
use crate::engine::{fresh, read_json, write_json, BASE_EXCLUDED_DIRS};
use crate::incremental::Selection;
use crate::report::{
    extract_cve_ids, extract_cwe_ids, relative_path, sanitize_references, text, MAX_REFERENCES,
};
use crate::{Check, Finding, FindingRelevance, ScanSettings, Severity};

const REGISTRY: &str = "https://semgrep.dev/c/p/default";
const SECONDARY_REGISTRIES: &[&str] = &[
    "https://semgrep.dev/c/p/owasp-top-ten",
    "https://semgrep.dev/c/p/golang",
    "https://semgrep.dev/c/p/rust",
    "https://semgrep.dev/c/p/csharp",
    "https://semgrep.dev/c/p/c",
    "https://semgrep.dev/c/p/typescript",
    "https://semgrep.dev/c/p/nodejs",
    "https://semgrep.dev/c/p/python",
    "https://semgrep.dev/c/p/jwt",
    "https://semgrep.dev/c/p/github-actions",
];
const MAX_PACK_BYTES: usize = 8 * 1024 * 1024;
const RULES_SCHEMA_VERSION: u8 = 4;

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Rules {
    pub(crate) digest: String,
    checked_at: String,
    #[serde(default)]
    schema_version: u8,
    config: Value,
    descriptions: BTreeMap<String, Description>,
}

impl Rules {
    /// Sorted, deduplicated active rule IDs compiled into this rule pack.
    pub(crate) fn rule_ids(&self) -> Vec<String> {
        self.descriptions.keys().cloned().collect()
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Description {
    message: String,
    fix: String,
    #[serde(default)]
    cwe: Vec<String>,
    #[serde(default)]
    references: Vec<String>,
    #[serde(default)]
    low_confidence: bool,
}

fn value_strings(value: &Value) -> Vec<&str> {
    match value {
        Value::String(s) => vec![s.as_str()],
        Value::Array(items) => items.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    }
}

async fn fetch_pack(client: &Client, url: &str) -> Result<Vec<u8>> {
    let mut response = client
        .get(url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|_| upstream("The community security rules could not be downloaded."))?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| upstream("Security rule download failed."))?
    {
        if bytes.len() + chunk.len() > MAX_PACK_BYTES {
            return Err(upstream(
                "The community security rules exceeded their size cap.",
            ));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

pub(crate) async fn refresh_rules(
    client: &Client,
    dir: &Path,
    cancel: &CancellationToken,
) -> Result<Rules> {
    let path = dir.join("community-rules.json");
    let current: Option<Rules> = read_json(&path).await;
    if current.as_ref().is_some_and(|rules| {
        rules.schema_version >= RULES_SCHEMA_VERSION && fresh(&rules.checked_at, 24)
    }) {
        return with_scan_policy(current.expect("cached rules"));
    }
    let fetch = async {
        // Fetch primary + all secondary rule packs concurrently while preserving pack order.
        let mut join_set = tokio::task::JoinSet::new();
        for (idx, &url) in SECONDARY_REGISTRIES.iter().enumerate() {
            let client = client.clone();
            join_set.spawn(async move { (idx, url, fetch_pack(&client, url).await) });
        }
        let primary = fetch_pack(client, REGISTRY).await?;
        let mut secondary_slots: Vec<Option<Vec<u8>>> =
            (0..SECONDARY_REGISTRIES.len()).map(|_| None).collect();
        while let Some(joined) = join_set.join_next().await {
            if let Ok((idx, url, res)) = joined {
                match res {
                    Ok(bytes) => secondary_slots[idx] = Some(bytes),
                    Err(error) => {
                        tracing::warn!(
                            url,
                            %error,
                            "secondary security rule pack unavailable; continuing with primary pack"
                        );
                    }
                }
            }
        }
        let mut packs = Vec::with_capacity(1 + SECONDARY_REGISTRIES.len());
        packs.push(primary);
        packs.extend(secondary_slots.into_iter().flatten());
        tokio::task::spawn_blocking(move || compile_rules_multi(&packs))
            .await
            .map_err(|_| Error::Internal("security rules worker stopped".into()))?
    };
    let result = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(crate::governor::cancelled()),
        result = fetch => result,
    };
    match result {
        Ok(rules) => {
            write_json(&path, &rules).await?;
            with_scan_policy(rules)
        }
        Err(error) => with_scan_policy(current.ok_or(error)?),
    }
}

/// Bumped whenever [`with_scan_policy`] changes what a scan runs or reports, so cached
/// per-file results keyed on the rules digest are not reused across policies.
const SCAN_POLICY: &str = "otto-sast-policy-3";

/// Otto's own, version-pinned analysis options for every taint-mode rule. The remote
/// pack's `options` are stripped at compile time; these are the only ones re-added:
/// - `taint_intrafile`: follow taint through calls to functions defined in the same
///   file (intra-file, inter-procedural). A helper that returns a constant or a
///   sanitised value no longer counts as a pass-through, and one that forwards the
///   input still does. Still per-file: cross-file (`interfile`) analysis stays off.
/// - `taint_assume_safe_numbers` / `taint_assume_safe_booleans`: a value of numeric or
///   boolean type cannot carry an injection payload, so it stops the taint.
fn taint_policy_options() -> Value {
    json!({
        "taint_intrafile": true,
        "taint_assume_safe_numbers": true,
        "taint_assume_safe_booleans": true,
    })
}

/// Applies Otto's scan policy to compiled (or cached) rules: the taint options above,
/// MITRE CWE normalization, and technology-guarded `taint_supersedes_audit_lowconf`
/// relevance tiering. Idempotent. The digest is recomputed from the effective config +
/// policy version so the result cache follows the policy.
fn with_scan_policy(mut rules: Rules) -> Result<Rules> {
    if let Some(list) = rules.config["rules"].as_array_mut() {
        for rule in list.iter_mut() {
            if rule["mode"].as_str() == Some("taint") {
                if let Some(obj) = rule.as_object_mut() {
                    obj.insert("options".into(), taint_policy_options());
                }
            }
        }
    }
    for (id, description) in rules.descriptions.iter_mut() {
        normalize_cwes(id, &mut description.cwe);
    }
    apply_taint_supersedes_audit_tiering(&rules.config, &mut rules.descriptions);
    let encoded = crate::store::encode(&rules.config)?;
    rules.digest = hex::encode(Sha256::digest(
        format!("{SCAN_POLICY}\0{encoded}").as_bytes(),
    ));
    Ok(rules)
}

fn canonical_rule_language(lang: &str) -> &str {
    match lang.to_ascii_lowercase().as_str() {
        "golang" | "go" => "go",
        "js" | "javascript" | "ts" | "typescript" => "js",
        "kt" | "kotlin" => "kotlin",
        "c#" | "csharp" => "csharp",
        "java" => "java",
        "python" | "py" => "python",
        "rust" => "rust",
        "c" => "c",
        "cpp" | "c++" => "cpp",
        _ => lang,
    }
}

fn rule_technologies(rule: &Value) -> HashSet<String> {
    value_strings(&rule["metadata"]["technology"])
        .into_iter()
        .map(|s| s.to_ascii_lowercase())
        .filter(|s| {
            !matches!(
                s.as_str(),
                "java" | "go" | "golang" | "javascript" | "typescript" | "python" | "rust"
            )
        })
        .collect()
}

fn technologies_compatible(audit_tech: &HashSet<String>, taint_tech: &HashSet<String>) -> bool {
    if audit_tech.is_empty() {
        // A generic (framework-agnostic) audit rule may only be superseded by a generic
        // taint rule, never by a single-framework (e.g. Spring-only) taint rule.
        return taint_tech.is_empty();
    }
    if taint_tech.is_empty() {
        return false;
    }
    audit_tech.iter().any(|t| taint_tech.contains(t))
}

/// Replaces blanket `confidence == "LOW"` demotion (which hid high-signal standalone rules
/// like `weak-random` and `cookie-missing-secure-flag`) with technology-guarded
/// `taint_supersedes_audit_lowconf`: a pattern-only (`mode != "taint"`), `subcategory: audit`,
/// `confidence: LOW` rule is placed in the `LowConfidence` (Audit) tier if and only if an active
/// `mode == "taint"`, `subcategory: vuln` rule already covers the same `(language, CWE)` with
/// compatible framework/technology metadata.
fn apply_taint_supersedes_audit_tiering(
    config: &Value,
    descriptions: &mut BTreeMap<String, Description>,
) {
    let Some(list) = config["rules"].as_array() else {
        return;
    };
    let mut taint_coverage: BTreeMap<(String, String), Vec<HashSet<String>>> = BTreeMap::new();
    for rule in list {
        let Some(id) = rule["id"].as_str() else {
            continue;
        };
        if rule["mode"].as_str() != Some("taint") {
            continue;
        }
        let is_vuln = value_strings(&rule["metadata"]["subcategory"])
            .iter()
            .any(|s| s.eq_ignore_ascii_case("vuln"));
        if !is_vuln {
            continue;
        }
        let cwes = descriptions
            .get(id)
            .map(|d| d.cwe.clone())
            .unwrap_or_default();
        let tech = rule_technologies(rule);
        for lang in value_strings(&rule["languages"]) {
            let canon = canonical_rule_language(lang).to_owned();
            for cwe in &cwes {
                taint_coverage
                    .entry((canon.clone(), cwe.clone()))
                    .or_default()
                    .push(tech.clone());
            }
        }
    }

    for rule in list {
        let Some(id) = rule["id"].as_str() else {
            continue;
        };
        let Some(desc) = descriptions.get_mut(id) else {
            continue;
        };
        let is_low_conf = rule["metadata"]["confidence"]
            .as_str()
            .is_some_and(|c| c.eq_ignore_ascii_case("low"));
        if !is_low_conf {
            desc.low_confidence = false;
            continue;
        }
        let is_search_audit = rule["mode"].as_str() != Some("taint")
            && value_strings(&rule["metadata"]["subcategory"])
                .iter()
                .any(|s| s.eq_ignore_ascii_case("audit"));
        if !is_search_audit {
            // Standalone low-confidence rules (e.g., weak-random, cookie-missing-secure-flag)
            // without a superseding taint rule stay in the default Applicable tier.
            desc.low_confidence = false;
            continue;
        }
        let audit_tech = rule_technologies(rule);
        let superseded = value_strings(&rule["languages"]).iter().any(|lang| {
            let canon = canonical_rule_language(lang).to_owned();
            desc.cwe.iter().any(|cwe| {
                taint_coverage
                    .get(&(canon.clone(), cwe.clone()))
                    .is_some_and(|taint_techs| {
                        taint_techs
                            .iter()
                            .any(|tt| technologies_compatible(&audit_tech, tt))
                    })
            })
        });
        desc.low_confidence = superseded;
    }
}

/// Algorithm names (as rule-id tokens) of ciphers MITRE lists as broken or risky
/// (CWE-327): single DES, Triple DES / DESede, RC2 and RC4.
const BROKEN_CIPHER_TOKENS: &[&str] = &["des", "desede", "3des", "tripledes", "rc2", "rc4", "arc4"];

/// Algorithm names (as rule-id tokens) of weak one-way hashes (CWE-328).
const WEAK_HASH_TOKENS: &[&str] = &["md2", "md4", "md5", "sha1"];

/// Normalizes upstream CWE tags along MITRE's hierarchy so findings are consistently
/// reachable under parent and sibling weak-crypto/hash CWEs across languages and tools:
/// - CWE-326 + broken cipher token -> add CWE-327
/// - CWE-327 + weak hash token -> add CWE-328
/// - CWE-916 -> add CWE-328
/// - Child CWEs -> add MITRE parent (23/36 -> 22, 80/81/83 -> 79, 338 -> 330)
fn normalize_cwes(rule_id: &str, cwe: &mut Vec<String>) {
    let push_unique = |list: &mut Vec<String>, id: &str| {
        if !list.iter().any(|existing| existing == id) {
            list.push(id.into());
        }
    };
    let name = rule_id
        .rsplit('.')
        .next()
        .unwrap_or(rule_id)
        .to_ascii_lowercase();
    let has_token = |tokens: &[&str]| {
        name.split(|c: char| !c.is_ascii_alphanumeric())
            .any(|token| tokens.contains(&token))
    };

    if cwe.iter().any(|c| c == "CWE-326") && has_token(BROKEN_CIPHER_TOKENS) {
        push_unique(cwe, "CWE-327");
    }
    if cwe.iter().any(|c| c == "CWE-327") && has_token(WEAK_HASH_TOKENS) {
        push_unique(cwe, "CWE-328");
    }
    if cwe.iter().any(|c| c == "CWE-916") {
        push_unique(cwe, "CWE-328");
    }
    if cwe
        .iter()
        .any(|c| matches!(c.as_str(), "CWE-23" | "CWE-36"))
    {
        push_unique(cwe, "CWE-22");
    }
    if cwe
        .iter()
        .any(|c| matches!(c.as_str(), "CWE-80" | "CWE-81" | "CWE-83"))
    {
        push_unique(cwe, "CWE-79");
    }
    if cwe.iter().any(|c| c == "CWE-338") {
        push_unique(cwe, "CWE-330");
    }
}

#[cfg(test)]
fn compile_rules(bytes: &[u8]) -> Result<Rules> {
    compile_rules_multi(&[bytes.to_vec()])
}

fn retain_security_rule(rule: &Value) -> bool {
    let category = rule["metadata"]["category"].as_str();
    category == Some("security")
        && rule["languages"].as_array().is_some_and(|languages| {
            languages.iter().any(|lang| {
                matches!(
                    lang.as_str(),
                    Some(
                        "c" | "cpp"
                            | "csharp"
                            | "C#"
                            | "java"
                            | "javascript"
                            | "typescript"
                            | "go"
                            | "golang"
                            | "python"
                            | "rust"
                            | "kotlin"
                            | "kt"
                            | "js"
                            | "ts"
                            | "html"
                            | "xml"
                            | "yaml"
                            | "json"
                            | "dockerfile"
                            | "bash"
                            | "sh"
                            | "swift"
                            | "ruby"
                            | "php"
                            | "scala"
                            | "generic"
                    )
                )
            })
        })
}

fn compile_rules_multi(packs: &[Vec<u8>]) -> Result<Rules> {
    #[cfg(target_os = "macos")]
    let _background = crate::download::BackgroundThread::enter();

    let primary_bytes = packs
        .first()
        .ok_or_else(|| upstream("No community security rules were returned."))?;
    let primary_pack: Value = serde_yaml::from_slice(primary_bytes)
        .map_err(|_| upstream("The community security rules were unreadable."))?;
    let primary_rules = primary_pack["rules"]
        .as_array()
        .ok_or_else(|| upstream("No community security rules were returned."))?;

    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut retained: Vec<Value> = Vec::new();
    let mut push_rules = |rules: &[Value]| {
        for rule in rules {
            if !retain_security_rule(rule) {
                continue;
            }
            let Some(id) = rule["id"].as_str().filter(|id| !id.is_empty()) else {
                continue;
            };
            if seen_ids.insert(id.to_owned()) {
                retained.push(rule.clone());
            }
        }
    };

    push_rules(primary_rules);

    for (idx, secondary_bytes) in packs.iter().skip(1).enumerate() {
        match serde_yaml::from_slice::<Value>(secondary_bytes) {
            Ok(pack) => {
                if let Some(rules) = pack["rules"].as_array() {
                    push_rules(rules);
                } else {
                    tracing::warn!(
                        pack_index = idx + 1,
                        "secondary security rule pack had no rules array; skipping"
                    );
                }
            }
            Err(error) => {
                tracing::warn!(
                    pack_index = idx + 1,
                    %error,
                    "secondary security rule pack could not be parsed; skipping"
                );
            }
        }
    }

    if retained.is_empty() {
        return Err(upstream(
            "No matching community security rules were returned.",
        ));
    }
    let builtins = [
        json!({
            "id": "otto.zig.runtime-safety-disabled",
            "languages": ["generic"],
            "severity": "WARNING",
            "metadata": {"category": "security", "cwe": ["CWE-703"]},
            "message": "This Zig code explicitly disables runtime safety checks.",
            "paths": {"include": ["*.zig"]},
            "pattern": "@setRuntimeSafety(false)"
        }),
        json!({
            "id": "otto.zig.c-system-exec",
            "languages": ["generic"],
            "severity": "ERROR",
            "metadata": {"category": "security", "cwe": ["CWE-78"]},
            "message": "Calling C system()/popen() from Zig invokes a shell and risks command injection.",
            "paths": {"include": ["*.zig"]},
            "pattern-either": [{"pattern": "std.c.system(...)"}, {"pattern": "std.c.popen(...)"}],
            "fix": "Use std.process.Child with an explicit argument slice instead of a shell command."
        }),
        json!({
            "id": "otto.zig.weak-hash",
            "languages": ["generic"],
            "severity": "WARNING",
            "metadata": {"category": "security", "cwe": ["CWE-328"]},
            "message": "MD5 and SHA-1 are cryptographically broken hash algorithms.",
            "paths": {"include": ["*.zig"]},
            "pattern-either": [
                {"pattern": "std.crypto.hash.Md5"},
                {"pattern": "std.crypto.hash.Sha1"}
            ],
            "fix": "Use std.crypto.hash.sha2.Sha256 or std.crypto.hash.Blake3 instead."
        }),
        json!({
            "id": "otto.cpp.unbounded-input",
            "languages": ["cpp", "c"],
            "severity": "ERROR",
            "metadata": {"category": "security", "cwe": ["CWE-120"]},
            "message": "gets reads unchecked input into a fixed-size buffer.",
            "pattern-either": [{"pattern": "gets(...)"}, {"pattern": "std::gets(...)"}],
            "fix": "Use std::getline for strings or fgets with an explicit buffer length."
        }),
    ];
    for rule in builtins {
        if let Some(id) = rule["id"].as_str() {
            if seen_ids.insert(id.to_owned()) {
                retained.push(rule);
            }
        }
    }
    let mut descriptions = BTreeMap::new();
    for rule in &mut retained {
        if let Some(obj) = rule.as_object_mut() {
            // This product runs per-file analysis. Never enable custom or interfile options
            // from a remotely maintained ruleset implicitly; Otto's own pinned taint
            // options are applied afterwards by `with_scan_policy`.
            obj.remove("options");
        }
        if let Some(id) = rule["id"].as_str() {
            let cwe_raw = value_strings(&rule["metadata"]["cwe"]);
            let cwe = extract_cwe_ids(&cwe_raw);
            let ref_raw = value_strings(&rule["metadata"]["references"]);
            let references = sanitize_references(ref_raw, MAX_REFERENCES);
            let low_confidence = rule["metadata"]["confidence"]
                .as_str()
                .is_some_and(|c| c.eq_ignore_ascii_case("low"));
            descriptions.insert(
                id.to_owned(),
                Description {
                    message: text(
                        rule["message"]
                            .as_str()
                            .unwrap_or("Review the reported code."),
                        900,
                    ),
                    fix: text(
                        rule["fix"]
                            .as_str()
                            .unwrap_or("Review the matched line and follow the rule guidance."),
                        600,
                    ),
                    cwe,
                    references,
                    low_confidence,
                },
            );
        }
    }
    let config = json!({"rules": retained});
    Ok(Rules {
        digest: hex::encode(Sha256::digest(crate::store::encode(&config)?.as_bytes())),
        checked_at: crate::store::now(),
        schema_version: RULES_SCHEMA_VERSION,
        config,
        descriptions,
    })
}

pub(crate) async fn args(
    root: &Path,
    report: &Path,
    output: &Path,
    rules: &Rules,
    settings: &ScanSettings,
    excludes: &[String],
    selection: &Selection,
) -> Result<Vec<String>> {
    let config = output.join("rules.json");
    tokio::fs::write(&config, crate::store::encode(&rules.config)?)
        .await
        .map_err(io_error)?;
    let mut args = vec![
        "scan".into(),
        format!("--project-root={}", root.display()),
        format!("--config={}", config.display()),
        "--no-rewrite-rule-ids".into(),
        "--no-git-ignore".into(),
        "--no-progress-bar".into(),
        "--quiet".into(),
        "--json".into(),
        format!("--output={}", report.display()),
        format!("--jobs={}", settings.parallelism),
        format!("--max-memory={}", settings.memory_mib),
        "--timeout=5".into(),
        "--max-target-bytes=262144".into(),
        "--disable-nosem".into(),
    ];
    for excluded in BASE_EXCLUDED_DIRS
        .iter()
        .map(|s| s.to_string())
        .chain(excludes.iter().cloned())
    {
        args.push(format!("--exclude={excluded}"));
    }
    if let Selection::Files(files) = selection {
        args.extend(files.iter().map(|path| format!("--include=/{path}")));
    }
    args.push(root.to_string_lossy().into_owned());
    Ok(args)
}

pub(crate) fn parse(bytes: &[u8], root: &Path, rules: &Rules) -> Result<Vec<Finding>> {
    let report: Value = serde_json::from_slice(bytes)
        .map_err(|_| Error::internal_public("Opengrep returned an unreadable report."))?;
    if let Some(errors) = report["errors"].as_array().filter(|e| !e.is_empty()) {
        let oom_count = errors
            .iter()
            .filter(|e| {
                e["type"]
                    .as_str()
                    .is_some_and(|t| t.eq_ignore_ascii_case("Out of memory"))
            })
            .count();
        tracing::warn!(
            root = %root.display(),
            error_count = errors.len(),
            oom_count,
            "Opengrep reported engine errors during scan"
        );
    }
    let matches = report["results"]
        .as_array()
        .ok_or_else(|| Error::internal_public("Opengrep did not return findings."))?;
    Ok(matches
        .iter()
        .filter_map(|item| {
            let path = relative_path(item["path"].as_str()?, root)?;
            let rule = item["check_id"].as_str()?;
            let description = rules.descriptions.get(rule)?;
            let severity = match item["extra"]["severity"].as_str() {
                Some("ERROR" | "HIGH") => Severity::High,
                Some("WARNING" | "MEDIUM") => Severity::Medium,
                Some("INFO" | "LOW") => Severity::Low,
                _ => Severity::Unknown,
            };
            let line = item["start"]["line"].as_u64().filter(|line| *line > 0);
            let end_line = item["end"]["line"].as_u64().filter(|line| *line > 0);
            let reachability =
                crate::reachability::opengrep(&item["extra"]["dataflow_trace"], root);
            let root = root.to_string_lossy().into_owned();
            let identity = format!(
                "opengrep\\0{root}\\0{path}\\0{rule}\\0{line:?}\\0{}",
                item["start"]["col"]
            );
            let cve_ids = extract_cve_ids(&[rule, &description.message]);
            Some(Finding {
                fingerprint: hex::encode(Sha256::digest(identity.as_bytes())),
                engine: "opengrep".into(),
                check: Check::Sast,
                severity,
                root,
                path,
                line,
                end_line,
                sarif_source: None,
                rule: rule.into(),
                title: text(&description.message, 240),
                description: description.message.clone(),
                fix: description.fix.clone(),
                cve_ids,
                cwe_ids: description.cwe.clone(),
                package_name: None,
                installed_version: None,
                fixed_version: None,
                references: description.references.clone(),
                original_severity: None,
                relevance: description
                    .low_confidence
                    .then_some(FindingRelevance::LowConfidence),
                mitigation_reason: None,
                reachability,
                suppressions: Vec::new(),
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compiled_rules_remove_options_and_findings_use_only_static_descriptions() {
        let pack = json!({"rules": [
            {"id":"known", "languages":["rust"], "metadata":{
                "category":"security",
                "confidence":"HIGH",
                "cwe": "CWE-89: Improper Neutralization of Special Elements used in an SQL Command",
                "references": ["https://owasp.org/www-community/attacks/SQL_Injection", "javascript:alert(1)"]
            },
                "message":"Static guidance", "fix":"Static fix", "options":{"interfile":true}},
            {"id":"multi-cwe", "languages":["go"], "metadata":{
                "category":"security",
                "confidence":"MEDIUM",
                "cwe": ["CWE-22: Path Traversal", "CWE-73"],
                "references": "https://cwe.mitre.org/data/definitions/22.html"
            },
                "message":"Path traversal risk"},
            {"id":"low-conf", "languages":["go"], "metadata":{
                "category":"security",
                "confidence":"LOW",
                "cwe": "CWE-200"
            },
                "message":"Possible info leak"},
            {"id":"style", "languages":["rust"], "metadata":{"category":"style","confidence":"HIGH"}},
            {"id":"bp", "languages":["go"], "metadata":{"category":"best-practice","confidence":"HIGH"}}
        ]});
        let rules = compile_rules(&serde_json::to_vec(&pack).unwrap()).unwrap();
        assert_eq!(rules.schema_version, RULES_SCHEMA_VERSION);
        let selected = rules.config["rules"].as_array().unwrap();
        assert!(selected.iter().all(|rule| rule.get("options").is_none()));
        assert!(!rules.descriptions.contains_key("style"));
        assert!(!rules.descriptions.contains_key("bp"));
        assert!(rules.descriptions.contains_key("multi-cwe"));
        assert!(rules.descriptions["low-conf"].low_confidence);

        let report = json!({"results":[
            {"check_id":"known", "path":"src/lib.rs", "start":{"line":4,"col":2}, "end":{"line":9,"col":10},
                "extra":{"message":"Matched input", "fix":"Matched replacement", "severity":"ERROR"}},
            {"check_id":"multi-cwe", "path":"pkg/fs.go", "start":{"line":12,"col":1}, "end":{"line":15,"col":5},
                "extra":{"severity":"WARNING"}},
            {"check_id":"low-conf", "path":"pkg/info.go", "start":{"line":20,"col":1},
                "extra":{"severity":"INFO"}},
            {"check_id":"style", "path":"src/lib.rs"},
            {"check_id":"known", "path":"../outside.rs"}
        ]});
        let findings = parse(
            &serde_json::to_vec(&report).unwrap(),
            Path::new("/project"),
            &rules,
        )
        .unwrap();
        assert_eq!(findings.len(), 3);
        assert_eq!(findings[0].line, Some(4));
        assert_eq!(findings[0].end_line, Some(9));
        assert_eq!(findings[0].severity, Severity::High);
        assert_eq!(findings[0].description, "Static guidance");
        assert_eq!(findings[0].fix, "Static fix");
        assert_eq!(findings[0].cwe_ids, vec!["CWE-89"]);
        assert_eq!(findings[0].relevance, None);
        assert_eq!(
            findings[0].references,
            vec!["https://owasp.org/www-community/attacks/SQL_Injection"]
        );
        assert_eq!(findings[1].cwe_ids, vec!["CWE-22", "CWE-73"]);
        assert_eq!(findings[1].relevance, None);
        assert_eq!(
            findings[1].references,
            vec!["https://cwe.mitre.org/data/definitions/22.html"]
        );
        assert_eq!(findings[2].cwe_ids, vec!["CWE-200"]);
        assert_eq!(findings[2].relevance, Some(FindingRelevance::LowConfidence));
    }

    #[test]
    fn legacy_cached_rules_without_cwe_or_references_deserialize_cleanly() {
        let legacy = json!({
            "digest": "abc",
            "checked_at": "2026-01-01T00:00:00Z",
            "config": {"rules": []},
            "descriptions": {
                "r1": {"message": "Old msg", "fix": "Old fix"}
            }
        });
        let parsed: Rules = serde_json::from_value(legacy).unwrap();
        assert_eq!(parsed.schema_version, 0);
        assert!(parsed.descriptions["r1"].cwe.is_empty());
        assert!(parsed.descriptions["r1"].references.is_empty());
        assert!(!parsed.descriptions["r1"].low_confidence);
    }

    #[test]
    fn multi_pack_merges_deduplicates_and_tolerates_malformed_secondary_packs() {
        let primary = serde_json::to_vec(&json!({"rules": [
            {"id": "shared.sql", "languages": ["go"], "metadata": {"category": "security"}, "message": "Primary SQL msg"},
            {"id": "default.only", "languages": ["rust"], "metadata": {"category": "security"}, "message": "Default rule"}
        ]}))
        .unwrap();
        let owasp = serde_json::to_vec(&json!({"rules": [
            {"id": "shared.sql", "languages": ["go"], "metadata": {"category": "security"}, "message": "Duplicate SQL msg"},
            {"id": "owasp.ssrf", "languages": ["typescript"], "metadata": {"category": "security", "cwe": "CWE-918"}, "message": "SSRF risk"}
        ]}))
        .unwrap();
        let golang = serde_json::to_vec(&json!({"rules": [
            {"id": "go.crypto.md5", "languages": ["go"], "metadata": {"category": "security", "cwe": "CWE-327"}, "message": "Weak MD5 hash"},
            {"id": "go.style.skip", "languages": ["go"], "metadata": {"category": "style"}, "message": "Style only"}
        ]}))
        .unwrap();
        let broken = b":::not valid yaml::: [".to_vec();

        let rules = compile_rules_multi(&[primary, broken, owasp, golang]).unwrap();
        assert_eq!(rules.schema_version, RULES_SCHEMA_VERSION);
        assert_eq!(rules.descriptions["shared.sql"].message, "Primary SQL msg");
        assert!(rules.descriptions.contains_key("default.only"));
        assert!(rules.descriptions.contains_key("owasp.ssrf"));
        assert!(rules.descriptions.contains_key("go.crypto.md5"));
        assert!(!rules.descriptions.contains_key("go.style.skip"));
        // Verify no duplicate rule IDs in compiled config array.
        let ids: Vec<&str> = rules.config["rules"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|r| r["id"].as_str())
            .collect();
        let unique: HashSet<&str> = ids.iter().copied().collect();
        assert_eq!(ids.len(), unique.len());
    }

    #[test]
    fn scan_policy_sets_taint_options_only_on_taint_rules_and_changes_digest() {
        let pack = json!({"rules": [
            {"id":"java.taint", "mode":"taint", "languages":["java"],
                "metadata":{"category":"security"}, "options":{"interfile":true},
                "pattern-sources":[{"pattern":"source()"}], "pattern-sinks":[{"pattern":"sink(...)"}]},
            {"id":"java.search", "languages":["java"], "metadata":{"category":"security"},
                "pattern":"bad(...)"}
        ]});
        let compiled = compile_rules(&serde_json::to_vec(&pack).unwrap()).unwrap();
        let raw_digest = compiled.digest.clone();
        let rules = with_scan_policy(compiled).unwrap();
        let by_id = |id: &str| {
            rules.config["rules"]
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["id"] == id)
                .unwrap()
                .clone()
        };
        let taint = by_id("java.taint");
        assert_eq!(taint["options"], taint_policy_options());
        assert!(taint["options"].get("interfile").is_none());
        assert!(by_id("java.search").get("options").is_none());
        assert_ne!(rules.digest, raw_digest);
        // Idempotent: re-applying to already-policed rules (e.g. a cached copy) is stable.
        let again = with_scan_policy(rules.clone()).unwrap();
        assert_eq!(again.digest, rules.digest);
        assert_eq!(again.config, rules.config);
    }

    #[test]
    fn broken_cipher_rules_gain_cwe_327_and_key_size_rules_do_not() {
        let mut des = vec!["CWE-326".to_string()];
        normalize_cwes(
            "java.lang.security.audit.crypto.des-is-deprecated.des-is-deprecated",
            &mut des,
        );
        assert_eq!(des, vec!["CWE-326", "CWE-327"]);
        let mut desede = vec!["CWE-326".to_string()];
        normalize_cwes("x.desede-is-deprecated", &mut desede);
        assert_eq!(desede, vec!["CWE-326", "CWE-327"]);
        let mut rc4 = vec!["CWE-326".to_string()];
        normalize_cwes("go.crypto.use_of_rc4", &mut rc4);
        assert_eq!(rc4, vec!["CWE-326", "CWE-327"]);
        for id in [
            "java.lang.security.audit.crypto.weak-rsa.use-of-weak-rsa-key",
            "java.lang.security.audit.blowfish-insufficient-key-size.blowfish-insufficient-key-size",
            "java.lang.security.audit.weak-ssl-context.weak-ssl-context",
            // "des" must be a whole token, not a substring.
            "java.lang.security.audit.design-description",
        ] {
            let mut cwe = vec!["CWE-326".to_string()];
            normalize_cwes(id, &mut cwe);
            assert_eq!(cwe, vec!["CWE-326"], "{id}");
        }
        // Only 326-tagged rules are touched, and 327 is never duplicated.
        let mut other = vec!["CWE-89".to_string()];
        normalize_cwes("x.des-sql", &mut other);
        assert_eq!(other, vec!["CWE-89"]);
        let mut both = vec!["CWE-326".to_string(), "CWE-327".to_string()];
        normalize_cwes("x.des-is-deprecated", &mut both);
        assert_eq!(both, vec!["CWE-326", "CWE-327"]);
    }

    #[test]
    fn findings_carry_normalized_cwes_from_policed_rules() {
        let pack = json!({"rules": [
            {"id":"java.crypto.des-is-deprecated", "languages":["java"], "metadata":{
                "category":"security", "cwe":"CWE-326: Inadequate Encryption Strength"},
                "message":"DES is deprecated", "pattern":"DES"}
        ]});
        let rules =
            with_scan_policy(compile_rules(&serde_json::to_vec(&pack).unwrap()).unwrap()).unwrap();
        let report = json!({"results":[
            {"check_id":"java.crypto.des-is-deprecated", "path":"src/A.java",
                "start":{"line":3,"col":1}, "end":{"line":3,"col":9}, "extra":{"severity":"WARNING"}}
        ]});
        let findings = parse(
            &serde_json::to_vec(&report).unwrap(),
            Path::new("/project"),
            &rules,
        )
        .unwrap();
        assert_eq!(findings[0].cwe_ids, vec!["CWE-326", "CWE-327"]);
    }

    #[test]
    fn tsal_demotes_only_superseded_low_conf_audit_rules_with_overlapping_tech() {
        let pack = json!({"rules": [
            // Generic Java SQLi taint rule (no framework restriction) supersedes generic audit rule.
            {"id":"java.lang.tainted-sql-string", "mode":"taint", "languages":["java"],
                "metadata":{"category":"security", "subcategory":["vuln"], "confidence":"MEDIUM",
                    "technology":["java"], "cwe":"CWE-89: SQL Injection"},
                "pattern-sources":[{"pattern":"req.getParameter(...)"}],
                "pattern-sinks":[{"pattern":"stmt.execute(...)"}]},
            // Framework-specific (spring-only) XSS taint rule MUST NOT supersede generic audit rule.
            {"id":"java.spring.tainted-xss", "mode":"taint", "languages":["java"],
                "metadata":{"category":"security", "subcategory":["vuln"], "confidence":"MEDIUM",
                    "technology":["java","spring"], "cwe":"CWE-79: XSS"},
                "pattern-sources":[{"pattern":"req.getParameter(...)"}],
                "pattern-sinks":[{"pattern":"resp.getWriter().print(...)"}]},
            // Same language + CWE + generic technology -> superseded LOW audit rule.
            {"id":"java.lang.security.audit.sqli.jdbc-sqli", "languages":["java"],
                "metadata":{"category":"security", "subcategory":["audit"], "confidence":"LOW",
                    "technology":["java"], "cwe":"CWE-89: SQL Injection"},
                "pattern":"stmt.execute(...)"},
            // Generic XSS audit rule must NOT be demoted by a Spring-only taint rule.
            {"id":"java.lang.security.audit.xss.generic-xss", "languages":["java"],
                "metadata":{"category":"security", "subcategory":["audit"], "confidence":"LOW",
                    "technology":["java"], "cwe":"CWE-79: XSS"},
                "pattern":"resp.getWriter().print(...)"},
            // Same language + CWE but disjoint framework technology -> NOT superseded.
            {"id":"java.hibernate.audit.hql-sqli", "languages":["java"],
                "metadata":{"category":"security", "subcategory":["audit"], "confidence":"LOW",
                    "technology":["hibernate"], "cwe":"CWE-89: SQL Injection"},
                "pattern":"session.createQuery(...)"},
            // LOW confidence audit rule for CWE-330 with NO taint rule -> MUST stay Applicable.
            {"id":"java.lang.security.audit.weak-random", "languages":["java"],
                "metadata":{"category":"security", "subcategory":["audit"], "confidence":"LOW",
                    "technology":["java"], "cwe":"CWE-330: Insufficient Randomness"},
                "pattern":"new Random()"}
        ]});
        let rules =
            with_scan_policy(compile_rules(&serde_json::to_vec(&pack).unwrap()).unwrap()).unwrap();
        let report = json!({"results":[
            {"check_id":"java.lang.security.audit.sqli.jdbc-sqli", "path":"src/A.java",
                "start":{"line":10,"col":1}, "end":{"line":10,"col":20}, "extra":{"severity":"WARNING"}},
            {"check_id":"java.lang.security.audit.xss.generic-xss", "path":"src/A.java",
                "start":{"line":15,"col":1}, "end":{"line":15,"col":20}, "extra":{"severity":"WARNING"}},
            {"check_id":"java.hibernate.audit.hql-sqli", "path":"src/A.java",
                "start":{"line":20,"col":1}, "end":{"line":20,"col":20}, "extra":{"severity":"WARNING"}},
            {"check_id":"java.lang.security.audit.weak-random", "path":"src/A.java",
                "start":{"line":30,"col":1}, "end":{"line":30,"col":20}, "extra":{"severity":"WARNING"}}
        ]});
        let findings = parse(
            &serde_json::to_vec(&report).unwrap(),
            Path::new("/project"),
            &rules,
        )
        .unwrap();
        let rel_of = |id: &str| {
            findings
                .iter()
                .find(|f| f.rule == id)
                .expect("finding present")
                .relevance
        };
        assert_eq!(
            rel_of("java.lang.security.audit.sqli.jdbc-sqli"),
            Some(FindingRelevance::LowConfidence)
        );
        assert_eq!(rel_of("java.lang.security.audit.xss.generic-xss"), None);
        assert_eq!(rel_of("java.hibernate.audit.hql-sqli"), None);
        assert_eq!(rel_of("java.lang.security.audit.weak-random"), None);
    }

    #[test]
    fn normalize_cwes_adds_mitre_parents_and_weak_hash_cwe_328() {
        let mut path = vec!["CWE-23".to_string()];
        normalize_cwes("java.io.relative-path", &mut path);
        assert_eq!(path, vec!["CWE-23", "CWE-22"]);

        let mut xss = vec!["CWE-80".to_string()];
        normalize_cwes("java.web.xss", &mut xss);
        assert_eq!(xss, vec!["CWE-80", "CWE-79"]);

        let mut hash = vec!["CWE-327".to_string()];
        normalize_cwes("java.lang.security.audit.crypto.use-of-md5", &mut hash);
        assert_eq!(hash, vec!["CWE-327", "CWE-328"]);

        // Cipher rule under CWE-327 must NOT gain CWE-328.
        let mut cipher = vec!["CWE-327".to_string()];
        normalize_cwes("java.lang.security.audit.crypto.ecb-cipher", &mut cipher);
        assert_eq!(cipher, vec!["CWE-327"]);
    }

    #[test]
    fn secondary_registries_include_expanded_packs_and_compile_retains_them() {
        for expected in [
            "https://semgrep.dev/c/p/owasp-top-ten",
            "https://semgrep.dev/c/p/golang",
            "https://semgrep.dev/c/p/rust",
            "https://semgrep.dev/c/p/csharp",
            "https://semgrep.dev/c/p/c",
            "https://semgrep.dev/c/p/typescript",
            "https://semgrep.dev/c/p/nodejs",
            "https://semgrep.dev/c/p/python",
            "https://semgrep.dev/c/p/jwt",
            "https://semgrep.dev/c/p/github-actions",
        ] {
            assert!(
                SECONDARY_REGISTRIES.contains(&expected),
                "missing secondary registry pack: {expected}"
            );
        }
        assert_eq!(RULES_SCHEMA_VERSION, 4);
        assert_eq!(SCAN_POLICY, "otto-sast-policy-3");

        let pack = serde_json::to_vec(&json!({"rules": [
            {"id": "ts.xss", "languages": ["typescript"], "metadata": {"category": "security", "cwe": "CWE-79"}, "message": "TS XSS"},
            {"id": "node.eval", "languages": ["javascript"], "metadata": {"category": "security", "cwe": "CWE-95"}, "message": "Node eval"},
            {"id": "py.sqli", "languages": ["python"], "metadata": {"category": "security", "cwe": "CWE-89"}, "message": "Python SQLi"},
            {"id": "jwt.none-alg", "languages": ["typescript", "python"], "metadata": {"category": "security", "cwe": "CWE-347"}, "message": "JWT none algorithm"},
            {"id": "gha.script-injection", "languages": ["yaml"], "metadata": {"category": "security", "cwe": "CWE-94"}, "message": "GHA script injection"},
            {"id": "node.pkg-json", "languages": ["json"], "metadata": {"category": "security", "cwe": "CWE-829"}, "message": "Unsafe package.json script"}
        ]}))
        .unwrap();
        let rules = compile_rules(&pack).unwrap();
        for id in [
            "ts.xss",
            "node.eval",
            "py.sqli",
            "jwt.none-alg",
            "gha.script-injection",
            "node.pkg-json",
        ] {
            assert!(
                rules.descriptions.contains_key(id),
                "expected expanded pack rule {id} to be retained"
            );
        }
    }
}
