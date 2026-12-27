use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use globset::GlobSet;
use otto_core::{Error, Result};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::download::{io_error, upstream};
use crate::engine::{fresh, read_json, write_json, BASE_EXCLUDED_DIRS};
use crate::incremental::{exclude_globs_for_patterns, include_safe, open_file, Selection};
use crate::report::{
    extract_cve_ids, extract_cwe_ids, relative_path, sanitize_references, text, MAX_REFERENCES,
};
use crate::{Check, Finding, FindingRelevance, ScanSettings, Severity};

const REGISTRY: &str = "https://semgrep.dev/c/p/default";
const SECONDARY_REGISTRIES: &[&str] = &[
    "https://semgrep.dev/c/p/owasp-top-ten",
    "https://semgrep.dev/c/p/security-audit",
    "https://semgrep.dev/c/p/java",
    "https://semgrep.dev/c/p/javascript",
    "https://semgrep.dev/c/p/typescript",
    "https://semgrep.dev/c/p/nodejs",
    "https://semgrep.dev/c/p/expressjs",
    "https://semgrep.dev/c/p/react",
    "https://semgrep.dev/c/p/python",
    "https://semgrep.dev/c/p/django",
    "https://semgrep.dev/c/p/flask",
    "https://semgrep.dev/c/p/golang",
    "https://semgrep.dev/c/p/rust",
    "https://semgrep.dev/c/p/csharp",
    "https://semgrep.dev/c/p/c",
    "https://semgrep.dev/c/p/jwt",
    "https://semgrep.dev/c/p/xss",
    "https://semgrep.dev/c/p/sql-injection",
    "https://semgrep.dev/c/p/command-injection",
    "https://semgrep.dev/c/p/github-actions",
];
const MAX_PACK_BYTES: usize = 8 * 1024 * 1024;
const RULES_SCHEMA_VERSION: u8 = 5;

type CachedRulesEntry = (SystemTime, u64, Rules);

fn rules_mem_cache() -> &'static Mutex<HashMap<PathBuf, CachedRulesEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedRulesEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

async fn file_stamp(path: &Path) -> Option<(SystemTime, u64)> {
    let meta = tokio::fs::metadata(path).await.ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

fn cache_policed_rules(path: &Path, stamp: Option<(SystemTime, u64)>, rules: &Rules) {
    let Some((modified, len)) = stamp else {
        return;
    };
    if let Ok(mut guard) = rules_mem_cache().lock() {
        if guard.len() >= 8 {
            guard.clear();
        }
        guard.insert(path.to_path_buf(), (modified, len, rules.clone()));
    }
}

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
    /// The rule pack, with each rule's metadata.
    pub(crate) fn config(&self) -> &Value {
        &self.config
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
    let stamp = file_stamp(&path).await;
    if let Some((modified, len)) = stamp {
        if let Ok(guard) = rules_mem_cache().lock() {
            if let Some((cached_mod, cached_len, cached_rules)) = guard.get(&path) {
                if *cached_mod == modified
                    && *cached_len == len
                    && cached_rules.schema_version >= RULES_SCHEMA_VERSION
                    && fresh(&cached_rules.checked_at, 24)
                {
                    return Ok(cached_rules.clone());
                }
            }
        }
    }
    let current: Option<Rules> = read_json(&path).await;
    if current.as_ref().is_some_and(|rules| {
        rules.schema_version >= RULES_SCHEMA_VERSION && fresh(&rules.checked_at, 24)
    }) {
        let policed = with_scan_policy(current.expect("cached rules"))?;
        cache_policed_rules(&path, stamp, &policed);
        return Ok(policed);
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
            let new_stamp = file_stamp(&path).await;
            let policed = with_scan_policy(rules)?;
            cache_policed_rules(&path, new_stamp, &policed);
            Ok(policed)
        }
        Err(error) => {
            let policed = with_scan_policy(current.ok_or(error)?)?;
            cache_policed_rules(&path, stamp, &policed);
            Ok(policed)
        }
    }
}

/// Bumped whenever [`with_scan_policy`] changes what a scan runs or reports, so cached
/// per-file results keyed on the rules digest are not reused across policies.
const SCAN_POLICY: &str = "otto-sast-policy-7";

