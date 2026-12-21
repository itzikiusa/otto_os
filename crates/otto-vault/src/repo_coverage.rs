//! Repository package coverage, parser classification, scan exclusions,
//! decision superseding, incident-to-runbook links, and printable offline
//! procedure bundles:
//! - OT-31.18: Show documentation coverage by repository package.
//! - OT-31.19: Distinguish unsupported parsers from files without symbols.
//! - OT-31.20: Explain why a referenced file was excluded from scanning.
//! - OT-31.23: Mark archived decisions superseded by a newer note.
//! - OT-31.24: Link operational incidents back to the relevant runbook step.
//! - OT-31.25: Offer a printable offline bundle of selected linked procedures.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{SecondsFormat, Utc};
use otto_core::{Error, Result};

use crate::doc_intelligence::validate_relative_assets_on_disk;
use crate::engine::VaultEngine;
use crate::parse::{parse_note, parse_okf_sources, percent_decode, split_frontmatter};
use crate::resolve::{join_normalize, ResolveIndex};
use crate::scan::{is_markdown_path, is_skipped_dir, MAX_FTS_BYTES};
use crate::search_ops::classify_verification;
use crate::types::{
    ClassifyFilesReq, FileSymbolClassification, FileSymbolScanOutcome, LinkIncidentStepReq,
    OfflineBundleDoc, OfflineBundleReq, OfflineProcedureBundle, PackageCoverageItem,
    PackageCoverageReport, PackageCoverageReq, RunbookStepIncident, ScanExclusionExplanation,
    SupersedeDecisionReq, SupersedeDecisionResp, VerificationStatus,
};

// ---------------------------------------------------------------------------
// OT-31.18 — Documentation coverage by repository package
// ---------------------------------------------------------------------------

struct DiscoveredPackage {
    name: String,
    rel_dir: String,
    ecosystem: String,
    source_files: Vec<String>,
}

fn is_source_file_ext(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        ".rs", ".ts", ".tsx", ".js", ".jsx", ".mjs", ".svelte", ".py", ".go", ".java", ".kt",
        ".swift", ".sql",
    ]
    .iter()
    .any(|ext| lower.ends_with(ext))
}

/// Collect source files owned by `pkg_dir`, stopping recursion at any nested
/// subdirectory that owns its own package manifest (`nested_pkg_dirs`) so
/// every source file belongs to exactly one owning package (OT-31.18).
fn collect_package_source_files(
    root: &Path,
    pkg_dir: &Path,
    all_pkg_dirs: &HashSet<PathBuf>,
) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![pkg_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if is_skipped_dir(&name) || name == "target" || name == "dist" || name == "build" {
                continue;
            }
            let p = entry.path();
            if p.is_dir() {
                // Stop parent collection at nested package manifests.
                if p != pkg_dir && all_pkg_dirs.contains(&p) {
                    continue;
                }
                stack.push(p);
            } else if p.is_file() && is_source_file_ext(&name) {
                if let Ok(rel) = p.strip_prefix(root) {
                    out.push(rel.to_string_lossy().replace('\\', "/"));
                }
            }
        }
    }
    out.sort();
    out
}

fn discover_packages(repo_root: &Path) -> Vec<DiscoveredPackage> {
    // Pass 1: discover all package manifest directories across the repo tree
    // (including nested packages under a root package or monorepo workspace).
    let mut manifests: Vec<(PathBuf, String, String, String)> = Vec::new();
    let mut stack = vec![repo_root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut child_dirs = Vec::new();
        let mut manifest: Option<(&str, String)> = None;
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if is_skipped_dir(&name) || name == "target" || name == "dist" || name == "build" {
                continue;
            }
            let p = entry.path();
            if p.is_dir() {
                child_dirs.push(p);
            } else if p.is_file() {
                match name.as_str() {
                    "Cargo.toml" => manifest = Some(("rust", p.to_string_lossy().into_owned())),
                    "package.json" if manifest.is_none() => {
                        manifest = Some(("node", p.to_string_lossy().into_owned()))
                    }
                    "go.mod" if manifest.is_none() => {
                        manifest = Some(("go", p.to_string_lossy().into_owned()))
                    }
                    "pyproject.toml" if manifest.is_none() => {
                        manifest = Some(("python", p.to_string_lossy().into_owned()))
                    }
                    _ => {}
                }
            }
        }
        let rel_dir = dir
            .strip_prefix(repo_root)
            .ok()
            .map(|r| r.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        let is_workspace_root = rel_dir.is_empty()
            && manifest.as_ref().is_some_and(|(eco, p)| {
                *eco == "rust"
                    && std::fs::read_to_string(p)
                        .map(|c| c.contains("[workspace]") && !c.contains("[package]"))
                        .unwrap_or(false)
            });
        if let Some((eco, manifest_path)) = manifest {
            if !is_workspace_root {
                let pkg_name =
                    parse_package_name(eco, Path::new(&manifest_path)).unwrap_or_else(|| {
                        if rel_dir.is_empty() {
                            repo_root
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| "root".into())
                        } else {
                            rel_dir.rsplit('/').next().unwrap_or(&rel_dir).to_string()
                        }
                    });
                manifests.push((dir.clone(), pkg_name, rel_dir, eco.into()));
            }
        }
        stack.extend(child_dirs);
    }

    let all_pkg_dirs: HashSet<PathBuf> = manifests.iter().map(|(d, _, _, _)| d.clone()).collect();
    let mut found: Vec<DiscoveredPackage> = manifests
        .into_iter()
        .map(|(dir, name, rel_dir, ecosystem)| {
            let source_files = collect_package_source_files(repo_root, &dir, &all_pkg_dirs);
            DiscoveredPackage {
                name,
                rel_dir,
                ecosystem,
                source_files,
            }
        })
        .collect();
    found.sort_by(|a, b| a.rel_dir.cmp(&b.rel_dir));
    found
}

fn parse_package_name(ecosystem: &str, manifest: &Path) -> Option<String> {
    let text = std::fs::read_to_string(manifest).ok()?;
    match ecosystem {
        "node" => serde_json::from_str::<serde_json::Value>(&text)
            .ok()?
            .get("name")?
            .as_str()
            .map(str::to_string),
        "rust" | "python" => {
            for line in text.lines() {
                let t = line.trim();
                if let Some(rest) = t.strip_prefix("name") {
                    if let Some((_, val)) = rest.split_once('=') {
                        let name = val.trim().trim_matches('"').trim_matches('\'');
                        if !name.is_empty() {
                            return Some(name.to_string());
                        }
                    }
                }
            }
            None
        }
        "go" => text
            .lines()
            .find_map(|l| l.trim().strip_prefix("module "))
            .map(|m| m.trim().to_string()),
        _ => None,
    }
}

fn source_covers_file(resource: &str, rel_file: &str, pkg_dir: &str) -> bool {
    let norm = resource
        .trim()
        .replace('\\', "/")
        .trim_start_matches("./")
        .trim_start_matches('/')
        .to_string();
    if norm.is_empty() {
        return false;
    }
    let clean = norm.split('#').next().unwrap_or(&norm);
    if clean == rel_file || rel_file.ends_with(&format!("/{clean}")) {
        return true;
    }
    let dir_prefix = clean.trim_end_matches('/');
    if !dir_prefix.is_empty()
        && (rel_file.starts_with(&format!("{dir_prefix}/"))
            || (!pkg_dir.is_empty() && dir_prefix == pkg_dir))
    {
        return true;
    }
    false
}

