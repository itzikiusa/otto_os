//! Native, zero-external-dependency polyglot import & symbol call-graph
//! reachability analyzer for TypeScript/JavaScript/Svelte, Python, and Rust.
//!
//! Walks production source files inside each SCA finding's workspace scope
//! (honoring `.gitignore`, `BASE_EXCLUDED_DIRS`, symlink rejection, and
//! canonical workspace-root containment), extracts imported packages and
//! invoked symbols with exact 1-based `file:line` locations, and enriches
//! `Check::Vulnerability` findings:
//! - [`ReachState::Called`] with a concrete source call-site [`ReachStep`]
//!   prepended ahead of existing lockfile dependency-chain steps when the
//!   vulnerable package (or its runtime direct parent) is imported/invoked in
//!   production code.
//! - [`ReachState::NoCallFound`] (preserving lockfile dependency-chain steps)
//!   when production source files were scanned and neither the vulnerable
//!   package nor its runtime direct parent is imported or called (e.g.
//!   `devDependencies`, `@types/*`-only transitive dependencies, or test-only
//!   packages).
//!
//! Existing [`ReachState::Called`] and [`ReachState::FlowReported`] proofs
//! (such as `govulncheck` or Opengrep/SARIF dataflows) are always preserved.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::time::Instant;

use ignore::WalkBuilder;

use super::MAX_STEPS;
use crate::engine::BASE_EXCLUDED_DIRS;
use crate::report::{relative_path, text};
use crate::{Check, Finding, ReachState, ReachStep, Reachability};

const MAX_SOURCE_BYTES: u64 = 1024 * 1024;
const MAX_SOURCE_FILES_PER_SCOPE: usize = 10_000;
const MAX_SITES_PER_PACKAGE: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum PolyglotEcosystem {
    JsTs,
    Python,
    Rust,
    Java,
    CSharp,
    Ruby,
    Php,
}

/// Summary metrics returned by [`enrich_polyglot_reachability`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PolyglotReachStats {
    pub scopes_indexed: usize,
    pub source_files_scanned: usize,
    pub findings_called: usize,
    pub findings_no_call: usize,
    pub elapsed_us: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CallSite {
    rel_path: String,
    line: u64,
    symbol: String,
    is_call: bool,
}

#[derive(Debug, Default)]
struct SourceUsageIndex {
    files_scanned: usize,
    /// Normalized package key -> best production call/import sites.
    usages: HashMap<String, Vec<CallSite>>,
}

impl SourceUsageIndex {
    fn record(&mut self, pkg_key: String, site: CallSite) {
        if pkg_key.is_empty() {
            return;
        }
        let sites = self.usages.entry(pkg_key).or_default();
        if sites
            .iter()
            .any(|s| s.rel_path == site.rel_path && s.line == site.line && s.symbol == site.symbol)
        {
            return;
        }
        if site.is_call {
            // Prefer concrete call sites ahead of import-only sites.
            if let Some(pos) = sites.iter().position(|s| !s.is_call) {
                if sites.len() >= MAX_SITES_PER_PACKAGE {
                    sites[pos] = site;
                } else {
                    sites.insert(pos, site);
                }
                return;
            }
        }
        if sites.len() < MAX_SITES_PER_PACKAGE {
            sites.push(site);
        }
    }

    fn best_site(&self, pkg_key: &str) -> Option<&CallSite> {
        self.usages.get(pkg_key)?.first()
    }
}

fn ecosystem_for_finding_path(norm_path: &str) -> Option<(PolyglotEcosystem, String)> {
    let fname = norm_path
        .rsplit('/')
        .next()
        .unwrap_or(norm_path)
        .to_ascii_lowercase();
    let eco = match fname.as_str() {
        "package.json"
        | "package-lock.json"
        | "pnpm-lock.yaml"
        | "yarn.lock"
        | "bun.lock"
        | "npm-shrinkwrap.json" => PolyglotEcosystem::JsTs,
        "cargo.lock" | "cargo.toml" => PolyglotEcosystem::Rust,
        "poetry.lock" | "uv.lock" | "pyproject.toml" | "pipfile" | "pipfile.lock" | "setup.py"
        | "setup.cfg" => PolyglotEcosystem::Python,
        "pom.xml" | "build.gradle" | "build.gradle.kts" | "gradle.lockfile" => {
            PolyglotEcosystem::Java
        }
        "packages.lock.json" => PolyglotEcosystem::CSharp,
        "gemfile" | "gemfile.lock" => PolyglotEcosystem::Ruby,
        "composer.json" | "composer.lock" => PolyglotEcosystem::Php,
        other if other.starts_with("requirements") && other.ends_with(".txt") => {
            PolyglotEcosystem::Python
        }
        other if other.ends_with(".csproj") => PolyglotEcosystem::CSharp,
        _ => return None,
    };
    let scope_rel = match norm_path.rsplit_once('/') {
        Some((dir, _)) => dir.to_owned(),
        None => String::new(),
    };
    Some((eco, scope_rel))
}

fn is_safe_relative(path: &Path) -> bool {
    !path.components().any(|c| {
        matches!(
            c,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    })
}

fn is_test_or_non_prod_path(rel_path: &str, eco: PolyglotEcosystem) -> bool {
    let lower = rel_path.to_ascii_lowercase();
    let fname = lower.rsplit('/').next().unwrap_or(lower.as_str());

    // Directory segment checks shared across ecosystems.
    for seg in lower.split('/') {
        if matches!(
            seg,
            "__tests__"
                | "__mocks__"
                | "__fixtures__"
                | "test"
                | "tests"
                | "spec"
                | "specs"
                | "e2e"
                | "playwright"
                | "fixtures"
                | "benches"
                | "examples"
                | "storybook"
                | ".storybook"
        ) {
            return true;
        }
    }

    match eco {
        PolyglotEcosystem::JsTs => {
            fname.ends_with(".d.ts")
                || fname.ends_with(".d.mts")
                || fname.ends_with(".d.cts")
                || fname.contains(".test.")
                || fname.contains(".spec.")
                || fname.contains(".stories.")
                || fname.contains(".e2e.")
                || fname.ends_with(".config.ts")
                || fname.ends_with(".config.js")
                || fname.ends_with(".config.mjs")
                || fname.ends_with(".config.cjs")
        }
        PolyglotEcosystem::Python => {
            fname == "conftest.py"
                || fname.starts_with("test_")
                || fname.ends_with("_test.py")
                || fname == "setup.py"
        }
        PolyglotEcosystem::Rust => {
            fname.ends_with("_test.rs")
                || fname.ends_with("_tests.rs")
                || fname == "tests.rs"
                || fname == "build.rs"
        }
        PolyglotEcosystem::Java => {
            fname.ends_with("test.java")
                || fname.ends_with("tests.java")
                || fname.ends_with("itcase.java")
                || fname.ends_with("ctcase.java")
                || fname.ends_with("test.kt")
        }
        PolyglotEcosystem::CSharp => fname.ends_with("test.cs") || fname.ends_with("tests.cs"),
        PolyglotEcosystem::Ruby => fname.ends_with("_spec.rb") || fname.ends_with("_test.rb"),
        PolyglotEcosystem::Php => fname.ends_with("test.php"),
    }
}

fn matches_ecosystem_extension(path: &Path, eco: PolyglotEcosystem) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    match eco {
        PolyglotEcosystem::JsTs => matches!(
            ext.to_ascii_lowercase().as_str(),
            "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "svelte"
        ),
        PolyglotEcosystem::Python => ext.eq_ignore_ascii_case("py"),
        PolyglotEcosystem::Rust => ext.eq_ignore_ascii_case("rs"),
        PolyglotEcosystem::Java => {
            ext.eq_ignore_ascii_case("java") || ext.eq_ignore_ascii_case("kt")
        }
        PolyglotEcosystem::CSharp => ext.eq_ignore_ascii_case("cs"),
        PolyglotEcosystem::Ruby => ext.eq_ignore_ascii_case("rb"),
        PolyglotEcosystem::Php => ext.eq_ignore_ascii_case("php"),
    }
}

fn normalize_pkg_keys(eco: PolyglotEcosystem, raw_pkg: &str) -> Vec<String> {
    let trimmed = raw_pkg.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    match eco {
        PolyglotEcosystem::JsTs => vec![trimmed.to_ascii_lowercase()],
        PolyglotEcosystem::Rust => {
            vec![trimmed.to_ascii_lowercase().replace('-', "_")]
        }
        PolyglotEcosystem::Python => {
            let lower = trimmed.to_ascii_lowercase();
            let norm = lower.replace(['-', '.'], "_");
            let mut keys = vec![norm.clone()];
            if let Some(alias) = pypi_import_alias(&lower) {
                if alias != norm {
                    keys.push(alias.to_owned());
                }
            }
            keys
        }
        PolyglotEcosystem::Java => {
            let lower = trimmed.to_ascii_lowercase();
            let mut keys = Vec::new();
            if let Some((group, artifact)) = lower.split_once(':') {
                if !group.is_empty() {
                    keys.push(group.to_owned());
                    // Also index parent group prefix for packages like
                    // `com.fasterxml.jackson.core:jackson-databind` -> `com.fasterxml.jackson`.
                    let parts: Vec<&str> = group.split('.').collect();
                    if parts.len() >= 3 {
                        keys.push(parts[..3].join("."));
                    }
                    if parts.len() >= 2 && !artifact.is_empty() {
                        let art_clean = artifact.replace('-', ".");
                        keys.push(format!("{}.{art_clean}", parts[..2].join(".")));
                    }
                }
            } else {
                keys.push(lower);
            }
            keys
        }
        PolyglotEcosystem::CSharp => {
            let lower = trimmed.to_ascii_lowercase();
            let mut keys = vec![lower.clone()];
            if let Some((prefix, _)) = lower.split_once('.') {
                if prefix.len() >= 3 && prefix != "system" && prefix != "microsoft" {
                    keys.push(prefix.to_owned());
                }
            }
            keys
        }
        PolyglotEcosystem::Ruby => {
            let lower = trimmed.to_ascii_lowercase();
            let mut keys = vec![lower.clone()];
            if lower.contains('-') {
                keys.push(lower.replace('-', "/"));
                keys.push(lower.replace('-', "_"));
            }
            keys
        }
        PolyglotEcosystem::Php => {
            let lower = trimmed.to_ascii_lowercase();
            let mut keys = vec![lower.clone()];
            if let Some((vendor, pkg)) = lower.split_once('/') {
                keys.push(format!("{vendor}\\{}", pkg.replace('-', "")));
                keys.push(vendor.to_owned());
            }
            keys
        }
    }
}

