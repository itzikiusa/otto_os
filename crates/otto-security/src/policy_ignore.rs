//! Workspace policy-as-code ignore engine supporting `.ottoignore` and native
//! `.snyk` YAML policy files.
//!
//! Security & audit invariants:
//! - **Symlink-safe & workspace-root-contained:** policy files are opened only
//!   inside each canonicalized workspace root, rejecting symlinks (`O_NOFOLLOW`
//!   + `symlink_metadata`) and files larger than [`MAX_POLICY_FILE_BYTES`].
//! - **Non-destructive audit trail:** active suppressions attach structured
//!   SARIF-aligned [`FindingSuppression`] metadata (`kind: "inSource"`,
//!   `status: "accepted"`, `justification`, `expires_at`, `source_file`)
//!   without silently deleting the finding.
//! - **Automatic expiry reactivation:** expired rules never suppress a finding;
//!   instead, the finding stays active and receives an explicit expired-policy
//!   audit note in `mitigation_reason` explaining why it resurfaced.
//! - **Zero secret echo:** policy reasons and author strings are passed through
//!   `otto_core::redact::redact_text` before persisting, and secret-finding
//!   values are never copied into suppression or audit annotations.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::time::Instant;

use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use globset::{GlobBuilder, GlobMatcher};
use otto_core::redact::redact_text;
use serde::Deserialize;

use crate::report::text;
use crate::{Finding, FindingSuppression};

/// Maximum policy file size accepted per root (256 KiB).
pub const MAX_POLICY_FILE_BYTES: u64 = 256 * 1024;
/// Maximum number of rules parsed from a single policy file.
pub const MAX_POLICY_RULES_PER_FILE: usize = 1_000;

const MAX_REASON_LEN: usize = 400;
const MAX_AUTHOR_LEN: usize = 120;

/// Summary metrics returned by [`apply_policy_ignores`] / [`apply_policy_ignores_at`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PolicyIgnoreStats {
    pub policy_files_loaded: usize,
    pub rules_loaded: usize,
    pub findings_suppressed: usize,
    pub findings_expired_reactivated: usize,
    pub elapsed_us: u64,
}

#[derive(Debug, Clone)]
struct CompiledRule {
    source_file: String,
    /// Generic ID selector (from `.snyk` keys or bare tokens in `.ottoignore`):
    /// matches `finding.rule`, `finding.cve_ids`, or `finding.cwe_ids`.
    any_id: Option<String>,
    rule: Option<String>,
    cwe: Option<String>,
    cve: Option<String>,
    package: Option<String>,
    /// Optional Snyk-style dependency path chain segments (`["ui", "@types/three", "fflate"]`).
    dep_chain: Option<Vec<String>>,
    /// Compiled file path glob matcher (`None` matches any path).
    path_glob: Option<GlobMatcher>,
    reason: String,
    expires_at: Option<DateTime<Utc>>,
    expires_raw: Option<String>,
    author: Option<String>,
}

impl CompiledRule {
    fn has_any_selector(&self) -> bool {
        self.any_id.is_some()
            || self.rule.is_some()
            || self.cwe.is_some()
            || self.cve.is_some()
            || self.package.is_some()
            || self.dep_chain.is_some()
            || self.path_glob.is_some()
    }

    fn matches(&self, finding: &Finding) -> bool {
        if !self.has_any_selector() {
            return false;
        }
        if let Some(id) = &self.any_id {
            let matched = finding.rule.eq_ignore_ascii_case(id)
                || finding.cve_ids.iter().any(|c| c.eq_ignore_ascii_case(id))
                || finding.cwe_ids.iter().any(|c| c.eq_ignore_ascii_case(id));
            if !matched {
                return false;
            }
        }
        if let Some(rule) = &self.rule {
            if !finding.rule.eq_ignore_ascii_case(rule) {
                return false;
            }
        }
        if let Some(cwe) = &self.cwe {
            let norm = normalize_cwe(cwe);
            let matched = finding.cwe_ids.iter().any(|c| normalize_cwe(c) == norm)
                || normalize_cwe(&finding.rule) == norm;
            if !matched {
                return false;
            }
        }
        if let Some(cve) = &self.cve {
            let matched = finding.cve_ids.iter().any(|c| c.eq_ignore_ascii_case(cve))
                || finding.rule.eq_ignore_ascii_case(cve);
            if !matched {
                return false;
            }
        }
        if let Some(pkg) = &self.package {
            let Some(fp) = finding.package_name.as_deref() else {
                return false;
            };
            if !fp.eq_ignore_ascii_case(pkg) {
                return false;
            }
        }
        if let Some(chain) = &self.dep_chain {
            if !matches_snyk_dep_chain(chain, finding) {
                return false;
            }
        }
        if let Some(glob) = &self.path_glob {
            let norm_path = crate::consensus::normalize_path(&finding.path);
            if !glob.is_match(Path::new(&norm_path)) {
                return false;
            }
        }
        true
    }