// ---------------------------------------------------------------------------
// OT-31.19 — Distinguish unsupported parsers from files without symbols
// ---------------------------------------------------------------------------

fn supported_language_for_ext(ext: &str) -> Option<&'static str> {
    match ext {
        "rs" => Some("rust"),
        "ts" | "tsx" | "mts" | "cts" => Some("typescript"),
        "js" | "jsx" | "mjs" | "cjs" => Some("javascript"),
        "py" => Some("python"),
        "go" => Some("go"),
        "java" => Some("java"),
        "svelte" => Some("svelte"),
        "sql" => Some("sql"),
        _ => None,
    }
}

/// Strip leading Rust attributes (`#[inline]`, `#[cfg(...)]`, `#![...]`) on the
/// same line as a declaration so `#[inline] pub fn compute() {}` is parsed
/// properly (OT-31.19).
fn strip_leading_rust_attributes(mut line: &str) -> &str {
    loop {
        let t = line.trim_start();
        if !(t.starts_with("#[") || t.starts_with("#![")) {
            return t;
        }
        let mut depth = 0usize;
        let mut end = None;
        for (idx, ch) in t.char_indices() {
            match ch {
                '[' => depth += 1,
                ']' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        end = Some(idx + 1);
                        break;
                    }
                }
                _ => {}
            }
        }
        match end {
            Some(pos) => line = &t[pos..],
            None => return "",
        }
    }
}

/// Strip leading `@Annotation` / `@Decorator(...)` prefixes on the same line.
fn strip_leading_decorators(mut line: &str) -> &str {
    loop {
        let t = line.trim_start();
        if !t.starts_with('@') {
            return t;
        }
        let mut i = 1usize;
        let bytes = t.as_bytes();
        while i < bytes.len()
            && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'.')
        {
            i += 1;
        }
        if i < bytes.len() && bytes[i] == b'(' {
            let mut depth = 0usize;
            while i < bytes.len() {
                if bytes[i] == b'(' {
                    depth += 1;
                } else if bytes[i] == b')' {
                    depth = depth.saturating_sub(1);
                    i += 1;
                    if depth == 0 {
                        break;
                    }
                    continue;
                }
                i += 1;
            }
        }
        if i >= bytes.len() {
            return "";
        }
        line = &t[i..];
    }
}

fn extract_symbols_for_language(lang: &str, content: &str) -> Vec<String> {
    let mut symbols = Vec::new();
    let mut in_block_comment = false;
    for raw_line in content.lines() {
        let mut line = raw_line.trim();
        if in_block_comment {
            if let Some(pos) = line.find("*/") {
                line = line[pos + 2..].trim();
                in_block_comment = false;
            } else {
                continue;
            }
        }
        if line.starts_with("/*") {
            if let Some(pos) = line.find("*/") {
                line = line[pos + 2..].trim();
            } else {
                in_block_comment = true;
                continue;
            }
        }
        if line.is_empty()
            || line.starts_with("//")
            || line.starts_with('*')
            || line.starts_with("--")
            || (lang == "python" && line.starts_with('#'))
        {
            continue;
        }
        let effective = match lang {
            "rust" => strip_leading_rust_attributes(line),
            "java" | "typescript" | "javascript" | "svelte" => strip_leading_decorators(line),
            _ => line,
        };
        if effective.is_empty() || effective.starts_with("//") {
            continue;
        }
        let tokens: Vec<&str> = effective.split_whitespace().collect();
        let sym = match lang {
            "rust" => find_after_keyword(
                &tokens,
                &[
                    "fn", "struct", "enum", "trait", "type", "const", "static", "mod",
                ],
            )
            .or_else(|| {
                if tokens.first() == Some(&"macro_rules!") {
                    tokens.get(1).map(|s| trim_ident(s))
                } else {
                    None
                }
            }),
            "typescript" | "javascript" | "svelte" => {
                find_after_keyword(&tokens, &["function", "class", "interface", "type", "enum"])
                    .or_else(|| {
                        if tokens.first().is_some_and(|t| *t == "export")
                            && tokens.get(1).is_some_and(|t| *t == "const" || *t == "let")
                        {
                            tokens.get(2).map(|s| trim_ident(s))
                        } else {
                            None
                        }
                    })
            }
            "python" => find_after_keyword(&tokens, &["def", "class"]),
            "go" => {
                if tokens.first() == Some(&"func") {
                    // Handle method receiver `func (r *Repo) Name(...)` or `func Name(...)`.
                    if tokens.get(1).is_some_and(|t| t.starts_with('(')) {
                        effective
                            .split_once(')')
                            .and_then(|(_, rest)| rest.split_whitespace().next())
                            .map(trim_ident)
                    } else {
                        tokens.get(1).map(|s| trim_ident(s))
                    }
                } else {
                    find_after_keyword(&tokens, &["type"])
                }
            }
            "java" => find_after_keyword(&tokens, &["class", "interface", "enum", "record"]),
            "sql" => {
                if tokens
                    .first()
                    .is_some_and(|t| t.eq_ignore_ascii_case("create"))
                {
                    find_after_keyword(&tokens, &["table", "view", "function", "procedure"])
                } else {
                    None
                }
            }
            _ => None,
        };
        if let Some(s) = sym {
            if !s.is_empty() && !symbols.contains(&s) {
                symbols.push(s);
            }
        }
    }
    symbols
}

fn trim_ident(raw: &str) -> String {
    raw.chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect()
}

fn find_after_keyword(tokens: &[&str], keywords: &[&str]) -> Option<String> {
    for (i, tok) in tokens.iter().enumerate() {
        if keywords.iter().any(|kw| tok.eq_ignore_ascii_case(kw)) {
            if let Some(next) = tokens.get(i + 1) {
                let ident = trim_ident(next);
                if !ident.is_empty() {
                    return Some(ident);
                }
            }
        }
    }
    None
}

