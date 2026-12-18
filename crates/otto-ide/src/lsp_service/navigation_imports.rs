//! Cross-module & External SDK import resolution helpers for `goto_definition`
//! across Go, Java/Kotlin (in-project Maven/Gradle modules FIRST), JS/TS, Python,
//! Rust, and Shell — enforcing `ResolvedTarget` containment on all local reads.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::java_workspace::scan_java_workspace;
use crate::types::IdeReferenceLocation;

use super::navigation::{
    find_definitions_in_content, is_confined_nav_path, read_confined_nav_file,
};
use super::navigation_ext::{
    candidate_java_fqns_in_file, parse_go_imports, resolve_go_package_dirs,
    resolve_js_ts_module_files, resolve_python_module_files, search_external_rust_crates,
    search_go_package_dirs,
};

#[allow(clippy::too_many_arguments, clippy::disallowed_methods)]
pub(super) fn resolve_local_language_imports(
    lang: &str,
    content: &str,
    symbol: &str,
    qualifier: Option<&str>,
    origin_abs: &Path,
    primary_root: &Path,
    keep_abs: bool,
    project_roots: &[PathBuf],
    readonly_roots: &[PathBuf],
    env_map: &BTreeMap<String, String>,
    is_root_user: bool,
) -> Vec<IdeReferenceLocation> {
    let mut out = Vec::new();
    match lang {
        "java" | "kotlin" => {
            // In-project Maven/Gradle modules (`project_roots`) resolve from local
            // `.java`/`.kt` source files ahead of `~/.m2` JARs or JDK `src.zip`.
            let ws = scan_java_workspace(project_roots);
            let target_class = qualifier.unwrap_or(symbol);
            let candidate_fqns = candidate_java_fqns_in_file(content, target_class);
            for src_root in ws.all_source_roots(true) {
                for fqn in &candidate_fqns {
                    for ext in ["java", "kt"] {
                        let cand = src_root.join(format!("{}.{ext}", fqn.replace('.', "/")));
                        let Some((canon, text)) = read_confined_nav_file(
                            &cand,
                            project_roots,
                            readonly_roots,
                            is_root_user,
                        ) else {
                            continue;
                        };
                        let p = format_result_path(&canon, primary_root, keep_abs);
                        let defs = find_definitions_in_content(&p, lang, &text, symbol);
                        if !defs.is_empty() {
                            for d in defs {
                                push_unique_loc(&mut out, d);
                            }
                        } else {
                            for d in find_definitions_in_content(&p, lang, &text, target_class) {
                                push_unique_loc(&mut out, d);
                            }
                        }
                    }
                }
            }
        }
        "go" => {
            let imports = parse_go_imports(content);
            let (matched_import, expected_recv_type) = if let Some(q) = qualifier {
                if let Some(imp) = imports.get(q) {
                    (Some(imp.clone()), None)
                } else if let Some((imp, recv_ty)) = resolve_go_field_or_var_import(
                    content,
                    origin_abs,
                    q,
                    &imports,
                    project_roots,
                    readonly_roots,
                    is_root_user,
                ) {
                    (Some(imp), recv_ty)
                } else {
                    (None, None)
                }
            } else {
                (imports.get(symbol).cloned(), None)
            };
            if let Some(ref import_path) = matched_import {
                let mut pkg_dirs = resolve_go_package_dirs(
                    import_path,
                    origin_abs,
                    project_roots,
                    readonly_roots,
                    env_map,
                );
                pkg_dirs.retain(|d| {
                    is_confined_nav_path(d, project_roots, readonly_roots, is_root_user)
                });
                if qualifier.is_some() {
                    let mut found = search_go_package_dirs(&pkg_dirs, symbol);
                    if let Some(ref recv_ty) = expected_recv_type {
                        found.sort_by_key(|loc| {
                            !go_preview_has_receiver_type(&loc.preview, recv_ty)
                        });
                    }
                    for mut loc in found {
                        if !is_confined_nav_path(
                            Path::new(&loc.path),
                            project_roots,
                            readonly_roots,
                            is_root_user,
                        ) {
                            continue;
                        }
                        loc.path = format_result_path(Path::new(&loc.path), primary_root, keep_abs);
                        push_unique_loc(&mut out, loc);
                    }
                } else if let Some(dir) = pkg_dirs.first() {
                    if let Ok(rd) = std::fs::read_dir(dir) {
                        let mut go_files: Vec<PathBuf> = rd
                            .flatten()
                            .map(|e| e.path())
                            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("go"))
                            .collect();
                        go_files.sort();
                        if let Some(first_go) = go_files
                            .first()
                            .and_then(|p| p.canonicalize().ok())
                            .filter(|c| {
                                is_confined_nav_path(c, project_roots, readonly_roots, is_root_user)
                            })
                        {
                            out.push(IdeReferenceLocation {
                                path: format_result_path(&first_go, primary_root, keep_abs),
                                line: 1,
                                column: 1,
                                preview: format!("package {symbol}"),
                            });
                        }
                    }
                }
            }
        }
        "javascript" | "typescript" | "svelte" => {
            for (imported_orig, specifier) in
                find_js_import_sources_for_symbol(content, symbol, qualifier)
            {
                let target_sym = imported_orig.as_deref().unwrap_or(symbol);
                for file in resolve_js_ts_module_files(&specifier, origin_abs, project_roots) {
                    let Some((canon_file, text)) =
                        read_confined_nav_file(&file, project_roots, readonly_roots, is_root_user)
                    else {
                        continue;
                    };
                    let p = format_result_path(&canon_file, primary_root, keep_abs);
                    let defs = find_definitions_in_content(&p, "typescript", &text, target_sym);
                    if !defs.is_empty() {
                        for d in defs {
                            push_unique_loc(&mut out, d);
                        }
                    } else {
                        for re_spec in extract_js_reexports(&text, target_sym) {
                            for sub in
                                resolve_js_ts_module_files(&re_spec, &canon_file, project_roots)
                            {
                                if let Some((canon_sub, sub_text)) = read_confined_nav_file(
                                    &sub,
                                    project_roots,
                                    readonly_roots,
                                    is_root_user,
                                ) {
                                    let sp = format_result_path(&canon_sub, primary_root, keep_abs);
                                    for d in find_definitions_in_content(
                                        &sp,
                                        "typescript",
                                        &sub_text,
                                        target_sym,
                                    ) {
                                        push_unique_loc(&mut out, d);
                                    }
                                }
                            }
                        }
                    }
                    if out.is_empty() {
                        out.push(IdeReferenceLocation {
                            path: p,
                            line: 1,
                            column: 1,
                            preview: text.lines().next().unwrap_or("").trim().to_string(),
                        });
                    }
                }
            }
        }
        "python" => {
            for (orig_sym, mod_spec) in find_python_import_sources(content, symbol, qualifier) {
                let target_sym = orig_sym.as_deref().unwrap_or(symbol);
                for file in resolve_python_module_files(
                    &mod_spec,
                    origin_abs,
                    project_roots,
                    readonly_roots,
                ) {
                    let Some((canon_file, text)) =
                        read_confined_nav_file(&file, project_roots, readonly_roots, is_root_user)
                    else {
                        continue;
                    };
                    let p = format_result_path(&canon_file, primary_root, keep_abs);
                    let defs = find_definitions_in_content(&p, "python", &text, target_sym);
                    if !defs.is_empty() {
                        for d in defs {
                            push_unique_loc(&mut out, d);
                        }
                    } else if orig_sym.is_none() {
                        out.push(IdeReferenceLocation {
                            path: p,
                            line: 1,
                            column: 1,
                            preview: text.lines().next().unwrap_or("").trim().to_string(),
                        });
                    }
                }
            }
        }
        "rust" => {
            if let Some(q) = qualifier {
                if matches!(q, "std" | "core" | "alloc") {
                    out.extend(search_external_rust_crates(
                        Some(q),
                        symbol,
                        readonly_roots,
                        is_root_user,
                    ));
                }
            }
            if out.is_empty() {
                if let Some(crate_name) = find_rust_use_crate(content, symbol, qualifier) {
                    out.extend(search_external_rust_crates(
                        Some(&crate_name),
                        symbol,
                        readonly_roots,
                        is_root_user,
                    ));
                }
            }
        }
        _ => {}
    }
    out
}