    fn is_expired(&self, now: DateTime<Utc>) -> bool {
        self.expires_at.is_some_and(|exp| exp <= now)
    }
}

fn normalize_cwe(raw: &str) -> String {
    let trimmed = raw.trim().to_ascii_uppercase();
    if let Some(rest) = trimmed.strip_prefix("CWE-") {
        format!("CWE-{}", rest.trim_start_matches('0'))
    } else if trimmed.chars().all(|c| c.is_ascii_digit()) && !trimmed.is_empty() {
        format!("CWE-{}", trimmed.trim_start_matches('0'))
    } else {
        trimmed
    }
}

fn strip_pkg_version(seg: &str) -> &str {
    let base = seg.split(" (via ").next().unwrap_or(seg).trim();
    if let Some(rest) = base.strip_prefix('@') {
        if let Some(at) = rest.find('@') {
            return &base[..1 + at];
        }
        base
    } else if let Some(at) = base.find('@') {
        &base[..at]
    } else {
        base
    }
}

fn matches_snyk_dep_chain(pattern_segs: &[String], finding: &Finding) -> bool {
    let Some(last) = pattern_segs.last() else {
        return false;
    };
    let target_pkg = finding.package_name.as_deref().unwrap_or("");
    if last != "*" && !target_pkg.eq_ignore_ascii_case(last) {
        return false;
    }
    if pattern_segs.len() == 1 {
        return last == "*" || !target_pkg.is_empty();
    }
    // Check intermediate segments against `finding.reachability.steps` when present;
    // if only wildcards precede the target package (`* > pkg`), matching the target package suffices.
    let non_wild: Vec<&str> = pattern_segs
        .iter()
        .map(String::as_str)
        .filter(|s| *s != "*")
        .collect();
    if non_wild.len() <= 1 {
        return true;
    }
    let Some(reach) = finding.reachability.as_ref() else {
        return false;
    };
    let step_pkgs: Vec<String> = reach
        .steps
        .iter()
        .filter_map(|s| s.symbol.as_deref())
        .map(|sym| strip_pkg_version(sym).to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    if step_pkgs.is_empty() {
        return false;
    }
    // Ordered subsequence check so `ui > @types/three > fflate` matches `[ui, @types/three, fflate]`.
    let mut cursor = 0usize;
    for wanted in non_wild {
        let wanted_l = wanted.to_ascii_lowercase();
        let Some(offset) = step_pkgs[cursor..].iter().position(|p| *p == wanted_l) else {
            return false;
        };
        cursor += offset + 1;
    }
    true
}

fn compile_path_glob(raw_pattern: &str) -> Option<GlobMatcher> {
    let trimmed = raw_pattern.trim().replace('\\', "/");
    let trimmed = trimmed.trim_start_matches("./");
    if trimmed.is_empty() || trimmed == "*" || trimmed == "**" || trimmed == "**/*" {
        return None;
    }
    if Path::new(trimmed).components().any(|c| {
        matches!(
            c,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    }) {
        return None;
    }
    GlobBuilder::new(trimmed)
        .literal_separator(false)
        .build()
        .ok()
        .map(|g| g.compile_matcher())
}

fn parse_expiry(raw: &str) -> Option<(DateTime<Utc>, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        let utc = dt.with_timezone(&Utc);
        return Some((utc, utc.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)));
    }
    if let Ok(date) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d") {
        let dt = Utc.from_utc_datetime(&date.and_hms_opt(23, 59, 59)?);
        return Some((dt, dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)));
    }
    None
}

fn sanitize_reason(raw: Option<&str>) -> String {
    let cleaned = raw.map(|s| redact_text(s.trim()).value).unwrap_or_default();
    let bounded = text(&cleaned, MAX_REASON_LEN).trim().to_owned();
    if bounded.is_empty() {
        "Suppressed by workspace policy.".to_owned()
    } else {
        bounded
    }
}

fn sanitize_author(raw: Option<&str>) -> Option<String> {
    let cleaned = raw.map(|s| redact_text(s.trim()).value)?;
    let bounded = text(&cleaned, MAX_AUTHOR_LEN).trim().to_owned();
    (!bounded.is_empty()).then_some(bounded)
}

/// Symlink-safe, workspace-root-contained, size-capped policy file reader.
fn read_contained_policy_file(root_canon: &Path, candidate: &Path) -> Option<String> {
    let sym_meta = std::fs::symlink_metadata(candidate).ok()?;
    if sym_meta.file_type().is_symlink()
        || !sym_meta.is_file()
        || sym_meta.len() == 0
        || sym_meta.len() > MAX_POLICY_FILE_BYTES
    {
        return None;
    }
    let file_canon = std::fs::canonicalize(candidate).ok()?;
    if !file_canon.starts_with(root_canon) {
        return None;
    }

    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK);
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = opts.open(candidate).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_POLICY_FILE_BYTES {
        return None;
    }
    let mut content = String::with_capacity(meta.len() as usize);
    file.take(MAX_POLICY_FILE_BYTES + 1)
        .read_to_string(&mut content)
        .ok()?;
    if content.len() as u64 > MAX_POLICY_FILE_BYTES {
        return None;
    }
    Some(content)
}