fn pypi_import_alias(lower_dist: &str) -> Option<&'static str> {
    match lower_dist {
        "pyyaml" => Some("yaml"),
        "pillow" => Some("pil"),
        "beautifulsoup4" => Some("bs4"),
        "scikit-learn" | "sklearn" => Some("sklearn"),
        "python-dateutil" => Some("dateutil"),
        "python-jose" => Some("jose"),
        "pyjwt" => Some("jwt"),
        "pycryptodome" | "pycryptodomex" => Some("crypto"),
        "pyopenssl" => Some("openssl"),
        "opencv-python" | "opencv-python-headless" | "opencv-contrib-python" => Some("cv2"),
        "ruamel.yaml" => Some("ruamel"),
        "attrs" => Some("attr"),
        "psycopg2-binary" => Some("psycopg2"),
        "mysqlclient" => Some("mysqldb"),
        "protobuf" | "google-auth" | "google-api-core" => Some("google"),
        "pymupdf" => Some("fitz"),
        "python-dotenv" => Some("dotenv"),
        "python-multipart" => Some("multipart"),
        "websocket-client" => Some("websocket"),
        _ => None,
    }
}

fn strip_step_package_name(symbol: &str) -> &str {
    let base = symbol.split(" (via ").next().unwrap_or(symbol).trim();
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

fn extract_direct_parent_from_steps(steps: &[ReachStep], target_pkg: &str) -> Option<String> {
    // `sca_graph::build_chain_reach_steps` emits:
    //   [0] root@ver -> [1] direct_parent@ver -> ... -> [last] target@ver (via ...)
    if steps.len() < 3 {
        return None;
    }
    let sym = steps[1].symbol.as_deref()?;
    let parent = strip_step_package_name(sym);
    if parent.is_empty() || parent.eq_ignore_ascii_case(target_pkg) {
        return None;
    }
    Some(parent.to_owned())
}

// ===========================================================================
// Language-specific source analyzers
// ===========================================================================

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b == b'$'
}

fn is_valid_ident(s: &str) -> bool {
    let bytes = s.as_bytes();
    !bytes.is_empty() && is_ident_start(bytes[0]) && bytes.iter().all(|&b| is_ident_byte(b))
}

/// Find member calls (`binding.method(`) or direct calls (`binding(`) on `line`.
fn find_binding_call(line: &str, binding: &str) -> Option<String> {
    let bytes = line.as_bytes();
    let needle = binding.as_bytes();
    if needle.is_empty() || bytes.len() < needle.len() + 1 {
        return None;
    }
    let mut start = 0usize;
    while let Some(pos) = line[start..].find(binding) {
        let abs = start + pos;
        let before_ok = abs == 0
            || (!is_ident_byte(bytes[abs - 1]) && bytes[abs - 1] != b'.' && bytes[abs - 1] != b':');
        let after = abs + needle.len();
        if before_ok && after < bytes.len() {
            // Skip optional spaces after binding.
            let mut j = after;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'(' {
                return Some(String::new());
            }
            if j < bytes.len() && bytes[j] == b'.' {
                let mut m_start = j + 1;
                while m_start < bytes.len() && bytes[m_start].is_ascii_whitespace() {
                    m_start += 1;
                }
                let mut m_end = m_start;
                while m_end < bytes.len() && is_ident_byte(bytes[m_end]) {
                    m_end += 1;
                }
                if m_end > m_start {
                    let mut k = m_end;
                    while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                        k += 1;
                    }
                    if k < bytes.len() && bytes[k] == b'(' {
                        return Some(line[m_start..m_end].to_owned());
                    }
                }
            }
        }
        start = abs + needle.len();
    }
    None
}

// ---------------------------------------------------------------------------
// 1. TypeScript / JavaScript / Svelte analyzer
// ---------------------------------------------------------------------------

fn normalize_js_specifier(spec: &str) -> Option<String> {
    let s = spec.trim();
    if s.is_empty()
        || s.starts_with('.')
        || s.starts_with('/')
        || s.starts_with("node:")
        || s.starts_with("http:")
        || s.starts_with("https:")
        || s.starts_with("data:")
        || s.starts_with('$')
        || s.starts_with('#')
        || s.starts_with("~")
    {
        return None;
    }
    let lower = s.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix('@') {
        let mut parts = rest.split('/');
        let scope = parts.next()?;
        let pkg = parts.next()?;
        if scope.is_empty() || pkg.is_empty() {
            return None;
        }
        Some(format!("@{scope}/{pkg}"))
    } else {
        let pkg = lower.split('/').next()?;
        (!pkg.is_empty()).then(|| pkg.to_owned())
    }
}

fn extract_quoted_specifier(s: &str) -> Option<(&str, usize)> {
    let bytes = s.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'\'' || b == b'"' {
            let start = i + 1;
            if let Some(end_rel) = s[start..].find(b as char) {
                return Some((&s[start..start + end_rel], start + end_rel + 1));
            }
            return None;
        }
    }
    None
}

/// Extract `(1-based line_no, line_text)` slices of JS/TS code from `.svelte`
/// `<script ...>...</script>` blocks, or all lines for non-Svelte JS/TS files.
fn js_code_lines(content: &str, is_svelte: bool) -> Vec<(u64, &str)> {
    if !is_svelte {
        return content
            .lines()
            .enumerate()
            .map(|(i, l)| ((i + 1) as u64, l))
            .collect();
    }
    let mut out = Vec::new();
    let mut in_script = false;
    for (i, line) in content.lines().enumerate() {
        let line_no = (i + 1) as u64;
        let lower = line.to_ascii_lowercase();
        if !in_script {
            if let Some(open) = lower.find("<script") {
                if let Some(gt) = lower[open..].find('>') {
                    let after = &line[open + gt + 1..];
                    if let Some(close) = after.to_ascii_lowercase().find("</script>") {
                        out.push((line_no, &after[..close]));
                    } else {
                        in_script = true;
                        if !after.trim().is_empty() {
                            out.push((line_no, after));
                        }
                    }
                }
            }
        } else if let Some(close) = lower.find("</script>") {
            let before = &line[..close];
            if !before.trim().is_empty() {
                out.push((line_no, before));
            }
            in_script = false;
        } else {
            out.push((line_no, line));
        }
    }
    out
}

/// Strip `//` and `/* ... */` comments on a single line while updating `in_block`.
fn strip_c_style_comments(line: &str, in_block: &mut bool) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0usize;
    let mut in_quote: Option<u8> = None;
    while i < bytes.len() {
        if *in_block {
            if i + 1 < bytes.len() && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                *in_block = false;
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        let b = bytes[i];
        if let Some(q) = in_quote {
            out.push(b as char);
            if b == b'\\' && i + 1 < bytes.len() {
                i += 1;
                out.push(bytes[i] as char);
            } else if b == q {
                in_quote = None;
            }
            i += 1;
            continue;
        }
        if matches!(b, b'"' | b'\'' | b'`') {
            in_quote = Some(b);
            out.push(b as char);
            i += 1;
            continue;
        }
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            break;
        }
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            *in_block = true;
            i += 2;
            continue;
        }
        out.push(b as char);
        i += 1;
    }
    out
}

#[derive(Debug, Clone)]
struct LocalBinding {
    pkg: String,
    local: String,
    imported_symbol: Option<String>,
}

/// Parse named import clause `{ a, b as c, type T }` -> `(runtime_bindings, all_type_only)`.
fn parse_js_named_clause(clause: &str, pkg: &str) -> (Vec<LocalBinding>, bool) {
    let mut bindings = Vec::new();
    let mut total_items = 0usize;
    let mut type_items = 0usize;
    for raw_item in clause.split(',') {
        let item = raw_item.trim();
        if item.is_empty() {
            continue;
        }
        total_items += 1;
        if let Some(rest) = item.strip_prefix("type") {
            if rest.starts_with(char::is_whitespace) {
                type_items += 1;
                continue;
            }
        }
        let (orig, local) = if let Some((l, r)) = item.split_once(" as ") {
            (l.trim(), r.trim())
        } else if let Some((l, r)) = item.split_once(':') {
            // CommonJS destructuring `const { merge: lodashMerge } = require('lodash')`
            (l.trim(), r.trim())
        } else {
            (item, item)
        };
        if is_valid_ident(local) {
            bindings.push(LocalBinding {
                pkg: pkg.to_owned(),
                local: local.to_owned(),
                imported_symbol: Some(orig.to_owned()),
            });
        }
    }
    let all_type = total_items > 0 && type_items == total_items;
    (bindings, all_type)
}

