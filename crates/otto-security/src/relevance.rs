//! Smart runtime-version relevance analysis and legacy finding metadata backfill.
//!
//! Pure file I/O only: reads project manifests (`go.mod`, `.nvmrc`, `package.json`,
//! `.python-version`, `pyproject.toml`, `rust-toolchain*`, `Cargo.toml`, `.sdkmanrc`,
//! `pom.xml`) and optional configured SDK roots (e.g. `$GOROOT/VERSION`, `$JAVA_HOME/release`)
//! with per-directory caching and zero subprocess spawns.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::report::{extract_cve_ids, extract_cwe_ids, trimmed_non_empty};
use crate::{Check, Finding, FindingRelevance, Severity};

const MAX_MANIFEST_BYTES: u64 = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RuntimeLang {
    Go,
    Node,
    Python,
    Rust,
    Java,
}

impl RuntimeLang {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Go => "Go",
            Self::Node => "Node.js",
            Self::Python => "Python",
            Self::Rust => "Rust",
            Self::Java => "Java",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SemVer {
    pub major: u32,
    pub minor: u32,
    pub patch: Option<u32>,
}

impl SemVer {
    pub const fn new(major: u32, minor: u32, patch: Option<u32>) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }

    fn cmp_tuple(self) -> (u32, u32, u32) {
        (self.major, self.minor, self.patch.unwrap_or(0))
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.cmp_tuple().cmp(&other.cmp_tuple())
    }
}