// ===========================================================================
// 1. `.ottoignore` parser (JSON / YAML / TOML `[[ignore]]` / structured lines)
// ===========================================================================

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawOttoIgnoreDoc {
    #[serde(alias = "ignore", alias = "suppressions")]
    ignores: Vec<RawOttoIgnoreEntry>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawOttoIgnoreEntry {
    id: Option<String>,
    rule: Option<String>,
    cwe: Option<String>,
    cve: Option<String>,
    package: Option<String>,
    #[serde(alias = "glob")]
    path: Option<String>,
    reason: Option<String>,
    #[serde(alias = "expires_at")]
    expires: Option<String>,
    author: Option<String>,
}

fn compile_otto_entry(entry: RawOttoIgnoreEntry, source_file: &str) -> Option<CompiledRule> {
    let any_id = entry
        .id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let rule = entry
        .rule
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let cwe = entry
        .cwe
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let cve = entry
        .cve
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let package = entry
        .package
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let (path_glob, dep_chain) = match entry.path.as_deref().map(str::trim) {
        Some(p) if !p.is_empty() && p.contains('>') => {
            let segs: Vec<String> = p
                .split('>')
                .map(|s| strip_pkg_version(s).to_owned())
                .filter(|s| !s.is_empty())
                .collect();
            (None, (!segs.is_empty()).then_some(segs))
        }
        Some(p) if !p.is_empty() => (compile_path_glob(p), None),
        _ => (None, None),
    };

    let (expires_at, expires_raw) = match entry.expires.as_deref().and_then(parse_expiry) {
        Some((dt, iso)) => (Some(dt), Some(iso)),
        None => (None, None),
    };

    let compiled = CompiledRule {
        source_file: source_file.to_owned(),
        any_id,
        rule,
        cwe,
        cve,
        package,
        dep_chain,
        path_glob,
        reason: sanitize_reason(entry.reason.as_deref()),
        expires_at,
        expires_raw,
        author: sanitize_author(entry.author.as_deref()),
    };
    compiled.has_any_selector().then_some(compiled)
}

fn unquote_value(s: &str) -> String {
    let t = s.trim();
    if t.len() >= 2 {
        let b = t.as_bytes();
        if (b[0] == b'"' && b[b.len() - 1] == b'"') || (b[0] == b'\'' && b[b.len() - 1] == b'\'') {
            return t[1..t.len() - 1].to_owned();
        }
    }
    t.to_owned()
}

fn parse_ottoignore_toml_blocks(content: &str, source_file: &str) -> Vec<CompiledRule> {
    let mut rules = Vec::new();
    let mut current: Option<RawOttoIgnoreEntry> = None;

    for raw_line in content.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if matches!(
            trimmed,
            "[[ignore]]" | "[[ignores]]" | "[[suppression]]" | "[[suppressions]]"
        ) {
            if let Some(entry) = current.take() {
                if let Some(r) = compile_otto_entry(entry, source_file) {
                    rules.push(r);
                    if rules.len() >= MAX_POLICY_RULES_PER_FILE {
                        return rules;
                    }
                }
            }
            current = Some(RawOttoIgnoreEntry::default());
            continue;
        }
        let Some(entry) = current.as_mut() else {
            continue;
        };
        let Some((k, v)) = trimmed.split_once('=') else {
            continue;
        };
        let val = unquote_value(strip_inline_hash_comment(v));
        match k.trim().to_ascii_lowercase().as_str() {
            "id" => entry.id = Some(val),
            "rule" => entry.rule = Some(val),
            "cwe" => entry.cwe = Some(val),
            "cve" => entry.cve = Some(val),
            "package" | "pkg" => entry.package = Some(val),
            "path" | "glob" => entry.path = Some(val),
            "reason" | "justification" => entry.reason = Some(val),
            "expires" | "expires_at" => entry.expires = Some(val),
            "author" => entry.author = Some(val),
            _ => {}
        }
    }
    if let Some(entry) = current {
        if let Some(r) = compile_otto_entry(entry, source_file) {
            rules.push(r);
        }
    }
    rules
}

fn strip_inline_hash_comment(s: &str) -> &str {
    let bytes = s.as_bytes();
    let mut in_quote: Option<u8> = None;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == q {
                in_quote = None;
            }
        } else if matches!(b, b'"' | b'\'') {
            in_quote = Some(b);
        } else if b == b'#' && (i == 0 || bytes[i - 1].is_ascii_whitespace()) {
            return s[..i].trim_end();
        }
        i += 1;
    }
    s.trim_end()
}