fn analyze_js_ts_file(
    rel_path: &str,
    content: &str,
    is_svelte: bool,
    index: &mut SourceUsageIndex,
) {
    let raw_lines = js_code_lines(content, is_svelte);
    let mut in_block = false;
    let mut clean_lines: Vec<(u64, String)> = Vec::with_capacity(raw_lines.len());
    for (line_no, raw) in raw_lines {
        let cleaned = strip_c_style_comments(raw, &mut in_block);
        clean_lines.push((line_no, cleaned));
    }

    let mut bindings: Vec<LocalBinding> = Vec::new();
    let mut import_lines: HashSet<u64> = HashSet::new();

    let mut idx = 0usize;
    while idx < clean_lines.len() {
        let (line_no, ref line) = clean_lines[idx];
        let trimmed = line.trim();
        if trimmed.is_empty() {
            idx += 1;
            continue;
        }

        // 1. Static `import ...` / `export ... from '...'` (single or multi-line).
        let is_import_stmt = trimmed.starts_with("import ")
            || trimmed.starts_with("import{")
            || trimmed.starts_with("import*")
            || trimmed.starts_with("import'")
            || trimmed.starts_with("import\"");
        let is_export_from =
            trimmed.starts_with("export ") && (trimmed.contains(" from ") || trimmed.contains('{'));

        if is_import_stmt || is_export_from {
            // Skip explicit TypeScript `import type` / `export type`.
            if trimmed.starts_with("import type ")
                || trimmed.starts_with("import type{")
                || trimmed.starts_with("export type ")
                || trimmed.starts_with("export type{")
            {
                idx += 1;
                continue;
            }

            let mut stmt = trimmed.to_owned();
            let mut end_idx = idx;
            while !stmt.contains(" from ")
                && !stmt.contains(" from'")
                && !stmt.contains(" from\"")
                && !(is_import_stmt
                    && (stmt.starts_with("import '")
                        || stmt.starts_with("import \"")
                        || stmt.starts_with("import'")
                        || stmt.starts_with("import\"")))
                && !stmt.contains(';')
                && end_idx + 1 < clean_lines.len()
                && end_idx - idx < 24
            {
                end_idx += 1;
                stmt.push(' ');
                stmt.push_str(clean_lines[end_idx].1.trim());
            }

            if let Some(from_pos) = stmt
                .rfind(" from ")
                .or_else(|| stmt.rfind(" from'"))
                .or_else(|| stmt.rfind(" from\""))
            {
                let after_from = &stmt[from_pos + 5..];
                if let Some((spec, _)) = extract_quoted_specifier(after_from) {
                    if let Some(pkg) = normalize_js_specifier(spec) {
                        let clause = stmt[..from_pos]
                            .trim_start_matches("import")
                            .trim_start_matches("export")
                            .trim();
                        let mut all_type_only = false;
                        if let (Some(open), Some(close)) = (clause.find('{'), clause.rfind('}')) {
                            if close > open {
                                let (named, only_types) =
                                    parse_js_named_clause(&clause[open + 1..close], &pkg);
                                let before_brace =
                                    clause[..open].trim().trim_end_matches(',').trim();
                                if is_valid_ident(before_brace) {
                                    bindings.push(LocalBinding {
                                        pkg: pkg.clone(),
                                        local: before_brace.to_owned(),
                                        imported_symbol: None,
                                    });
                                } else if only_types {
                                    all_type_only = true;
                                }
                                bindings.extend(named);
                            }
                        } else if let Some(star_as) = clause.find("* as ") {
                            let local = clause[star_as + 5..].trim();
                            if is_valid_ident(local) {
                                bindings.push(LocalBinding {
                                    pkg: pkg.clone(),
                                    local: local.to_owned(),
                                    imported_symbol: None,
                                });
                            }
                        } else if is_valid_ident(clause) {
                            bindings.push(LocalBinding {
                                pkg: pkg.clone(),
                                local: clause.to_owned(),
                                imported_symbol: None,
                            });
                        }

                        if !all_type_only {
                            for (ln, _) in &clean_lines[idx..=end_idx] {
                                import_lines.insert(*ln);
                            }
                            index.record(
                                pkg.clone(),
                                CallSite {
                                    rel_path: rel_path.to_owned(),
                                    line: line_no,
                                    symbol: format!("import {pkg}"),
                                    is_call: false,
                                },
                            );
                        }
                    }
                }
                idx = end_idx + 1;
                continue;
            } else if is_import_stmt {
                // Side-effect import: `import 'pkg'`
                if let Some((spec, _)) =
                    extract_quoted_specifier(trimmed.trim_start_matches("import"))
                {
                    if let Some(pkg) = normalize_js_specifier(spec) {
                        import_lines.insert(line_no);
                        index.record(
                            pkg.clone(),
                            CallSite {
                                rel_path: rel_path.to_owned(),
                                line: line_no,
                                symbol: format!("import {pkg}"),
                                is_call: true,
                            },
                        );
                    }
                }
            }
        }

        // 2. CommonJS `require('pkg')` and dynamic `import('pkg')` anywhere on line.
        for kw in ["require(", "import("] {
            let mut search = 0usize;
            while let Some(pos) = line[search..].find(kw) {
                let abs = search + pos;
                let before_ok = abs == 0 || !is_ident_byte(line.as_bytes()[abs - 1]);
                let arg_slice = &line[abs + kw.len()..];
                if before_ok {
                    if let Some((spec, _)) = extract_quoted_specifier(arg_slice) {
                        if let Some(pkg) = normalize_js_specifier(spec) {
                            let is_dyn = kw == "import(";
                            index.record(
                                pkg.clone(),
                                CallSite {
                                    rel_path: rel_path.to_owned(),
                                    line: line_no,
                                    symbol: if is_dyn {
                                        format!("import({pkg})")
                                    } else {
                                        format!("require({pkg})")
                                    },
                                    is_call: is_dyn,
                                },
                            );
                            if !is_dyn {
                                // Extract `const foo = require('pkg')` or `const { a } = require('pkg')`.
                                let lhs = line[..abs].trim().trim_end_matches('=').trim();
                                let lhs = lhs
                                    .strip_prefix("const ")
                                    .or_else(|| lhs.strip_prefix("let "))
                                    .or_else(|| lhs.strip_prefix("var "))
                                    .unwrap_or(lhs)
                                    .trim();
                                if let (Some(open), Some(close)) = (lhs.find('{'), lhs.rfind('}')) {
                                    if close > open {
                                        let (named, _) =
                                            parse_js_named_clause(&lhs[open + 1..close], &pkg);
                                        bindings.extend(named);
                                    }
                                } else if is_valid_ident(lhs) {
                                    bindings.push(LocalBinding {
                                        pkg: pkg.clone(),
                                        local: lhs.to_owned(),
                                        imported_symbol: None,
                                    });
                                }
                            }
                        }
                    }
                }
                search = abs + kw.len();
            }
        }

        idx += 1;
    }

    // 3. Scan non-import lines for actual calls against local bindings.
    if !bindings.is_empty() {
        for (line_no, line) in &clean_lines {
            if import_lines.contains(line_no) || !line.contains('(') {
                continue;
            }
            for b in &bindings {
                if let Some(member) = find_binding_call(line, &b.local) {
                    let sym = if !member.is_empty() {
                        format!("{}.{member}", b.pkg)
                    } else if let Some(orig) = &b.imported_symbol {
                        format!("{}.{orig}", b.pkg)
                    } else {
                        b.pkg.clone()
                    };
                    index.record(
                        b.pkg.clone(),
                        CallSite {
                            rel_path: rel_path.to_owned(),
                            line: *line_no,
                            symbol: sym,
                            is_call: true,
                        },
                    );
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 2. Python analyzer
// ---------------------------------------------------------------------------

fn strip_python_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut in_quote: Option<u8> = None;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                in_quote = None;
            }
        } else if matches!(b, b'"' | b'\'') {
            in_quote = Some(b);
        } else if b == b'#' {
            return line[..i].trim_end();
        }
        i += 1;
    }
    line.trim_end()
}

fn analyze_python_file(rel_path: &str, content: &str, index: &mut SourceUsageIndex) {
    let mut in_triple: Option<&str> = None;
    let mut clean_lines: Vec<(u64, String)> = Vec::new();

    for (i, raw) in content.lines().enumerate() {
        let line_no = (i + 1) as u64;
        if let Some(delim) = in_triple {
            if raw.contains(delim) {
                in_triple = None;
            }
            continue;
        }
        let trimmed = raw.trim();
        for delim in ["\"\"\"", "'''"] {
            if trimmed.starts_with(delim) {
                let count = trimmed.matches(delim).count();
                if count == 1 {
                    in_triple = Some(delim);
                }
                // Skip docstring line either way.
                continue;
            }
        }
        if trimmed.starts_with("\"\"\"") || trimmed.starts_with("'''") {
            continue;
        }
        let no_comment = strip_python_comment(raw);
        if !no_comment.trim().is_empty() {
            clean_lines.push((line_no, no_comment.to_owned()));
        }
    }

    let mut bindings: Vec<LocalBinding> = Vec::new();
    let mut import_lines: HashSet<u64> = HashSet::new();

    let mut idx = 0usize;
    while idx < clean_lines.len() {
        let (line_no, ref line) = clean_lines[idx];
        let trimmed = line.trim();

        if let Some(rest) = trimmed.strip_prefix("import ") {
            import_lines.insert(line_no);
            for part in rest.split(',') {
                let item = part.trim();
                if item.is_empty() {
                    continue;
                }
                let (mod_path, alias) = if let Some((m, a)) = item.split_once(" as ") {
                    (m.trim(), Some(a.trim()))
                } else {
                    (item, None)
                };
                let pkg = mod_path
                    .split('.')
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if !is_valid_ident(&pkg) {
                    continue;
                }
                let local = alias.unwrap_or(&pkg);
                if is_valid_ident(local) {
                    bindings.push(LocalBinding {
                        pkg: pkg.clone(),
                        local: local.to_owned(),
                        imported_symbol: None,
                    });
                }
                index.record(
                    pkg.clone(),
                    CallSite {
                        rel_path: rel_path.to_owned(),
                        line: line_no,
                        symbol: format!("import {pkg}"),
                        is_call: false,
                    },
                );
            }
        } else if let Some(rest) = trimmed.strip_prefix("from ") {
            if !rest.starts_with('.') {
                let mut stmt = rest.to_owned();
                let mut end_idx = idx;
                if stmt.contains('(') && !stmt.contains(')') {
                    while !stmt.contains(')')
                        && end_idx + 1 < clean_lines.len()
                        && end_idx - idx < 24
                    {
                        end_idx += 1;
                        stmt.push(' ');
                        stmt.push_str(clean_lines[end_idx].1.trim());
                    }
                }
                if let Some((mod_path, imported)) = stmt.split_once(" import ") {
                    let mod_path = mod_path.trim();
                    let pkg = mod_path
                        .split('.')
                        .next()
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    if is_valid_ident(&pkg) {
                        for (ln, _) in &clean_lines[idx..=end_idx] {
                            import_lines.insert(*ln);
                        }
                        let imported_clean = imported
                            .trim()
                            .trim_start_matches('(')
                            .trim_end_matches(')');
                        for part in imported_clean.split(',') {
                            let item = part.trim();
                            if item.is_empty() || item == "*" {
                                continue;
                            }
                            let (orig, local) = if let Some((o, a)) = item.split_once(" as ") {
                                (o.trim(), a.trim())
                            } else {
                                (item, item)
                            };
                            if is_valid_ident(local) {
                                bindings.push(LocalBinding {
                                    pkg: pkg.clone(),
                                    local: local.to_owned(),
                                    imported_symbol: Some(orig.to_owned()),
                                });
                            }
                        }
                        index.record(
                            pkg.clone(),
                            CallSite {
                                rel_path: rel_path.to_owned(),
                                line: line_no,
                                symbol: format!("from {mod_path} import"),
                                is_call: false,
                            },
                        );
                    }
                }
                idx = end_idx + 1;
                continue;
            }
        }
        idx += 1;
    }

    if !bindings.is_empty() {
        for (line_no, line) in &clean_lines {
            if import_lines.contains(line_no) || !line.contains('(') {
                continue;
            }
            for b in &bindings {
                if let Some(member) = find_binding_call(line, &b.local) {
                    let sym = if !member.is_empty() {
                        format!("{}.{member}", b.pkg)
                    } else if let Some(orig) = &b.imported_symbol {
                        format!("{}.{orig}", b.pkg)
                    } else {
                        b.pkg.clone()
                    };
                    index.record(
                        b.pkg.clone(),
                        CallSite {
                            rel_path: rel_path.to_owned(),
                            line: *line_no,
                            symbol: sym,
                            is_call: true,
                        },
                    );
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 3. Rust analyzer (with `#[cfg(test)]` exclusion and `-` -> `_` normalization)
// ---------------------------------------------------------------------------

#[derive(Default)]
struct RustLexState {
    block_comment_depth: usize,
    in_string: bool,
    raw_string_hashes: Option<usize>,
}

/// Match a Rust raw string prefix (`r"`, `r#"`, `br#"`, `cr#"`) at byte index `i`.
/// Returns `Some((consumed_bytes, hash_count))` when `i` starts a raw string literal
/// (distinct from raw identifiers like `r#match` which lack an immediate `"`).
fn match_rust_raw_string_start(bytes: &[u8], i: usize) -> Option<(usize, usize)> {
    if i > 0 && is_ident_byte(bytes[i - 1]) {
        return None;
    }
    let prefix_len = if bytes[i] == b'r' {
        1
    } else if matches!(bytes[i], b'b' | b'c') && i + 1 < bytes.len() && bytes[i + 1] == b'r' {
        2
    } else {
        return None;
    };
    let mut j = i + prefix_len;
    let mut hashes = 0usize;
    while j < bytes.len() && bytes[j] == b'#' {
        hashes += 1;
        j += 1;
    }
    if j < bytes.len() && bytes[j] == b'"' {
        Some((j - i + 1, hashes))
    } else {
        None
    }
}

/// Match a Rust character literal starting at `bytes[i] == b'\''` (e.g. `'a'`, `'\''`,
/// `'\n'`, `'\x7f'`, `'\u{7b}'`). Returns `None` for lifetimes (`'a`, `'static`, `'_`)
/// and loop labels (`'outer:`).
fn match_rust_char_literal(line: &str, i: usize) -> Option<usize> {
    let rest = line.get(i + 1..)?;
    let rbytes = rest.as_bytes();
    if rbytes.is_empty() {
        return None;
    }
    if rbytes[0] == b'\\' {
        if let Some(unicode_body) = rest.strip_prefix("\\u{") {
            let close = unicode_body.find('}')?;
            if close == 0 || close > 12 {
                return None;
            }
            if !unicode_body[..close]
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || b == b'_')
            {
                return None;
            }
            let after_brace = 3 + close + 1;
            if rbytes.get(after_brace) == Some(&b'\'') {
                return Some(1 + after_brace + 1);
            }
            return None;
        }
        if rest.starts_with("\\x") {
            if rbytes.len() >= 5
                && rbytes[2].is_ascii_hexdigit()
                && rbytes[3].is_ascii_hexdigit()
                && rbytes[4] == b'\''
            {
                return Some(1 + 5);
            }
            return None;
        }
        if rbytes.len() >= 3 && rbytes[2] == b'\'' {
            return Some(1 + 3);
        }
        return None;
    }
    let ch = rest.chars().next()?;
    if ch == '\'' || ch == '\\' || ch == '\n' || ch == '\r' {
        return None;
    }
    let clen = ch.len_utf8();
    if rbytes.get(clen) == Some(&b'\'') {
        Some(1 + clen + 1)
    } else {
        None
    }
}

/// Strip Rust `//` line comments, nested `/* /* ... */ */` block comments,
/// normal/byte/c string literals, multi-line raw strings (`r#"..."#`, `r"..."`),
/// and character literals (`'a'`, `'\''`, `'{'`, `'}'`), replacing literal
/// contents with empty `""`/`''` placeholders while preserving Rust lifetimes
/// (`&'a str`, `'static`, `<'a>`) verbatim.
///
/// Because literal payloads are stripped, `{` and `}` inside strings, raw
/// strings, and char literals never interfere with brace counting.
fn strip_rust_comments_and_strings(line: &str, state: &mut RustLexState) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0usize;

    while i < bytes.len() {
        if state.block_comment_depth > 0 {
            if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                state.block_comment_depth += 1;
                i += 2;
            } else if i + 1 < bytes.len() && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                state.block_comment_depth -= 1;
                if state.block_comment_depth == 0 {
                    out.push(' ');
                }
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }

        if let Some(hashes) = state.raw_string_hashes {
            if bytes[i] == b'"'
                && i + 1 + hashes <= bytes.len()
                && bytes[i + 1..i + 1 + hashes].iter().all(|&b| b == b'#')
            {
                state.raw_string_hashes = None;
                out.push('"');
                i += 1 + hashes;
            } else {
                i += 1;
            }
            continue;
        }

        if state.in_string {
            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                i += 2;
            } else if bytes[i] == b'"' {
                state.in_string = false;
                out.push('"');
                i += 1;
            } else {
                i += 1;
            }
            continue;
        }

        let b = bytes[i];
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            break;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            state.block_comment_depth = 1;
            i += 2;
            continue;
        }
        if let Some((consumed, hashes)) = match_rust_raw_string_start(bytes, i) {
            state.raw_string_hashes = Some(hashes);
            out.push('"');
            i += consumed;
            continue;
        }
        if b == b'"' {
            state.in_string = true;
            out.push('"');
            i += 1;
            continue;
        }
        if matches!(b, b'b' | b'c')
            && i + 1 < bytes.len()
            && bytes[i + 1] == b'"'
            && (i == 0 || !is_ident_byte(bytes[i - 1]))
        {
            state.in_string = true;
            out.push('"');
            i += 2;
            continue;
        }
        if b == b'b'
            && i + 1 < bytes.len()
            && bytes[i + 1] == b'\''
            && (i == 0 || !is_ident_byte(bytes[i - 1]))
        {
            if let Some(char_len) = match_rust_char_literal(line, i + 1) {
                out.push_str("''");
                i += 1 + char_len;
                continue;
            }
        }
        if b == b'\'' {
            if let Some(char_len) = match_rust_char_literal(line, i) {
                out.push_str("''");
                i += char_len;
                continue;
            }
            // Lifetime (`'a`, `'static`, `'_`) or loop label (`'outer:`) — keep verbatim.
            out.push('\'');
            i += 1;
            continue;
        }

        let ch = line[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

fn is_rust_builtin_root(seg: &str) -> bool {
    matches!(
        seg,
        "self" | "super" | "crate" | "Self" | "std" | "core" | "alloc" | "proc_macro" | "test"
    )
}

/// Advance past an optional Rust turbofish generic argument list (`<...>`)
/// so calls like `serde_json::from_str::<Value>(raw)` are recognized cleanly.
fn skip_rust_turbofish(bytes: &[u8], mut k: usize) -> usize {
    if k >= bytes.len() || bytes[k] != b'<' {
        return k;
    }
    let mut depth = 0i32;
    while k < bytes.len() {
        match bytes[k] {
            b'<' => depth += 1,
            b'>' => {
                depth -= 1;
                if depth == 0 {
                    return k + 1;
                }
            }
            b';' | b'{' | b'}' => return k,
            _ => {}
        }
        k += 1;
    }
    k
}

fn find_rust_path_calls(line: &str, root_ident: &str) -> Option<String> {
    let needle = format!("{root_ident}::");
    let bytes = line.as_bytes();
    let mut start = 0usize;
    while let Some(pos) = line[start..].find(&needle) {
        let abs = start + pos;
        let before_ok = abs == 0 || (!is_ident_byte(bytes[abs - 1]) && bytes[abs - 1] != b':');
        if before_ok {
            let mut end = abs + needle.len();
            while end < bytes.len()
                && (is_ident_byte(bytes[end]) || bytes[end] == b':' || bytes[end] == b'!')
            {
                end += 1;
            }
            let mut k = end;
            while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                k += 1;
            }
            if k < bytes.len() && bytes[k] == b'<' {
                k = skip_rust_turbofish(bytes, k);
                while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                    k += 1;
                }
            }
            if k < bytes.len() && matches!(bytes[k], b'(' | b'[') {
                return Some(line[abs..end].trim_end_matches(':').to_owned());
            }
        }
        start = abs + needle.len();
    }
    None
}

fn collect_rust_use_symbols(path_after_crate: &str, crate_key: &str, out: &mut Vec<LocalBinding>) {
    let trimmed = path_after_crate.trim().trim_end_matches(';').trim();
    if trimmed.is_empty() {
        return;
    }
    if let (Some(open), Some(close)) = (trimmed.find('{'), trimmed.rfind('}')) {
        if close > open {
            for item in trimmed[open + 1..close].split(',') {
                let item = item.trim();
                if item.is_empty() || item == "self" || item == "*" {
                    continue;
                }
                let (orig, local) = if let Some((l, r)) = item.split_once(" as ") {
                    (l.trim(), r.trim())
                } else {
                    (item, item)
                };
                let leaf = local.rsplit("::").next().unwrap_or(local).trim();
                let orig_leaf = orig.rsplit("::").next().unwrap_or(orig).trim();
                if is_valid_ident(leaf) && leaf != "self" {
                    out.push(LocalBinding {
                        pkg: crate_key.to_owned(),
                        local: leaf.to_owned(),
                        imported_symbol: Some(orig_leaf.to_owned()),
                    });
                }
            }
            return;
        }
    }
    let (orig, local) = if let Some((l, r)) = trimmed.split_once(" as ") {
        (l.trim(), r.trim())
    } else {
        (trimmed, trimmed)
    };
    let leaf = local.rsplit("::").next().unwrap_or(local).trim();
    let orig_leaf = orig.rsplit("::").next().unwrap_or(orig).trim();
    if is_valid_ident(leaf) && leaf != "*" {
        out.push(LocalBinding {
            pkg: crate_key.to_owned(),
            local: leaf.to_owned(),
            imported_symbol: Some(orig_leaf.to_owned()),
        });
    }
}

fn analyze_rust_file(rel_path: &str, content: &str, index: &mut SourceUsageIndex) {
    let mut lex_state = RustLexState::default();
    let mut pending_cfg_test = false;
    let mut skip_brace_depth: Option<i32> = None;
    let mut clean_lines: Vec<(u64, String)> = Vec::new();

    for (i, raw) in content.lines().enumerate() {
        let line_no = (i + 1) as u64;
        let cleaned = strip_rust_comments_and_strings(raw, &mut lex_state);
        let trimmed = cleaned.trim();

        // Track `#[cfg(test)]` blocks so unit tests do not cause false positives
        // for production reachability. Because `strip_rust_comments_and_strings`
        // strips string, raw-string, and char literal contents, `{` / `}` inside
        // literals are never counted here.
        if let Some(depth) = skip_brace_depth.as_mut() {
            for b in trimmed.bytes() {
                if b == b'{' {
                    *depth += 1;
                } else if b == b'}' {
                    *depth -= 1;
                }
            }
            if *depth <= 0 {
                skip_brace_depth = None;
            }
            continue;
        }

        if let Some(attr_start) = trimmed
            .find("#[cfg(test)]")
            .or_else(|| trimmed.find("#[cfg(all(test,"))
        {
            pending_cfg_test = true;
            let after_attr = trimmed[attr_start..]
                .find(']')
                .map(|end| trimmed[attr_start + end + 1..].trim())
                .unwrap_or("");
            if !after_attr.is_empty() && !after_attr.starts_with("#[") {
                let opens = after_attr.bytes().filter(|&b| b == b'{').count() as i32;
                let closes = after_attr.bytes().filter(|&b| b == b'}').count() as i32;
                if opens > 0 {
                    let net = opens - closes;
                    if net > 0 {
                        skip_brace_depth = Some(net);
                    }
                    pending_cfg_test = false;
                } else if after_attr.ends_with(';') {
                    pending_cfg_test = false;
                }
            }
            continue;
        }

        if pending_cfg_test {
            if trimmed.is_empty() || trimmed.starts_with("#[") {
                continue;
            }
            let opens = trimmed.bytes().filter(|&b| b == b'{').count() as i32;
            let closes = trimmed.bytes().filter(|&b| b == b'}').count() as i32;
            if opens > 0 {
                let net = opens - closes;
                if net > 0 {
                    skip_brace_depth = Some(net);
                }
                pending_cfg_test = false;
                continue;
            }
            if trimmed.ends_with(';') {
                pending_cfg_test = false;
                continue;
            }
            continue;
        }

        if !trimmed.is_empty() {
            clean_lines.push((line_no, cleaned));
        }
    }

    let mut bindings: Vec<LocalBinding> = Vec::new();
    let mut imported_crates: HashSet<String> = HashSet::new();
    let mut use_lines: HashSet<u64> = HashSet::new();

    let mut idx = 0usize;
    while idx < clean_lines.len() {
        let (line_no, ref line) = clean_lines[idx];
        let trimmed = line.trim();

        // `use ...;` / `pub use ...;` / `pub(crate) use ...;`
        let use_rest = trimmed
            .strip_prefix("use ")
            .or_else(|| trimmed.strip_prefix("pub use "))
            .or_else(|| trimmed.strip_prefix("pub(crate) use "))
            .or_else(|| trimmed.strip_prefix("pub(super) use "));
        if let Some(rest) = use_rest {
            let mut stmt = rest.to_owned();
            let mut end_idx = idx;
            while !stmt.contains(';') && end_idx + 1 < clean_lines.len() && end_idx - idx < 24 {
                end_idx += 1;
                stmt.push(' ');
                stmt.push_str(clean_lines[end_idx].1.trim());
            }
            let stmt_clean = stmt.trim().trim_start_matches("::");
            let first_seg = stmt_clean
                .split([':', ';', ' '])
                .next()
                .unwrap_or("")
                .trim();
            if is_valid_ident(first_seg) && !is_rust_builtin_root(first_seg) {
                let crate_key = first_seg.to_ascii_lowercase();
                imported_crates.insert(crate_key.clone());
                for (ln, _) in &clean_lines[idx..=end_idx] {
                    use_lines.insert(*ln);
                }
                if let Some(after) = stmt_clean.strip_prefix(&format!("{first_seg}::")) {
                    collect_rust_use_symbols(after, &crate_key, &mut bindings);
                } else if let Some((_, alias)) = stmt_clean.trim_end_matches(';').split_once(" as ")
                {
                    let alias = alias.trim();
                    if is_valid_ident(alias) {
                        bindings.push(LocalBinding {
                            pkg: crate_key.clone(),
                            local: alias.to_owned(),
                            imported_symbol: None,
                        });
                    }
                }
                index.record(
                    crate_key.clone(),
                    CallSite {
                        rel_path: rel_path.to_owned(),
                        line: line_no,
                        symbol: format!("use {crate_key}"),
                        is_call: false,
                    },
                );
            }
            idx = end_idx + 1;
            continue;
        }

        // `extern crate foo;`
        if let Some(rest) = trimmed.strip_prefix("extern crate ") {
            let body = rest.trim().trim_end_matches(';').trim();
            let (crate_name, alias) = if let Some((c, a)) = body.split_once(" as ") {
                (c.trim(), Some(a.trim()))
            } else {
                (body, None)
            };
            if is_valid_ident(crate_name) && !is_rust_builtin_root(crate_name) {
                let crate_key = crate_name.to_ascii_lowercase();
                imported_crates.insert(crate_key.clone());
                use_lines.insert(line_no);
                if let Some(a) = alias.filter(|a| is_valid_ident(a)) {
                    bindings.push(LocalBinding {
                        pkg: crate_key.clone(),
                        local: a.to_owned(),
                        imported_symbol: None,
                    });
                }
                index.record(
                    crate_key.clone(),
                    CallSite {
                        rel_path: rel_path.to_owned(),
                        line: line_no,
                        symbol: format!("extern crate {crate_key}"),
                        is_call: false,
                    },
                );
            }
        }

        // Direct qualified calls without `use`, e.g. `serde_json::from_str(...)`.
        if line.contains("::") && (line.contains('(') || line.contains('!')) {
            let bytes = line.as_bytes();
            let mut search = 0usize;
            while let Some(pos) = line[search..].find("::") {
                let abs = search + pos;
                let mut start = abs;
                while start > 0 && is_ident_byte(bytes[start - 1]) {
                    start -= 1;
                }
                if start < abs && (start == 0 || bytes[start - 1] != b':') {
                    let root_ident = &line[start..abs];
                    // Crate names in Rust are lowercase snake_case (avoid matching Types like `Vec::new`).
                    let looks_like_crate = !root_ident.is_empty()
                        && root_ident.as_bytes()[0].is_ascii_lowercase()
                        && !is_rust_builtin_root(root_ident)
                        && !matches!(root_ident, "r" | "b" | "c");
                    if looks_like_crate {
                        let mut end = abs + 2;
                        while end < bytes.len()
                            && (is_ident_byte(bytes[end])
                                || bytes[end] == b':'
                                || bytes[end] == b'!')
                        {
                            end += 1;
                        }
                        let mut k = end;
                        while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                            k += 1;
                        }
                        if k < bytes.len() && bytes[k] == b'<' {
                            k = skip_rust_turbofish(bytes, k);
                            while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                                k += 1;
                            }
                        }
                        if k < bytes.len() && matches!(bytes[k], b'(' | b'[') {
                            let call_sym = line[start..end].trim_end_matches(':');
                            let crate_key = root_ident.to_ascii_lowercase();
                            index.record(
                                crate_key,
                                CallSite {
                                    rel_path: rel_path.to_owned(),
                                    line: line_no,
                                    symbol: call_sym.to_owned(),
                                    is_call: true,
                                },
                            );
                        }
                    }
                }
                search = abs + 2;
            }
        }

        idx += 1;
    }

    // Scan non-use lines for calls to imported crates / symbols.
    if !imported_crates.is_empty() || !bindings.is_empty() {
        for (line_no, line) in &clean_lines {
            if use_lines.contains(line_no) || !(line.contains('(') || line.contains('!')) {
                continue;
            }
            for crate_key in &imported_crates {
                if let Some(sym) = find_rust_path_calls(line, crate_key) {
                    index.record(
                        crate_key.clone(),
                        CallSite {
                            rel_path: rel_path.to_owned(),
                            line: *line_no,
                            symbol: sym,
                            is_call: true,
                        },
                    );
                }
            }
            for b in &bindings {
                if let Some(member) = find_binding_call(line, &b.local) {
                    let sym = if !member.is_empty() {
                        format!("{}::{}.{member}", b.pkg, b.local)
                    } else if let Some(orig) = &b.imported_symbol {
                        format!("{}::{orig}", b.pkg)
                    } else {
                        b.pkg.clone()
                    };
                    index.record(
                        b.pkg.clone(),
                        CallSite {
                            rel_path: rel_path.to_owned(),
                            line: *line_no,
                            symbol: sym,
                            is_call: true,
                        },
                    );
                } else if let Some(sym) = find_rust_path_calls(line, &b.local) {
                    index.record(
                        b.pkg.clone(),
                        CallSite {
                            rel_path: rel_path.to_owned(),
                            line: *line_no,
                            symbol: format!("{}::{sym}", b.pkg),
                            is_call: true,
                        },
                    );
                }
            }
        }
    }
}