pub(super) fn find_js_import_sources_for_symbol(
    content: &str,
    symbol: &str,
    qualifier: Option<&str>,
) -> Vec<(Option<String>, String)> {
    let mut out = Vec::new();
    let lookup = qualifier.unwrap_or(symbol);
    let pat_star = qualifier.map(|_| format!("* as {lookup}"));
    let pat_import = format!("import {lookup}");
    let pat_const = format!("const {lookup}");
    for raw in content.lines() {
        let t = raw.trim();
        if !t.starts_with("import ") && !t.starts_with("export ") && !t.contains("require(") {
            continue;
        }
        let Some(spec) = extract_last_quoted(t) else {
            continue;
        };
        if let Some(ref star) = pat_star {
            if t.contains(star.as_str()) || t.contains(pat_import.as_str()) {
                out.push((Some(symbol.to_string()), spec));
                continue;
            }
        }
        if let Some(brace_s) = t.find('{') {
            if let Some(brace_e) = t[brace_s..].find('}') {
                for item in t[brace_s + 1..brace_s + brace_e].split(',') {
                    let clean = item.trim().trim_start_matches("type ").trim();
                    if let Some((orig, alias)) = clean.split_once(" as ") {
                        if alias.trim() == lookup {
                            out.push((Some(orig.trim().to_string()), spec.clone()));
                        }
                    } else if clean == lookup {
                        out.push((Some(clean.to_string()), spec.clone()));
                    }
                }
            }
        } else if t.contains(pat_import.as_str()) || t.contains(pat_const.as_str()) {
            out.push((Some(symbol.to_string()), spec));
        }
    }
    out
}

