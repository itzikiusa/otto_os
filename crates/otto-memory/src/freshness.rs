//! Code-reference and file-hash freshness verification for workspace memories
//! (OT-07.03).
//!
//! Extracts code dependencies (file paths, API/symbol names, HTTP endpoints,
//! and stored content hashes) from a memory's `provenance_json`, `refs`,
//! `source_ref`, and backticked inline references, then checks them against the
//! workspace tree. Memories whose referenced files were deleted, materially
//! modified, or whose referenced symbols/APIs were renamed are flagged as
//! invalidated so they can be quarantined for review instead of silently
//! injected as truth.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use otto_state::MemoriesRepo;
use serde::{Deserialize, Serialize};

use crate::types::Memory;

/// Captured baseline of one code file referenced by a memory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeRefSnapshot {
    pub path: String,
    pub content_hash: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub symbols: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub endpoints: Vec<String>,
}

/// Specific reason a memory failed code freshness verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InvalidationKind {
    FileDeleted,
    FileHashChanged,
    SymbolMissing,
    EndpointMissing,
}

/// Structured invalidation diagnostic attached to a quarantined memory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvalidationReason {
    pub kind: InvalidationKind,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual_hash: Option<String>,
    pub detail: String,
}

/// Result of checking a single memory against a workspace root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FreshnessVerdict {
    Fresh,
    Invalidated(Vec<InvalidationReason>),
}

impl FreshnessVerdict {
    pub fn is_fresh(&self) -> bool {
        matches!(self, Self::Fresh)
    }

    pub fn reasons(&self) -> &[InvalidationReason] {
        match self {
            Self::Fresh => &[],
            Self::Invalidated(r) => r,
        }
    }
}

/// One memory quarantined during a workspace freshness sweep.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuarantinedMemory {
    pub memory_id: String,
    pub title: String,
    pub reasons: Vec<InvalidationReason>,
}

/// Summary returned by `MemoryService::verify_and_quarantine_workspace`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuarantineReport {
    pub checked: usize,
    pub fresh: usize,
    pub already_quarantined: usize,
    pub quarantined: Vec<QuarantinedMemory>,
}

/// Capture a verified code-reference snapshot (normalized SHA-256 content hash
/// and symbols) for a relative path inside `workspace_root`. Returns `None` if
/// the path escapes `workspace_root` or does not exist.
pub fn capture_code_snapshot(
    workspace_root: &Path,
    rel_path: &str,
    symbols: &[&str],
) -> Option<CodeRefSnapshot> {
    let clean = clean_rel_path(rel_path);
    let target = confine_relative_path(workspace_root, &clean)?;
    let canon_root = std::fs::canonicalize(workspace_root).ok()?;
    let canon_target = std::fs::canonicalize(&target).ok()?;
    if !canon_target.starts_with(&canon_root) || !canon_target.is_file() {
        return None;
    }
    let content = std::fs::read_to_string(&canon_target).ok()?;
    let content_hash = MemoriesRepo::content_hash(&content);
    let cleaned_symbols: Vec<String> = symbols.iter().filter_map(|s| clean_symbol(s)).collect();
    Some(CodeRefSnapshot {
        path: clean,
        content_hash,
        symbols: cleaned_symbols,
        endpoints: Vec::new(),
    })
}

/// Build a `provenance_json` object carrying `code_refs` snapshots.
pub fn provenance_with_code_refs(refs: &[CodeRefSnapshot]) -> serde_json::Value {
    serde_json::json!({ "code_refs": refs })
}

#[derive(Debug, Default)]
struct CodeDependency {
    path: String,
    expected_hash: Option<String>,
    symbols: BTreeSet<String>,
    endpoints: BTreeSet<String>,
}