// ===========================================================================
// Directory walker & main enrichment entrypoint
// ===========================================================================

fn build_scope_index(
    root: &Path,
    root_canon: &Path,
    scope_dir: &Path,
    eco: PolyglotEcosystem,
) -> SourceUsageIndex {
    let mut index = SourceUsageIndex::default();
    let Ok(scope_canon) = std::fs::canonicalize(scope_dir) else {
        return index;
    };
    if !scope_canon.starts_with(root_canon) || !scope_canon.is_dir() {
        return index;
    }

    let mut builder = WalkBuilder::new(&scope_canon);
    builder
        .hidden(false)
        .git_ignore(true)
        .require_git(false)
        .parents(false)
        .git_global(false)
        .git_exclude(false)
        .follow_links(false)
        .filter_entry(|entry| {
            if entry.depth() == 0 {
                return true;
            }
            let Some(name) = entry.file_name().to_str() else {
                return false;
            };
            if entry.file_type().is_some_and(|ft| ft.is_dir()) {
                !name.starts_with('.')
                    && !BASE_EXCLUDED_DIRS.contains(&name)
                    && !matches!(
                        name,
                        "__tests__"
                            | "__mocks__"
                            | "__fixtures__"
                            | "test"
                            | "tests"
                            | "spec"
                            | "specs"
                            | "e2e"
                            | "playwright"
                            | "benches"
                            | "examples"
                    )
            } else {
                true
            }
        });

    for entry in builder.build().flatten() {
        if index.files_scanned >= MAX_SOURCE_FILES_PER_SCOPE {
            break;
        }
        if !entry.file_type().is_some_and(|ft| ft.is_file()) {
            continue;
        }
        let abs = entry.path();
        if !matches_ecosystem_extension(abs, eco) {
            continue;
        }
        let Ok(sym_meta) = std::fs::symlink_metadata(abs) else {
            continue;
        };
        if sym_meta.file_type().is_symlink()
            || !sym_meta.is_file()
            || sym_meta.len() == 0
            || sym_meta.len() > MAX_SOURCE_BYTES
        {
            continue;
        }
        let Ok(file_canon) = std::fs::canonicalize(abs) else {
            continue;
        };
        if !file_canon.starts_with(root_canon) {
            continue;
        }
        let Some(rel_path) = relative_path(&file_canon.to_string_lossy(), root_canon)
            .or_else(|| relative_path(&abs.to_string_lossy(), root))
        else {
            continue;
        };
        if is_test_or_non_prod_path(&rel_path, eco) {
            continue;
        }
        let Ok(content) = std::fs::read_to_string(&file_canon) else {
            continue;
        };
        index.files_scanned += 1;

        match eco {
            PolyglotEcosystem::JsTs => {
                let is_svelte = abs
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("svelte"));
                analyze_js_ts_file(&rel_path, &content, is_svelte, &mut index);
            }
            PolyglotEcosystem::Python => analyze_python_file(&rel_path, &content, &mut index),
            PolyglotEcosystem::Rust => analyze_rust_file(&rel_path, &content, &mut index),
            PolyglotEcosystem::Java => analyze_java_file(&rel_path, &content, &mut index),
            PolyglotEcosystem::CSharp => analyze_csharp_file(&rel_path, &content, &mut index),
            PolyglotEcosystem::Ruby => analyze_ruby_file(&rel_path, &content, &mut index),
            PolyglotEcosystem::Php => analyze_php_file(&rel_path, &content, &mut index),
        }
    }

    index
}