/// Pure file classifier distinguishing `ParsedWithSymbols`, `ParsedNoSymbols`,
/// and `UnsupportedParser` (OT-31.19).
pub fn classify_source_file(repo_root: &Path, rel_path: &str) -> FileSymbolClassification {
    let ext = Path::new(rel_path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let Some(lang) = supported_language_for_ext(&ext) else {
        return FileSymbolClassification {
            path: rel_path.to_string(),
            outcome: FileSymbolScanOutcome::UnsupportedParser,
            language: None,
            symbols: Vec::new(),
            reason: if ext.is_empty() {
                "No symbol parser registered for extensionless file".into()
            } else {
                format!("No symbol parser registered for `.{ext}` files (unsupported parser)")
            },
        };
    };
    let abs = repo_root.join(rel_path);
    let content = match std::fs::read_to_string(&abs) {
        Ok(c) => c,
        Err(err) => {
            return FileSymbolClassification {
                path: rel_path.to_string(),
                outcome: FileSymbolScanOutcome::ReadFailed,
                language: Some(lang.into()),
                symbols: Vec::new(),
                reason: format!("Could not read `{rel_path}` as UTF-8 text ({err})"),
            };
        }
    };
    let symbols = extract_symbols_for_language(lang, &content);
    if symbols.is_empty() {
        FileSymbolClassification {
            path: rel_path.to_string(),
            outcome: FileSymbolScanOutcome::ParsedNoSymbols,
            language: Some(lang.into()),
            symbols,
            reason: format!("Parsed with {lang} parser; file defines 0 top-level symbols"),
        }
    } else {
        let count = symbols.len();
        FileSymbolClassification {
            path: rel_path.to_string(),
            outcome: FileSymbolScanOutcome::ParsedWithSymbols,
            language: Some(lang.into()),
            symbols,
            reason: format!("Parsed with {lang} parser; extracted {count} symbol(s)"),
        }
    }
}

// ---------------------------------------------------------------------------
// OT-31.20 — Explain why a referenced file was excluded from scanning
// ---------------------------------------------------------------------------

/// Explain deterministically why `rel_path` is excluded (or metadata-only, or
/// included) using the EXACT inclusion rules enforced by `scan::walk` (OT-31.20).
///
/// NOTE: `scan::walk` does NOT consult `.gitignore`, so files matched only by
/// `.gitignore` are indexed and reported as `included` to stay 100% consistent
/// with the actual vault index.
pub fn explain_scan_exclusion_on_disk(
    vault_root: &Path,
    rel_path: &str,
) -> ScanExclusionExplanation {
    use otto_core::secret_paths as sp;

    let norm = rel_path.trim().replace('\\', "/");
    let clean = norm.trim_start_matches("./").trim_start_matches('/');
    if clean.is_empty() {
        return ScanExclusionExplanation {
            path: rel_path.to_string(),
            excluded: true,
            metadata_only: false,
            rule_code: "invalid_path".into(),
            explanation: "Path is empty.".into(),
            remediation: "Provide a vault-relative file path.".into(),
        };
    }

    // 1. Path traversal / escape outside root.
    if clean.split('/').any(|seg| seg == "..") {
        return ScanExclusionExplanation {
            path: clean.to_string(),
            excluded: true,
            metadata_only: false,
            rule_code: "outside_vault_root".into(),
            explanation: "Path traverses outside the vault root (`..`), which the scanner blocks for confinement.".into(),
            remediation: "Move or copy the file inside the registered vault directory.".into(),
        };
    }

    let protected = sp::protected_set();
    let filter = !protected.in_protected_dir(vault_root);

    // 2. Directory rules matching `scan::walk`: skipped dirs, symlinked dirs,
    // and protected system/credential directories.
    let segments: Vec<&str> = clean.split('/').collect();
    let mut cur_dir = vault_root.to_path_buf();
    for seg in &segments[..segments.len().saturating_sub(1)] {
        if is_skipped_dir(seg) {
            let reason = match *seg {
                ".git" => "Inside `.git` repository internals (skipped directory).",
                ".trash" => "Inside `.trash` soft-delete bin (skipped directory).",
                ".otto-history" | ".otto-revisions" => {
                    "Inside Otto's internal recovery/history directory."
                }
                "node_modules" => "Inside `node_modules` dependency folder (skipped directory).",
                _ => "Inside a hidden dot-directory, which the scanner skips by default.",
            };
            return ScanExclusionExplanation {
                path: clean.to_string(),
                excluded: true,
                metadata_only: false,
                rule_code: "skipped_directory".into(),
                explanation: format!("Directory `{seg}` is excluded: {reason}"),
                remediation: format!("Move the file out of `{seg}/` if it should be indexed."),
            };
        }
        cur_dir.push(seg);
        if let Ok(dmeta) = std::fs::symlink_metadata(&cur_dir) {
            if dmeta.file_type().is_symlink() {
                return ScanExclusionExplanation {
                    path: clean.to_string(),
                    excluded: true,
                    metadata_only: false,
                    rule_code: "symlink_skipped".into(),
                    explanation: format!(
                        "Ancestor directory `{seg}` is a symbolic link, which the scanner does not follow."
                    ),
                    remediation: format!("Replace symlink `{seg}` with a real directory inside the vault."),
                };
            }
            if filter
                && dmeta.is_dir()
                && protected.is_protected_dir(&cur_dir, sp::metadata_id(&dmeta))
            {
                return ScanExclusionExplanation {
                    path: clean.to_string(),
                    excluded: true,
                    metadata_only: false,
                    rule_code: "protected_directory".into(),
                    explanation: format!(
                        "Ancestor directory `{seg}` is a protected Otto/credential directory."
                    ),
                    remediation:
                        "Keep documentation outside protected system/credential directories.".into(),
                };
            }
        }
    }

    // 3. Hidden dot-file (checked by `scan::walk`: `name.starts_with('.')`).
    let file_name = segments.last().copied().unwrap_or(clean);
    if file_name.starts_with('.') {
        return ScanExclusionExplanation {
            path: clean.to_string(),
            excluded: true,
            metadata_only: false,
            rule_code: "hidden_file".into(),
            explanation: format!("Hidden dot-file `{file_name}` is skipped by the vault scanner."),
            remediation: "Rename the file without a leading dot to index it.".into(),
        };
    }

    // 4. Secret / denied file (`scan::walk`: `filter && sp::is_denied_file(&path)`).
    let abs = vault_root.join(clean);
    if filter && sp::is_denied_file(&abs) {
        return ScanExclusionExplanation {
            path: clean.to_string(),
            excluded: true,
            metadata_only: false,
            rule_code: "secret_file".into(),
            explanation: format!(
                "`{file_name}` matches Otto's secret-file safety filter and is never indexed."
            ),
            remediation:
                "Keep credentials out of documentation vaults; reference Keychain keys instead."
                    .into(),
        };
    }

    // 5. Existence, symlink, and size cap checks matching `scan::walk`.
    let meta = match std::fs::symlink_metadata(&abs) {
        Ok(m) => m,
        Err(_) => {
            return ScanExclusionExplanation {
                path: clean.to_string(),
                excluded: true,
                metadata_only: false,
                rule_code: "missing_file".into(),
                explanation: format!("File `{clean}` does not exist on disk under the vault root."),
                remediation: "Create the file or update the broken reference.".into(),
            };
        }
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return ScanExclusionExplanation {
            path: clean.to_string(),
            excluded: true,
            metadata_only: false,
            rule_code: "symlink_skipped".into(),
            explanation: "Symbolic links and non-regular files are not followed during vault scanning to prevent root escapes and loops.".into(),
            remediation: "Replace the symlink with a regular file inside the vault.".into(),
        };
    }
    if is_markdown_path(clean) && meta.len() > MAX_FTS_BYTES {
        return ScanExclusionExplanation {
            path: clean.to_string(),
            excluded: false,
            metadata_only: true,
            rule_code: "fts_size_cap".into(),
            explanation: format!(
                "File is {} bytes, exceeding the 4 MiB full-text index cap (indexed metadata-only).",
                meta.len()
            ),
            remediation: "Split large generated logs or tables into smaller linked notes.".into(),
        };
    }

    // 6. Non-Markdown file (stored as attachment/file, not parsed as a note).
    if !is_markdown_path(clean) {
        return ScanExclusionExplanation {
            path: clean.to_string(),
            excluded: false,
            metadata_only: true,
            rule_code: "non_markdown_asset".into(),
            explanation:
                "Non-Markdown files are tracked as attachments rather than full-text notes.".into(),
            remediation: "Link or embed it from a `.md` note if it should appear in search.".into(),
        };
    }

    ScanExclusionExplanation {
        path: clean.to_string(),
        excluded: false,
        metadata_only: false,
        rule_code: "included".into(),
        explanation: "File is eligible and included in full-text vault scanning (note: vault scanning does not apply .gitignore).".into(),
        remediation: String::new(),
    }
}

// ---------------------------------------------------------------------------
// OT-31.23 — Mark archived decisions superseded by a newer note
// ---------------------------------------------------------------------------

fn upsert_frontmatter_fields(
    raw: &str,
    mut update: impl FnMut(&mut serde_yaml::Mapping),
) -> String {
    let (yaml_opt, body) = split_frontmatter(raw);
    let mut map = yaml_opt
        .and_then(|y| serde_yaml::from_str::<serde_yaml::Mapping>(y).ok())
        .unwrap_or_default();
    update(&mut map);
    let yaml_str = serde_yaml::to_string(&serde_yaml::Value::Mapping(map))
        .unwrap_or_default()
        .trim_start_matches("---\n")
        .to_string();
    let body_part = if yaml_opt.is_some() { body } else { raw };
    format!("---\n{yaml_str}---\n{body_part}")
}

fn strip_md_ext(p: &str) -> &str {
    p.strip_suffix(".md")
        .or_else(|| p.strip_suffix(".MD"))
        .unwrap_or(p)
}

fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn slugify_anchor(s: &str) -> String {
    let mut out = String::new();
    let mut prev = false;
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev = false;
        } else if !prev && !out.is_empty() {
            out.push('-');
            prev = true;
        }
    }
    out.trim_matches('-').to_string()
}