impl fmt::Display for SemVer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.patch {
            Some(patch) => write!(f, "{}.{}.{}", self.major, self.minor, patch),
            None => write!(f, "{}.{}", self.major, self.minor),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmpOp {
    Lt,
    Lte,
}

impl CmpOp {
    pub fn symbol(self) -> &'static str {
        match self {
            Self::Lt => "<",
            Self::Lte => "<=",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimeConstraint {
    pub lang: RuntimeLang,
    pub op: CmpOp,
    pub version: SemVer,
}

impl RuntimeConstraint {
    /// Returns `true` when `detected` falls within the vulnerable range described by `self`.
    pub fn is_vulnerable(self, detected: SemVer) -> bool {
        match (self.op, self.version.patch) {
            (CmpOp::Lt, None) => {
                (detected.major, detected.minor) < (self.version.major, self.version.minor)
            }
            (CmpOp::Lt, Some(p)) => {
                (detected.major, detected.minor, detected.patch.unwrap_or(0))
                    < (self.version.major, self.version.minor, p)
            }
            (CmpOp::Lte, None) => {
                (detected.major, detected.minor) <= (self.version.major, self.version.minor)
            }
            (CmpOp::Lte, Some(p)) => {
                (detected.major, detected.minor, detected.patch.unwrap_or(0))
                    <= (self.version.major, self.version.minor, p)
            }
        }
    }
}

/// Optional host-supplied SDK root paths and pre-detected runtime versions.
/// Keys are canonical root paths (or `""` for a project-wide fallback).
#[derive(Debug, Clone, Default)]
pub struct RuntimeHints {
    pub go_roots: BTreeMap<String, String>,
    pub node_homes: BTreeMap<String, String>,
    pub python_interpreters: BTreeMap<String, String>,
    pub rust_toolchains: BTreeMap<String, String>,
    pub java_homes: BTreeMap<String, String>,
    pub versions: BTreeMap<String, BTreeMap<RuntimeLang, SemVer>>,
}

#[derive(Debug, Clone, Default)]
struct DirRuntimes {
    versions: BTreeMap<RuntimeLang, SemVer>,
    go_has_explicit_toolchain: bool,
}

/// Evaluates runtime-version relevance for every finding whose `relevance` is `None`.
pub fn evaluate_relevance(findings: &mut [Finding], hints: &RuntimeHints) {
    let mut dir_cache: HashMap<PathBuf, DirRuntimes> = HashMap::new();
    let mut hint_cache: HashMap<String, BTreeMap<RuntimeLang, SemVer>> = HashMap::new();

    for finding in findings.iter_mut() {
        if finding.relevance.is_some() {
            continue;
        }
        if finding.check != Check::Vulnerability {
            finding.relevance = Some(FindingRelevance::Applicable);
            continue;
        }
        let mut constraints = Vec::new();
        for text in [&finding.title, &finding.description, &finding.fix] {
            for c in extract_runtime_constraints(text) {
                if !constraints.contains(&c) {
                    constraints.push(c);
                }
            }
        }
        if constraints.is_empty() {
            finding.relevance = Some(FindingRelevance::Applicable);
            continue;
        }

        let mut mitigated_match: Option<(RuntimeConstraint, SemVer)> = None;
        let mut any_vulnerable = false;

        for constraint in &constraints {
            if let Some(detected) = resolve_runtime_for_finding(
                &finding.root,
                &finding.path,
                constraint.lang,
                hints,
                &mut dir_cache,
                &mut hint_cache,
            ) {
                if constraint.is_vulnerable(detected) {
                    any_vulnerable = true;
                    break;
                } else if mitigated_match.is_none() {
                    mitigated_match = Some((*constraint, detected));
                }
            }
        }

        if !any_vulnerable {
            if let Some((constraint, detected)) = mitigated_match {
                if finding.original_severity.is_none() {
                    finding.original_severity = Some(finding.severity);
                }
                if finding.severity < Severity::Low {
                    finding.severity = Severity::Low;
                }
                finding.relevance = Some(FindingRelevance::RuntimeMitigated);
                let lang = constraint.lang.display_name();
                finding.mitigation_reason = Some(format!(
                    "Mitigated by {lang} {detected} (advisory affects {lang} {} {})",
                    constraint.op.symbol(),
                    constraint.version
                ));
                continue;
            }
        }
        finding.relevance = Some(FindingRelevance::Applicable);
    }
}

/// Backfills `cve_ids`, `cwe_ids`, `package_name`, `installed_version`, and
/// `fixed_version` for historical findings saved before those fields existed.
pub fn backfill_legacy_metadata(finding: &mut Finding) {
    if finding.check == Check::Secret {
        return;
    }
    if finding.cve_ids.is_empty() {
        finding.cve_ids = extract_cve_ids(&[&finding.rule, &finding.title, &finding.description]);
    }
    if finding.cwe_ids.is_empty() {
        finding.cwe_ids = extract_cwe_ids(&[&finding.rule, &finding.title]);
    }
    if finding.check != Check::Vulnerability {
        return;
    }
    // Legacy Trivy fix format: "Update {pkg_name} to {fixed_version}."
    if (finding.package_name.is_none() || finding.fixed_version.is_none())
        && finding.fix.starts_with("Update ")
    {
        let inner = finding
            .fix
            .trim_start_matches("Update ")
            .trim_end_matches('.');
        if let Some((pkg, fixed)) = inner.split_once(" to ") {
            if finding.package_name.is_none() {
                finding.package_name = trimmed_non_empty(pkg, 180);
            }
            if finding.fixed_version.is_none() {
                finding.fixed_version = trimmed_non_empty(fixed, 120);
            }
        }
    }
    // Legacy Trivy description format: "{pkg_name} {installed_version}. {issue.description}"
    if finding.package_name.is_none() || finding.installed_version.is_none() {
        if let Some(pkg) = finding.package_name.as_deref() {
            let prefix = format!("{pkg} ");
            if let Some(rest) = finding.description.strip_prefix(&prefix) {
                let ver = rest
                    .split_once(". ")
                    .map(|(v, _)| v)
                    .or_else(|| rest.split_whitespace().next())
                    .unwrap_or("")
                    .trim_end_matches('.');
                if looks_like_package_version(ver) {
                    finding.installed_version = trimmed_non_empty(ver, 120);
                }
            }
        } else if let Some((head, _)) = finding.description.split_once(". ") {
            let mut parts = head.split_whitespace();
            if let (Some(pkg), Some(ver), None) = (parts.next(), parts.next(), parts.next()) {
                if looks_like_package_version(ver) && !pkg.eq_ignore_ascii_case("before") {
                    finding.package_name = trimmed_non_empty(pkg, 180);
                    finding.installed_version = trimmed_non_empty(ver, 120);
                }
            }
        }
    }
}

fn looks_like_package_version(token: &str) -> bool {
    let trimmed = token.trim().strip_prefix('v').unwrap_or(token.trim());
    trimmed.bytes().next().is_some_and(|b| b.is_ascii_digit()) && trimmed.contains('.')
}

fn resolve_runtime_for_finding(
    root: &str,
    rel_path: &str,
    lang: RuntimeLang,
    hints: &RuntimeHints,
    dir_cache: &mut HashMap<PathBuf, DirRuntimes>,
    hint_cache: &mut HashMap<String, BTreeMap<RuntimeLang, SemVer>>,
) -> Option<SemVer> {
    let root_path = Path::new(root);
    let mut detected: Option<SemVer> = None;
    let mut go_explicit_toolchain = false;

    // Walk from the finding's parent directory up to `root` so nested modules
    // (e.g. `services/api/go.mod`) override the workspace root when present.
    let mut candidate_dirs = Vec::new();
    let finding_dir = Path::new(rel_path).parent();
    if let Some(rel_dir) = finding_dir {
        if !rel_dir.as_os_str().is_empty() {
            let mut cur = root_path.join(rel_dir);
            while cur.starts_with(root_path) && cur != root_path {
                candidate_dirs.push(cur.clone());
                match cur.parent() {
                    Some(parent) => cur = parent.to_path_buf(),
                    None => break,
                }
            }
        }
    }
    candidate_dirs.push(root_path.to_path_buf());

    for dir in candidate_dirs {
        let info = dir_cache
            .entry(dir.clone())
            .or_insert_with(|| detect_dir_runtimes(&dir));
        if let Some(ver) = info.versions.get(&lang).copied() {
            detected = Some(ver);
            if lang == RuntimeLang::Go {
                go_explicit_toolchain = info.go_has_explicit_toolchain;
            }
            break;
        }
    }

    let hint_versions = hint_cache
        .entry(root.to_owned())
        .or_insert_with(|| resolve_hint_versions(root, hints));
    if let Some(hint_ver) = hint_versions.get(&lang).copied() {
        detected = match (detected, lang, go_explicit_toolchain) {
            (None, _, _) => Some(hint_ver),
            // If go.mod only specified a minimum `go` directive (no explicit `toolchain`),
            // the configured GOROOT toolchain reflects the actual runtime version.
            (Some(mod_ver), RuntimeLang::Go, false) => Some(mod_ver.max(hint_ver)),
            // Explicit version hints map overrides or upgrades if higher.
            (Some(mod_ver), _, _) => {
                if hints
                    .versions
                    .get(root)
                    .and_then(|m| m.get(&lang))
                    .is_some()
                {
                    Some(hint_ver)
                } else {
                    Some(mod_ver)
                }
            }
        };
    }

    detected
}

fn lookup_hint_map<'a>(
    map: &'a BTreeMap<String, String>,
    root: &str,
    trimmed: &str,
) -> Option<&'a str> {
    map.get(root)
        .or_else(|| map.get(trimmed))
        .or_else(|| map.get(""))
        .map(String::as_str)
}

fn resolve_hint_versions(root: &str, hints: &RuntimeHints) -> BTreeMap<RuntimeLang, SemVer> {
    let mut out = BTreeMap::new();
    let trimmed = root.trim_end_matches('/');

    if let Some(go_root) = lookup_hint_map(&hints.go_roots, root, trimmed) {
        if let Some(ver) = read_goroot_version(Path::new(go_root)) {
            out.insert(RuntimeLang::Go, ver);
        }
    }
    if let Some(java_home) = lookup_hint_map(&hints.java_homes, root, trimmed) {
        if let Some(ver) = read_java_home_version(Path::new(java_home)) {
            out.insert(RuntimeLang::Java, ver);
        }
    }
    if let Some(node_home) = lookup_hint_map(&hints.node_homes, root, trimmed) {
        if let Some(ver) = extract_version_from_path(node_home, true) {
            out.insert(RuntimeLang::Node, ver);
        }
    }
    if let Some(py) = lookup_hint_map(&hints.python_interpreters, root, trimmed) {
        if let Some(ver) = extract_python_version_from_path(py) {
            out.insert(RuntimeLang::Python, ver);
        }
    }
    if let Some(rust_tc) = lookup_hint_map(&hints.rust_toolchains, root, trimmed) {
        if let Some(ver) = parse_semver_prefix(rust_tc.trim(), false) {
            out.insert(RuntimeLang::Rust, ver);
        }
    }

    if let Some(global) = hints.versions.get("") {
        for (lang, ver) in global {
            out.insert(*lang, *ver);
        }
    }
    if let Some(exact) = hints
        .versions
        .get(root)
        .or_else(|| hints.versions.get(trimmed))
    {
        for (lang, ver) in exact {
            out.insert(*lang, *ver);
        }
    }
    out
}

fn read_capped(path: &Path) -> Option<String> {
    let file = File::open(path).ok()?;
    let mut buf = String::new();
    file.take(MAX_MANIFEST_BYTES)
        .read_to_string(&mut buf)
        .ok()?;
    Some(buf)
}

fn read_goroot_version(go_root: &Path) -> Option<SemVer> {
    let text = read_capped(&go_root.join("VERSION"))?;
    let first = text.lines().next()?.trim();
    let raw = first.strip_prefix("go").unwrap_or(first);
    parse_semver_prefix(raw, false)
}

fn read_java_home_version(java_home: &Path) -> Option<SemVer> {
    let text = read_capped(&java_home.join("release"))?;
    for line in text.lines() {
        if let Some(rest) = line.trim().strip_prefix("JAVA_VERSION=") {
            let unquoted = rest.trim().trim_matches('"').trim_matches('\'');
            if let Some(ver) = parse_java_version(unquoted) {
                return Some(ver);
            }
        }
    }
    None
}

fn extract_version_from_path(path: &str, allow_single_major: bool) -> Option<SemVer> {
    for component in path.split(['/', '\\']) {
        let stripped = component
            .trim()
            .trim_start_matches("node-")
            .trim_start_matches('v');
        if let Some(ver) = parse_semver_prefix(stripped, allow_single_major) {
            return Some(ver);
        }
    }
    None
}

fn extract_python_version_from_path(path: &str) -> Option<SemVer> {
    for component in path.split(['/', '\\']).rev() {
        let lower = component.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("python") {
            let trimmed = rest.trim_start_matches('-');
            if let Some(ver) = parse_semver_prefix(trimmed, false) {
                return Some(ver);
            }
        }
    }
    None
}

fn detect_dir_runtimes(dir: &Path) -> DirRuntimes {
    let mut out = DirRuntimes::default();

    // Go: go.mod
    if let Some(go_mod) = read_capped(&dir.join("go.mod")) {
        if let Some((ver, has_toolchain)) = parse_go_mod(&go_mod) {
            out.versions.insert(RuntimeLang::Go, ver);
            out.go_has_explicit_toolchain = has_toolchain;
        }
    }

    // Node.js: .nvmrc, .node-version, package.json
    if let Some(ver) = read_capped(&dir.join(".nvmrc"))
        .and_then(|s| parse_simple_version_file(&s, true))
        .or_else(|| {
            read_capped(&dir.join(".node-version"))
                .and_then(|s| parse_simple_version_file(&s, true))
        })
        .or_else(|| {
            read_capped(&dir.join("package.json")).and_then(|s| parse_package_json_node(&s))
        })
    {
        out.versions.insert(RuntimeLang::Node, ver);
    }

    // Python: .python-version, pyproject.toml
    if let Some(ver) = read_capped(&dir.join(".python-version"))
        .and_then(|s| parse_simple_version_file(&s, false))
        .or_else(|| {
            read_capped(&dir.join("pyproject.toml")).and_then(|s| parse_pyproject_python(&s))
        })
    {
        out.versions.insert(RuntimeLang::Python, ver);
    }

    // Rust: rust-toolchain.toml, rust-toolchain, Cargo.toml
    if let Some(ver) = read_capped(&dir.join("rust-toolchain.toml"))
        .and_then(|s| parse_rust_toolchain_toml(&s))
        .or_else(|| {
            read_capped(&dir.join("rust-toolchain"))
                .and_then(|s| parse_simple_version_file(&s, false))
        })
        .or_else(|| read_capped(&dir.join("Cargo.toml")).and_then(|s| parse_cargo_rust_version(&s)))
    {
        out.versions.insert(RuntimeLang::Rust, ver);
    }

    // Java: .sdkmanrc, pom.xml
    if let Some(ver) = read_capped(&dir.join(".sdkmanrc"))
        .and_then(|s| parse_sdkmanrc_java(&s))
        .or_else(|| read_capped(&dir.join("pom.xml")).and_then(|s| parse_pom_java(&s)))
    {
        out.versions.insert(RuntimeLang::Java, ver);
    }

    out
}

pub(crate) fn parse_go_mod(content: &str) -> Option<(SemVer, bool)> {
    let mut go_ver: Option<SemVer> = None;
    let mut toolchain_ver: Option<SemVer> = None;
    for line in content.lines() {
        let trimmed = line.split("//").next().unwrap_or("").trim();
        if let Some(rest) = trimmed.strip_prefix("toolchain ") {
            let token = rest.split_whitespace().next().unwrap_or("");
            if let Some(raw) = token.strip_prefix("go") {
                if let Some(ver) = parse_semver_prefix(raw, false) {
                    toolchain_ver = Some(ver);
                }
            }
        } else if let Some(rest) = trimmed.strip_prefix("go ") {
            let token = rest.split_whitespace().next().unwrap_or("");
            if let Some(ver) = parse_semver_prefix(token, false) {
                go_ver = Some(ver);
            }
        }
    }
    match (go_ver, toolchain_ver) {
        (Some(g), Some(t)) => Some((g.max(t), true)),
        (None, Some(t)) => Some((t, true)),
        (Some(g), None) => Some((g, false)),
        (None, None) => None,
    }
}

fn parse_simple_version_file(content: &str, allow_single_major: bool) -> Option<SemVer> {
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let cleaned = trimmed.strip_prefix('v').unwrap_or(trimmed);
        if let Some(ver) = parse_semver_prefix(cleaned, allow_single_major) {
            return Some(ver);
        }
    }
    None
}