fn analyze_java_file(rel_path: &str, content: &str, index: &mut SourceUsageIndex) {
    for (i, raw) in content.lines().enumerate() {
        let line_no = (i + 1) as u64;
        let trimmed = raw.trim();
        let Some(rest) = trimmed.strip_prefix("import ") else {
            continue;
        };
        let rest = rest.trim_start_matches("static ").trim();
        let pkg_path = rest.trim_end_matches(';').trim();
        if pkg_path.is_empty() || pkg_path.starts_with("java.") || pkg_path.starts_with("javax.") {
            continue;
        }
        let lower = pkg_path.to_ascii_lowercase();
        let parts: Vec<&str> = lower.split('.').collect();
        // Record 2-, 3-, and 4-segment package prefixes so groupId matching hits cleanly.
        for len in [2usize, 3, 4] {
            if parts.len() > len {
                let prefix = parts[..len].join(".");
                index.record(
                    prefix,
                    CallSite {
                        rel_path: rel_path.to_owned(),
                        line: line_no,
                        symbol: format!("import {pkg_path}"),
                        is_call: false,
                    },
                );
            }
        }
    }
}

fn analyze_csharp_file(rel_path: &str, content: &str, index: &mut SourceUsageIndex) {
    for (i, raw) in content.lines().enumerate() {
        let line_no = (i + 1) as u64;
        let trimmed = raw.trim();
        let rest = trimmed
            .strip_prefix("global using ")
            .or_else(|| trimmed.strip_prefix("using "));
        let Some(rest) = rest else {
            continue;
        };
        if rest.starts_with('(') {
            continue;
        }
        let rest = rest.trim_start_matches("static ").trim();
        let ns = rest
            .split_once('=')
            .map_or(rest, |(_, rhs)| rhs)
            .trim()
            .trim_end_matches(';')
            .trim();
        if ns.is_empty() || ns.starts_with("System") {
            continue;
        }
        let lower = ns.to_ascii_lowercase();
        let parts: Vec<&str> = lower.split('.').collect();
        for len in 1..=parts.len().min(3) {
            let prefix = parts[..len].join(".");
            index.record(
                prefix,
                CallSite {
                    rel_path: rel_path.to_owned(),
                    line: line_no,
                    symbol: format!("using {ns}"),
                    is_call: false,
                },
            );
        }
    }
}