/// Resolve a wikilink or Markdown link target relative to `src_path` to the
/// anchor ID of an included bundle document, if present (OT-31.25).
fn resolve_bundle_anchor(
    src_path: &str,
    kind: &str,
    raw_target: &str,
    ix: &ResolveIndex,
    path_to_anchor: &HashMap<String, String>,
) -> Option<String> {
    let clean = raw_target.split('#').next().unwrap_or(raw_target).trim();
    if clean.is_empty() {
        return None;
    }
    let resolved_path = if kind == "md" {
        let decoded = percent_decode(clean);
        let src_dir = src_path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
        let cand = if let Some(stripped) = decoded.strip_prefix('/') {
            Some(stripped.to_string())
        } else {
            join_normalize(src_dir, &decoded)
        };
        cand.and_then(|p| {
            if path_to_anchor.contains_key(&p) {
                Some(p)
            } else {
                let with_md = format!("{p}.md");
                if path_to_anchor.contains_key(&with_md) {
                    Some(with_md)
                } else {
                    None
                }
            }
        })
    } else {
        ix.resolve(src_path, clean)
    };
    resolved_path.and_then(|p| path_to_anchor.get(&p).cloned())
}

fn is_external_href(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("mailto:")
        || lower.starts_with("data:")
        || lower.starts_with("otto://")
        || lower.starts_with('#')
}

/// Rewrite both `[[wiki]]` and `[label](target)` links in a Markdown document
/// body to `#<doc-anchor>` when targeting another bundled procedure, skipping
/// fenced code blocks and inline code spans (OT-31.25).
fn rewrite_markdown_bundle_links(
    body: &str,
    src_path: &str,
    ix: &ResolveIndex,
    path_to_anchor: &HashMap<String, String>,
) -> String {
    let mut out = String::with_capacity(body.len());
    let mut in_fence: Option<(u8, usize)> = None;
    for line in body.split_inclusive('\n') {
        let trimmed = line.trim();
        if let Some((fch, flen)) = in_fence {
            let run = trimmed.bytes().take_while(|&b| b == fch).count();
            if run >= flen && trimmed[run..].trim().is_empty() {
                in_fence = None;
            }
            out.push_str(line);
            continue;
        }
        if let Some(&ch) = trimmed.as_bytes().first() {
            if ch == b'`' || ch == b'~' {
                let run = trimmed.bytes().take_while(|&b| b == ch).count();
                if run >= 3 {
                    in_fence = Some((ch, run));
                    out.push_str(line);
                    continue;
                }
            }
        }
        out.push_str(&rewrite_markdown_line_links(
            line,
            src_path,
            ix,
            path_to_anchor,
        ));
    }
    out
}