fn parse_package_json_node(content: &str) -> Option<SemVer> {
    let val: serde_json::Value = serde_json::from_str(content).ok()?;
    let spec = val["engines"]["node"].as_str()?;
    parse_node_engine_lower_bound(spec)
}

fn parse_node_engine_lower_bound(spec: &str) -> Option<SemVer> {
    // If there's an OR union (`16 || 20`), take the minimum branch to remain conservative.
    let mut min_ver: Option<SemVer> = None;
    for branch in spec.split("||") {
        let branch = branch.trim();
        if branch.is_empty() {
            return None;
        }
        let first_clause = branch.split_whitespace().next()?;
        let cleaned = first_clause
            .trim_start_matches(">=")
            .trim_start_matches('^')
            .trim_start_matches('~')
            .trim_start_matches('=')
            .trim_start_matches('v');
        if cleaned.starts_with('<') || cleaned.starts_with('>') {
            return None;
        }
        let ver = parse_semver_prefix(cleaned, true)?;
        min_ver = Some(match min_ver {
            Some(cur) => cur.min(ver),
            None => ver,
        });
    }
    min_ver
}

fn parse_pyproject_python(content: &str) -> Option<SemVer> {
    for line in content.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("requires-python") {
            let rhs = rest.trim().strip_prefix('=')?.trim();
            let unquoted = rhs.trim_matches('"').trim_matches('\'');
            for clause in unquoted.split(',') {
                let c = clause.trim();
                let raw = c
                    .strip_prefix(">=")
                    .or_else(|| c.strip_prefix("=="))
                    .or_else(|| c.strip_prefix("~="));
                if let Some(raw) = raw {
                    if let Some(ver) = parse_semver_prefix(raw.trim(), false) {
                        return Some(ver);
                    }
                }
            }
        }
    }
    None
}