fn analyze_ruby_file(rel_path: &str, content: &str, index: &mut SourceUsageIndex) {
    for (i, raw) in content.lines().enumerate() {
        let line_no = (i + 1) as u64;
        let code = raw.split('#').next().unwrap_or("").trim();
        if let Some(rest) = code
            .strip_prefix("require")
            .filter(|r| r.starts_with(char::is_whitespace) || r.starts_with('('))
        {
            if let Some((spec, _)) = extract_quoted_specifier(rest) {
                let lower = spec.trim().to_ascii_lowercase();
                if !lower.is_empty() && !lower.starts_with('.') {
                    let top = lower.split('/').next().unwrap_or(&lower).to_owned();
                    for key in [lower.clone(), top] {
                        index.record(
                            key,
                            CallSite {
                                rel_path: rel_path.to_owned(),
                                line: line_no,
                                symbol: format!("require '{spec}'"),
                                is_call: false,
                            },
                        );
                    }
                }
            }
        }
    }
}

fn analyze_php_file(rel_path: &str, content: &str, index: &mut SourceUsageIndex) {
    for (i, raw) in content.lines().enumerate() {
        let line_no = (i + 1) as u64;
        let trimmed = raw.trim();
        let Some(rest) = trimmed.strip_prefix("use ") else {
            continue;
        };
        let ns = rest
            .split(" as ")
            .next()
            .unwrap_or(rest)
            .trim()
            .trim_start_matches('\\')
            .trim_end_matches(';')
            .trim();
        if ns.is_empty() || !ns.contains('\\') {
            continue;
        }
        let lower = ns.to_ascii_lowercase();
        let parts: Vec<&str> = lower.split('\\').collect();
        if parts.len() >= 2 {
            let vendor = parts[0];
            let pkg = parts[1];
            index.record(
                format!("{vendor}\\{pkg}"),
                CallSite {
                    rel_path: rel_path.to_owned(),
                    line: line_no,
                    symbol: format!("use {ns}"),
                    is_call: false,
                },
            );
            index.record(
                vendor.to_owned(),
                CallSite {
                    rel_path: rel_path.to_owned(),
                    line: line_no,
                    symbol: format!("use {ns}"),
                    is_call: false,
                },
            );
        }
    }
}

fn prepend_call_site_step(finding: &mut Finding, call_step: ReachStep) {
    match finding.reachability.as_mut() {
        Some(existing) => {
            existing.state = ReachState::Called;
            if existing.steps.first() != Some(&call_step) {
                existing.steps.insert(0, call_step);
                if existing.steps.len() > MAX_STEPS {
                    existing.steps.truncate(MAX_STEPS);
                    existing.truncated = true;
                }
            }
        }
        None => {
            finding.reachability = Some(Reachability {
                state: ReachState::Called,
                steps: vec![call_step],
                truncated: false,
            });
        }
    }
}

fn build_scope_index_from_root_index(
    root_idx: &crate::incremental::RootFileIndex,
    scope_rel: &str,
    eco: PolyglotEcosystem,
) -> SourceUsageIndex {
    let mut index = SourceUsageIndex::default();
    let scope_prefix = if scope_rel.is_empty() {
        String::new()
    } else {
        format!("{}/", scope_rel.trim_end_matches('/'))
    };
    for f in &root_idx.files {
        if index.files_scanned >= MAX_SOURCE_FILES_PER_SCOPE {
            break;
        }
        if f.gitignored || f.in_hidden_dir || f.size == 0 || f.size > MAX_SOURCE_BYTES {
            continue;
        }
        if !matches_ecosystem_extension(&f.abs_path, eco) {
            continue;
        }
        let rel_path = crate::consensus::normalize_path(&f.rel_path);
        if !scope_prefix.is_empty() && !rel_path.starts_with(&scope_prefix) {
            continue;
        }
        if is_test_or_non_prod_path(&rel_path, eco) {
            continue;
        }
        let Ok(content) = std::fs::read_to_string(&f.abs_path) else {
            continue;
        };
        index.files_scanned += 1;
        match eco {
            PolyglotEcosystem::JsTs => {
                let is_svelte = f
                    .abs_path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("svelte"));
                analyze_js_ts_file(&rel_path, &content, is_svelte, &mut index);
            }
            PolyglotEcosystem::Python => analyze_python_file(&rel_path, &content, &mut index),
            PolyglotEcosystem::Rust => analyze_rust_file(&rel_path, &content, &mut index),
            PolyglotEcosystem::Java => analyze_java_file(&rel_path, &content, &mut index),
            PolyglotEcosystem::CSharp => analyze_csharp_file(&rel_path, &content, &mut index),
            PolyglotEcosystem::Ruby => analyze_ruby_file(&rel_path, &content, &mut index),
            PolyglotEcosystem::Php => analyze_php_file(&rel_path, &content, &mut index),
        }
    }
    index
}

/// Enrich TS/JS/Svelte, Python, Rust, Java, C#, Ruby, and PHP SCA findings (`Check::Vulnerability`)
/// with production source import/call-site reachability while preserving any
/// existing `sca_graph` lockfile dependency-chain steps and never overwriting
/// existing `ReachState::Called` or `ReachState::FlowReported` proofs.
#[allow(dead_code)]
pub fn enrich_polyglot_reachability(
    roots: &[PathBuf],
    findings: &mut [Finding],
) -> PolyglotReachStats {
    enrich_polyglot_reachability_with_index(roots, None, findings)
}