/// Tight default `paths.include` globs for upstream `languages: ["generic"]` rules that omit
/// `paths.include` and would otherwise spacegrep-scan every file of every extension in a repo.
fn default_generic_paths_include(id: &str) -> Option<&'static [&'static str]> {
    if id.starts_with("python.django.security.audit.xss.template-") {
        Some(&["*.html", "*.htm", "*.djhtml"])
    } else if id.starts_with("java.spring.security.audit.spring-actuator-non-health-enabled") {
        Some(&["*.properties", "*.yml", "*.yaml"])
    } else if id.starts_with("generic.ci.security.bash-reverse-shell") {
        Some(&[
            "*.sh",
            "*.bash",
            ".github/**",
            "**/.gitlab-ci.yml",
            "**/Jenkinsfile*",
            "**/Makefile",
        ])
    } else {
        None
    }
}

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
            let is_generic = rule["languages"].as_array().is_some_and(|langs| {
                langs
                    .iter()
                    .filter_map(Value::as_str)
                    .any(|l| l.eq_ignore_ascii_case("generic"))
            });
            if is_generic && value_strings(&rule["paths"]["include"]).is_empty() {
                if let Some(includes) = rule["id"].as_str().and_then(default_generic_paths_include)
                {
                    if let Some(obj) = rule.as_object_mut() {
                        let paths = obj.entry("paths").or_insert_with(|| json!({}));
                        if let Some(paths_obj) = paths.as_object_mut() {
                            paths_obj.insert("include".into(), json!(includes));
                        }
                    }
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

/// Largest file Opengrep reads; it ignores bigger ones.
const MAX_TARGET_BYTES: u64 = 262_144;
/// Smaller files are quick to scan, so they are scanned whatever they look like.
const MIN_BUNDLE_BYTES: u64 = 8 * 1024;
/// People don't write lines this long; minifiers write little else.
const LONG_LINE_BYTES: usize = 300;
/// The excluded paths travel on Opengrep's command line, which has a size limit.
const MAX_BUNDLE_PATH_BYTES: usize = 256 * 1024;

/// Whether `bytes` is minified JavaScript: at least 90% of it sits on very long lines, and
/// those lines are code. An icon, a word table or an encoded file also makes a long line,
/// but holds almost no parentheses or semicolons.
fn is_bundle(bytes: &[u8]) -> bool {
    let (mut long, mut code) = (0usize, 0usize);
    for line in bytes.split(|byte| *byte == b'\n') {
        if line.len() >= LONG_LINE_BYTES {
            long += line.len();
            code += line
                .iter()
                .filter(|byte| matches!(byte, b'(' | b')' | b';'))
                .count();
        }
    }
    long > 0 && long * 10 >= bytes.len() * 9 && code * 100 >= long * 3
}

/// The size of the file at `relative` when it is a bundle, `None` for everything else.
fn bundle_size(root: &Path, relative: &str) -> Option<u64> {
    let extension = Path::new(relative).extension()?.to_str()?;
    if !matches!(extension, "js" | "mjs" | "cjs") || !include_safe(relative) {
        return None;
    }
    let file = open_file(&root.join(relative)).ok()?;
    let size = file.metadata().ok()?.len();
    if !(MIN_BUNDLE_BYTES..=MAX_TARGET_BYTES).contains(&size) {
        return None;
    }
    let mut bytes = Vec::with_capacity(size as usize);
    file.take(MAX_TARGET_BYTES).read_to_end(&mut bytes).ok()?;
    is_bundle(&bytes).then_some(size)
}

/// Language/extension/manifest inventory + minified bundles discovered in ONE filesystem pass.
#[derive(Default)]
struct RootScanInventory {
    bundles: Vec<String>,
    present_langs: HashSet<&'static str>,
    present_exts: HashSet<String>,
    present_filenames: HashSet<String>,
    has_ci_files: bool,
    /// Present when root `package.json` declares non-empty deps and is NOT a workspace root.
    js_deps: Option<HashSet<String>>,
    /// Lowercased `go.mod` text when root `go.mod` exists with `require`.
    go_deps: Option<String>,
    /// Lowercased Python dependency manifest text when present and non-empty.
    py_deps: Option<String>,
    /// Lowercased Java `pom.xml`/`build.gradle*` text when present and non-empty.
    java_deps: Option<String>,
    any_file: bool,
}

fn record_path_languages(
    relative: &str,
    present_langs: &mut HashSet<&'static str>,
    present_exts: &mut HashSet<String>,
    present_filenames: &mut HashSet<String>,
    has_ci_files: &mut bool,
) {
    let path = Path::new(relative);
    let rel_lower = relative.to_ascii_lowercase();
    if rel_lower.contains(".github/workflows/")
        || rel_lower.ends_with(".gitlab-ci.yml")
        || rel_lower.contains(".circleci/")
        || rel_lower.ends_with("jenkinsfile")
    {
        *has_ci_files = true;
    }
    let fname = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !fname.is_empty() {
        present_filenames.insert(fname.clone());
    }
    if fname == "dockerfile" || fname.starts_with("dockerfile.") || fname.ends_with(".dockerfile") {
        present_langs.insert("dockerfile");
    }
    match path.extension().and_then(|e| e.to_str()) {
        Some(ext_raw) => {
            let ext = ext_raw.to_ascii_lowercase();
            match ext.as_str() {
                "js" | "jsx" | "mjs" | "cjs" => {
                    present_langs.extend(["javascript", "js"]);
                }
                "ts" | "tsx" | "mts" | "cts" => {
                    present_langs.extend(["typescript", "ts", "javascript", "js"]);
                }
                "svelte" | "vue" => {
                    present_langs.extend(["javascript", "js", "typescript", "ts", "html"]);
                }
                "py" | "pyw" | "pyi" => {
                    present_langs.extend(["python", "py"]);
                }
                "go" => {
                    present_langs.extend(["go", "golang"]);
                }
                "java" => {
                    present_langs.insert("java");
                }
                "kt" | "kts" => {
                    present_langs.extend(["kotlin", "kt"]);
                }
                "cs" | "csx" => {
                    present_langs.extend(["csharp", "c#"]);
                }
                "cshtml" | "razor" => {
                    present_langs.extend(["csharp", "c#", "html"]);
                }
                "rs" => {
                    present_langs.insert("rust");
                }
                "c" => {
                    present_langs.insert("c");
                }
                "h" => {
                    present_langs.extend(["c", "cpp", "c++"]);
                }
                "cc" | "cpp" | "cxx" | "hpp" | "hxx" | "hh" => {
                    present_langs.extend(["cpp", "c++", "c"]);
                }
                "rb" => {
                    present_langs.insert("ruby");
                }
                "php" => {
                    present_langs.insert("php");
                }
                "swift" => {
                    present_langs.insert("swift");
                }
                "scala" => {
                    present_langs.insert("scala");
                }
                "html" | "htm" | "xhtml" | "jinja" | "jinja2" | "j2" | "ejs" | "hbs"
                | "handlebars" | "pug" | "jsp" | "erb" | "twig" | "njk" => {
                    present_langs.insert("html");
                }
                "xml" | "xsd" | "xsl" | "xslt" | "plist" | "svg" | "csproj" | "vbproj"
                | "fsproj" | "props" | "targets" | "config" => {
                    present_langs.insert("xml");
                }
                "yml" | "yaml" => {
                    present_langs.insert("yaml");
                }
                "json" | "jsonc" => {
                    present_langs.insert("json");
                }
                "sh" | "bash" | "zsh" | "ksh" => {
                    present_langs.extend(["bash", "sh"]);
                }
                "tf" | "tfvars" | "hcl" => {
                    present_langs.extend(["hcl", "terraform"]);
                }
                _ => {}
            }
            present_exts.insert(ext);
        }
        None => {
            // Extensionless scripts can be Python or shell.
            present_langs.extend(["python", "py", "bash", "sh"]);
        }
    }
}

fn collect_package_json_deps(path: &Path, deps: &mut HashSet<String>) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    let Ok(pkg) = serde_json::from_str::<Value>(&text) else {
        return false;
    };
    for section in [
        "dependencies",
        "devDependencies",
        "peerDependencies",
        "optionalDependencies",
    ] {
        if let Some(obj) = pkg.get(section).and_then(Value::as_object) {
            for k in obj.keys() {
                deps.insert(k.to_ascii_lowercase());
            }
        }
    }
    pkg.get("workspaces").is_some()
}

#[allow(clippy::disallowed_methods)] // SAST workspace inventory runs inside `spawn_blocking`
fn load_root_manifests(root: &Path, inv: &mut RootScanInventory) {
    // JS/TS: root `package.json`, plus immediate workspace member `package.json` files when
    // `workspaces` or `pnpm-workspace.yaml` is present so monorepos keep accurate framework pruning.
    let mut deps = HashSet::new();
    let has_workspaces = collect_package_json_deps(&root.join("package.json"), &mut deps)
        || root.join("pnpm-workspace.yaml").is_file();
    if has_workspaces {
        let mut found_member = false;
        for dir in ["packages", "apps", "libs", "services", "tools"] {
            let Ok(rd) = std::fs::read_dir(root.join(dir)) else {
                continue;
            };
            for entry in rd.flatten() {
                let p = entry.path().join("package.json");
                if p.is_file() {
                    collect_package_json_deps(&p, &mut deps);
                    found_member = true;
                }
            }
        }
        // Only apply JS framework pruning on workspaces if we actually read member manifests.
        if found_member && !deps.is_empty() {
            inv.js_deps = Some(deps);
        }
    } else if !deps.is_empty() {
        inv.js_deps = Some(deps);
    }
    // Go: root `go.mod` when it has `require` directives.
    if let Ok(text) = std::fs::read_to_string(root.join("go.mod")) {
        let lower = text.to_ascii_lowercase();
        if lower.contains("require") {
            inv.go_deps = Some(lower);
        }
    }
    // Python: requirements*.txt / pyproject.toml / Pipfile.
    let mut py_text = String::new();
    for name in [
        "requirements.txt",
        "requirements-dev.txt",
        "pyproject.toml",
        "Pipfile",
    ] {
        if let Ok(text) = std::fs::read_to_string(root.join(name)) {
            py_text.push_str(&text.to_ascii_lowercase());
            py_text.push('\n');
        }
    }
    if !py_text.trim().is_empty() {
        inv.py_deps = Some(py_text);
    }
    // Java: pom.xml / build.gradle / build.gradle.kts.
    let mut java_text = String::new();
    for name in ["pom.xml", "build.gradle", "build.gradle.kts"] {
        if let Ok(text) = std::fs::read_to_string(root.join(name)) {
            java_text.push_str(&text.to_ascii_lowercase());
            java_text.push('\n');
        }
    }
    if !java_text.trim().is_empty() {
        inv.java_deps = Some(java_text);
    }
}

fn generic_path_pattern_matches(pat: &str, inv: &RootScanInventory) -> bool {
    let p = pat.trim().to_ascii_lowercase();
    if p.is_empty() {
        return false;
    }
    // Strip leading `**/` so `**/*.erb`, `**/bunfig.toml`, `**/.npmrc` match cleanly.
    let stripped = p.strip_prefix("**/").unwrap_or(&p);
    // Exact extension glob: `*.ext`
    if let Some(ext) = stripped
        .strip_prefix("*.")
        .filter(|e| !e.contains(['/', '*', '?']))
    {
        return inv.present_exts.contains(ext);
    }
    // Directory path glob like `sites-available/*`, `sites-enabled/*`, or `.github/**`
    if stripped.contains('/') {
        if stripped.starts_with(".github/") {
            return inv.has_ci_files;
        }
        let leaf = stripped.rsplit('/').next().unwrap_or("");
        if let Some(ext) = leaf
            .strip_prefix("*.")
            .filter(|e| !e.contains(['/', '*', '?']))
        {
            return inv.present_exts.contains(ext);
        }
        if let Some(prefix) = leaf.strip_suffix('*') {
            if !prefix.is_empty() && !prefix.contains('*') {
                return inv.present_filenames.iter().any(|f| f.starts_with(prefix));
            }
        }
        if !leaf.is_empty() && !leaf.contains('*') {
            return inv.present_filenames.contains(leaf);
        }
        return stripped.contains("nginx")
            && (inv.present_exts.contains("conf")
                || inv.present_exts.contains("vhost")
                || inv.present_filenames.iter().any(|f| f.contains("nginx")));
    }
    // Substring glob like `*conf*`, `*nginx*`, `*web.config*`, `*sbt*`
    if let Some(mid) = stripped.strip_prefix('*').and_then(|s| s.strip_suffix('*')) {
        if !mid.is_empty() && !mid.contains('*') {
            return inv.present_filenames.iter().any(|f| f.contains(mid));
        }
    }
    // Suffix glob like `*properties`, `*androidmanifest.xml`, `*web.config`
    if let Some(suffix) = stripped.strip_prefix('*') {
        if !suffix.is_empty() && !suffix.contains('*') {
            return inv.present_filenames.iter().any(|f| f.ends_with(suffix));
        }
    }
    // Prefix glob like `jenkinsfile*`
    if let Some(prefix) = stripped.strip_suffix('*') {
        if !prefix.is_empty() && !prefix.contains('*') {
            return inv.present_filenames.iter().any(|f| f.starts_with(prefix));
        }
    }
    // Exact filename like `bunfig.toml`, `.npmrc`, `pyproject.toml`
    if !stripped.contains('*') {
        return inv.present_filenames.contains(stripped);
    }
    false
}

fn generic_rule_matches_inventory(rule: &Value, inv: &RootScanInventory) -> bool {
    let id = rule["id"].as_str().unwrap_or("").to_ascii_lowercase();
    // Redundant with `otto-secrets`, `gitleaks`, and `trivy` secret scanners (which are 100x faster).
    if id.starts_with("generic.secrets.") {
        return false;
    }
    // Check nginx before `paths.include` so `*conf*` never triggers on `tsconfig.json` / `vite.config.ts`.
    if id.starts_with("generic.nginx.") {
        return inv.present_exts.contains("conf")
            || inv.present_exts.contains("vhost")
            || inv.present_filenames.iter().any(|f| f.contains("nginx"));
    }
    let includes = value_strings(&rule["paths"]["include"]);
    if !includes.is_empty() {
        return includes
            .iter()
            .any(|pat| generic_path_pattern_matches(pat, inv));
    }
    // Rules with empty `paths.include` must match their domain/language prefix instead of
    // spacegrep-scanning every file in unrelated repositories.
    if id.starts_with("java.") {
        return inv.present_langs.contains("java");
    }
    if id.starts_with("python.") {
        return inv.present_langs.contains("python");
    }
    if id.starts_with("ruby.") {
        return inv.present_langs.contains("ruby");
    }
    if id.starts_with("go.") {
        return inv.present_langs.contains("go");
    }
    if id.starts_with("csharp.") {
        return inv.present_langs.contains("csharp");
    }
    if id.starts_with("scala.") {
        return inv.present_langs.contains("scala");
    }
    if id.starts_with("javascript.") || id.starts_with("typescript.") {
        return inv.present_langs.contains("javascript")
            || inv.present_langs.contains("typescript");
    }
    if id.starts_with("html.") {
        return inv.present_langs.contains("html");
    }
    if id.starts_with("generic.ci.") {
        return inv.has_ci_files
            || inv.present_exts.contains("sh")
            || inv.present_exts.contains("bash")
            || inv.present_filenames.contains("makefile");
    }
    false
}

/// Matches a package dependency name against a framework/library alias on package/token
/// boundaries so short aliases like `"ejs"` never false-match unrelated scopes like
/// `"@sveltejs/vite-plugin-svelte"`.
fn dep_matches_alias(dep: &str, alias: &str) -> bool {
    if dep == alias {
        return true;
    }
    if alias.starts_with('@') {
        return dep.starts_with(alias);
    }
    if dep.ends_with(&format!("/{alias}")) {
        return true;
    }
    dep.starts_with(&format!("{alias}-"))
        || dep.ends_with(&format!("-{alias}"))
        || dep.contains(&format!("-{alias}-"))
        || dep.contains(&format!("/{alias}-"))
        || dep.starts_with(&format!("@{alias}/"))
}

/// Returns `false` ONLY when a rule is explicitly scoped to specific framework/library
/// `metadata.technology` tags (or `<lang>.<framework>.*` rule id), the root has a non-empty
/// manifest for that ecosystem, and NONE of the rule's required frameworks appear in that manifest.
fn rule_technology_matches_manifests(rule: &Value, inv: &RootScanInventory) -> bool {
    let mut techs: Vec<String> = value_strings(&rule["metadata"]["technology"])
        .into_iter()
        .map(|s| s.to_ascii_lowercase())
        .collect();
    if let Some(id_fw) = rule["id"].as_str().and_then(|id| id.split('.').nth(1)) {
        let fw = id_fw.to_ascii_lowercase();
        if !matches!(
            fw.as_str(),
            "lang"
                | "browser"
                | "audit"
                | "security"
                | "best-practice"
                | "correctness"
                | "portability"
        ) && !techs.contains(&fw)
        {
            techs.push(fw);
        }
    }
    if techs.is_empty() {
        return true;
    }
    let langs: Vec<String> = rule["languages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_ascii_lowercase)
        .collect();
    let id_lower = rule["id"].as_str().unwrap_or("").to_ascii_lowercase();
    let is_js = langs
        .iter()
        .any(|l| matches!(l.as_str(), "javascript" | "typescript" | "js" | "ts"))
        || id_lower.starts_with("javascript.")
        || id_lower.starts_with("typescript.");
    let is_go =
        langs.iter().any(|l| matches!(l.as_str(), "go" | "golang")) || id_lower.starts_with("go.");
    let is_py = langs.iter().any(|l| matches!(l.as_str(), "python" | "py"))
        || id_lower.starts_with("python.");
    let is_java = langs.iter().any(|l| l == "java") || id_lower.starts_with("java.");

    if is_js {
        if let Some(deps) = &inv.js_deps {
            let mut specific = false;
            let mut matched = false;
            for t in &techs {
                let aliases: &[&str] = match t.as_str() {
                    "express" => &["express"],
                    "angular" | "angularjs" => &["angular"],
                    "react" => &["react"],
                    "nestjs" => &["@nestjs/", "nestjs"],
                    "fastify" => &["fastify"],
                    "koa" => &["koa"],
                    "hapi" => &["hapi"],
                    "nextjs" | "next.js" => &["next"],
                    "svelte" | "sveltekit" => &["svelte"],
                    "vue" | "nuxt" => &["vue", "nuxt"],
                    "jwt" | "jose" | "jsonwebtoken" => &["jsonwebtoken", "jose", "jwt"],
                    "passport" => &["passport"],
                    "aws-lambda" => &["aws-lambda", "@aws-sdk", "aws-sdk", "serverless"],
                    "aws-cdk" => &["aws-cdk"],
                    "playwright" => &["playwright"],
                    "puppeteer" => &["puppeteer"],
                    "sequelize" => &["sequelize"],
                    "knex" => &["knex"],
                    "mysql" | "mysql2" => &["mysql"],
                    "node-postgres" => &["pg"],
                    "mongoose" | "mongodb" => &["mongoose", "mongodb"],
                    "prisma" => &["prisma"],
                    "typeorm" => &["typeorm"],
                    "mustache" => &["mustache"],
                    "handlebars" | "handlbars" => &["handlebars"],
                    "ejs" => &["ejs"],
                    "pug" | "jade" => &["pug", "jade"],
                    "nunjucks" => &["nunjucks"],
                    "hogan.js" => &["hogan.js", "hogan"],
                    "eta" => &["eta"],
                    "squirrelly" => &["squirrelly"],
                    "dot" => &["dot"],
                    "vm2" => &["vm2"],
                    "apollo" => &["apollo"],
                    "axios" => &["axios"],
                    "electron" => &["electron"],
                    "cors" => &["cors"],
                    "jquery" => &["jquery"],
                    "lodash" => &["lodash"],
                    "shelljs" => &["shelljs"],
                    "serialize-javascript" => &["serialize-javascript"],
                    "bluebird" => &["bluebird"],
                    "grpc" => &["grpc"],
                    "phantom" => &["phantom"],
                    "fbjs" => &["fbjs"],
                    "sax" => &["sax"],
                    "node-expat" => &["node-expat"],
                    "xml2json" => &["xml2json"],
                    "wkhtmltopdf" => &["wkhtmltopdf"],
                    "wkhtmltoimage" => &["wkhtmltoimage"],
                    "chrome-remote-interface" => &["chrome-remote-interface"],
                    "thenify" => &["thenify"],
                    "sandbox" => &["sandbox"],
                    "deno" => &["deno"],
                    "ajv" => &["ajv"],
                    "monaco-editor" => &["monaco-editor"],
                    "argon2" => &["argon2"],
                    _ => continue,
                };
                specific = true;
                if deps
                    .iter()
                    .any(|d| aliases.iter().any(|a| dep_matches_alias(d, a)))
                {
                    matched = true;
                    break;
                }
            }
            if specific && !matched {
                return false;
            }
        }
    }
    if is_go {
        if let Some(gm) = &inv.go_deps {
            let mut specific = false;
            let mut matched = false;
            for t in &techs {
                let aliases: &[&str] = match t.as_str() {
                    "gorilla" => &["gorilla/"],
                    "gin" => &["gin-gonic/gin"],
                    "echo" => &["labstack/echo"],
                    "fiber" => &["gofiber/fiber"],
                    "chi" => &["go-chi/chi"],
                    "gorm" => &["gorm.io/"],
                    "pgx" => &["jackc/pgx"],
                    _ => continue,
                };
                specific = true;
                if aliases.iter().any(|a| gm.contains(a)) {
                    matched = true;
                    break;
                }
            }
            if specific && !matched {
                return false;
            }
        }
    }
    if is_py {
        if let Some(py) = &inv.py_deps {
            let mut specific = false;
            let mut matched = false;
            for t in &techs {
                let aliases: &[&str] = match t.as_str() {
                    "django" => &["django"],
                    "flask" => &["flask"],
                    "fastapi" => &["fastapi"],
                    "pyramid" => &["pyramid"],
                    "tornado" => &["tornado"],
                    "aiohttp" => &["aiohttp"],
                    "sqlalchemy" => &["sqlalchemy"],
                    "requests" => &["requests"],
                    "pycryptodome" => &["pycryptodome", "pycrypto"],
                    "cryptography" => &["cryptography"],
                    "celery" => &["celery"],
                    "boto3" => &["boto3", "botocore"],
                    _ => continue,
                };
                specific = true;
                if aliases.iter().any(|a| py.contains(a)) {
                    matched = true;
                    break;
                }
            }
            if specific && !matched {
                return false;
            }
        }
    }
    if is_java {
        if let Some(jv) = &inv.java_deps {
            let mut specific = false;
            let mut matched = false;
            for t in &techs {
                let aliases: &[&str] = match t.as_str() {
                    "spring" => &["spring"],
                    "play" => &["playframework", "typesafe.play"],
                    "struts" => &["struts"],
                    "hibernate" => &["hibernate"],
                    "vertx" => &["vertx"],
                    "quarkus" => &["quarkus"],
                    "micronaut" => &["micronaut"],
                    _ => continue,
                };
                specific = true;
                if aliases.iter().any(|a| jv.contains(a)) {
                    matched = true;
                    break;
                }
            }
            if specific && !matched {
                return false;
            }
        }
    }
    true
}

fn rule_matches_inventory(rule: &Value, inv: &RootScanInventory) -> bool {
    if !inv.any_file {
        return false;
    }
    let id = rule["id"].as_str().unwrap_or("");
    // Package-manager policy/config lints (e.g. renovate.json minimumReleaseAge, .npmrc) are
    // supply-chain config hygiene, not source-code SAST vulnerabilities, and spam one hit per rule.
    // `generic.unicode.*` spacegrep-scans every file in the repo and false-positives on normal
    // Hebrew/Arabic/RTL localization JSON and formatting code.
    if id.starts_with("package_managers.") || id.starts_with("generic.unicode.") {
        return false;
    }
    let Some(langs) = rule["languages"].as_array() else {
        return false;
    };
    let mut lang_ok = false;
    for lang in langs.iter().filter_map(Value::as_str) {
        let lower = lang.to_ascii_lowercase();
        if lower == "generic" {
            if generic_rule_matches_inventory(rule, inv) {
                lang_ok = true;
                break;
            }
        } else if inv.present_langs.contains(lower.as_str()) {
            lang_ok = true;
            break;
        }
    }
    lang_ok && rule_technology_matches_manifests(rule, inv)
}

fn filter_rules_for_inventory(config: &Value, inv: &RootScanInventory) -> Value {
    let Some(list) = config["rules"].as_array() else {
        return json!({ "rules": [] });
    };
    let filtered: Vec<&Value> = list
        .iter()
        .filter(|rule| rule_matches_inventory(rule, inv))
        .collect();
    json!({ "rules": filtered })
}

fn scan_root_inventory(
    root: &Path,
    excludes: &GlobSet,
    selection: &Selection,
    precollected_files: Option<&[String]>,
) -> RootScanInventory {
    let mut inv = RootScanInventory::default();
    load_root_manifests(root, &mut inv);
    let mut found: Vec<(u64, String)> = Vec::new();
    let mut visit = |relative: &str| {
        if crate::audit_notes::is_test_file(relative) || relative.ends_with("_test.go") {
            return;
        }
        inv.any_file = true;
        record_path_languages(
            relative,
            &mut inv.present_langs,
            &mut inv.present_exts,
            &mut inv.present_filenames,
            &mut inv.has_ci_files,
        );
        if let Some(size) = bundle_size(root, relative) {
            found.push((size, relative.to_owned()));
        }
    };
    if let Selection::Files(files) = selection {
        for relative in files {
            visit(relative);
        }
    } else if let Some(files) = precollected_files {
        for relative in files {
            let rel = relative.trim_start_matches('/');
            let p = Path::new(rel);
            let excluded = p.components().any(|c| {
                c.as_os_str()
                    .to_str()
                    .is_some_and(|name| BASE_EXCLUDED_DIRS.contains(&name))
            }) || excludes.is_match(p);
            if !excluded {
                visit(rel);
            }
        }
    } else {
        let mut walk = ignore::WalkBuilder::new(root);
        walk.standard_filters(false).follow_links(false);
        let (base, excludes) = (root.to_path_buf(), excludes.clone());
        walk.filter_entry(move |entry| {
            let Ok(path) = entry.path().strip_prefix(&base) else {
                return false;
            };
            path.as_os_str().is_empty()
                || !(BASE_EXCLUDED_DIRS
                    .iter()
                    .any(|name| entry.file_name() == *name)
                    || excludes.is_match(path))
        });
        for entry in walk.build().flatten() {
            if !entry.file_type().is_some_and(|kind| kind.is_file()) {
                continue;
            }
            if let Some(relative) = entry
                .path()
                .strip_prefix(root)
                .ok()
                .and_then(|path| path.to_str())
            {
                visit(relative);
            }
        }
    }
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let mut room = MAX_BUNDLE_PATH_BYTES;
    inv.bundles = found
        .into_iter()
        .map(|(_, path)| path)
        .take_while(|path| {
            let fits = path.len() <= room;
            room = room.saturating_sub(path.len());
            fits
        })
        .collect();
    inv
}

/// Minified and bundled JavaScript that Opengrep leaves out, largest first, as paths
/// relative to `root`. Rules hit their time limit on such files one after another, so a
/// few hundred of them took most of a scan and still ended without an answer.
/// Stage-2 verification keeps reading them.
#[cfg(test)]
pub(crate) fn find_bundles(root: &Path, excludes: &GlobSet, selection: &Selection) -> Vec<String> {
    scan_root_inventory(root, excludes, selection, None).bundles
}

/// Memory budget per Opengrep worker. Empirical peak is ~110 MiB/worker on large TS/Svelte
/// repos, so 128 MiB/worker unlocks up to 8 parallel workers on 16-core hosts under the default
/// 1024 MiB RSS cap while `smaller_runs` steps down smoothly if OOM ever occurs.
const MIB_PER_WORKER: u32 = 128;
const MAX_WORKERS: usize = 8;

/// How many workers Opengrep gets: up to half the cores, capped by the memory limit,
/// and never fewer than the project asks for.
fn workers(settings: &ScanSettings, cores: usize) -> u8 {
    let by_memory = (settings.memory_mib / MIB_PER_WORKER) as usize;
    let workers = (cores / 2).min(by_memory).clamp(1, MAX_WORKERS) as u8;
    workers.max(settings.parallelism)
}

/// The project's settings with the worker count for this machine.
pub(crate) fn with_workers(settings: &ScanSettings) -> ScanSettings {
    let cores = std::thread::available_parallelism().map_or(1, |cores| cores.get());
    ScanSettings {
        parallelism: workers(settings, cores),
        ..settings.clone()
    }
}

#[cfg(test)]
pub(crate) async fn args(
    root: &Path,
    report: &Path,
    output: &Path,
    rules: &Rules,
    settings: &ScanSettings,
    excludes: &[String],
    selection: &Selection,
) -> Result<Vec<String>> {
    args_with_files(
        root, report, output, rules, settings, excludes, selection, None,
    )
    .await
}

/// Builds Opengrep arguments while filtering `rules.json` to ONLY rules whose languages
/// match the files present in `root`/`selection` (reusing `precollected_files` when supplied
/// by a shared workspace walk to avoid an extra filesystem traversal).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn args_with_files(
    root: &Path,
    report: &Path,
    output: &Path,
    rules: &Rules,
    settings: &ScanSettings,
    excludes: &[String],
    selection: &Selection,
    precollected_files: Option<&[String]>,
) -> Result<Vec<String>> {
    let (base, scope) = (root.to_path_buf(), selection.clone());
    let globs = exclude_globs_for_patterns(excludes)?;
    let precollected = precollected_files.map(<[String]>::to_vec);
    let inv = tokio::task::spawn_blocking(move || {
        scan_root_inventory(&base, &globs, &scope, precollected.as_deref())
    })
    .await
    .map_err(|_| Error::Internal("bundle detection worker stopped".into()))?;
    let filtered = filter_rules_for_inventory(&rules.config, &inv);
    let config = output.join("rules.json");
    tokio::fs::write(&config, crate::store::encode(&filtered)?)
        .await
        .map_err(io_error)?;
    let bundles = inv.bundles;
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
        format!("--max-target-bytes={MAX_TARGET_BYTES}"),
        "--disable-nosem".into(),
    ];
    // Non-code binary/media/sourcemap/lockfile artifacts that Opengrep should never traverse
    // or spacegrep-scan during SAST (SCA scans lockfiles separately).
    const SAST_SKIP_PATTERNS: &[&str] = &[
        "dist",
        "dist-sourcemaps",
        "*.map",
        "*.png",
        "*.jpg",
        "*.jpeg",
        "*.webp",
        "*.gif",
        "*.ico",
        "*.mp4",
        "*.mov",
        "*.webm",
        "*.wav",
        "*.mp3",
        "*.woff",
        "*.woff2",
        "*.ttf",
        "*.otf",
        "*.glb",
        "*.gltf",
        "*.pdf",
        "*.zip",
        "*.svg",
        "*.npz",
        "*.npy",
        "*.safetensors",
        "*.onnx",
        "*.pt",
        "*.pth",
        "*.bin",
        "*.exr",
        "*.hdr",
        "*.ktx2",
        "*.stl",
        "*.usdz",
        "*.parquet",
        "*.o",
        "*.obj",
        "*.a",
        "*.so",
        "*.dylib",
        "*.dll",
        "*.exe",
        "*.pdb",
        "*.profraw",
        "*.class",
        "*.jar",
        "*.war",
        "package-lock.json",
        "pnpm-lock.yaml",
        "yarn.lock",
        "Cargo.lock",
        "poetry.lock",
        "uv.lock",
        "composer.lock",
        "Gemfile.lock",
        // Test-only script/Go/fixture files that `audit_notes::is_test_file` and
        // `audit_notes/go.rs` unconditionally demote to `TEST_FILE` for SAST (secrets and
        // SCA still scan test files / devDependencies independently when `include_tests`).
        "*.test.ts",
        "*.test.tsx",
        "*.test.js",
        "*.test.jsx",
        "*.test.mjs",
        "*.test.cjs",
        "*.test.mts",
        "*.test.cts",
        "*.spec.ts",
        "*.spec.tsx",
        "*.spec.js",
        "*.spec.jsx",
        "*.spec.mjs",
        "*.spec.cjs",
        "*.spec.mts",
        "*.spec.cts",
        "*-spec.ts",
        "*-spec.js",
        "*.e2e.ts",
        "*.e2e.js",
        "*_test.go",
        "__tests__",
        "__mocks__",
        "testdata",
        "e2e/fixtures",
        "tests/fixtures",
        "test/fixtures",
    ];
    for excluded in BASE_EXCLUDED_DIRS
        .iter()
        .chain(SAST_SKIP_PATTERNS.iter())
        .map(|s| (*s).to_string())
        .chain(excludes.iter().cloned())
    {
        args.push(format!("--exclude={excluded}"));
    }
    // The leading slash ties the pattern to this one file, not to every file of that name.
    args.extend(bundles.iter().map(|path| format!("--exclude=/{path}")));
    if let Selection::Files(files) = selection {
        args.extend(files.iter().map(|path| format!("--include=/{path}")));
    }
    args.push(root.to_string_lossy().into_owned());
    Ok(args)
}