/// Tokenize a structured line respecting quoted values (`reason="Internal only"`).
fn split_line_tokens(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut in_quote: Option<char> = None;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if let Some(q) = in_quote {
            if ch == '\\' {
                if let Some(next) = chars.next() {
                    cur.push(next);
                }
            } else if ch == q {
                in_quote = None;
            } else {
                cur.push(ch);
            }
        } else if ch == '"' || ch == '\'' {
            in_quote = Some(ch);
        } else if ch.is_whitespace() {
            if !cur.is_empty() {
                tokens.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
}

fn parse_ottoignore_lines(content: &str, source_file: &str) -> Vec<CompiledRule> {
    let mut rules = Vec::new();
    for raw_line in content.lines() {
        let clean = strip_inline_hash_comment(raw_line).trim();
        if clean.is_empty() {
            continue;
        }
        let tokens = split_line_tokens(clean);
        if tokens.is_empty() {
            continue;
        }
        let mut entry = RawOttoIgnoreEntry::default();
        for tok in tokens {
            if let Some((k, v)) = tok.split_once('=') {
                let val = v.trim().to_owned();
                match k.trim().to_ascii_lowercase().as_str() {
                    "id" => entry.id = Some(val),
                    "rule" => entry.rule = Some(val),
                    "cwe" => entry.cwe = Some(val),
                    "cve" => entry.cve = Some(val),
                    "package" | "pkg" => entry.package = Some(val),
                    "path" | "glob" => entry.path = Some(val),
                    "reason" | "justification" => entry.reason = Some(val),
                    "expires" | "expires_at" => entry.expires = Some(val),
                    "author" => entry.author = Some(val),
                    _ => {}
                }
            } else if let Some((prefix, val)) = tok.split_once(':') {
                let val = val.trim().to_owned();
                match prefix.trim().to_ascii_lowercase().as_str() {
                    "rule" => entry.rule = Some(val),
                    "cwe" => entry.cwe = Some(val),
                    "cve" => entry.cve = Some(val),
                    "package" | "pkg" => entry.package = Some(val),
                    "path" | "glob" => entry.path = Some(val),
                    _ => {
                        if entry.id.is_none() {
                            entry.id = Some(tok);
                        }
                    }
                }
            } else if tok.to_ascii_uppercase().starts_with("CVE-") {
                entry.cve = Some(tok);
            } else if tok.to_ascii_uppercase().starts_with("CWE-") {
                entry.cwe = Some(tok);
            } else if entry.id.is_none() {
                entry.id = Some(tok);
            }
        }
        if let Some(r) = compile_otto_entry(entry, source_file) {
            rules.push(r);
            if rules.len() >= MAX_POLICY_RULES_PER_FILE {
                break;
            }
        }
    }
    rules
}

/// Parse `.ottoignore` content (JSON, YAML, TOML `[[ignore]]`, or structured line format).
fn parse_ottoignore(content: &str, source_file: &str) -> Vec<CompiledRule> {
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    // 1. JSON object or array.
    if trimmed.starts_with('{') {
        if let Ok(doc) = serde_json::from_str::<RawOttoIgnoreDoc>(trimmed) {
            return doc
                .ignores
                .into_iter()
                .take(MAX_POLICY_RULES_PER_FILE)
                .filter_map(|e| compile_otto_entry(e, source_file))
                .collect();
        }
    } else if trimmed.starts_with('[') && !trimmed.starts_with("[[") {
        if let Ok(list) = serde_json::from_str::<Vec<RawOttoIgnoreEntry>>(trimmed) {
            return list
                .into_iter()
                .take(MAX_POLICY_RULES_PER_FILE)
                .filter_map(|e| compile_otto_entry(e, source_file))
                .collect();
        }
    }

    // 2. TOML `[[ignore]]` / `[[ignores]]` blocks.
    if content.lines().any(|l| {
        matches!(
            l.trim(),
            "[[ignore]]" | "[[ignores]]" | "[[suppression]]" | "[[suppressions]]"
        )
    }) {
        return parse_ottoignore_toml_blocks(content, source_file);
    }

    // 3. YAML mapping (`ignores:` / `ignore:` / `suppressions:`) or YAML sequence (`- rule: ...`).
    let looks_like_yaml = content.lines().any(|l| {
        let t = l.trim();
        t == "ignores:"
            || t == "ignore:"
            || t == "suppressions:"
            || t.starts_with("- rule:")
            || t.starts_with("- cwe:")
            || t.starts_with("- cve:")
            || t.starts_with("- package:")
            || t.starts_with("- path:")
            || t.starts_with("- id:")
    });
    if looks_like_yaml {
        if let Ok(doc) = serde_yaml::from_str::<RawOttoIgnoreDoc>(trimmed) {
            if !doc.ignores.is_empty() {
                return doc
                    .ignores
                    .into_iter()
                    .take(MAX_POLICY_RULES_PER_FILE)
                    .filter_map(|e| compile_otto_entry(e, source_file))
                    .collect();
            }
        }
        if let Ok(list) = serde_yaml::from_str::<Vec<RawOttoIgnoreEntry>>(trimmed) {
            if !list.is_empty() {
                return list
                    .into_iter()
                    .take(MAX_POLICY_RULES_PER_FILE)
                    .filter_map(|e| compile_otto_entry(e, source_file))
                    .collect();
            }
        }
    }

    // 4. Structured line format.
    parse_ottoignore_lines(content, source_file)
}

// ===========================================================================
// 2. Native `.snyk` YAML parser
// ===========================================================================

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawSnykPolicy {
    ignore: HashMap<String, Vec<HashMap<String, RawSnykIgnoreMeta>>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawSnykIgnoreMeta {
    reason: Option<String>,
    expires: Option<String>,
    author: Option<String>,
}

/// Parse a native `.snyk` YAML policy file (`ignore:` section).
fn parse_snyk_yaml(content: &str, source_file: &str) -> Vec<CompiledRule> {
    let Ok(doc) = serde_yaml::from_str::<RawSnykPolicy>(content) else {
        return Vec::new();
    };
    // Sort keys deterministically so rule evaluation order never depends on HashMap seed.
    let mut ids: Vec<String> = doc.ignore.keys().cloned().collect();
    ids.sort();

    let mut rules = Vec::new();
    for id in ids {
        let Some(entries) = doc.ignore.get(&id) else {
            continue;
        };
        let id_trimmed = id.trim();
        if id_trimmed.is_empty() {
            continue;
        }
        for path_map in entries {
            let mut selectors: Vec<&String> = path_map.keys().collect();
            selectors.sort();
            for sel in selectors {
                if rules.len() >= MAX_POLICY_RULES_PER_FILE {
                    return rules;
                }
                let meta = &path_map[sel];
                let sel_trimmed = sel.trim();
                let (path_glob, dep_chain) = if sel_trimmed.is_empty() || sel_trimmed == "*" {
                    (None, None)
                } else if sel_trimmed.contains('>') {
                    let segs: Vec<String> = sel_trimmed
                        .split('>')
                        .map(|s| strip_pkg_version(s).to_owned())
                        .filter(|s| !s.is_empty())
                        .collect();
                    (None, (!segs.is_empty()).then_some(segs))
                } else {
                    (compile_path_glob(sel_trimmed), None)
                };

                let (expires_at, expires_raw) = match meta.expires.as_deref().and_then(parse_expiry)
                {
                    Some((dt, iso)) => (Some(dt), Some(iso)),
                    None => (None, None),
                };

                rules.push(CompiledRule {
                    source_file: source_file.to_owned(),
                    any_id: Some(id_trimmed.to_owned()),
                    rule: None,
                    cwe: None,
                    cve: None,
                    package: None,
                    dep_chain,
                    path_glob,
                    reason: sanitize_reason(meta.reason.as_deref()),
                    expires_at,
                    expires_raw,
                    author: sanitize_author(meta.author.as_deref()),
                });
            }
        }
    }
    rules
}

fn load_rules_for_root(root: &Path) -> (usize, Vec<CompiledRule>) {
    let Ok(root_canon) = std::fs::canonicalize(root) else {
        return (0, Vec::new());
    };
    if !root_canon.is_dir() {
        return (0, Vec::new());
    }

    let mut files_loaded = 0usize;
    let mut rules = Vec::new();

    let otto_path = root_canon.join(".ottoignore");
    if let Some(content) = read_contained_policy_file(&root_canon, &otto_path) {
        files_loaded += 1;
        rules.extend(parse_ottoignore(&content, ".ottoignore"));
    }

    let snyk_path = root_canon.join(".snyk");
    if let Some(content) = read_contained_policy_file(&root_canon, &snyk_path) {
        files_loaded += 1;
        rules.extend(parse_snyk_yaml(&content, ".snyk"));
    }

    (files_loaded, rules)
}

/// Evaluate `.ottoignore` and `.snyk` policies across `roots` against `findings`
/// using the current UTC clock.
pub fn apply_policy_ignores(roots: &[PathBuf], findings: &mut [Finding]) -> PolicyIgnoreStats {
    apply_policy_ignores_at(roots, findings, Utc::now())
}

/// Deterministic policy evaluation at an explicit UTC timestamp `now` (ideal for tests).
pub fn apply_policy_ignores_at(
    roots: &[PathBuf],
    findings: &mut [Finding],
    now: DateTime<Utc>,
) -> PolicyIgnoreStats {
    let started = Instant::now();
    let mut stats = PolicyIgnoreStats::default();
    if findings.is_empty() {
        return stats;
    }

    let mut root_rules: HashMap<String, Vec<CompiledRule>> = HashMap::new();
    for root in roots {
        let key = crate::consensus::normalize_root(&root.to_string_lossy());
        if root_rules.contains_key(&key) {
            continue;
        }
        let (loaded, rules) = load_rules_for_root(root);
        stats.policy_files_loaded += loaded;
        stats.rules_loaded += rules.len();
        root_rules.insert(key, rules);
        if let Ok(canon) = std::fs::canonicalize(root) {
            let canon_key = crate::consensus::normalize_root(&canon.to_string_lossy());
            if !root_rules.contains_key(&canon_key) {
                let copy = root_rules
                    .get(&crate::consensus::normalize_root(&root.to_string_lossy()))
                    .cloned()
                    .unwrap_or_default();
                root_rules.insert(canon_key, copy);
            }
        }
    }

    for finding in findings.iter_mut() {
        let root_key = crate::consensus::normalize_root(&finding.root);
        let rules = match root_rules.get(&root_key) {
            Some(r) => r,
            None => {
                // Lazy fallback if `finding.root` was not in `roots`.
                let path = PathBuf::from(&finding.root);
                let (loaded, loaded_rules) = load_rules_for_root(&path);
                stats.policy_files_loaded += loaded;
                stats.rules_loaded += loaded_rules.len();
                root_rules.entry(root_key.clone()).or_insert(loaded_rules);
                &root_rules[&root_key]
            }
        };
        if rules.is_empty() {
            continue;
        }

        let mut active_matches: Vec<&CompiledRule> = Vec::new();
        let mut expired_matches: Vec<&CompiledRule> = Vec::new();
        for rule in rules {
            if !rule.matches(finding) {
                continue;
            }
            if rule.is_expired(now) {
                expired_matches.push(rule);
            } else {
                active_matches.push(rule);
            }
        }

        if !active_matches.is_empty() {
            for rule in active_matches {
                let sup = FindingSuppression {
                    kind: "inSource".into(),
                    status: Some("accepted".into()),
                    justification: Some(rule.reason.clone()),
                    expires_at: rule.expires_raw.clone(),
                    source_file: Some(rule.source_file.clone()),
                    author: rule.author.clone(),
                };
                if !finding.suppressions.contains(&sup) {
                    finding.suppressions.push(sup);
                }
            }
            stats.findings_suppressed += 1;
        } else if let Some(expired) = expired_matches.first() {
            // Expired suppression: automatically reactivate (do NOT add an accepted
            // suppression) and attach an explicit audit note explaining why it resurfaced.
            let exp_label = expired.expires_raw.as_deref().unwrap_or("past date");
            let note = format!(
                "Policy suppression expired on {exp_label} ({}): {} — finding reactivated for review.",
                expired.source_file, expired.reason
            );
            let note = text(&note, 500);
            match finding.mitigation_reason.as_mut() {
                Some(existing) if !existing.contains(&note) => {
                    let combined = format!("{existing} | {note}");
                    *existing = text(&combined, 600);
                }
                None => {
                    finding.mitigation_reason = Some(note);
                }
                Some(_) => {}
            }
            stats.findings_expired_reactivated += 1;
        }
    }

    stats.elapsed_us = started.elapsed().as_micros() as u64;
    stats
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Check, ReachState, ReachStep, Reachability, Severity};

    fn make_finding(
        root: &Path,
        check: Check,
        path: &str,
        rule: &str,
        cwe: Option<&str>,
        cve: Option<&str>,
        pkg: Option<&str>,
    ) -> Finding {
        Finding {
            sarif_source: None,
            fingerprint: format!("fp:{path}:{rule}"),
            engine: "test".into(),
            check,
            severity: Severity::High,
            root: root.to_string_lossy().into_owned(),
            path: path.into(),
            line: Some(12),
            end_line: Some(12),
            rule: rule.into(),
            title: format!("Title {rule}"),
            description: format!("Description for {rule}"),
            fix: "Apply recommended fix.".into(),
            cve_ids: cve.into_iter().map(str::to_owned).collect(),
            cwe_ids: cwe.into_iter().map(str::to_owned).collect(),
            package_name: pkg.map(str::to_owned),
            installed_version: pkg.map(|_| "1.0.0".into()),
            fixed_version: pkg.map(|_| "2.0.0".into()),
            references: Vec::new(),
            original_severity: None,
            relevance: None,
            mitigation_reason: None,
            reachability: None,
            suppressions: Vec::new(),
        }
    }

    fn fixed_now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-18T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc)
    }

    #[test]
    fn ottoignore_toml_yaml_json_and_line_formats_match_rule_cwe_cve_pkg_and_globs() {
        // 1. TOML `[[ignore]]`
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(".ottoignore"),
            r#"
[[ignore]]
cwe = "CWE-89"
path = "tools/legacy/**"
reason = "Offline admin migration script"
expires = "2027-06-01T00:00:00Z"
author = "alice-sec"

[[ignore]]
package = "fflate"
cve = "CVE-2025-9999"
reason = "Dev types only"
expires = "2027-01-01T00:00:00Z"
"#,
        )
        .unwrap();

        let mut findings = vec![
            make_finding(
                dir.path(),
                Check::Sast,
                "tools/legacy/migrate.go",
                "G201",
                Some("CWE-89"),
                None,
                None,
            ),
            // Different path -> must NOT match!
            make_finding(
                dir.path(),
                Check::Sast,
                "src/api/query.go",
                "G201",
                Some("CWE-89"),
                None,
                None,
            ),
            make_finding(
                dir.path(),
                Check::Vulnerability,
                "ui/package-lock.json",
                "CVE-2025-9999",
                None,
                Some("CVE-2025-9999"),
                Some("fflate"),
            ),
        ];

        let stats =
            apply_policy_ignores_at(&[dir.path().to_path_buf()], &mut findings, fixed_now());
        assert_eq!(stats.policy_files_loaded, 1);
        assert_eq!(stats.rules_loaded, 2);
        assert_eq!(stats.findings_suppressed, 2);
        assert_eq!(stats.findings_expired_reactivated, 0);

        assert!(findings[0].is_policy_suppressed());
        assert_eq!(findings[0].suppressions.len(), 1);
        let sup0 = &findings[0].suppressions[0];
        assert_eq!(sup0.kind, "inSource");
        assert_eq!(sup0.status.as_deref(), Some("accepted"));
        assert_eq!(
            sup0.justification.as_deref(),
            Some("Offline admin migration script")
        );
        assert_eq!(sup0.expires_at.as_deref(), Some("2027-06-01T00:00:00Z"));
        assert_eq!(sup0.source_file.as_deref(), Some(".ottoignore"));
        assert_eq!(sup0.author.as_deref(), Some("alice-sec"));

        assert!(
            !findings[1].is_policy_suppressed(),
            "non-matching path must stay active"
        );
        assert!(findings[2].is_policy_suppressed());

        // 2. YAML format
        let dir_yaml = tempfile::tempdir().unwrap();
        std::fs::write(
            dir_yaml.path().join(".ottoignore"),
            r#"ignores:
  - cwe: CWE-79
    path: "legacy/**"
    reason: "Static HTML fixtures only"
    expires: "2027-04-01T00:00:00Z"
    author: "appsec-team"
"#,
        )
        .unwrap();
        let mut yf = vec![make_finding(
            dir_yaml.path(),
            Check::Sast,
            "legacy/demo.ts",
            "xss-innerhtml",
            Some("CWE-79"),
            None,
            None,
        )];
        let ystats =
            apply_policy_ignores_at(&[dir_yaml.path().to_path_buf()], &mut yf, fixed_now());
        assert_eq!(ystats.findings_suppressed, 1);
        assert!(yf[0].is_policy_suppressed());
        assert_eq!(yf[0].suppressions[0].author.as_deref(), Some("appsec-team"));

        // 3. JSON format
        let dir_json = tempfile::tempdir().unwrap();
        std::fs::write(
            dir_json.path().join(".ottoignore"),
            r#"{"ignores":[{"rule":"otto-iac-dockerfile-expose-ssh","path":"dev/*.Dockerfile","reason":"Local dev container","expires":"2027-03-01T00:00:00Z"}]}"#,
        )
        .unwrap();
        let mut jf = vec![make_finding(
            dir_json.path(),
            Check::Misconfiguration,
            "dev/app.Dockerfile",
            "otto-iac-dockerfile-expose-ssh",
            Some("CWE-284"),
            None,
            None,
        )];
        let jstats =
            apply_policy_ignores_at(&[dir_json.path().to_path_buf()], &mut jf, fixed_now());
        assert_eq!(jstats.findings_suppressed, 1);
        assert!(jf[0].is_policy_suppressed());

        // 3. Structured line format
        let dir_lines = tempfile::tempdir().unwrap();
        std::fs::write(
            dir_lines.path().join(".ottoignore"),
            "# comment\nrule:G304 path=scripts/** reason=\"Build script only\" expires=2027-12-31 author=secops\n",
        )
        .unwrap();
        let mut lf = vec![make_finding(
            dir_lines.path(),
            Check::Sast,
            "scripts/pack.go",
            "G304",
            Some("CWE-22"),
            None,
            None,
        )];
        let lstats =
            apply_policy_ignores_at(&[dir_lines.path().to_path_buf()], &mut lf, fixed_now());
        assert_eq!(lstats.findings_suppressed, 1);
        assert_eq!(
            lf[0].suppressions[0].justification.as_deref(),
            Some("Build script only")
        );
        assert_eq!(lf[0].suppressions[0].author.as_deref(), Some("secops"));
    }

    #[test]
    fn snyk_yaml_supports_wildcard_path_glob_and_dependency_chain_with_expiry_reactivation() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(".snyk"),
            r#"version: v1.25.0