pub(crate) fn enrich_polyglot_reachability_with_index(
    roots: &[PathBuf],
    workspace_index: Option<&crate::incremental::WorkspaceFileIndex>,
    findings: &mut [Finding],
) -> PolyglotReachStats {
    let started = Instant::now();
    let mut stats = PolyglotReachStats::default();
    if findings.is_empty() {
        return stats;
    }

    let mut root_lookup: HashMap<String, (usize, PathBuf)> = HashMap::new();
    for (idx, r) in roots.iter().enumerate() {
        let key = crate::consensus::normalize_root(&r.to_string_lossy());
        root_lookup.entry(key).or_insert_with(|| (idx, r.clone()));
        if let Ok(canon) = std::fs::canonicalize(r) {
            let canon_key = crate::consensus::normalize_root(&canon.to_string_lossy());
            root_lookup
                .entry(canon_key)
                .or_insert_with(|| (idx, r.clone()));
        }
    }
    let multi_root = roots.len() > 1;
    let mut root_canon_cache: HashMap<String, Option<PathBuf>> = HashMap::new();
    let mut scope_cache: HashMap<(String, String, PolyglotEcosystem), SourceUsageIndex> =
        HashMap::new();

    for finding in findings.iter_mut() {
        if finding.check != Check::Vulnerability {
            continue;
        }
        // Preserve existing confirmed call-graph or dataflow proofs (e.g. govulncheck).
        if finding
            .reachability
            .as_ref()
            .is_some_and(|r| matches!(r.state, ReachState::Called | ReachState::FlowReported))
        {
            continue;
        }
        let Some(pkg_name) = finding
            .package_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
        else {
            continue;
        };

        let rel_norm = crate::consensus::normalize_path(&finding.path);
        let Some((eco, scope_rel)) = ecosystem_for_finding_path(&rel_norm) else {
            continue;
        };
        if !is_safe_relative(Path::new(&scope_rel)) {
            continue;
        }

        let root_key = crate::consensus::normalize_root(&finding.root);
        let matched_root = root_lookup.get(&root_key).cloned().or_else(|| {
            std::fs::canonicalize(Path::new(&finding.root))
                .ok()
                .and_then(|c| {
                    let ck = crate::consensus::normalize_root(&c.to_string_lossy());
                    root_lookup.get(&ck).cloned()
                })
        });
        let (root_idx_opt, root_path) = match matched_root {
            Some((idx, p)) => (Some(idx), p),
            None => (None, PathBuf::from(&finding.root)),
        };
        let step_root_index = if multi_root { root_idx_opt } else { None };
        if !root_path.is_dir() {
            continue;
        }
        let Some(root_canon) = root_canon_cache
            .entry(root_key.clone())
            .or_insert_with(|| std::fs::canonicalize(&root_path).ok())
            .clone()
        else {
            continue;
        };

        let scope_dir = if scope_rel.is_empty() {
            root_path.clone()
        } else {
            root_path.join(&scope_rel)
        };

        let cache_key = (root_key, scope_rel.clone(), eco);
        let index = scope_cache.entry(cache_key).or_insert_with(|| {
            let idx = match workspace_index.and_then(|wi| wi.get(&root_path)) {
                Some(root_idx) => build_scope_index_from_root_index(root_idx, &scope_rel, eco),
                None => build_scope_index(&root_path, &root_canon, &scope_dir, eco),
            };
            stats.scopes_indexed += 1;
            stats.source_files_scanned += idx.files_scanned;
            idx
        });

        // Conservative: never classify as NoCallFound if no production source files
        // were scanned in this scope.
        if index.files_scanned == 0 {
            continue;
        }

        // 1. Direct production import/call of the vulnerable package itself.
        let target_keys = normalize_pkg_keys(eco, &pkg_name);
        if let Some(site) = target_keys.iter().find_map(|k| index.best_site(k)) {
            let step = ReachStep {
                root_index: step_root_index,
                symbol: Some(text(&site.symbol, 240)),
                path: Some(site.rel_path.clone()),
                line: Some(site.line),
            };
            prepend_call_site_step(finding, step);
            stats.findings_called += 1;
            continue;
        }

        // 2. Transitive package: check if its runtime direct parent (from `sca_graph`)
        //    is imported/called in production source code (excluding `@types/*`).
        let direct_parent = finding
            .reachability
            .as_ref()
            .and_then(|r| extract_direct_parent_from_steps(&r.steps, &pkg_name));
        if let Some(parent_pkg) = direct_parent {
            let is_type_only_pkg = parent_pkg.to_ascii_lowercase().starts_with("@types/");
            if !is_type_only_pkg {
                let parent_keys = normalize_pkg_keys(eco, &parent_pkg);
                if let Some(site) = parent_keys.iter().find_map(|k| index.best_site(k)) {
                    let step = ReachStep {
                        root_index: step_root_index,
                        symbol: Some(text(&format!("{} -> {pkg_name}", site.symbol), 240)),
                        path: Some(site.rel_path.clone()),
                        line: Some(site.line),
                    };
                    prepend_call_site_step(finding, step);
                    stats.findings_called += 1;
                    continue;
                }
            }
        }

        // 3. Zero production imports/calls found for package or runtime direct parent.
        match finding.reachability.as_mut() {
            Some(existing) => {
                existing.state = ReachState::NoCallFound;
            }
            None => {
                finding.reachability = Some(Reachability {
                    state: ReachState::NoCallFound,
                    steps: Vec::new(),
                    truncated: false,
                });
            }
        }
        stats.findings_no_call += 1;
    }

    stats.elapsed_us = started.elapsed().as_micros() as u64;
    stats
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Severity;

    fn make_sca(root: &Path, path: &str, pkg: &str, installed: &str) -> Finding {
        Finding {
            sarif_source: None,
            fingerprint: format!("fp:{path}:{pkg}:{installed}"),
            engine: "trivy".into(),
            check: Check::Vulnerability,
            severity: Severity::High,
            root: root.to_string_lossy().into_owned(),
            path: path.into(),
            line: None,
            end_line: None,
            rule: "CVE-2025-4242".into(),
            title: format!("Vuln in {pkg}"),
            description: format!("{pkg}@{installed} is vulnerable"),
            fix: String::new(),
            cve_ids: vec!["CVE-2025-4242".into()],
            cwe_ids: Vec::new(),
            package_name: Some(pkg.into()),
            installed_version: Some(installed.into()),
            fixed_version: Some("9.9.9".into()),
            references: Vec::new(),
            original_severity: None,
            relevance: None,
            mitigation_reason: None,
            reachability: Some(Reachability {
                state: ReachState::DependencyOnly,
                steps: Vec::new(),
                truncated: false,
            }),
            suppressions: Vec::new(),
        }
    }

    #[test]
    fn js_ts_svelte_detects_called_vs_no_call_and_preserves_sca_graph_steps() {
        let dir = tempfile::tempdir().unwrap();
        let pkg_lock = r#"{
  "name": "web-app",
  "version": "1.0.0",
  "lockfileVersion": 3,
  "packages": {
    "": {
      "name": "web-app",
      "version": "1.0.0",
      "dependencies": {
        "lodash": "^4.17.15",
        "express": "^4.18.2"
      },
      "devDependencies": {
        "@types/three": "^0.160.0",
        "minimatch": "^3.0.4"
      }
    },
    "node_modules/lodash": { "version": "4.17.15" },
    "node_modules/express": {
      "version": "4.18.2",
      "dependencies": { "qs": "6.11.0" }
    },
    "node_modules/qs": { "version": "6.11.0" },
    "node_modules/@types/three": {
      "version": "0.160.0",
      "dev": true,
      "dependencies": { "fflate": "0.8.3" }
    },
    "node_modules/fflate": { "version": "0.8.3", "dev": true },
    "node_modules/minimatch": { "version": "3.0.4", "dev": true }
  }
}"#;
        std::fs::write(dir.path().join("package-lock.json"), pkg_lock).unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(
            dir.path().join("src/server.ts"),
            r#"import express from 'express';
import type { Scene } from '@types/three';

const app = express();
app.listen(3000);
"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("src/Widget.svelte"),
            r#"<script lang="ts">
import { merge } from 'lodash';
export let data = merge({}, { a: 1 });
</script>
<div>{data.a}</div>
"#,
        )
        .unwrap();
        // Test file importing minimatch must NOT mark minimatch as production Called.
        std::fs::write(
            dir.path().join("src/server.test.ts"),
            "import minimatch from 'minimatch';\nminimatch('a', '*');\n",
        )
        .unwrap();

        let mut findings = vec![
            make_sca(dir.path(), "package-lock.json", "lodash", "4.17.15"),
            make_sca(dir.path(), "package-lock.json", "qs", "6.11.0"),
            make_sca(dir.path(), "package-lock.json", "fflate", "0.8.3"),
            make_sca(dir.path(), "package-lock.json", "minimatch", "3.0.4"),
        ];

        // 1. Lockfile dependency chains first (exact pipeline order from service.rs).
        crate::sca_graph::enrich_sca_findings(&[dir.path().to_path_buf()], &mut findings);
        // 2. Polyglot call-graph reachability.
        let stats = enrich_polyglot_reachability(&[dir.path().to_path_buf()], &mut findings);

        assert_eq!(stats.findings_called, 2);
        assert_eq!(stats.findings_no_call, 2);

        // lodash: Called directly from Svelte <script> line 3, with lockfile steps preserved!
        let lodash_r = findings[0].reachability.as_ref().unwrap();
        assert_eq!(lodash_r.state, ReachState::Called);
        assert_eq!(lodash_r.steps[0].path.as_deref(), Some("src/Widget.svelte"));
        assert_eq!(lodash_r.steps[0].line, Some(3));
        assert_eq!(lodash_r.steps[0].symbol.as_deref(), Some("lodash.merge"));
        assert!(
            lodash_r
                .steps
                .iter()
                .any(|s| s.path.as_deref() == Some("package-lock.json")),
            "lockfile steps must be preserved alongside source call-site step"
        );

        // qs: Called transitively via express() at src/server.ts:4!
        let qs_r = findings[1].reachability.as_ref().unwrap();
        assert_eq!(qs_r.state, ReachState::Called);
        assert_eq!(qs_r.steps[0].path.as_deref(), Some("src/server.ts"));
        assert_eq!(qs_r.steps[0].line, Some(4));
        assert!(qs_r.steps[0]
            .symbol
            .as_deref()
            .unwrap()
            .contains("express -> qs"));

        // fflate (via @types/three, type-only import): NoCallFound with chain steps preserved!
        let fflate_r = findings[2].reachability.as_ref().unwrap();
        assert_eq!(fflate_r.state, ReachState::NoCallFound);
        assert_eq!(fflate_r.steps.len(), 3);

        // minimatch (only imported in server.test.ts): NoCallFound!
        let minimatch_r = findings[3].reachability.as_ref().unwrap();
        assert_eq!(minimatch_r.state, ReachState::NoCallFound);
    }

    #[test]
    fn python_detects_pypi_alias_calls_and_unused_packages() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("requirements.txt"),
            "PyYAML==5.4.1\nJinja2==3.0.3\n",
        )
        .unwrap();
        std::fs::create_dir_all(dir.path().join("app")).unwrap();
        std::fs::write(
            dir.path().join("app/config.py"),
            "import yaml\n\ndef load_cfg(raw):\n    return yaml.load(raw)\n",
        )
        .unwrap();

        let mut findings = vec![
            make_sca(dir.path(), "requirements.txt", "PyYAML", "5.4.1"),
            make_sca(dir.path(), "requirements.txt", "Jinja2", "3.0.3"),
        ];
        let stats = enrich_polyglot_reachability(&[dir.path().to_path_buf()], &mut findings);
        assert_eq!(stats.findings_called, 1);
        assert_eq!(stats.findings_no_call, 1);

        let pyyaml_r = findings[0].reachability.as_ref().unwrap();
        assert_eq!(pyyaml_r.state, ReachState::Called);
        assert_eq!(pyyaml_r.steps[0].path.as_deref(), Some("app/config.py"));
        assert_eq!(pyyaml_r.steps[0].line, Some(4));
        assert_eq!(pyyaml_r.steps[0].symbol.as_deref(), Some("yaml.load"));

        let jinja_r = findings[1].reachability.as_ref().unwrap();
        assert_eq!(jinja_r.state, ReachState::NoCallFound);
    }

    #[test]
    fn rust_normalizes_hyphens_and_ignores_cfg_test_blocks() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Cargo.lock"),
            r#"version = 4