/// Verify all code references attached to `memory` against `workspace_root`.
/// Pure conceptual/product memories without code references return
/// [`FreshnessVerdict::Fresh`].
pub fn verify_memory_freshness(memory: &Memory, workspace_root: &Path) -> FreshnessVerdict {
    if !workspace_root.is_dir() {
        return FreshnessVerdict::Fresh;
    }
    let deps = extract_code_dependencies(memory);
    if deps.is_empty() {
        return FreshnessVerdict::Fresh;
    }
    let Ok(canon_root) = std::fs::canonicalize(workspace_root) else {
        return FreshnessVerdict::Fresh;
    };

    let mut reasons = Vec::new();
    for dep in deps {
        let Some(target) = confine_relative_path(workspace_root, &dep.path) else {
            continue;
        };
        if !target.is_file() {
            reasons.push(InvalidationReason {
                kind: InvalidationKind::FileDeleted,
                path: dep.path.clone(),
                symbol: None,
                expected_hash: dep.expected_hash.clone(),
                actual_hash: None,
                detail: format!("referenced file `{}` no longer exists", dep.path),
            });
            continue;
        }
        let Ok(canon_target) = std::fs::canonicalize(&target) else {
            reasons.push(InvalidationReason {
                kind: InvalidationKind::FileDeleted,
                path: dep.path.clone(),
                symbol: None,
                expected_hash: dep.expected_hash.clone(),
                actual_hash: None,
                detail: format!("referenced file `{}` could not be resolved", dep.path),
            });
            continue;
        };
        if !canon_target.starts_with(&canon_root) {
            continue;
        }
        let Ok(content) = std::fs::read_to_string(&canon_target) else {
            continue;
        };

        if let Some(expected) = dep.expected_hash.as_deref() {
            let actual = MemoriesRepo::content_hash(&content);
            if actual != expected {
                reasons.push(InvalidationReason {
                    kind: InvalidationKind::FileHashChanged,
                    path: dep.path.clone(),
                    symbol: None,
                    expected_hash: Some(expected.to_string()),
                    actual_hash: Some(actual),
                    detail: format!(
                        "referenced file `{}` changed materially since verification",
                        dep.path
                    ),
                });
            }
        }

        for sym in &dep.symbols {
            if !contains_identifier(&content, sym) {
                reasons.push(InvalidationReason {
                    kind: InvalidationKind::SymbolMissing,
                    path: dep.path.clone(),
                    symbol: Some(sym.clone()),
                    expected_hash: None,
                    actual_hash: None,
                    detail: format!(
                        "referenced symbol `{sym}` is no longer present in `{}`",
                        dep.path
                    ),
                });
            }
        }

        for ep in &dep.endpoints {
            if !content.contains(ep.as_str()) {
                reasons.push(InvalidationReason {
                    kind: InvalidationKind::EndpointMissing,
                    path: dep.path.clone(),
                    symbol: Some(ep.clone()),
                    expected_hash: None,
                    actual_hash: None,
                    detail: format!(
                        "referenced endpoint `{ep}` is no longer present in `{}`",
                        dep.path
                    ),
                });
            }
        }
    }

    if reasons.is_empty() {
        FreshnessVerdict::Fresh
    } else {
        FreshnessVerdict::Invalidated(reasons)
    }
}