pub(super) fn extract_js_reexports(content: &str, symbol: &str) -> Vec<String> {
    let mut specs = Vec::new();
    for raw in content.lines() {
        let t = raw.trim();
        if t.starts_with("export *") || (t.starts_with("export ") && t.contains(symbol)) {
            if let Some(s) = extract_last_quoted(t) {
                specs.push(s);
            }
        }
    }
    specs
}

pub(super) fn extract_last_quoted(line: &str) -> Option<String> {
    for q in ['\'', '"'] {
        if let Some(end) = line.rfind(q) {
            if let Some(start) = line[..end].rfind(q) {
                return Some(line[start + 1..end].to_string());
            }
        }
    }
    None
}

pub(super) fn find_python_import_sources(
    content: &str,
    symbol: &str,
    qualifier: Option<&str>,
) -> Vec<(Option<String>, String)> {
    let mut out = Vec::new();
    let lookup = qualifier.unwrap_or(symbol);
    for raw in content.lines() {
        let t = raw.split('#').next().unwrap_or("").trim();
        if let Some(rest) = t.strip_prefix("from ") {
            if let Some((mod_part, imp_part)) = rest.split_once(" import ") {
                let mod_spec = mod_part.trim().to_string();
                for item in imp_part.trim_matches(['(', ')']).split(',') {
                    let clean = item.trim();
                    if let Some((orig, alias)) = clean.split_once(" as ") {
                        if alias.trim() == lookup {
                            out.push((
                                Some(
                                    if qualifier.is_some() {
                                        symbol
                                    } else {
                                        orig.trim()
                                    }
                                    .to_string(),
                                ),
                                mod_spec.clone(),
                            ));
                        }
                    } else if clean == lookup {
                        out.push((Some(symbol.to_string()), mod_spec.clone()));
                    }
                }
            }
        } else if let Some(rest) = t.strip_prefix("import ") {
            for item in rest.split(',') {
                let clean = item.trim();
                let (mod_spec, alias) = clean
                    .split_once(" as ")
                    .map(|(m, a)| (m.trim(), a.trim()))
                    .unwrap_or((clean, clean.rsplit('.').next().unwrap_or(clean)));
                if alias == lookup {
                    out.push((qualifier.map(|_| symbol.to_string()), mod_spec.to_string()));
                }
            }
        }
    }
    out
}

pub(super) fn find_rust_use_crate(
    content: &str,
    symbol: &str,
    qualifier: Option<&str>,
) -> Option<String> {
    if let Some(q) = qualifier {
        if !matches!(q, "self" | "super" | "crate" | "Self") {
            return Some(q.to_string());
        }
    }
    for raw in content.lines() {
        let t = raw.trim();
        if let Some(rest) = t.strip_prefix("use ") {
            if rest.contains(symbol) {
                let root_seg = rest.split("::").next()?.trim();
                if !matches!(root_seg, "self" | "super" | "crate") {
                    return Some(root_seg.to_string());
                }
            }
        }
    }
    None
}