ignore:
  CVE-2025-1111:
    - 'ui > @types/three > fflate':
        reason: 'Dev types-only transitive dependency'
        expires: '2027-06-01T00:00:00.000Z'
  CVE-2024-2222:
    - '*':
        reason: 'Temporary waiver pending upstream release'
        expires: '2026-01-01T00:00:00.000Z'
  CWE-79:
    - 'legacy/**':
        reason: 'Deprecated module scheduled for removal'
        expires: '2027-01-01T00:00:00Z'
"#,
        )
        .unwrap();

        let mut f_active_chain = make_finding(
            dir.path(),
            Check::Vulnerability,
            "ui/package-lock.json",
            "CVE-2025-1111",
            None,
            Some("CVE-2025-1111"),
            Some("fflate"),
        );
        f_active_chain.reachability = Some(Reachability {
            state: ReachState::NoCallFound,
            truncated: false,
            steps: vec![
                ReachStep {
                    root_index: None,
                    symbol: Some("ui@1.0.0".into()),
                    path: Some("ui/package-lock.json".into()),
                    line: Some(1),
                },
                ReachStep {
                    root_index: None,
                    symbol: Some("@types/three@0.160.0".into()),
                    path: Some("ui/package-lock.json".into()),
                    line: Some(50),
                },
                ReachStep {
                    root_index: None,
                    symbol: Some("fflate@0.8.3".into()),
                    path: Some("ui/package-lock.json".into()),
                    line: Some(4094),
                },
            ],
        });

        let f_expired = make_finding(
            dir.path(),
            Check::Vulnerability,
            "Cargo.lock",
            "CVE-2024-2222",
            None,
            Some("CVE-2024-2222"),
            Some("some-crate"),
        );

        let f_cwe_glob = make_finding(
            dir.path(),
            Check::Sast,
            "legacy/view.ts",
            "xss-rule",
            Some("CWE-79"),
            None,
            None,
        );

        let mut findings = vec![f_active_chain, f_expired, f_cwe_glob];
        let stats =
            apply_policy_ignores_at(&[dir.path().to_path_buf()], &mut findings, fixed_now());
        assert_eq!(stats.policy_files_loaded, 1);
        assert_eq!(stats.findings_suppressed, 2);
        assert_eq!(stats.findings_expired_reactivated, 1);

        // 1. Active .snyk dependency-chain suppression.
        assert!(findings[0].is_policy_suppressed());
        assert_eq!(
            findings[0].suppressions[0].source_file.as_deref(),
            Some(".snyk")
        );
        assert_eq!(findings[0].suppressions[0].kind, "inSource");
        assert_eq!(
            findings[0].suppressions[0].status.as_deref(),
            Some("accepted")
        );

        // 2. Expired .snyk suppression -> reactivated (NOT suppressed) + explicit audit note!
        assert!(
            !findings[1].is_policy_suppressed(),
            "expired .snyk policy MUST reactivate the finding"
        );
        assert!(findings[1].suppressions.is_empty());
        let audit_note = findings[1]
            .mitigation_reason
            .as_deref()
            .expect("expired policy must attach an explicit audit note");
        assert!(audit_note.contains("expired on 2026-01-01T00:00:00Z (.snyk)"));
        assert!(audit_note.contains("Temporary waiver pending upstream release"));
        assert!(audit_note.contains("reactivated"));

        // 3. Active CWE + glob suppression.
        assert!(findings[2].is_policy_suppressed());
    }

    #[test]
    fn refuses_symlinked_policy_files_and_redacts_secrets_in_reasons() {
        let dir = tempfile::tempdir().unwrap();
        let secret_token = "ghp_1234567890abcdefghijklmnopqrstuvwxyz";

        // Policy file inside root containing a secret token inside reason/author must redact it.
        std::fs::write(
            dir.path().join(".ottoignore"),
            format!(
                "rule:secret-leak path=src/cfg.ts reason=\"Rotated token {secret_token}\" expires=2027-06-01T00:00:00Z author=\"owner {secret_token}\"\n"
            ),
        )
        .unwrap();

        let mut findings = vec![make_finding(
            dir.path(),
            Check::Secret,
            "src/cfg.ts",
            "secret-leak",
            Some("CWE-798"),
            None,
            None,
        )];
        let stats =
            apply_policy_ignores_at(&[dir.path().to_path_buf()], &mut findings, fixed_now());
        assert_eq!(stats.findings_suppressed, 1);
        let serialized = serde_json::to_string(&findings).unwrap();
        assert!(
            !serialized.contains(secret_token),
            "raw secret token MUST NEVER be echoed into suppression metadata: {serialized}"
        );

        // Symlinked `.snyk` pointing outside workspace root MUST be refused!
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let outside = tempfile::tempdir().unwrap();
            let ext_snyk = outside.path().join("external.snyk");
            std::fs::write(
                &ext_snyk,
                "version: v1.25.0\nignore:\n  G201:\n    - '*':\n        reason: 'escape attempt'\n",
            )
            .unwrap();
            let ws = tempfile::tempdir().unwrap();
            symlink(&ext_snyk, ws.path().join(".snyk")).unwrap();

            let mut sym_findings = vec![make_finding(
                ws.path(),
                Check::Sast,
                "src/db.go",
                "G201",
                Some("CWE-89"),
                None,
                None,
            )];
            let sym_stats =
                apply_policy_ignores_at(&[ws.path().to_path_buf()], &mut sym_findings, fixed_now());
            assert_eq!(
                sym_stats.policy_files_loaded, 0,
                "symlinked .snyk outside workspace must be rejected"
            );
            assert!(!sym_findings[0].is_policy_suppressed());
        }
    }
}