[[package]]
name = "demo"
version = "0.1.0"
dependencies = ["serde-json", "openssl-sys"]

[[package]]
name = "serde-json"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"

[[package]]
name = "openssl-sys"
version = "0.9.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
"#,
        )
        .unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(
            dir.path().join("src/lib.rs"),
            r#"use serde_json::Value;

pub fn parse(raw: &str) -> Value {
    serde_json::from_str(raw).unwrap()
}

#[cfg(test)]
mod tests {
    use openssl_sys::init;
    #[test]
    fn t() {
        openssl_sys::init();
    }
}
"#,
        )
        .unwrap();

        let mut findings = vec![
            make_sca(dir.path(), "Cargo.lock", "serde-json", "1.0.0"),
            make_sca(dir.path(), "Cargo.lock", "openssl-sys", "0.9.0"),
        ];
        crate::sca_graph::enrich_sca_findings(&[dir.path().to_path_buf()], &mut findings);
        let stats = enrich_polyglot_reachability(&[dir.path().to_path_buf()], &mut findings);

        assert_eq!(stats.findings_called, 1);
        assert_eq!(stats.findings_no_call, 1);

        let serde_r = findings[0].reachability.as_ref().unwrap();
        assert_eq!(serde_r.state, ReachState::Called);
        assert_eq!(serde_r.steps[0].path.as_deref(), Some("src/lib.rs"));
        assert_eq!(serde_r.steps[0].line, Some(4));
        assert_eq!(
            serde_r.steps[0].symbol.as_deref(),
            Some("serde_json::from_str")
        );

        let ssl_r = findings[1].reachability.as_ref().unwrap();
        assert_eq!(ssl_r.state, ReachState::NoCallFound);
    }

    #[test]
    fn real_otto_os_ui_distinguishes_mockup_zip_import_from_types_only_dependency() {
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let lock_path = repo_root.join("ui/package-lock.json");
        if !lock_path.is_file() {
            return;
        }
        let mut findings = [
            make_sca(repo_root, "ui/package-lock.json", "fflate", "0.8.3"),
            make_sca(
                repo_root,
                "ui/package-lock.json",
                "@dimforge/rapier3d-compat",
                "0.12.0",
            ),
        ];
        let roots = [repo_root.to_path_buf()];
        crate::sca_graph::enrich_sca_findings(&roots, &mut findings);
        let stats = enrich_polyglot_reachability(&roots, &mut findings);
        let reach = findings[0].reachability.as_ref().unwrap();
        assert_eq!(reach.state, ReachState::Called);
        assert!(reach.steps.iter().any(|s| {
            s.path.as_deref() == Some("ui/src/lib/scratches/mockupFiles.ts")
                && s.symbol.as_deref() == Some("import(fflate)")
        }));
        assert!(
            reach
                .steps
                .iter()
                .any(|s| s.path.as_deref() == Some("ui/package-lock.json")),
            "lockfile dependency steps must remain intact"
        );
        // Rapier remains reachable only via @types/three, unlike the ZIP import.
        let rapier = findings[1].reachability.as_ref().unwrap();
        assert_eq!(rapier.state, ReachState::NoCallFound);
        assert!(rapier.steps.len() >= 3);
        assert!(rapier.steps[1]
            .symbol
            .as_deref()
            .unwrap()
            .starts_with("@types/three@"));
        eprintln!(
            "otto_os/ui polyglot reachability: {} files scanned in {:.2}ms | fflate state={:?} steps={}",
            stats.source_files_scanned,
            stats.elapsed_us as f64 / 1000.0,
            reach.state,
            reach.steps.len()
        );
    }

    #[test]
    fn rust_lifetimes_nested_comments_raw_strings_and_braces_in_literals_are_accurate() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Cargo.lock"),
            r#"version = 4
[[package]]
name = "demo"
version = "0.1.0"
dependencies = ["serde-json", "openssl-sys", "fake-crate"]

[[package]]
name = "serde-json"
version = "1.0.0"

[[package]]
name = "openssl-sys"
version = "0.9.0"

[[package]]
name = "fake-crate"
version = "0.1.0"
"#,
        )
        .unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(
            dir.path().join("src/lib.rs"),
            r##"/* outer /* nested comment containing fake_crate::boom(); */ still comment */
pub const LABEL: &'static str = "fake_crate::in_string(); }";
pub const RAW: &str = r#"
    fake_crate::in_raw_string();
    }}}
"#;

pub fn parse<'a>(raw: &'a str, sep: char) -> Result<serde_json::Value, &'a str> {
    let _q = '\'';
    let _close = '}';
    if sep == '{' {
        return serde_json::from_str(raw).map_err(|_| "bad");
    }
    Err("nope")
}

#[cfg(test)]
mod tests {
    #[test]
    fn braces_inside_literals_do_not_exit_cfg_test_early() {
        let _s = "}}}}}}}";
        let _r = r#"}}}}"#;
        let _c = '}';
        let _b = b'}';
        // Still inside #[cfg(test)] — must NOT mark openssl-sys as production Called!
        openssl_sys::init();
    }
}
"##,
        )
        .unwrap();

        let mut findings = vec![
            make_sca(dir.path(), "Cargo.lock", "serde-json", "1.0.0"),
            make_sca(dir.path(), "Cargo.lock", "openssl-sys", "0.9.0"),
            make_sca(dir.path(), "Cargo.lock", "fake-crate", "0.1.0"),
        ];
        let stats = enrich_polyglot_reachability(&[dir.path().to_path_buf()], &mut findings);
        assert_eq!(stats.findings_called, 1);
        assert_eq!(stats.findings_no_call, 2);

        // serde-json call on a line inside a function with `&'a str` lifetimes and char literals.
        let serde_r = findings[0].reachability.as_ref().unwrap();
        assert_eq!(serde_r.state, ReachState::Called);
        assert_eq!(serde_r.steps[0].line, Some(12));
        assert_eq!(
            serde_r.steps[0].symbol.as_deref(),
            Some("serde_json::from_str")
        );

        // openssl-sys inside #[cfg(test)] after `}}}}}}}` string/raw-string/char literals stays NoCallFound.
        assert_eq!(
            findings[1].reachability.as_ref().unwrap().state,
            ReachState::NoCallFound
        );
        // fake-crate only appeared inside nested block comments, strings, and raw strings.
        assert_eq!(
            findings[2].reachability.as_ref().unwrap().state,
            ReachState::NoCallFound
        );
    }

    #[test]
    fn multi_root_workspace_populates_exact_root_index_on_reach_steps() {
        let root_a = tempfile::tempdir().unwrap();
        let root_b = tempfile::tempdir().unwrap();

        std::fs::write(
            root_a.path().join("package-lock.json"),
            r#"{"name":"a","lockfileVersion":3,"packages":{"":{"dependencies":{"lodash":"4.17.15"}},"node_modules/lodash":{"version":"4.17.15"}}}"#,
        )
        .unwrap();
        std::fs::create_dir_all(root_a.path().join("src")).unwrap();
        std::fs::write(
            root_a.path().join("src/app.ts"),
            "import { merge } from 'lodash';\nexport const x = merge({}, {});\n",
        )
        .unwrap();

        std::fs::write(
            root_b.path().join("Cargo.lock"),
            "version = 4\n[[package]]\nname = \"b\"\nversion = \"0.1.0\"\ndependencies = [\"serde-json\"]\n[[package]]\nname = \"serde-json\"\nversion = \"1.0.0\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(root_b.path().join("src")).unwrap();
        std::fs::write(
            root_b.path().join("src/lib.rs"),
            "pub fn p(s: &str) { let _ = serde_json::from_str::<()>(s); }\n",
        )
        .unwrap();

        let roots = vec![root_a.path().to_path_buf(), root_b.path().to_path_buf()];
        let mut findings = vec![
            make_sca(root_a.path(), "package-lock.json", "lodash", "4.17.15"),
            make_sca(root_b.path(), "Cargo.lock", "serde-json", "1.0.0"),
        ];
        let stats = enrich_polyglot_reachability(&roots, &mut findings);
        assert_eq!(stats.findings_called, 2);
        assert_eq!(
            findings[0].reachability.as_ref().unwrap().steps[0].root_index,
            Some(0)
        );
        assert_eq!(
            findings[1].reachability.as_ref().unwrap().steps[0].root_index,
            Some(1)
        );
    }

    #[test]
    fn java_csharp_ruby_and_php_import_reachability_detects_called_vs_no_call() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(
            dir.path().join("src/App.java"),
            "import org.apache.logging.log4j.LogManager;\nclass App {}\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("src/Program.cs"),
            "using Newtonsoft.Json;\nclass Program {}\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("src/app.rb"), "require 'rack/utils'\n").unwrap();
        std::fs::write(
            dir.path().join("src/index.php"),
            "<?php\nuse Symfony\\Component\\HttpFoundation\\Request;\n",
        )
        .unwrap();

        let mut findings = vec![
            make_sca(
                dir.path(),
                "pom.xml",
                "org.apache.logging.log4j:log4j-core",
                "2.14.1",
            ),
            make_sca(dir.path(), "pom.xml", "junit:junit", "4.13"),
            make_sca(dir.path(), "App.csproj", "Newtonsoft.Json", "12.0.1"),
            make_sca(dir.path(), "Gemfile.lock", "rack", "2.2.3"),
            make_sca(
                dir.path(),
                "composer.lock",
                "symfony/http-foundation",
                "5.4.0",
            ),
        ];
        let stats = enrich_polyglot_reachability(&[dir.path().to_path_buf()], &mut findings);
        assert_eq!(stats.findings_called, 4);
        assert_eq!(stats.findings_no_call, 1);
        assert_eq!(
            findings[0].reachability.as_ref().unwrap().state,
            ReachState::Called
        );
        assert_eq!(
            findings[1].reachability.as_ref().unwrap().state,
            ReachState::NoCallFound
        );
        assert_eq!(
            findings[2].reachability.as_ref().unwrap().state,
            ReachState::Called
        );
        assert_eq!(
            findings[3].reachability.as_ref().unwrap().state,
            ReachState::Called
        );
        assert_eq!(
            findings[4].reachability.as_ref().unwrap().state,
            ReachState::Called
        );
    }
}