fn extract_code_dependencies(m: &Memory) -> Vec<CodeDependency> {
    let mut by_path: BTreeMap<String, CodeDependency> = BTreeMap::new();
    let mut loose_symbols: BTreeSet<String> = BTreeSet::new();

    // 1. Structured `provenance_json.code_refs`
    if let Some(raw) = m.provenance_json.as_deref() {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(raw) {
            if let Some(arr) = v.get("code_refs").and_then(|c| c.as_array()) {
                for item in arr {
                    if let Some(path) = item
                        .get("path")
                        .and_then(|p| p.as_str())
                        .map(clean_rel_path)
                    {
                        if !path.is_empty() {
                            let entry =
                                by_path
                                    .entry(path.clone())
                                    .or_insert_with(|| CodeDependency {
                                        path,
                                        ..Default::default()
                                    });
                            if let Some(h) = item
                                .get("content_hash")
                                .or_else(|| item.get("sha256"))
                                .and_then(|x| x.as_str())
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                            {
                                entry.expected_hash = Some(h.to_string());
                            }
                            if let Some(syms) = item.get("symbols").and_then(|s| s.as_array()) {
                                for sym in syms.iter().filter_map(|x| x.as_str()) {
                                    if let Some(clean) = clean_symbol(sym) {
                                        entry.symbols.insert(clean);
                                    }
                                }
                            }
                            if let Some(eps) = item.get("endpoints").and_then(|e| e.as_array()) {
                                for ep in eps
                                    .iter()
                                    .filter_map(|x| x.as_str())
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                {
                                    entry.endpoints.insert(ep.to_string());
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // 2. Explicit memory refs
    for r in &m.refs {
        let kind = r.kind.trim().to_ascii_lowercase();
        let rf = r.reference.trim();
        if rf.is_empty() {
            continue;
        }
        if matches!(kind.as_str(), "symbol" | "api") {
            if let Some((path, sym)) = split_path_and_symbol(rf) {
                let entry = by_path
                    .entry(path.clone())
                    .or_insert_with(|| CodeDependency {
                        path,
                        ..Default::default()
                    });
                if let Some(s) = sym {
                    entry.symbols.insert(s);
                }
            } else if let Some(clean) = clean_symbol(rf) {
                loose_symbols.insert(clean);
            }
        } else if matches!(kind.as_str(), "file" | "code" | "path") || looks_like_code_ref(rf) {
            if let Some((path, sym)) = split_path_and_symbol(rf) {
                let entry = by_path
                    .entry(path.clone())
                    .or_insert_with(|| CodeDependency {
                        path,
                        ..Default::default()
                    });
                if let Some(s) = sym {
                    entry.symbols.insert(s);
                }
            }
        }
    }

    // 3. `source_ref` if it names a relative code file
    if let Some(sr) = m
        .source_ref
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if looks_like_code_ref(sr) {
            if let Some((path, sym)) = split_path_and_symbol(sr) {
                let entry = by_path
                    .entry(path.clone())
                    .or_insert_with(|| CodeDependency {
                        path,
                        ..Default::default()
                    });
                if let Some(s) = sym {
                    entry.symbols.insert(s);
                }
            }
        }
    }

    // 4. Backticked code paths and API call symbols in title/body
    for span in extract_backtick_spans(&m.title)
        .into_iter()
        .chain(extract_backtick_spans(&m.body))
    {
        if looks_like_code_ref(span) {
            if let Some((path, sym)) = split_path_and_symbol(span) {
                let entry = by_path
                    .entry(path.clone())
                    .or_insert_with(|| CodeDependency {
                        path,
                        ..Default::default()
                    });
                if let Some(s) = sym {
                    entry.symbols.insert(s);
                }
            }
        } else if looks_like_api_symbol(span) {
            if let Some(clean) = clean_symbol(span) {
                loose_symbols.insert(clean);
            }
        }
    }

    // Unambiguously attach loose API symbols when the memory references one file.
    if by_path.len() == 1 && !loose_symbols.is_empty() {
        if let Some(dep) = by_path.values_mut().next() {
            dep.symbols.extend(loose_symbols);
        }
    }

    by_path.into_values().collect()
}

fn confine_relative_path(root: &Path, rel: &str) -> Option<PathBuf> {
    let p = Path::new(rel);
    if p.is_absolute() {
        return None;
    }
    let mut out = root.to_path_buf();
    for comp in p.components() {
        match comp {
            Component::Normal(seg) => out.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(out)
}

fn clean_rel_path(raw: &str) -> String {
    raw.trim()
        .trim_start_matches("./")
        .trim_matches('`')
        .to_string()
}

fn clean_symbol(raw: &str) -> Option<String> {
    let s = raw.trim().trim_matches('`').trim_end_matches("()").trim();
    let leaf = s
        .rsplit_once("::")
        .map(|(_, tail)| tail)
        .or_else(|| s.rsplit_once('.').map(|(_, tail)| tail))
        .unwrap_or(s);
    if leaf.len() >= 3
        && leaf.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && leaf
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
    {
        Some(leaf.to_string())
    } else {
        None
    }
}

fn split_path_and_symbol(raw: &str) -> Option<(String, Option<String>)> {
    let trimmed = raw.trim().trim_matches('`');
    if let Some((p, sym)) = trimmed.split_once("::") {
        if looks_like_file_path(p) {
            return Some((clean_rel_path(p), clean_symbol(sym)));
        }
    }
    if let Some((p, sym)) = trimmed.split_once('#') {
        if looks_like_file_path(p) {
            return Some((clean_rel_path(p), clean_symbol(sym)));
        }
    }
    let path_only = match trimmed.rsplit_once(':') {
        Some((p, line)) if !line.is_empty() && line.bytes().all(|b| b.is_ascii_digit()) => p,
        _ => trimmed,
    };
    if looks_like_file_path(path_only) {
        Some((clean_rel_path(path_only), None))
    } else {
        None
    }
}

fn looks_like_code_ref(s: &str) -> bool {
    let s = s.trim();
    if s.contains("://") || s.contains(' ') {
        return false;
    }
    let head = s
        .split_once("::")
        .map(|(p, _)| p)
        .or_else(|| s.split_once('#').map(|(p, _)| p))
        .unwrap_or(s);
    let head = match head.rsplit_once(':') {
        Some((p, line)) if !line.is_empty() && line.bytes().all(|b| b.is_ascii_digit()) => p,
        _ => head,
    };
    looks_like_file_path(head)
}

fn looks_like_file_path(s: &str) -> bool {
    let s = s.trim();
    if s.is_empty() || s.starts_with('/') || s.contains("..") || s.contains("://") {
        return false;
    }
    const EXTS: &[&str] = &[
        ".rs", ".ts", ".tsx", ".js", ".jsx", ".mjs", ".py", ".go", ".java", ".kt", ".swift",
        ".svelte", ".sql", ".toml", ".yaml", ".yml", ".json", ".proto", ".graphql",
    ];
    s.contains('/') && EXTS.iter().any(|ext| s.ends_with(ext))
}

fn looks_like_api_symbol(span: &str) -> bool {
    let s = span.trim();
    if s.contains(' ') || s.contains('/') {
        return false;
    }
    s.ends_with("()")
        || s.contains("::")
        || s.contains('_')
        || (s.len() >= 4
            && s.chars().any(|c| c.is_ascii_lowercase())
            && s.chars().any(|c| c.is_ascii_uppercase()))
}

fn extract_backtick_spans(text: &str) -> Vec<&str> {
    let mut spans = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find('`') {
        let after = &rest[start + 1..];
        if let Some(end) = after.find('`') {
            let span = after[..end].trim();
            if !span.is_empty() && span.len() <= 180 {
                spans.push(span);
            }
            rest = &after[end + 1..];
        } else {
            break;
        }
    }
    spans
}

fn contains_identifier(content: &str, ident: &str) -> bool {
    if ident.is_empty() {
        return true;
    }
    let bytes = content.as_bytes();
    let needle = ident.as_bytes();
    let mut start = 0;
    while let Some(rel) = content[start..].find(ident) {
        let idx = start + rel;
        let left_ok = idx == 0 || !is_ident_byte(bytes[idx - 1]);
        let right_idx = idx + needle.len();
        let right_ok = right_idx >= bytes.len() || !is_ident_byte(bytes[right_idx]);
        if left_ok && right_ok {
            return true;
        }
        start = idx + 1;
    }
    false
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{MemoryRef, Scope};

    fn sample_mem(title: &str, body: &str) -> Memory {
        Memory {
            id: "m1".into(),
            workspace_id: "ws1".into(),
            collection: "code".into(),
            record_type: "item".into(),
            scope: Scope::Workspace,
            story_id: None,
            kind: "fact".into(),
            title: title.into(),
            body: body.into(),
            entities: vec![],
            tags: vec![],
            source_kind: "code".into(),
            source_ref: None,
            refs: vec![],
            confidence: 0.9,
            salience: 0.9,
            content_hash: "h".into(),
            active: true,
            superseded_by: None,
            version: 1,
            created_by: "alice".into(),
            created_at: "2026-06-10T00:00:00Z".into(),
            updated_at: "2026-06-10T00:00:00Z".into(),
            last_accessed_at: None,
            access_count: 0,
            expires_at: None,
            visibility: "shared".into(),
            state: "accepted".into(),
            provenance_json: None,
            forgotten_at: None,
            undo_token: None,
        }
    }

    #[test]
    fn renaming_referenced_api_invalidates_dependent_memory() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        let file = src.join("billing.ts");
        std::fs::write(
            &file,
            "export function createInvoice(id: string) { return id; }\n",
        )
        .unwrap();

        let snap = capture_code_snapshot(dir.path(), "src/billing.ts", &["createInvoice"]).unwrap();
        let mut mem = sample_mem(
            "Invoice API",
            "Call `createInvoice()` in `src/billing.ts` with a string id.",
        );
        mem.provenance_json = Some(provenance_with_code_refs(&[snap]).to_string());

        assert!(verify_memory_freshness(&mem, dir.path()).is_fresh());

        // Rename the API symbol.
        std::fs::write(
            &file,
            "export function issueInvoice(id: string) { return id; }\n",
        )
        .unwrap();
        let verdict = verify_memory_freshness(&mem, dir.path());
        assert!(!verdict.is_fresh());
        assert!(verdict
            .reasons()
            .iter()
            .any(|r| r.kind == InvalidationKind::SymbolMissing
                && r.symbol.as_deref() == Some("createInvoice")));
        assert!(verdict
            .reasons()
            .iter()
            .any(|r| r.kind == InvalidationKind::FileHashChanged));
    }

    #[test]
    fn deleting_referenced_file_and_missing_endpoint_invalidate_memory() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        let file = src.join("routes.rs");
        std::fs::write(&file, "router.route(\"/api/v1/legacy-pay\", post(pay));\n").unwrap();

        let mut mem = sample_mem("Legacy pay endpoint", "Uses `src/routes.rs`.");
        mem.refs.push(MemoryRef {
            kind: "file".into(),
            reference: "src/routes.rs".into(),
            url: None,
            label: None,
        });
        mem.provenance_json = Some(
            serde_json::json!({
                "code_refs": [{
                    "path": "src/routes.rs",
                    "endpoints": ["/api/v1/legacy-pay"]
                }]
            })
            .to_string(),
        );
        assert!(verify_memory_freshness(&mem, dir.path()).is_fresh());

        // Remove endpoint -> EndpointMissing.
        std::fs::write(&file, "router.route(\"/api/v2/payments\", post(pay));\n").unwrap();
        let v1 = verify_memory_freshness(&mem, dir.path());
        assert!(v1
            .reasons()
            .iter()
            .any(|r| r.kind == InvalidationKind::EndpointMissing));

        // Delete file -> FileDeleted.
        std::fs::remove_file(&file).unwrap();
        let v2 = verify_memory_freshness(&mem, dir.path());
        assert!(v2
            .reasons()
            .iter()
            .any(|r| r.kind == InvalidationKind::FileDeleted));
    }

    #[test]
    fn path_traversal_outside_workspace_is_never_read() {
        let outer = tempfile::tempdir().unwrap();
        let ws = outer.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(outer.path().join("secret.rs"), "pub fn secret() {}").unwrap();

        assert!(capture_code_snapshot(&ws, "../secret.rs", &["secret"]).is_none());
        let mut mem = sample_mem("Traversal", "Check `../secret.rs`");
        mem.refs.push(MemoryRef {
            kind: "file".into(),
            reference: "../secret.rs".into(),
            url: None,
            label: None,
        });
        // Ignored safely rather than probing outside workspace.
        assert!(verify_memory_freshness(&mem, &ws).is_fresh());
    }
}