fn parse_rust_toolchain_toml(content: &str) -> Option<SemVer> {
    for line in content.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("channel") {
            if let Some(rhs) = rest.trim().strip_prefix('=') {
                let unquoted = rhs.trim().trim_matches('"').trim_matches('\'');
                if let Some(ver) = parse_semver_prefix(unquoted, false) {
                    return Some(ver);
                }
            }
        }
    }
    None
}

fn parse_cargo_rust_version(content: &str) -> Option<SemVer> {
    for line in content.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("rust-version") {
            if let Some(rhs) = rest.trim().strip_prefix('=') {
                let unquoted = rhs.trim().trim_matches('"').trim_matches('\'');
                if let Some(ver) = parse_semver_prefix(unquoted, false) {
                    return Some(ver);
                }
            }
        }
    }
    None
}

fn parse_sdkmanrc_java(content: &str) -> Option<SemVer> {
    for line in content.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("java=") {
            if let Some(ver) = parse_java_version(rest.trim()) {
                return Some(ver);
            }
        }
    }
    None
}

fn parse_pom_java(content: &str) -> Option<SemVer> {
    for tag in [
        "maven.compiler.release",
        "java.version",
        "maven.compiler.source",
    ] {
        let open = format!("<{tag}>");
        let close = format!("</{tag}>");
        if let Some(start) = content.find(&open) {
            let after = &content[start + open.len()..];
            if let Some(end) = after.find(&close) {
                let raw = after[..end].trim();
                if let Some(ver) = parse_java_version(raw) {
                    return Some(ver);
                }
            }
        }
    }
    None
}