/// Files up to this size are read when the memory limit was reached with bigger ones.
const SMALL_TARGET_BYTES: u64 = 65_536;

/// The runs to try, one after another, when a scan reached the memory limit. All workers share
/// that limit, so first comes the configured worker count. A single big source file can also be
/// too much for one rule; without files over 64 KiB the rest of the project still gets its answer.
pub(crate) fn smaller_runs(args: &[String], workers: u8, configured: u8) -> Vec<Vec<String>> {
    let with_jobs = |jobs: u8| -> Vec<String> {
        args.iter()
            .map(|arg| match arg.starts_with("--jobs=") {
                true => format!("--jobs={jobs}"),
                false => arg.clone(),
            })
            .collect()
    };
    let fewer = with_jobs(configured);
    let smaller = fewer
        .iter()
        .map(|arg| match arg.starts_with("--max-target-bytes=") {
            true => format!("--max-target-bytes={SMALL_TARGET_BYTES}"),
            false => arg.clone(),
        })
        .collect();
    let mut runs = Vec::new();
    let half = workers / 2;
    if half > configured {
        runs.push(with_jobs(half));
    }
    if workers > configured {
        runs.push(fewer);
    }
    runs.push(smaller);
    runs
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
    fn a_scan_that_ran_out_of_memory_is_tried_with_less_at_once() {
        let args = ["scan", "--jobs=4", "--max-target-bytes=262144", "/p"].map(String::from);
        assert_eq!(
            smaller_runs(&args, 4, 1),
            [
                ["scan", "--jobs=2", "--max-target-bytes=262144", "/p"],
                ["scan", "--jobs=1", "--max-target-bytes=262144", "/p"],
                ["scan", "--jobs=1", "--max-target-bytes=65536", "/p"],
            ]
        );
        assert_eq!(
            smaller_runs(&args, 1, 1),
            [["scan", "--jobs=1", "--max-target-bytes=65536", "/p"]]
        );
    }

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

    /// The same statements, minified onto one line or written one per line.
    fn script(separator: &str, kib: usize) -> String {
        let statement = "function a(b){return c(b,1)}e(d);";
        format!("{statement}{separator}").repeat(kib * 1024 / statement.len() + 1)
    }

    #[test]
    fn only_code_on_very_long_lines_counts_as_a_bundle() {
        let minified = script("", 10);
        assert!(is_bundle(minified.as_bytes()));
        assert!(is_bundle(
            format!("/*! some library, MIT */\n{minified}\n").as_bytes()
        ));
        // The same code as a person writes it.
        assert!(!is_bundle(script("\n", 10).as_bytes()));
        // One long line that holds data: an encoded file, a word table.
        let encoded = format!("export const logo = \"{}\";\n", "iVBORw0KGgo".repeat(1000));
        assert!(!is_bundle(encoded.as_bytes()));
        let words = format!("module.exports={{{}}}\n", "\"key\":\"value\",".repeat(900));
        assert!(!is_bundle(words.as_bytes()));
        // Written code around an inlined library stays in the scan.
        let mixed = format!("{}{}", script("", 10), script("\n", 5));
        assert!(!is_bundle(mixed.as_bytes()));
        assert!(!is_bundle(b""));
    }

    fn write_scripts(root: &Path) {
        for (path, content) in [
            ("web/chunks/1f9a.js", script("", 12)),
            ("web/chunks/2b7c.mjs", script("", 20)),
            ("web/src/app.js", script("\n", 20)),
            ("web/src/tiny.js", script("", 2)),
            ("web/chunks/[id].js", script("", 12)),
            ("web/chunks/notes.txt", script("", 12)),
            ("web/chunks/huge.js", script("", 300)),
            ("node_modules/lib/index.js", script("", 12)),
            ("old/chunk.js", script("", 12)),
        ] {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
    }

    #[test]
    fn bundles_are_found_by_content_within_the_scan_scope() {
        let dir = tempfile::tempdir().unwrap();
        write_scripts(dir.path());
        let excludes = exclude_globs_for_patterns(&["old/**".to_owned()]).unwrap();
        assert_eq!(
            find_bundles(dir.path(), &excludes, &Selection::Full),
            vec!["web/chunks/2b7c.mjs", "web/chunks/1f9a.js"]
        );
        let changed = Selection::Files(vec![
            "web/src/app.js".into(),
            "web/chunks/1f9a.js".into(),
            "web/gone.js".into(),
        ]);
        assert_eq!(
            find_bundles(dir.path(), &excludes, &changed),
            vec!["web/chunks/1f9a.js"]
        );
    }

    #[tokio::test]
    async fn opengrep_is_told_to_leave_out_bundles_and_nothing_else() {
        let (dir, output) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        write_scripts(dir.path());
        let pack = serde_json::to_vec(&json!({"rules": [
            {"id": "js.eval", "languages": ["javascript"], "metadata": {"category": "security"}, "message": "Eval"}
        ]}))
        .unwrap();
        let settings = ScanSettings {
            parallelism: 3,
            ..Default::default()
        };
        let args = args(
            dir.path(),
            &output.path().join("report.json"),
            output.path(),
            &compile_rules(&pack).unwrap(),
            &settings,
            &["old/**".to_owned()],
            &Selection::Full,
        )
        .await
        .unwrap();
        let anchored: Vec<&str> = args
            .iter()
            .filter_map(|arg| arg.strip_prefix("--exclude=/"))
            .collect();
        assert_eq!(anchored, vec!["web/chunks/2b7c.mjs", "web/chunks/1f9a.js"]);
        assert!(args.contains(&"--jobs=3".to_owned()));
        assert!(args.contains(&"--max-target-bytes=262144".to_owned()));
        assert_eq!(args.last().unwrap(), &dir.path().to_string_lossy());
    }

    #[test]
    fn worker_count_follows_cores_and_memory_but_never_undercuts_the_setting() {
        let settings = |parallelism, memory_mib| ScanSettings {
            parallelism,
            memory_mib,
            ..Default::default()
        };
        for (parallelism, memory_mib, cores, expected) in [
            (1, 1024, 16, 8),
            (1, 2048, 64, 8),
            (1, 1024, 8, 4),
            (1, 1024, 2, 1),
            (1, 512, 16, 4),
            (1, 256, 16, 2),
            (2, 256, 2, 2),
        ] {
            assert_eq!(
                workers(&settings(parallelism, memory_mib), cores),
                expected,
                "{parallelism} workers set, {memory_mib} MiB, {cores} cores"
            );
        }
    }

    #[tokio::test]
    async fn rules_json_is_filtered_to_languages_and_manifest_frameworks_present_in_root() {
        let (dir, output) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::write(dir.path().join("app.ts"), "const x = 1;\n").unwrap();
        std::fs::write(
            dir.path().join("package.json"),
            r#"{"name":"demo","dependencies":{"svelte":"5.0.0","@sveltejs/vite-plugin-svelte":"5.0.0","react":"19.0.0"}}"#,
        )
        .unwrap();
        let pack = serde_json::to_vec(&json!({"rules": [
            {"id": "ts.rule", "languages": ["typescript"], "metadata": {"category": "security"}, "message": "TS"},
            {"id": "js.rule", "languages": ["javascript"], "metadata": {"category": "security", "technology": ["javascript"]}, "message": "JS"},
            {"id": "react.rule", "languages": ["typescript"], "metadata": {"category": "security", "technology": ["react"]}, "message": "React"},
            {"id": "express.rule", "languages": ["typescript"], "metadata": {"category": "security", "technology": ["express", "ejs", "javascript"]}, "message": "Express"},
            {"id": "generic.secrets.security.detected-github-token", "languages": ["generic"], "metadata": {"category": "security"}, "message": "Secret"},
            {"id": "generic.nginx.security.alias-path-traversal", "languages": ["generic"], "paths": {"include": ["*conf*", "*nginx*"]}, "metadata": {"category": "security"}, "message": "Nginx"},
            {"id": "py.rule", "languages": ["python"], "metadata": {"category": "security"}, "message": "Py"},
            {"id": "go.rule", "languages": ["go"], "metadata": {"category": "security"}, "message": "Go"},
            {"id": "java.rule", "languages": ["java"], "metadata": {"category": "security"}, "message": "Java"}
        ]}))
        .unwrap();
        let rules = compile_rules(&pack).unwrap();
        let _ = args(
            dir.path(),
            &output.path().join("report.json"),
            output.path(),
            &rules,
            &ScanSettings::default(),
            &[],
            &Selection::Full,
        )
        .await
        .unwrap();
        let written: Value =
            serde_json::from_slice(&std::fs::read(output.path().join("rules.json")).unwrap())
                .unwrap();
        let ids: Vec<&str> = written["rules"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|r| r["id"].as_str())
            .collect();
        assert_eq!(ids, vec!["ts.rule", "js.rule", "react.rule"]);
    }

    #[test]
    fn secondary_registries_include_expanded_packs_and_compile_retains_them() {
        for expected in [
            "https://semgrep.dev/c/p/owasp-top-ten",
            "https://semgrep.dev/c/p/security-audit",
            "https://semgrep.dev/c/p/java",
            "https://semgrep.dev/c/p/javascript",
            "https://semgrep.dev/c/p/golang",
            "https://semgrep.dev/c/p/rust",
            "https://semgrep.dev/c/p/csharp",
            "https://semgrep.dev/c/p/c",
            "https://semgrep.dev/c/p/typescript",
            "https://semgrep.dev/c/p/nodejs",
            "https://semgrep.dev/c/p/expressjs",
            "https://semgrep.dev/c/p/react",
            "https://semgrep.dev/c/p/python",
            "https://semgrep.dev/c/p/django",
            "https://semgrep.dev/c/p/flask",
            "https://semgrep.dev/c/p/jwt",
            "https://semgrep.dev/c/p/xss",
            "https://semgrep.dev/c/p/sql-injection",
            "https://semgrep.dev/c/p/command-injection",
            "https://semgrep.dev/c/p/github-actions",
        ] {
            assert!(
                SECONDARY_REGISTRIES.contains(&expected),
                "missing secondary registry pack: {expected}"
            );
        }
        assert_eq!(RULES_SCHEMA_VERSION, 5);
        assert_eq!(SCAN_POLICY, "otto-sast-policy-7");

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