pub(super) fn collect_shell_sourced_files(
    content: &str,
    origin_abs: &Path,
    project_roots: &[PathBuf],
    is_root_user: bool,
) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for raw in content.lines() {
        let t = raw.trim();
        if let Some(rest) = t.strip_prefix("source ").or_else(|| t.strip_prefix(". ")) {
            if let Some(p) =
                resolve_shell_source_target(rest, origin_abs, project_roots, is_root_user)
            {
                if !out.contains(&p) {
                    out.push(p);
                }
            }
        }
    }
    out
}

pub(super) fn resolve_shell_source_target(
    raw_arg: &str,
    origin_abs: &Path,
    project_roots: &[PathBuf],
    is_root_user: bool,
) -> Option<PathBuf> {
    let token = raw_arg
        .split('#')
        .next()
        .unwrap_or("")
        .split_whitespace()
        .next()?
        .trim_matches(['"', '\'']);
    let base_dir = origin_abs.parent()?;
    let dir_str = base_dir.to_string_lossy();
    let mut cleaned = token.to_string();
    for prefix in [
        "${BASH_SOURCE%/*}",
        "$(dirname \"$0\")",
        "$(dirname $0)",
        "${SCRIPT_DIR}",
        "$SCRIPT_DIR",
        "${DIR}",
        "$DIR",
    ] {
        if cleaned.starts_with(prefix) {
            cleaned = format!("{dir_str}{}", &cleaned[prefix.len()..]);
        }
    }
    let cand = if Path::new(&cleaned).is_absolute() {
        PathBuf::from(&cleaned)
    } else {
        base_dir.join(&cleaned)
    };
    if let Ok(c) = cand.canonicalize() {
        if c.is_file() && is_confined_nav_path(&c, project_roots, &[], is_root_user) {
            return Some(c);
        }
    }
    for r in project_roots {
        if let Ok(c) = r.join(&cleaned).canonicalize() {
            if c.is_file() && is_confined_nav_path(&c, project_roots, &[], is_root_user) {
                return Some(c);
            }
        }
    }
    None
}

pub(super) fn resolve_origin_abs(
    path: &str,
    project_roots: &[PathBuf],
    primary_root: &Path,
) -> PathBuf {
    let clean = crate::target::sdk_paths::strip_file_uri(path);
    let p = Path::new(&clean);
    if p.is_absolute() {
        return p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    }
    for r in project_roots {
        let cand = r.join(&clean);
        if let Ok(c) = cand.canonicalize() {
            return c;
        }
    }
    primary_root.join(&clean)
}

pub(super) fn format_result_path(canon: &Path, primary_root: &Path, keep_abs: bool) -> String {
    if !keep_abs {
        if let Ok(rel) = canon.strip_prefix(primary_root) {
            return rel.to_string_lossy().replace('\\', "/");
        }
    }
    canon.to_string_lossy().into_owned()
}

pub(super) fn push_unique_loc(out: &mut Vec<IdeReferenceLocation>, loc: IdeReferenceLocation) {
    let mut seen: BTreeSet<(&str, u32)> = out.iter().map(|x| (x.path.as_str(), x.line)).collect();
    if seen.insert((loc.path.as_str(), loc.line)) {
        out.push(loc);
    }
}

pub(super) fn go_preview_has_receiver_type(preview: &str, recv_type: &str) -> bool {
    let Some(rest) = preview.trim_start().strip_prefix("func") else {
        return false;
    };
    let rest = rest.trim_start();
    let Some(inside) = rest.strip_prefix('(').and_then(|s| s.split(')').next()) else {
        return false;
    };
    let ty_part = inside
        .split_whitespace()
        .last()
        .unwrap_or("")
        .trim_start_matches('*');
    let ty_base = ty_part.split('[').next().unwrap_or(ty_part);
    ty_base == recv_type
}

type GoQualCacheEntry = (String, (regex::Regex, regex::Regex));