fn parse_java_version(raw: &str) -> Option<SemVer> {
    // Handle Java 8 ("1.8" / "1.8.0") as major 8 as well as Java 11/17/21 ("21", "21.0.4").
    let ver = parse_semver_prefix(raw, true)?;
    if ver.major == 1 && ver.minor >= 8 {
        Some(SemVer::new(ver.minor, ver.patch.unwrap_or(0), None))
    } else {
        Some(ver)
    }
}

fn parse_semver_prefix(raw: &str, allow_single_major: bool) -> Option<SemVer> {
    let s = raw.trim().strip_prefix('v').unwrap_or(raw.trim());
    let mut digits_len = 0usize;
    let bytes = s.as_bytes();
    while digits_len < bytes.len()
        && (bytes[digits_len].is_ascii_digit() || bytes[digits_len] == b'.')
    {
        digits_len += 1;
    }
    let core = s[..digits_len].trim_end_matches('.');
    if core.is_empty() {
        return None;
    }
    let parts: Vec<&str> = core.split('.').collect();
    match parts.as_slice() {
        [maj] if allow_single_major => {
            let major = maj.parse::<u32>().ok()?;
            // Avoid mistaking arbitrary small integers for major versions unless >= 8 (Java/Node).
            (major >= 8).then_some(SemVer::new(major, 0, None))
        }
        [maj, min] => Some(SemVer::new(
            maj.parse::<u32>().ok()?,
            min.parse::<u32>().ok()?,
            None,
        )),
        [maj, min, pat, ..] => Some(SemVer::new(
            maj.parse::<u32>().ok()?,
            min.parse::<u32>().ok()?,
            Some(pat.parse::<u32>().ok()?),
        )),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Word(String),
    Lt,
    Lte,
    Break,
}

fn tokenize(text: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'<' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                tokens.push(Token::Lte);
                i += 2;
            } else {
                tokens.push(Token::Lt);
                i += 1;
            }
            continue;
        }
        if matches!(b, b',' | b';' | b'(' | b')' | b'[' | b']') {
            tokens.push(Token::Break);
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && !matches!(bytes[i], b'<' | b',' | b';' | b'(' | b')' | b'[' | b']')
        {
            i += 1;
        }
        let raw = &text[start..i];
        let trimmed = raw.trim_matches(|c: char| matches!(c, '.' | ':' | '"' | '\'' | '!'));
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        // Split inline `go1.24` / `go1.24.0` into `["go", "1.24"]`.
        if let Some(rest) = lower.strip_prefix("go") {
            if rest.bytes().next().is_some_and(|c| c.is_ascii_digit())
                && parse_semver_prefix(rest, false).is_some()
            {
                tokens.push(Token::Word("go".into()));
                tokens.push(Token::Word(rest.into()));
                continue;
            }
        }
        tokens.push(Token::Word(lower));
        // A sentence-ending period breaks clauses so unrelated sentences don't join.
        if raw.ends_with('.') && !raw.eq_ignore_ascii_case("node.js") {
            tokens.push(Token::Break);
        }
    }
    tokens
}

fn parse_lang_token(token: &Token) -> Option<RuntimeLang> {
    let Token::Word(word) = token else {
        return None;
    };
    match word.as_str() {
        "go" | "golang" => Some(RuntimeLang::Go),
        "node" | "nodejs" | "node.js" => Some(RuntimeLang::Node),
        "python" | "cpython" => Some(RuntimeLang::Python),
        "rust" | "rustc" => Some(RuntimeLang::Rust),
        "java" | "jdk" | "openjdk" => Some(RuntimeLang::Java),
        _ => None,
    }
}