fn rewrite_markdown_line_links(
    line: &str,
    src_path: &str,
    ix: &ResolveIndex,
    path_to_anchor: &HashMap<String, String>,
) -> String {
    let b = line.as_bytes();
    let len = b.len();
    let mut i = 0usize;
    let mut out = String::with_capacity(len);
    while i < len {
        if b[i] == b'`' {
            let run = b[i..].iter().take_while(|&&c| c == b'`').count();
            let mut j = i + run;
            let mut closed = None;
            while j < len {
                if b[j] == b'`' {
                    let close = b[j..].iter().take_while(|&&c| c == b'`').count();
                    if close == run {
                        closed = Some(j + close);
                        break;
                    }
                    j += close;
                } else {
                    j += 1;
                }
            }
            let end = closed.unwrap_or(i + run);
            out.push_str(&line[i..end]);
            i = end;
            continue;
        }
        if b[i] == b'[' && b.get(i + 1) == Some(&b'[') {
            if let Some(rel_close) = line[i + 2..].find("]]") {
                let inner = &line[i + 2..i + 2 + rel_close];
                let (target_part, label_part) = match inner.split_once('|') {
                    Some((t, l)) => (t.trim(), l.trim()),
                    None => (inner.trim(), inner.trim()),
                };
                if let Some(anchor) =
                    resolve_bundle_anchor(src_path, "wiki", target_part, ix, path_to_anchor)
                {
                    out.push_str(&format!("[{label_part}](#{anchor})"));
                    i += 2 + rel_close + 2;
                    continue;
                }
            }
        }
        if b[i] == b'[' && (i == 0 || b[i - 1] != b'!') {
            if let Some(rel_cb) = line[i + 1..].find("](") {
                let close_br = i + 1 + rel_cb;
                if let Some(rel_cp) = line[close_br + 2..].find(')') {
                    let label = &line[i + 1..close_br];
                    let target_raw = line[close_br + 2..close_br + 2 + rel_cp].trim();
                    let target_clean = target_raw
                        .trim_start_matches('<')
                        .trim_end_matches('>')
                        .split(" \"")
                        .next()
                        .unwrap_or(target_raw)
                        .trim();
                    if !is_external_href(target_clean) {
                        if let Some(anchor) =
                            resolve_bundle_anchor(src_path, "md", target_clean, ix, path_to_anchor)
                        {
                            out.push_str(&format!("[{label}](#{anchor})"));
                            i = close_br + 2 + rel_cp + 1;
                            continue;
                        }
                    }
                }
            }
        }
        let ch = line[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn render_markdown_body_to_html(
    body: &str,
    src_path: &str,
    ix: &ResolveIndex,
    path_to_anchor: &HashMap<String, String>,
) -> String {
    let mut html = String::new();
    let mut in_code = false;
    let mut in_list = false;
    for line in body.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            if in_list {
                html.push_str("</ul>\n");
                in_list = false;
            }
            if !in_code {
                html.push_str("<pre><code>");
                in_code = true;
            } else {
                html.push_str("</code></pre>\n");
                in_code = false;
            }
            continue;
        }
        if in_code {
            html.push_str(&html_escape(line));
            html.push('\n');
            continue;
        }
        if trimmed.is_empty() {
            if in_list {
                html.push_str("</ul>\n");
                in_list = false;
            }
            continue;
        }
        if trimmed.starts_with('#') {
            if in_list {
                html.push_str("</ul>\n");
                in_list = false;
            }
            let lvl = trimmed
                .bytes()
                .take_while(|&b| b == b'#')
                .count()
                .clamp(1, 6);
            let txt = trimmed[lvl..].trim();
            let h_id = slugify_anchor(txt);
            html.push_str(&format!(
                "<h{lvl} id=\"{h_id}\">{}</h{lvl}>\n",
                html_escape(txt)
            ));
            continue;
        }
        if let Some(item) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        {
            if !in_list {
                html.push_str("<ul>\n");
                in_list = true;
            }
            html.push_str(&format!(
                "<li>{}</li>\n",
                render_inline_html(item, src_path, ix, path_to_anchor)
            ));
            continue;
        }
        if in_list {
            html.push_str("</ul>\n");
            in_list = false;
        }
        html.push_str(&format!(
            "<p>{}</p>\n",
            render_inline_html(line, src_path, ix, path_to_anchor)
        ));
    }
    if in_code {
        html.push_str("</code></pre>\n");
    }
    if in_list {
        html.push_str("</ul>\n");
    }
    html
}

fn render_inline_html(
    line: &str,
    src_path: &str,
    ix: &ResolveIndex,
    path_to_anchor: &HashMap<String, String>,
) -> String {
    let b = line.as_bytes();
    let len = b.len();
    let mut i = 0usize;
    let mut out = String::with_capacity(len + 32);
    while i < len {
        // Inline code spans stay verbatim and escaped.
        if b[i] == b'`' {
            let run = b[i..].iter().take_while(|&&c| c == b'`').count();
            let mut j = i + run;
            let mut closed = None;
            while j < len {
                if b[j] == b'`' {
                    let close = b[j..].iter().take_while(|&&c| c == b'`').count();
                    if close == run {
                        closed = Some(j);
                        break;
                    }
                    j += close;
                } else {
                    j += 1;
                }
            }
            if let Some(close_start) = closed {
                out.push_str("<code>");
                out.push_str(&html_escape(&line[i + run..close_start]));
                out.push_str("</code>");
                i = close_start + run;
                continue;
            }
        }
        // Wikilink `[[target|label]]`
        if b[i] == b'[' && b.get(i + 1) == Some(&b'[') {
            if let Some(rel_close) = line[i + 2..].find("]]") {
                let inner = &line[i + 2..i + 2 + rel_close];
                let (target_part, label_part) = match inner.split_once('|') {
                    Some((t, l)) => (t.trim(), l.trim()),
                    None => (inner.trim(), inner.trim()),
                };
                if let Some(anchor) =
                    resolve_bundle_anchor(src_path, "wiki", target_part, ix, path_to_anchor)
                {
                    out.push_str(&format!(
                        "<a href=\"#{anchor}\">{}</a>",
                        html_escape(label_part)
                    ));
                } else {
                    out.push_str(&format!(
                        "<span class=\"missing-target\">{} (missing target: {})</span>",
                        html_escape(label_part),
                        html_escape(target_part)
                    ));
                }
                i += 2 + rel_close + 2;
                continue;
            }
        }
        // Markdown link `[label](target)` (non-image)
        if b[i] == b'[' && (i == 0 || b[i - 1] != b'!') {
            if let Some(rel_cb) = line[i + 1..].find("](") {
                let close_br = i + 1 + rel_cb;
                if let Some(rel_cp) = line[close_br + 2..].find(')') {
                    let label = &line[i + 1..close_br];
                    let target_raw = line[close_br + 2..close_br + 2 + rel_cp].trim();
                    let target_clean = target_raw
                        .trim_start_matches('<')
                        .trim_end_matches('>')
                        .split(" \"")
                        .next()
                        .unwrap_or(target_raw)
                        .trim();
                    if target_clean.starts_with('#') {
                        out.push_str(&format!(
                            "<a href=\"{}\">{}</a>",
                            html_escape(target_clean),
                            html_escape(label)
                        ));
                    } else if is_external_href(target_clean) {
                        out.push_str(&format!(
                            "<a href=\"{}\" rel=\"noopener noreferrer\">{}</a>",
                            html_escape(target_clean),
                            html_escape(label)
                        ));
                    } else if let Some(anchor) =
                        resolve_bundle_anchor(src_path, "md", target_clean, ix, path_to_anchor)
                    {
                        out.push_str(&format!("<a href=\"#{anchor}\">{}</a>", html_escape(label)));
                    } else {
                        out.push_str(&format!(
                            "<span class=\"missing-target\">{} (missing target: {})</span>",
                            html_escape(label),
                            html_escape(target_clean)
                        ));
                    }
                    i = close_br + 2 + rel_cp + 1;
                    continue;
                }
            }
        }
        let ch = line[i..].chars().next().unwrap();
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
        i += ch.len_utf8();
    }
    out
}

impl VaultEngine {
    /// OT-31.18 — Show documentation coverage by repository package.
    pub async fn compute_package_coverage(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        req: &PackageCoverageReq,
    ) -> Result<PackageCoverageReport> {
        self.get_scoped(ws, id).await?;
        self.ensure_fresh(id);
        let repo_root = Path::new(&req.repo_root).to_path_buf();
        if !repo_root.is_dir() {
            return Err(Error::NotFound(format!(
                "repository root not found: {}",
                req.repo_root
            )));
        }
        let notes = self.store().all_note_frontmatters(id).await?;
        let repo_str = req.repo_root.clone();

        tokio::task::spawn_blocking(move || {
            let now = Utc::now();
            let parsed_notes: Vec<(String, Vec<String>, bool)> = notes
                .into_iter()
                .filter(|(_, _, _, reserved)| !*reserved)
                .map(|(path, _, fm_json, _)| {
                    let fm: serde_json::Value =
                        serde_json::from_str(&fm_json).unwrap_or(serde_json::Value::Null);
                    let mut resources: Vec<String> = parse_okf_sources(&fm)
                        .into_iter()
                        .map(|s| s.resource)
                        .collect();
                    if let Some(pkg) = fm
                        .get("package")
                        .or_else(|| fm.get("service"))
                        .and_then(|v| v.as_str())
                    {
                        resources.push(pkg.trim().to_string());
                    }
                    let verified = matches!(
                        classify_verification(&fm, now),
                        VerificationStatus::HumanVerified | VerificationStatus::MachineVerified
                    );
                    (path, resources, verified)
                })
                .collect();

            let discovered = discover_packages(&repo_root);
            let mut items = Vec::with_capacity(discovered.len());
            let mut unique_all_files: HashSet<String> = HashSet::new();
            let mut unique_documented_files: HashSet<String> = HashSet::new();

            for pkg in discovered {
                let mut linked_notes = BTreeSet::new();
                let mut verified_notes = 0usize;
                let mut documented_files = HashSet::new();

                for (note_path, resources, verified) in &parsed_notes {
                    let mut note_matches_pkg = false;
                    for res in resources {
                        if res.eq_ignore_ascii_case(&pkg.name)
                            || (!pkg.rel_dir.is_empty() && res.trim_end_matches('/') == pkg.rel_dir)
                        {
                            note_matches_pkg = true;
                            for f in &pkg.source_files {
                                documented_files.insert(f.clone());
                            }
                        } else {
                            for f in &pkg.source_files {
                                if source_covers_file(res, f, &pkg.rel_dir) {
                                    note_matches_pkg = true;
                                    documented_files.insert(f.clone());
                                }
                            }
                        }
                    }
                    if note_matches_pkg && linked_notes.insert(note_path.clone()) && *verified {
                        verified_notes += 1;
                    }
                }

                let total = pkg.source_files.len();
                let doc_count = documented_files.len();
                for f in &pkg.source_files {
                    unique_all_files.insert(f.clone());
                }
                for f in &documented_files {
                    unique_documented_files.insert(f.clone());
                }
                let undocumented: Vec<String> = pkg
                    .source_files
                    .iter()
                    .filter(|f| !documented_files.contains(*f))
                    .cloned()
                    .collect();
                let pct = if total == 0 {
                    if linked_notes.is_empty() {
                        0.0
                    } else {
                        100.0
                    }
                } else {
                    ((doc_count as f32 / total as f32) * 1000.0).round() / 10.0
                };
                items.push(PackageCoverageItem {
                    package_name: pkg.name,
                    package_path: if pkg.rel_dir.is_empty() {
                        ".".into()
                    } else {
                        pkg.rel_dir
                    },
                    ecosystem: pkg.ecosystem,
                    total_files: total,
                    documented_files: doc_count,
                    coverage_pct: pct,
                    linked_notes: linked_notes.into_iter().collect(),
                    verified_notes,
                    undocumented_files: undocumented,
                });
            }

            let total_all = unique_all_files.len();
            let documented_all = unique_documented_files.len();
            let overall_pct = if total_all == 0 {
                0.0
            } else {
                ((documented_all as f32 / total_all as f32) * 1000.0).round() / 10.0
            };

            PackageCoverageReport {
                repo_root: repo_str,
                packages: items,
                overall_coverage_pct: overall_pct,
            }
        })
        .await
        .map_err(|e| Error::Internal(format!("package coverage task: {e}")))
    }

    /// OT-31.19 — Classify repository files, clearly separating unsupported
    /// parsers from supported files that legitimately define zero symbols.
    pub async fn classify_file_symbols(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        req: &ClassifyFilesReq,
    ) -> Result<Vec<FileSymbolClassification>> {
        self.get_scoped(ws, id).await?;
        let root = Path::new(&req.repo_root).to_path_buf();
        if !root.is_dir() {
            return Err(Error::NotFound(format!(
                "repository root not found: {}",
                req.repo_root
            )));
        }
        let paths = req.paths.clone();
        tokio::task::spawn_blocking(move || {
            paths
                .iter()
                .map(|p| classify_source_file(&root, p))
                .collect()
        })
        .await
        .map_err(|e| Error::Internal(format!("classify files task: {e}")))
    }

    /// OT-31.20 — Explain why a referenced file was excluded from scanning.
    pub async fn explain_scan_exclusion(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        rel_path: &str,
    ) -> Result<ScanExclusionExplanation> {
        let v = self.get_scoped(ws, id).await?;
        let root = Path::new(&v.root_path).to_path_buf();
        let target = rel_path.to_string();
        tokio::task::spawn_blocking(move || explain_scan_exclusion_on_disk(&root, &target))
            .await
            .map_err(|e| Error::Internal(format!("scan exclusion task: {e}")))
    }

    /// OT-31.23 — Mark an archived decision note as superseded by a newer note,
    /// preserving both notes' original body content and updating cross-links.
    pub async fn mark_decision_superseded(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        req: &SupersedeDecisionReq,
    ) -> Result<SupersedeDecisionResp> {
        let arch_norm = Self::check_rel(&req.archived_path)?;
        let rep_norm = Self::check_rel(&req.replacement_path)?;
        if arch_norm.eq_ignore_ascii_case(&rep_norm) {
            return Err(Error::Invalid(
                "replacement_path must differ from archived_path (a decision cannot supersede itself)".into(),
            ));
        }
        let archived = self.note(ws, id, &arch_norm).await?;
        let replacement = self.note(ws, id, &rep_norm).await?;
        if archived
            .meta
            .path
            .eq_ignore_ascii_case(&replacement.meta.path)
        {
            return Err(Error::Invalid(
                "replacement_path must differ from archived_path (a decision cannot supersede itself)".into(),
            ));
        }
        let rep_stem = strip_md_ext(&replacement.meta.path).to_string();
        let arch_stem = strip_md_ext(&archived.meta.path).to_string();
        let rep_uri = format!("otto://vault/{id}/{}", replacement.meta.path);
        let now_iso = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
        let reason = req.reason.clone();

        // Update archived note frontmatter + prepend banner without losing original body.
        let mut archived_updated = upsert_frontmatter_fields(&archived.raw, |map| {
            map.insert(
                serde_yaml::Value::String("status".into()),
                serde_yaml::Value::String("deprecated".into()),
            );
            map.insert(
                serde_yaml::Value::String("superseded_by".into()),
                serde_yaml::Value::String(format!("[[{rep_stem}]]")),
            );
            map.insert(
                serde_yaml::Value::String("superseded_by_uri".into()),
                serde_yaml::Value::String(rep_uri.clone()),
            );
            map.insert(
                serde_yaml::Value::String("superseded_at".into()),
                serde_yaml::Value::String(now_iso.clone()),
            );
            if let Some(ref r) = reason {
                if !r.trim().is_empty() {
                    map.insert(
                        serde_yaml::Value::String("superseded_reason".into()),
                        serde_yaml::Value::String(r.trim().to_string()),
                    );
                }
            }
        });
        let banner = format!("> [!warning] Superseded by [[{rep_stem}]]");
        if !archived_updated.contains(&banner) {
            let (_, body) = split_frontmatter(&archived_updated);
            let prefix = &archived_updated[..archived_updated.len() - body.len()];
            archived_updated = format!("{prefix}{banner}\n\n{body}");
        }

        // Update replacement note's `supersedes` list so unified search ranks it first.
        let replacement_updated = upsert_frontmatter_fields(&replacement.raw, |map| {
            let key = serde_yaml::Value::String("supersedes".into());
            let mut list = match map.get(&key) {
                Some(serde_yaml::Value::Sequence(seq)) => seq.clone(),
                Some(serde_yaml::Value::String(s)) => vec![serde_yaml::Value::String(s.clone())],
                _ => Vec::new(),
            };
            let entry = format!("[[{arch_stem}]]");
            let already = list.iter().any(|v| {
                v.as_str()
                    .is_some_and(|s| s == entry || s == archived.meta.path)
            });
            if !already {
                list.push(serde_yaml::Value::String(entry));
            }
            map.insert(key, serde_yaml::Value::Sequence(list));
        });

        let guard_hash = req.if_hash.as_deref().or(Some(archived.meta.hash.as_str()));
        let saved_arch = self
            .write_note_opts(
                ws,
                id,
                &archived.meta.path,
                &archived_updated,
                guard_hash,
                false,
            )
            .await?;
        let saved_rep = match self
            .write_note_opts(
                ws,
                id,
                &replacement.meta.path,
                &replacement_updated,
                Some(replacement.meta.hash.as_str()),
                false,
            )
            .await
        {
            Ok(meta) => meta,
            Err(err) => {
                // Explicitly roll back the first write so we never leave a
                // half-superseded decision on disk if updating the replacement fails.
                let _ = self
                    .write_note_opts(
                        ws,
                        id,
                        &archived.meta.path,
                        &archived.raw,
                        Some(saved_arch.hash.as_str()),
                        false,
                    )
                    .await;
                return Err(err);
            }
        };

        Ok(SupersedeDecisionResp {
            archived_path: archived.meta.path,
            replacement_path: replacement.meta.path,
            archived_hash: saved_arch.hash,
            replacement_hash: saved_rep.hash,
            replacement_exists: true,
        })
    }

    /// OT-31.24 — Link an operational incident note back to a specific runbook
    /// step heading, verifying that the step exists or surfacing an explicit
    /// missing target.
    pub async fn link_incident_to_runbook_step(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        req: &LinkIncidentStepReq,
    ) -> Result<RunbookStepIncident> {
        let incident = self.note(ws, id, &req.incident_path).await?;
        let runbook = self.note(ws, id, &req.runbook_path).await?;
        let step_clean = req.step_heading.trim();
        if step_clean.is_empty() {
            return Err(Error::Invalid("step_heading must not be empty".into()));
        }
        let step_exists = runbook
            .meta
            .headings
            .iter()
            .any(|h| h.text.trim().eq_ignore_ascii_case(step_clean));
        let runbook_stem = strip_md_ext(&runbook.meta.path).to_string();
        let incident_stem = strip_md_ext(&incident.meta.path).to_string();
        let step_link = format!("[[{runbook_stem}#{step_clean}]]");
        let inc_id = req
            .incident_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| incident.meta.title.clone());
        let summary = req
            .summary
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("Incident {inc_id} linked to `{step_clean}`"));

        // Update incident frontmatter + append navigable body link preserving
        // existing content. Check the BODY separately from frontmatter so the
        // new `runbook_step:` header does not suppress the outgoing body link
        // (OT-31.24).
        let mut incident_updated = upsert_frontmatter_fields(&incident.raw, |map| {
            map.insert(
                serde_yaml::Value::String("runbook_step".into()),
                serde_yaml::Value::String(step_link.clone()),
            );
            map.insert(
                serde_yaml::Value::String("incident_id".into()),
                serde_yaml::Value::String(inc_id.clone()),
            );
        });
        let ref_line = format!("- Runbook step: {step_link}");
        let (_, body_only) = split_frontmatter(&incident_updated);
        if !body_only.contains(&step_link) {
            if !incident_updated.ends_with('\n') {
                incident_updated.push('\n');
            }
            incident_updated.push_str(&format!("\n{ref_line}\n"));
        }
        self.write_note_opts(
            ws,
            id,
            &incident.meta.path,
            &incident_updated,
            Some(incident.meta.hash.as_str()),
            false,
        )
        .await?;

        // Record incident back-reference in runbook frontmatter (`incidents[]`).
        let runbook_updated = upsert_frontmatter_fields(&runbook.raw, |map| {
            let key = serde_yaml::Value::String("incidents".into());
            let mut list = match map.get(&key) {
                Some(serde_yaml::Value::Sequence(seq)) => seq.clone(),
                _ => Vec::new(),
            };
            let mut entry = serde_yaml::Mapping::new();
            entry.insert(
                serde_yaml::Value::String("id".into()),
                serde_yaml::Value::String(inc_id.clone()),
            );
            entry.insert(
                serde_yaml::Value::String("path".into()),
                serde_yaml::Value::String(incident.meta.path.clone()),
            );
            entry.insert(
                serde_yaml::Value::String("link".into()),
                serde_yaml::Value::String(format!("[[{incident_stem}]]")),
            );
            entry.insert(
                serde_yaml::Value::String("step".into()),
                serde_yaml::Value::String(step_clean.to_string()),
            );
            entry.insert(
                serde_yaml::Value::String("summary".into()),
                serde_yaml::Value::String(summary.clone()),
            );
            let exists = list.iter().any(|item| {
                item.get("path").and_then(|v| v.as_str()) == Some(incident.meta.path.as_str())
                    && item
                        .get("step")
                        .and_then(|v| v.as_str())
                        .is_some_and(|s| s.eq_ignore_ascii_case(step_clean))
            });
            if !exists {
                list.push(serde_yaml::Value::Mapping(entry));
            }
            map.insert(key, serde_yaml::Value::Sequence(list));
        });
        self.write_note_opts(
            ws,
            id,
            &runbook.meta.path,
            &runbook_updated,
            Some(runbook.meta.hash.as_str()),
            false,
        )
        .await?;

        Ok(RunbookStepIncident {
            incident_path: incident.meta.path,
            incident_id: inc_id,
            runbook_path: runbook.meta.path.clone(),
            step_heading: step_clean.to_string(),
            summary,
            step_exists,
            missing_target: if step_exists {
                None
            } else {
                Some(format!("{}#{step_clean}", runbook.meta.path))
            },
        })
    }

    /// OT-31.24 — List operational incidents linked to a runbook's steps,
    /// validating whether each referenced step heading still resolves.
    pub async fn list_runbook_incidents(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        runbook_path: &str,
    ) -> Result<Vec<RunbookStepIncident>> {
        let runbook = self.note(ws, id, runbook_path).await?;
        let mut out = Vec::new();
        if let Some(items) = runbook
            .meta
            .frontmatter
            .get("incidents")
            .and_then(|v| v.as_array())
        {
            for item in items {
                let inc_path = item
                    .get("path")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let inc_id = item
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or(&inc_path)
                    .to_string();
                let step = item
                    .get("step")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let summary = item
                    .get("summary")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let step_exists = runbook
                    .meta
                    .headings
                    .iter()
                    .any(|h| h.text.trim().eq_ignore_ascii_case(step.trim()));
                out.push(RunbookStepIncident {
                    incident_path: inc_path,
                    incident_id: inc_id,
                    runbook_path: runbook.meta.path.clone(),
                    step_heading: step.clone(),
                    summary,
                    step_exists,
                    missing_target: if step_exists {
                        None
                    } else {
                        Some(format!("{}#{step}", runbook.meta.path))
                    },
                });
            }
        }
        Ok(out)
    }

    /// OT-31.25 — Build a printable offline HTML + Markdown bundle of selected
    /// linked procedures, rewriting internal links to local anchors and
    /// surfacing any missing targets or broken relative assets explicitly.
    pub async fn build_offline_procedure_bundle(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        req: &OfflineBundleReq,
    ) -> Result<OfflineProcedureBundle> {
        let v = self.get_scoped(ws, id).await?;
        self.ensure_fresh(id);
        if req.paths.is_empty() {
            return Err(Error::Invalid(
                "select at least one procedure note to bundle".into(),
            ));
        }
        let mut roots = Vec::with_capacity(req.paths.len());
        for p in &req.paths {
            roots.push(Self::check_rel(p)?);
        }
        let depth = req.include_linked_depth.min(3);
        let bundle_title = req
            .title
            .clone()
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| "Offline Procedure Bundle".into());
        let notes = self.store().all_note_frontmatters(id).await?;
        let files = self.store().file_sigs(id).await?;
        let root_path = v.root_path.clone();

        tokio::task::spawn_blocking(move || {
            let now = Utc::now();
            let generated_at = now.to_rfc3339_opts(SecondsFormat::Secs, true);
            let mut all_paths: Vec<String> = notes.iter().map(|(p, _, _, _)| p.clone()).collect();
            let titles: std::collections::HashMap<String, String> = notes
                .iter()
                .map(|(p, t, _, _)| (p.clone(), t.clone()))
                .collect();
            all_paths.extend(files.into_iter().map(|(p, _, _)| p));
            let ix = ResolveIndex::new(all_paths.clone());

            let mut visited: HashSet<String> = HashSet::new();
            let mut ordered: Vec<(String, String)> = Vec::new();
            let mut queue: VecDeque<(String, usize)> = VecDeque::new();
            let mut missing_targets: BTreeSet<String> = BTreeSet::new();

            for r in roots {
                if visited.insert(r.clone()) {
                    queue.push_back((r, 0));
                }
            }

            while let Some((cur, d)) = queue.pop_front() {
                let abs = Path::new(&root_path).join(&cur);
                let Ok(raw) = std::fs::read_to_string(&abs) else {
                    missing_targets.insert(cur);
                    continue;
                };
                let parsed = parse_note(&raw);
                let all_set: HashSet<&str> = all_paths.iter().map(String::as_str).collect();
                for link in &parsed.links {
                    if link.kind == "wiki" || link.kind == "md" {
                        let resolved_dst = if link.kind == "md" {
                            let clean = link.raw_target.split('#').next().unwrap_or("").trim();
                            let decoded = percent_decode(clean);
                            let cur_dir = cur.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
                            let cand = if let Some(stripped) = decoded.strip_prefix('/') {
                                Some(stripped.to_string())
                            } else {
                                join_normalize(cur_dir, &decoded)
                            };
                            cand.and_then(|p| {
                                if all_set.contains(p.as_str()) {
                                    Some(p)
                                } else {
                                    let with_md = format!("{p}.md");
                                    if all_set.contains(with_md.as_str()) {
                                        Some(with_md)
                                    } else {
                                        None
                                    }
                                }
                            })
                        } else {
                            ix.resolve(&cur, &link.raw_target)
                        };
                        if let Some(dst) = resolved_dst {
                            if is_markdown_path(&dst) && d < depth && visited.insert(dst.clone()) {
                                queue.push_back((dst, d + 1));
                            }
                        } else if !is_external_href(&link.raw_target) {
                            missing_targets.insert(link.raw_target.clone());
                        }
                    }
                }
                ordered.push((cur, raw));
            }

            let included_paths: Vec<String> = ordered.iter().map(|(p, _)| p.clone()).collect();
            let asset_validation = validate_relative_assets_on_disk(
                Path::new(&root_path),
                &included_paths,
                &all_paths,
            );

            let mut documents = Vec::with_capacity(ordered.len());
            let mut path_to_anchor: HashMap<String, String> = HashMap::new();
            for (idx, (path, raw)) in ordered.iter().enumerate() {
                let parsed = parse_note(raw);
                let title = titles
                    .get(path)
                    .cloned()
                    .or(parsed.title)
                    .unwrap_or_else(|| path.clone());
                let anchor_id = format!("doc-{}-{}", idx + 1, slugify_anchor(strip_md_ext(path)));
                path_to_anchor.insert(path.clone(), anchor_id.clone());
                documents.push(OfflineBundleDoc {
                    path: path.clone(),
                    title,
                    anchor_id,
                    verification: classify_verification(&parsed.frontmatter, now),
                });
            }

            // Build offline Markdown bundle, rewriting both wikilinks and
            // Markdown links to local bundle anchors (OT-31.25).
            let mut markdown = format!(
                "# {bundle_title}\n\nGenerated: {generated_at}\n\n## Table of Contents\n\n"
            );
            for doc in &documents {
                markdown.push_str(&format!("- [{}](#{}) (`{}`)\n", doc.title, doc.anchor_id, doc.path));
            }
            if !missing_targets.is_empty() {
                markdown.push_str("\n## Missing Targets\n\n");
                for m in &missing_targets {
                    markdown.push_str(&format!("- Missing target: `{m}`\n"));
                }
            }
            for ((path, raw), doc) in ordered.iter().zip(documents.iter()) {
                let (_, body) = split_frontmatter(raw);
                let rewritten_md = rewrite_markdown_bundle_links(body, path, &ix, &path_to_anchor);
                markdown.push_str(&format!(
                    "\n---\n\n<a id=\"{}\"></a>\n# {}\n\n_Source: `{}`_\n\n{}\n",
                    doc.anchor_id,
                    doc.title,
                    path,
                    rewritten_md.trim()
                ));
            }

            // Build self-contained printable offline HTML bundle (zero external assets).
            let mut toc_html = String::new();
            for doc in &documents {
                toc_html.push_str(&format!(
                    "<li><a href=\"#{}\">{}</a> <span class=\"meta\">({})</span></li>\n",
                    doc.anchor_id,
                    html_escape(&doc.title),
                    html_escape(&doc.path)
                ));
            }
            let mut sections_html = String::new();
            for ((path, raw), doc) in ordered.iter().zip(documents.iter()) {
                let (_, body) = split_frontmatter(raw);
                let body_html = render_markdown_body_to_html(body, path, &ix, &path_to_anchor);
                sections_html.push_str(&format!(
                    "<article class=\"procedure\" id=\"{}\"><header><h2>{}</h2><p class=\"meta\">Path: {} · Verification: {:?}</p></header>{}</article>\n",
                    doc.anchor_id,
                    html_escape(&doc.title),
                    html_escape(path),
                    doc.verification,
                    body_html
                ));
            }
            let missing_html = if missing_targets.is_empty() {
                String::new()
            } else {
                let items: String = missing_targets
                    .iter()
                    .map(|m| format!("<li>{}</li>", html_escape(m)))
                    .collect();
                format!(
                    "<section class=\"missing-banner\"><h2>Missing Targets</h2><ul>{items}</ul></section>"
                )
            };

            let printable_html = format!(
                "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<title>{}</title>\n<style>\nbody{{font-family:-apple-system,BlinkMacSystemFont,sans-serif;max-width:840px;margin:2rem auto;padding:0 1.5rem;line-height:1.55;color:#111;background:#fff}}\n.meta{{color:#555;font-size:0.875rem}}\npre{{background:#f5f5f7;padding:0.75rem 1rem;border-radius:6px;overflow-x:auto}}\n.missing-target{{color:#b42318;font-weight:600}}\n.missing-banner{{border:1px solid #f04438;background:#fef3f2;padding:1rem;border-radius:6px;margin:1rem 0}}\n.procedure{{page-break-before:always;margin-top:2rem;border-top:1px solid #ddd;padding-top:1rem}}\n@media print{{body{{margin:0;max-width:none}} a{{color:inherit;text-decoration:none}}}}\n</style>\n</head>\n<body>\n<header><h1>{}</h1><p class=\"meta\">Offline printable bundle · Generated {}</p></header>\n<nav><h2>Contents</h2><ol>{}</ol></nav>\n{}\n{}\n</body>\n</html>\n",
                html_escape(&bundle_title),
                html_escape(&bundle_title),
                html_escape(&generated_at),
                toc_html,
                missing_html,
                sections_html
            );

            Ok(OfflineProcedureBundle {
                title: bundle_title,
                generated_at,
                documents,
                missing_targets: missing_targets.into_iter().collect(),
                asset_validation,
                markdown,
                printable_html,
            })
        })
        .await
        .map_err(|e| Error::Internal(format!("offline bundle task: {e}")))?
    }
}