fn go_qualifier_patterns(qualifier: &str) -> Option<(regex::Regex, regex::Regex)> {
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::VecDeque<GoQualCacheEntry>>,
    > = std::sync::OnceLock::new();
    let cache =
        CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::VecDeque::with_capacity(64)));
    {
        let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = guard.iter().position(|(k, _)| k == qualifier) {
            let pair = guard[pos].1.clone();
            if pos + 1 < guard.len() {
                if let Some(entry) = guard.remove(pos) {
                    guard.push_back(entry);
                }
            }
            return Some(pair);
        }
    }
    let esc = regex::escape(qualifier);
    let decl = regex::RegexBuilder::new(&format!(
        r"\b{esc}\s+\*?([A-Za-z_][A-Za-z0-9_]*)\.([A-Za-z_][A-Za-z0-9_]*)\b"
    ))
    .size_limit(1 << 20)
    .dfa_size_limit(1 << 20)
    .build()
    .ok()?;
    let assign = regex::RegexBuilder::new(&format!(
        r"\b{esc}(?:\s*,\s*[A-Za-z_][A-Za-z0-9_]*)?\s*:?=\s*&?([A-Za-z_][A-Za-z0-9_]*)\.([A-Za-z_][A-Za-z0-9_]*)\b"
    ))
    .size_limit(1 << 20)
    .dfa_size_limit(1 << 20)
    .build()
    .ok()?;
    let pair = (decl, assign);
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    if !guard.iter().any(|(k, _)| k == qualifier) {
        if guard.len() >= 64 {
            guard.pop_front();
        }
        guard.push_back((qualifier.to_string(), pair.clone()));
    }
    Some(pair)
}

fn infer_go_var_or_field_pkg_in_source(
    src: &str,
    (decl_re, assign_re): &(regex::Regex, regex::Regex),
    imports: &BTreeMap<String, String>,
) -> Option<(String, Option<String>)> {
    for line in src.lines() {
        let code = line.split("//").next().unwrap_or("");
        if let Some(cap) = decl_re.captures(code) {
            if let Some(imp) = imports.get(&cap[1]) {
                return Some((imp.clone(), Some(cap[2].to_string())));
            }
        }
    }
    for line in src.lines() {
        let code = line.split("//").next().unwrap_or("");
        if let Some(cap) = assign_re.captures(code) {
            if let Some(imp) = imports.get(&cap[1]) {
                let sym = &cap[2];
                let ty = (!sym.starts_with("New")).then(|| sym.to_string());
                return Some((imp.clone(), ty));
            }
        }
    }
    None
}

#[allow(clippy::disallowed_methods)]
fn resolve_go_field_or_var_import(
    content: &str,
    origin_abs: &Path,
    qualifier: &str,
    imports: &BTreeMap<String, String>,
    project_roots: &[PathBuf],
    readonly_roots: &[PathBuf],
    is_root_user: bool,
) -> Option<(String, Option<String>)> {
    let patterns = go_qualifier_patterns(qualifier)?;
    if let Some(hit) = infer_go_var_or_field_pkg_in_source(content, &patterns, imports) {
        return Some(hit);
    }
    let dir = origin_abs.parent()?;
    let rd = std::fs::read_dir(dir).ok()?;
    for entry in rd.flatten() {
        let p = entry.path();
        if p == origin_abs || p.extension().and_then(|e| e.to_str()) != Some("go") {
            continue;
        }
        if p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.ends_with("_test.go"))
        {
            continue;
        }
        let Some((_, sib_text)) =
            read_confined_nav_file(&p, project_roots, readonly_roots, is_root_user)
        else {
            continue;
        };
        let sib_imports = parse_go_imports(&sib_text);
        if let Some(hit) = infer_go_var_or_field_pkg_in_source(&sib_text, &patterns, &sib_imports) {
            return Some(hit);
        }
    }
    None
}

#[cfg(test)]
mod perf_tests {
    use super::*;

    #[test]
    fn perf_guard_go_qualifier_patterns_cached() {
        let warm = go_qualifier_patterns("svc").unwrap();
        assert!(warm.0.is_match("svc *auth.Client"));
        let start = std::time::Instant::now();
        for _ in 0..1_000 {
            assert!(go_qualifier_patterns("svc").is_some());
        }
        assert!(
            start.elapsed() < std::time::Duration::from_millis(100),
            "1,000 cached go_qualifier_patterns calls took {:?}",
            start.elapsed()
        );
    }
}