fn parse_version_token(token: &Token, lang: RuntimeLang) -> Option<SemVer> {
    let Token::Word(word) = token else {
        return None;
    };
    let allow_single_major = matches!(lang, RuntimeLang::Java | RuntimeLang::Node);
    let cleaned = word.strip_prefix('v').unwrap_or(word);
    // Reject trailing alphabetic suffixes like "2.0-beta" only if not a valid version prefix,
    // and ensure the token starts with a digit so words don't match.
    if !cleaned.bytes().next().is_some_and(|b| b.is_ascii_digit()) {
        return None;
    }
    if lang == RuntimeLang::Java {
        parse_java_version(cleaned)
    } else {
        parse_semver_prefix(cleaned, allow_single_major)
    }
}

fn is_word(tokens: &[Token], idx: usize, expected: &str) -> bool {
    matches!(tokens.get(idx), Some(Token::Word(w)) if w == expected)
}

fn skip_optional_versions(tokens: &[Token], idx: usize) -> usize {
    if is_word(tokens, idx, "version") || is_word(tokens, idx, "versions") {
        idx + 1
    } else {
        idx
    }
}

/// Extracts explicit runtime-version vulnerability constraints from advisory text.
///
/// Requires a runtime language name (`Go`, `Node.js`, `Python`, `Rust`, `Java`/`JDK`)
/// immediately adjacent to the version constraint so package version clauses like
/// `"Before 2.52.11"` are never mistaken for runtime constraints.
pub fn extract_runtime_constraints(text: &str) -> Vec<RuntimeConstraint> {
    let tokens = tokenize(text);
    let mut out = Vec::new();
    let mut push = |c: RuntimeConstraint| {
        if !out.contains(&c) {
            out.push(c);
        }
    };

    for i in 0..tokens.len() {
        // Pattern 1: "prior to <lang> [version[s]] <ver>"
        if is_word(&tokens, i, "prior") && is_word(&tokens, i + 1, "to") {
            if let Some(lang) = tokens.get(i + 2).and_then(parse_lang_token) {
                let v_idx = skip_optional_versions(&tokens, i + 3);
                if let Some(ver) = tokens.get(v_idx).and_then(|t| parse_version_token(t, lang)) {
                    push(RuntimeConstraint {
                        lang,
                        op: CmpOp::Lt,
                        version: ver,
                    });
                }
            }
            continue;
        }

        // Pattern 2: "before <lang> [version[s]] <ver>"
        if is_word(&tokens, i, "before") {
            if let Some(lang) = tokens.get(i + 1).and_then(parse_lang_token) {
                let v_idx = skip_optional_versions(&tokens, i + 2);
                if let Some(ver) = tokens.get(v_idx).and_then(|t| parse_version_token(t, lang)) {
                    push(RuntimeConstraint {
                        lang,
                        op: CmpOp::Lt,
                        version: ver,
                    });
                }
            }
            continue;
        }

        // Language-led patterns: "<lang> [version[s]] ..."
        let Some(lang) = tokens.get(i).and_then(parse_lang_token) else {
            continue;
        };
        let next = skip_optional_versions(&tokens, i + 1);

        // "<lang> [version[s]] prior to <ver>"
        if is_word(&tokens, next, "prior") && is_word(&tokens, next + 1, "to") {
            if let Some(ver) = tokens
                .get(next + 2)
                .and_then(|t| parse_version_token(t, lang))
            {
                push(RuntimeConstraint {
                    lang,
                    op: CmpOp::Lt,
                    version: ver,
                });
            }
            continue;
        }

        // "<lang> [version[s]] before|below <ver>"
        if is_word(&tokens, next, "before") || is_word(&tokens, next, "below") {
            if let Some(ver) = tokens
                .get(next + 1)
                .and_then(|t| parse_version_token(t, lang))
            {
                push(RuntimeConstraint {
                    lang,
                    op: CmpOp::Lt,
                    version: ver,
                });
            }
            continue;
        }

        // "<lang> [version[s]] older|earlier than <ver>"
        if (is_word(&tokens, next, "older") || is_word(&tokens, next, "earlier"))
            && is_word(&tokens, next + 1, "than")
        {
            if let Some(ver) = tokens
                .get(next + 2)
                .and_then(|t| parse_version_token(t, lang))
            {
                push(RuntimeConstraint {
                    lang,
                    op: CmpOp::Lt,
                    version: ver,
                });
            }
            continue;
        }

        // "<lang> [version[s]] < <ver>"
        if matches!(tokens.get(next), Some(Token::Lt)) {
            if let Some(ver) = tokens
                .get(next + 1)
                .and_then(|t| parse_version_token(t, lang))
            {
                push(RuntimeConstraint {
                    lang,
                    op: CmpOp::Lt,
                    version: ver,
                });
            }
            continue;
        }

        // "<lang> [version[s]] <= <ver>"
        if matches!(tokens.get(next), Some(Token::Lte)) {
            if let Some(ver) = tokens
                .get(next + 1)
                .and_then(|t| parse_version_token(t, lang))
            {
                push(RuntimeConstraint {
                    lang,
                    op: CmpOp::Lte,
                    version: ver,
                });
            }
            continue;
        }

        // "<lang> [version[s]] up to <ver>"
        if is_word(&tokens, next, "up") && is_word(&tokens, next + 1, "to") {
            if let Some(ver) = tokens
                .get(next + 2)
                .and_then(|t| parse_version_token(t, lang))
            {
                push(RuntimeConstraint {
                    lang,
                    op: CmpOp::Lte,
                    version: ver,
                });
            }
            continue;
        }

        // "<lang> [version[s]] through <ver>"
        if is_word(&tokens, next, "through") {
            if let Some(ver) = tokens
                .get(next + 1)
                .and_then(|t| parse_version_token(t, lang))
            {
                push(RuntimeConstraint {
                    lang,
                    op: CmpOp::Lte,
                    version: ver,
                });
            }
            continue;
        }

        // "<lang> [version[s]] <ver> and earlier|before|older|below"
        if let Some(ver) = tokens.get(next).and_then(|t| parse_version_token(t, lang)) {
            if is_word(&tokens, next + 1, "and")
                && (is_word(&tokens, next + 2, "earlier")
                    || is_word(&tokens, next + 2, "before")
                    || is_word(&tokens, next + 2, "older")
                    || is_word(&tokens, next + 2, "below"))
            {
                push(RuntimeConstraint {
                    lang,
                    op: CmpOp::Lte,
                    version: ver,
                });
            }
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_vuln(root: &Path, path: &str, rule: &str, severity: Severity, desc: &str) -> Finding {
        Finding {
            fingerprint: format!("fp-{rule}"),
            engine: "trivy".into(),
            check: Check::Vulnerability,
            severity,
            root: root.to_string_lossy().into_owned(),
            path: path.into(),
            line: None,
            end_line: None,
            sarif_source: None,
            rule: rule.into(),
            title: "Sample vulnerability".into(),
            description: desc.into(),
            fix: "Update github.com/example/pkg to 2.52.11.".into(),
            cve_ids: vec![rule.into()],
            cwe_ids: Vec::new(),
            package_name: Some("github.com/example/pkg".into()),
            installed_version: Some("2.52.10".into()),
            fixed_version: Some("2.52.11".into()),
            references: Vec::new(),
            original_severity: None,
            relevance: None,
            mitigation_reason: None,
            reachability: None,
            suppressions: Vec::new(),
        }
    }

    #[test]
    fn cve_2025_66630_mitigated_on_go_1_27_and_applicable_on_go_1_23() {
        let desc = "github.com/example/pkg 2.52.10. Before 2.52.11, on Go versions prior to 1.24, the underlying crypto/rand reader could fail silently.";

        // Go 1.27 via `go 1.27`
        let dir_127 = tempfile::tempdir().unwrap();
        std::fs::write(
            dir_127.path().join("go.mod"),
            "module example.com/app\n\ngo 1.27\n",
        )
        .unwrap();
        let mut findings = vec![sample_vuln(
            dir_127.path(),
            "go.mod",
            "CVE-2025-66630",
            Severity::Critical,
            desc,
        )];
        evaluate_relevance(&mut findings, &RuntimeHints::default());
        assert_eq!(findings[0].severity, Severity::Low);
        assert_eq!(findings[0].original_severity, Some(Severity::Critical));
        assert_eq!(
            findings[0].relevance,
            Some(FindingRelevance::RuntimeMitigated)
        );
        assert_eq!(
            findings[0].mitigation_reason.as_deref(),
            Some("Mitigated by Go 1.27 (advisory affects Go < 1.24)")
        );

        // Go 1.27.0 via `toolchain go1.27.0` with lower `go 1.22`
        let dir_tc = tempfile::tempdir().unwrap();
        std::fs::write(
            dir_tc.path().join("go.mod"),
            "module example.com/app\n\ngo 1.22\ntoolchain go1.27.0\n",
        )
        .unwrap();
        let mut findings_tc = vec![sample_vuln(
            dir_tc.path(),
            "go.mod",
            "CVE-2025-66630",
            Severity::Critical,
            desc,
        )];
        evaluate_relevance(&mut findings_tc, &RuntimeHints::default());
        assert_eq!(findings_tc[0].severity, Severity::Low);
        assert_eq!(findings_tc[0].original_severity, Some(Severity::Critical));
        assert_eq!(
            findings_tc[0].relevance,
            Some(FindingRelevance::RuntimeMitigated)
        );
        assert!(findings_tc[0]
            .mitigation_reason
            .as_deref()
            .unwrap()
            .contains("Mitigated by Go 1.27.0"));

        // Go 1.23 -> stays Critical & Applicable
        let dir_123 = tempfile::tempdir().unwrap();
        std::fs::write(
            dir_123.path().join("go.mod"),
            "module example.com/app\n\ngo 1.23\n",
        )
        .unwrap();
        let mut findings_123 = vec![sample_vuln(
            dir_123.path(),
            "go.mod",
            "CVE-2025-66630",
            Severity::Critical,
            desc,
        )];
        evaluate_relevance(&mut findings_123, &RuntimeHints::default());
        assert_eq!(findings_123[0].severity, Severity::Critical);
        assert_eq!(findings_123[0].original_severity, None);
        assert_eq!(
            findings_123[0].relevance,
            Some(FindingRelevance::Applicable)
        );
        assert_eq!(findings_123[0].mitigation_reason, None);
    }

    #[test]
    fn goroot_version_hint_mitigates_when_go_mod_has_only_minimum_go_directive() {
        let dir = tempfile::tempdir().unwrap();
        let goroot = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("go.mod"),
            "module example.com/app\n\ngo 1.22\n",
        )
        .unwrap();
        std::fs::write(
            goroot.path().join("VERSION"),
            "go1.27.0\ntime 2026-08-01T00:00:00Z\n",
        )
        .unwrap();

        let mut hints = RuntimeHints::default();
        hints.go_roots.insert(
            dir.path().to_string_lossy().into_owned(),
            goroot.path().to_string_lossy().into_owned(),
        );
        let mut findings = vec![sample_vuln(
            dir.path(),
            "go.mod",
            "CVE-2025-66630",
            Severity::Critical,
            "Before 2.52.11, on Go versions prior to 1.24, crypto/rand issue.",
        )];
        evaluate_relevance(&mut findings, &hints);
        assert_eq!(findings[0].severity, Severity::Low);
        assert_eq!(findings[0].original_severity, Some(Severity::Critical));
        assert_eq!(
            findings[0].relevance,
            Some(FindingRelevance::RuntimeMitigated)
        );
        assert_eq!(
            findings[0].mitigation_reason.as_deref(),
            Some("Mitigated by Go 1.27.0 (advisory affects Go < 1.24)")
        );
    }

    #[test]
    fn package_version_clauses_do_not_falsely_trigger_runtime_mitigation() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("go.mod"),
            "module example.com/app\n\ngo 1.27\n",
        )
        .unwrap();
        let mut findings = vec![sample_vuln(
            dir.path(),
            "go.mod",
            "CVE-2025-99999",
            Severity::High,
            "Before 2.52.11, improper input validation in parser allows denial of service.",
        )];
        evaluate_relevance(&mut findings, &RuntimeHints::default());
        assert_eq!(findings[0].severity, Severity::High);
        assert_eq!(findings[0].original_severity, None);
        assert_eq!(findings[0].relevance, Some(FindingRelevance::Applicable));
        assert_eq!(findings[0].mitigation_reason, None);
    }

    #[test]
    fn extracts_constraints_across_runtimes_without_false_language_matches() {
        assert_eq!(
            extract_runtime_constraints("Before 2.52.11, on Go versions prior to 1.24, bug."),
            vec![RuntimeConstraint {
                lang: RuntimeLang::Go,
                op: CmpOp::Lt,
                version: SemVer::new(1, 24, None),
            }]
        );
        assert_eq!(
            extract_runtime_constraints("Affects Node.js <= 18.20.1 and Python 3.10 and earlier."),
            vec![
                RuntimeConstraint {
                    lang: RuntimeLang::Node,
                    op: CmpOp::Lte,
                    version: SemVer::new(18, 20, Some(1)),
                },
                RuntimeConstraint {
                    lang: RuntimeLang::Python,
                    op: CmpOp::Lte,
                    version: SemVer::new(3, 10, None),
                },
            ]
        );
        assert_eq!(
            extract_runtime_constraints("Issue in prior to Java 17 and Rust < 1.75.0."),
            vec![
                RuntimeConstraint {
                    lang: RuntimeLang::Java,
                    op: CmpOp::Lt,
                    version: SemVer::new(17, 0, None),
                },
                RuntimeConstraint {
                    lang: RuntimeLang::Rust,
                    op: CmpOp::Lt,
                    version: SemVer::new(1, 75, Some(0)),
                },
            ]
        );
        // Must not match substrings like mongo, django, javascript, cargo
        assert!(extract_runtime_constraints(
            "Before 4.2.0 in Mongo < 5.0, Django < 4.1, JavaScript < 2.0, Cargo < 1.5"
        )
        .is_empty());
    }

    #[test]
    fn legacy_backfill_populates_cve_and_package_fields() {
        let mut finding = Finding {
            fingerprint: "abc".into(),
            engine: "trivy".into(),
            check: Check::Vulnerability,
            severity: Severity::High,
            root: "/repo".into(),
            path: "go.mod".into(),
            line: None,
            end_line: None,
            sarif_source: None,
            rule: "CVE-2025-66630".into(),
            title: "Issue".into(),
            description: "github.com/foo/bar 2.52.10. Before 2.52.11, issue.".into(),
            fix: "Update github.com/foo/bar to 2.52.11.".into(),
            cve_ids: Vec::new(),
            cwe_ids: Vec::new(),
            package_name: None,
            installed_version: None,
            fixed_version: None,
            references: Vec::new(),
            original_severity: None,
            relevance: None,
            mitigation_reason: None,
            reachability: None,
            suppressions: Vec::new(),
        };
        backfill_legacy_metadata(&mut finding);
        assert_eq!(finding.cve_ids, vec!["CVE-2025-66630"]);
        assert_eq!(finding.package_name.as_deref(), Some("github.com/foo/bar"));
        assert_eq!(finding.installed_version.as_deref(), Some("2.52.10"));
        assert_eq!(finding.fixed_version.as_deref(), Some("2.52.11"));
    }
}
