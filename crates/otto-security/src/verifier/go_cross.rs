//! Fast, deterministic cross-file and cross-package inter-procedural taint analysis for Go.
//!
//! Follows untrusted HTTP input (`net/http`, Gin, Echo, Fiber, Chi, Gorilla Mux) across:
//! - Same-file helper functions
//! - Same-package cross-file functions (`handler.go -> store.go`)
//! - Cross-package module functions & methods (`internal/handler/user.go -> internal/store/user.go`)
//! - Struct field / receiver delegation (`h.store.FindUser(id)`)
//!
//! Soundness & precision invariants:
//! - Only propagates from proven HTTP request sources (`is_go_source_call`/`is_go_source_member`/
//!   request JSON/form decoders); never treats `os.Getenv` or `os.Args` as attacker input.
//! - Parameterized SQL (constant SQL query text with `$1`/`?` placeholders), scalar types
//!   (`int`, `int64`, `bool`, `uint*`), `strconv.Atoi`/`uuid.Parse`, `html.EscapeString`,
//!   `filepath.Clean` + `strings.HasPrefix` containment guards, and fixed-host URLs are respected
//!   so safe cross-file flows produce zero false positives.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Component, Path, PathBuf};

use globset::GlobSet;
use tree_sitter::Node;

use super::eval::{
    SinkObservation, CWE_MASK_ALL_INJECTION, CWE_MASK_PATH, CWE_MASK_REDIRECT, CWE_MASK_SQLI,
    CWE_MASK_SSRF,
};
use super::flows::type_name;
use super::frameworks::go::{
    go_sanitizer_mask, is_go_binder, is_go_decoder, is_go_scalar_type, is_go_source_call,
    is_go_source_member, is_query_clause, match_go_sink,
};
use super::frameworks::SinkArgScope;
use super::js_project::CrossFileHit;
use super::polyglot::{parse_poly, PolyLang};
use super::polyglot_detectors::{has_fixed_host_url_prefix, is_plain_ident};
use super::VerifyOptions;

const MAX_GO_FILES: usize = 1_500;
const MAX_HOPS: u8 = 6;
const MAX_WORKLIST: usize = 4_096;
const MAX_PARAM_INDEX: usize = 15;
const SRC_BIT: u32 = 1 << 31;
/// Set alongside `SRC_BIT` when source taint flowed back through a resolved project helper's return value.
const CROSS_RET_BIT: u32 = 1 << 30;
const ALL_PARAM_BITS: u32 = (1 << 16) - 1;

const TOOLING_DIRS: &[&str] = &[
    "test", "tests", "testing", "testutil", "testdata", "e2e", "mock", "mocks", "example",
    "examples", "docs", "vendor",
];

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct GoFlowVal {
    bits: u32,
    sanitized: u32,
}

impl GoFlowVal {
    const CLEAN: Self = Self {
        bits: 0,
        sanitized: 0,
    };
    const SOURCE: Self = Self {
        bits: SRC_BIT,
        sanitized: 0,
    };

    fn param(idx: usize) -> Self {
        Self {
            bits: 1u32 << idx.min(MAX_PARAM_INDEX),
            sanitized: 0,
        }
    }

    fn join(self, other: Self) -> Self {
        let bits = self.bits | other.bits;
        let sanitized = match (self.bits != 0, other.bits != 0) {
            (true, true) => self.sanitized & other.sanitized,
            (true, false) => self.sanitized,
            (false, true) => other.sanitized,
            (false, false) => 0,
        };
        Self { bits, sanitized }
    }

    fn with_sanitized(self, mask: u32) -> Self {
        if self.bits == 0 {
            return self;
        }
        Self {
            bits: self.bits,
            sanitized: self.sanitized | mask,
        }
    }

    fn is_tainted_for(self, cwe_mask: u32) -> bool {
        if self.bits == 0 {
            return false;
        }
        if cwe_mask == 0 {
            return (self.sanitized & CWE_MASK_ALL_INJECTION) != CWE_MASK_ALL_INJECTION;
        }
        (self.sanitized & cwe_mask) != cwe_mask
    }
}

#[derive(Clone)]
struct GoParamSink {
    param_bits: u32,
    sanitized_mask: u32,
    sink_mask: u32,
    local_callee: Option<(String, String)>,
    sink: SinkObservation,
}

#[derive(Clone)]
struct GoCallEdge {
    target_pkg: String,
    target_fn: String,
    arg_index: usize,
    from_bits: u32,
    sanitized_mask: u32,
    call_line: u64,
}

#[derive(Default)]
struct GoFnSummary {
    file_rel: String,
    fn_line: u64,
    param_sinks: Vec<GoParamSink>,
    edges: Vec<GoCallEdge>,
    /// Taint of return value 0 in terms of `ALL_PARAM_BITS` and/or `SRC_BIT`.
    return_val: GoFlowVal,
    /// Sinks reached inside this function via cross-file helper return values (`SRC_BIT | CROSS_RET_BIT`).
    direct_cross_sinks: Vec<(SinkObservation, String, u64)>,
    /// Resolved project callees invoked by this function (for fixed-point return propagation).
    called_targets: Vec<(String, String)>,
}

/// Maps `(pkg_dir, struct_name, field_name) -> (target_pkg_dir, target_type_name)`.
type StructFields = HashMap<(String, String, String), (String, String)>;
/// Maps `(pkg_dir, var_name) -> (target_pkg_dir, target_type_name)` for package-level vars.
type PkgVars = HashMap<(String, String), (String, String)>;
/// Maps `(pkg_dir, fn_key) -> (return_taint, file_rel, fn_line)`.
type FnReturnMap = HashMap<(String, String), (GoFlowVal, String, u64)>;

/// Discovers cross-file and multi-function Go vulnerabilities across packages in `root`.
pub(super) fn cross_file_sinks(
    root: &Path,
    files: &[(String, PathBuf)],
    opts: &VerifyOptions<'_>,
    excludes: Option<&GlobSet>,
) -> HashMap<String, Vec<CrossFileHit>> {
    let mut result: HashMap<String, Vec<CrossFileHit>> = HashMap::new();
    if !files.iter().any(|(rel, _)| is_go_program_file(rel)) {
        return result;
    }
    let everything = opts
        .selected_files
        .map(|_| super::collect_target_files(root, None, None, excludes, opts.cancel));
    let scope = everything.as_deref().unwrap_or(files);

    let go_files: Vec<(String, PathBuf)> = scope
        .iter()
        .filter(|(rel, _)| is_go_program_file(rel))
        .take(MAX_GO_FILES)
        .cloned()
        .collect();
    if go_files.is_empty() {
        return result;
    }

    let selected_set: Option<HashSet<&str>> = opts
        .selected_files
        .map(|_| files.iter().map(|(rel, _)| rel.as_str()).collect());

    let module_name = read_go_module_name(root);
    let mut pkg_dirs: HashSet<String> = HashSet::new();
    for (rel, _) in &go_files {
        pkg_dirs.insert(pkg_dir_of(rel));
    }

    // Pass 1: Read files and collect imports, struct field types, package vars, and factory return types.
    let mut parsed_files: Vec<(String, String, HashMap<String, String>, tree_sitter::Tree)> =
        Vec::with_capacity(go_files.len());
    let mut struct_fields: StructFields = HashMap::new();
    let mut fn_return_types: HashMap<(String, String), (String, String)> = HashMap::new();
    let mut pkg_vars: PkgVars = HashMap::new();

    for (rel, abs) in &go_files {
        if super::is_cancelled(opts.cancel) {
            return result;
        }
        let Ok(meta) = std::fs::symlink_metadata(abs) else {
            continue;
        };
        if !meta.is_file() || meta.len() > super::MAX_SOURCE_BYTES {
            continue;
        }
        let Ok(source) = std::fs::read_to_string(abs) else {
            continue;
        };
        let Some(tree) = parse_poly(PolyLang::Go, &source) else {
            continue;
        };
        let pkg = pkg_dir_of(rel);
        let imports = extract_go_imports(&source, module_name.as_deref(), &pkg_dirs);
        collect_struct_fields(
            &pkg,
            &source,
            tree.root_node(),
            &imports,
            &mut struct_fields,
        );
        collect_fn_return_types(
            &pkg,
            &source,
            tree.root_node(),
            &imports,
            &mut fn_return_types,
        );
        collect_pkg_vars(&pkg, &source, tree.root_node(), &imports, &mut pkg_vars);
        parsed_files.push((rel.clone(), source, imports, tree));
    }

    // Pass 1b: Pre-index all function/method keys, unique package methods (for interface dispatch),
    // and same-package boolean path-validator helpers (e.g. `validRunID(id)` checking regex + `..`).
    let mut all_fn_keys: HashSet<(String, String)> = HashSet::new();
    let mut pkg_unique_methods: HashMap<(String, String), Option<String>> = HashMap::new();
    let mut safe_path_validators: HashSet<(String, String)> = HashSet::new();
    for (rel, source, _imports, tree) in &parsed_files {
        let pkg = pkg_dir_of(rel);
        let root_node = tree.root_node();
        let mut cursor = root_node.walk();
        for node in root_node.named_children(&mut cursor) {
            if !matches!(node.kind(), "function_declaration" | "method_declaration") {
                continue;
            }
            let Some((fn_key, _)) = go_fn_key(node, source) else {
                continue;
            };
            if is_go_safe_path_validator_fn(node, source) {
                safe_path_validators.insert((pkg.clone(), fn_key.clone()));
            }
            if let Some((_, mname)) = fn_key.split_once('.') {
                pkg_unique_methods
                    .entry((pkg.clone(), mname.to_owned()))
                    .and_modify(|entry| *entry = None)
                    .or_insert_with(|| Some(fn_key.clone()));
            }
            all_fn_keys.insert((pkg.clone(), fn_key));
        }
    }
    let mut global_unique_methods: HashMap<String, Option<(String, String)>> = HashMap::new();
    for (pkg, fn_key) in &all_fn_keys {
        if let Some((_, mname)) = fn_key.split_once('.') {
            global_unique_methods
                .entry(mname.to_owned())
                .and_modify(|entry| *entry = None)
                .or_insert_with(|| Some((pkg.clone(), fn_key.clone())));
        }
    }

    // Pass 2: Extract function summaries and converge return-value taint summaries (bounded fixed point).
    let mut functions: HashMap<(String, String), GoFnSummary> = HashMap::new();
    let mut fn_returns: FnReturnMap = HashMap::new();
    let mut fn_locs: HashMap<(String, String), (usize, usize)> = HashMap::new();

    for (file_idx, (rel, source, imports, tree)) in parsed_files.iter().enumerate() {
        let pkg = pkg_dir_of(rel);
        let root_node = tree.root_node();
        let mut cursor = root_node.walk();
        for (child_idx, node) in root_node.named_children(&mut cursor).enumerate() {
            if !matches!(node.kind(), "function_declaration" | "method_declaration") {
                continue;
            }
            let Some((fn_key, recv_info)) = go_fn_key(node, source) else {
                continue;
            };
            let summary = summarize_go_fn(
                rel,
                &pkg,
                node,
                recv_info,
                source,
                imports,
                &struct_fields,
                &fn_return_types,
                &pkg_vars,
                &all_fn_keys,
                &pkg_unique_methods,
                &global_unique_methods,
                &safe_path_validators,
                &fn_returns,
            );
            let key = (pkg.clone(), fn_key);
            if summary.return_val.bits != 0 {
                fn_returns.insert(
                    key.clone(),
                    (
                        summary.return_val,
                        summary.file_rel.clone(),
                        summary.fn_line,
                    ),
                );
            }
            fn_locs.insert(key.clone(), (file_idx, child_idx));
            functions.insert(key, summary);
        }
    }

    // Bounded fixed-point rounds for multi-hop cross-file return propagation:
    // only re-summarize callers of functions whose `return_val` changed in the previous round.
    if !fn_returns.is_empty() {
        let mut callers_of: HashMap<(String, String), Vec<(String, String)>> = HashMap::new();
        for (caller_key, fsum) in &functions {
            for (tpkg, tfn) in &fsum.called_targets {
                if let Some(resolved) = resolve_go_target_keys(
                    &all_fn_keys,
                    &pkg_unique_methods,
                    &global_unique_methods,
                    tpkg,
                    tfn,
                ) {
                    callers_of
                        .entry(resolved)
                        .or_default()
                        .push(caller_key.clone());
                }
            }
        }
        let mut changed: HashSet<(String, String)> = fn_returns.keys().cloned().collect();
        for _round in 0..4 {
            let mut to_rerun: HashSet<(String, String)> = HashSet::new();
            for target in &changed {
                if let Some(callers) = callers_of.get(target) {
                    for c in callers {
                        to_rerun.insert(c.clone());
                    }
                }
            }
            if to_rerun.is_empty() {
                break;
            }
            let mut next_changed: HashSet<(String, String)> = HashSet::new();
            for caller_key in to_rerun {
                let Some(&(file_idx, child_idx)) = fn_locs.get(&caller_key) else {
                    continue;
                };
                let (rel, source, imports, tree) = &parsed_files[file_idx];
                let Some(node) = u32::try_from(child_idx)
                    .ok()
                    .and_then(|i| tree.root_node().named_child(i))
                else {
                    continue;
                };
                let Some((_fn_key, recv_info)) = go_fn_key(node, source) else {
                    continue;
                };
                let pkg = pkg_dir_of(rel);
                let summary = summarize_go_fn(
                    rel,
                    &pkg,
                    node,
                    recv_info,
                    source,
                    imports,
                    &struct_fields,
                    &fn_return_types,
                    &pkg_vars,
                    &all_fn_keys,
                    &pkg_unique_methods,
                    &global_unique_methods,
                    &safe_path_validators,
                    &fn_returns,
                );
                let prev_ret = fn_returns
                    .get(&caller_key)
                    .map(|(v, _, _)| *v)
                    .unwrap_or(GoFlowVal::CLEAN);
                if summary.return_val != prev_ret {
                    if summary.return_val.bits != 0 {
                        fn_returns.insert(
                            caller_key.clone(),
                            (
                                summary.return_val,
                                summary.file_rel.clone(),
                                summary.fn_line,
                            ),
                        );
                    } else {
                        fn_returns.remove(&caller_key);
                    }
                    next_changed.insert(caller_key.clone());
                }
                functions.insert(caller_key, summary);
            }
            changed = next_changed;
            if changed.is_empty() {
                break;
            }
        }
    }

    // Emit sinks reached via cross-file helper return values (`SRC_BIT | CROSS_RET_BIT`).
    let mut emitted: HashSet<(String, u64, &'static str)> = HashSet::new();
    for fsum in functions.values() {
        if let Some(ref sel) = selected_set {
            if !sel.contains(fsum.file_rel.as_str()) {
                continue;
            }
        }
        for (sink, helper_file, helper_line) in &fsum.direct_cross_sinks {
            if emitted.insert((fsum.file_rel.clone(), sink.line, sink.cwe)) {
                result.entry(fsum.file_rel.clone()).or_default().push((
                    sink.clone(),
                    Some(helper_file.clone()),
                    Some(*helper_line),
                ));
            }
        }
    }

    // Pass 3: Bounded worklist propagation from all `SRC_BIT` call edges.
    let mut queue: VecDeque<(String, String, usize, u32, String, u64, u8)> = VecDeque::new();
    let mut visited: HashSet<(String, String, usize, u32)> = HashSet::new();

    for ((_caller_pkg, _caller_fn), fsum) in &functions {
        for edge in &fsum.edges {
            if (edge.from_bits & SRC_BIT) == 0 || edge.arg_index > MAX_PARAM_INDEX {
                continue;
            }
            if let Some(target_key) = resolve_go_target(
                &functions,
                &pkg_unique_methods,
                &edge.target_pkg,
                &edge.target_fn,
            ) {
                let key = (
                    target_key.0.clone(),
                    target_key.1.clone(),
                    edge.arg_index,
                    edge.sanitized_mask,
                );
                if visited.insert(key) {
                    queue.push_back((
                        target_key.0,
                        target_key.1,
                        edge.arg_index,
                        edge.sanitized_mask,
                        fsum.file_rel.clone(),
                        edge.call_line,
                        1,
                    ));
                }
            }
        }
    }

    let mut steps = 0usize;
    while let Some((pkg, fn_key, param_idx, san_mask, orig_file, orig_line, hops)) =
        queue.pop_front()
    {
        steps += 1;
        if steps > MAX_WORKLIST {
            break;
        }
        let Some(fsum) = functions.get(&(pkg.clone(), fn_key.clone())) else {
            continue;
        };
        let bit = 1u32 << param_idx;

        for ps in &fsum.param_sinks {
            if (ps.param_bits & bit) == 0 {
                continue;
            }
            if let Some((ref target_pkg, ref target_fn)) = ps.local_callee {
                if resolve_go_target(&functions, &pkg_unique_methods, target_pkg, target_fn)
                    .is_some()
                {
                    continue;
                }
            }
            let combined_san = san_mask | ps.sanitized_mask;
            let blocked = ps.sink_mask != 0 && (combined_san & ps.sink_mask) == ps.sink_mask;
            let all_blocked = (combined_san & CWE_MASK_ALL_INJECTION) == CWE_MASK_ALL_INJECTION;
            if blocked || all_blocked {
                continue;
            }
            if let Some(ref sel) = selected_set {
                if !sel.contains(fsum.file_rel.as_str()) {
                    continue;
                }
            }
            if emitted.insert((fsum.file_rel.clone(), ps.sink.line, ps.sink.cwe)) {
                result.entry(fsum.file_rel.clone()).or_default().push((
                    ps.sink.clone(),
                    Some(orig_file.clone()),
                    Some(orig_line),
                ));
            }
        }

        if hops >= MAX_HOPS {
            continue;
        }
        for edge in &fsum.edges {
            if (edge.from_bits & bit) == 0 || edge.arg_index > MAX_PARAM_INDEX {
                continue;
            }
            let combined_san = san_mask | edge.sanitized_mask;
            if let Some(target_key) = resolve_go_target(
                &functions,
                &pkg_unique_methods,
                &edge.target_pkg,
                &edge.target_fn,
            ) {
                let key = (
                    target_key.0.clone(),
                    target_key.1.clone(),
                    edge.arg_index,
                    combined_san,
                );
                if visited.insert(key) {
                    queue.push_back((
                        target_key.0,
                        target_key.1,
                        edge.arg_index,
                        combined_san,
                        orig_file.clone(),
                        orig_line,
                        hops + 1,
                    ));
                }
            }
        }
    }

    result
}

fn is_go_safe_path_validator_fn(node: Node<'_>, source: &str) -> bool {
    if node.kind() != "function_declaration" {
        return false;
    }
    let result = node
        .child_by_field_name("result")
        .and_then(|n| source.get(n.byte_range()))
        .map(str::trim)
        .unwrap_or("");
    if result != "bool" {
        return false;
    }
    let body = node
        .child_by_field_name("body")
        .and_then(|n| source.get(n.byte_range()))
        .unwrap_or("");
    let checks_local = body.contains("filepath.IsLocal(");
    let checks_parent = body.contains("\"..\"")
        && (body.contains("strings.Contains(") || body.contains("strings.HasPrefix("));
    let checks_allowlist = body.contains(".MatchString(")
        || body.contains("strings.ContainsAny(")
        || (body.contains("\"/\"") && body.contains("strings.Contains("));
    checks_local || (checks_parent && checks_allowlist)
}

fn is_go_program_file(rel: &str) -> bool {
    rel.ends_with(".go")
        && !rel.ends_with("_test.go")
        && !pkg_dir_of(rel)
            .split('/')
            .any(|part| TOOLING_DIRS.contains(&part))
}

fn pkg_dir_of(rel: &str) -> String {
    rel.rsplit_once('/')
        .map_or_else(String::new, |(dir, _)| dir.to_owned())
}

fn read_go_module_name(root: &Path) -> Option<String> {
    let text = std::fs::read_to_string(root.join("go.mod")).ok()?;
    text.lines().find_map(|line| {
        let rest = line.trim().strip_prefix("module ")?;
        let name = rest.split("//").next()?.trim().trim_matches('"');
        (!name.is_empty()).then(|| name.to_owned())
    })
}

/// Maps local package alias -> relative package directory inside `root`.
fn extract_go_imports(
    source: &str,
    module_name: Option<&str>,
    pkg_dirs: &HashSet<String>,
) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Some(module) = module_name else {
        return map;
    };
    let mut inside = false;
    for line in source.lines() {
        let trimmed = line.trim();
        if !inside && trimmed.starts_with("import") {
            inside = trimmed.contains('(') && !trimmed.contains(')');
        } else if !inside {
            if trimmed.starts_with("func ") || trimmed.starts_with("type ") {
                break;
            }
            continue;
        } else if trimmed.starts_with(')') {
            inside = false;
            continue;
        }
        let body = trimmed.strip_prefix("import").unwrap_or(trimmed).trim();
        let mut parts = body.splitn(3, '"');
        let (Some(alias_raw), Some(import_path)) = (parts.next(), parts.next()) else {
            continue;
        };
        let Some(rest) = import_path.strip_prefix(module) else {
            continue;
        };
        let rel_dir = match rest {
            "" => String::new(),
            _ => match rest.strip_prefix('/') {
                Some(r)
                    if Path::new(r)
                        .components()
                        .all(|c| matches!(c, Component::Normal(_))) =>
                {
                    r.to_owned()
                }
                _ => continue,
            },
        };
        if !pkg_dirs.contains(&rel_dir) {
            continue;
        }
        let alias = alias_raw.trim_matches(['(', ' ', '\t']);
        let local = if alias.is_empty() {
            import_path.rsplit('/').next().unwrap_or("")
        } else if is_plain_ident(alias) {
            alias
        } else {
            continue;
        };
        if !local.is_empty() {
            map.insert(local.to_owned(), rel_dir);
        }
    }
    map
}

fn collect_struct_fields(
    pkg: &str,
    source: &str,
    root: Node<'_>,
    imports: &HashMap<String, String>,
    out: &mut StructFields,
) {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.kind() == "type_spec" {
            let sname = node
                .child_by_field_name("name")
                .and_then(|n| source.get(n.byte_range()))
                .unwrap_or("");
            if let Some(ty) = node
                .child_by_field_name("type")
                .filter(|t| t.kind() == "struct_type")
            {
                let mut fc = ty.walk();
                for child in ty.named_children(&mut fc) {
                    if child.kind() == "field_declaration_list" {
                        let mut dc = child.walk();
                        for decl in child.named_children(&mut dc) {
                            if decl.kind() != "field_declaration" {
                                continue;
                            }
                            let ftype = decl
                                .child_by_field_name("type")
                                .and_then(|n| source.get(n.byte_range()))
                                .unwrap_or("");
                            let clean_ty = ftype.trim().trim_start_matches('*');
                            let (target_pkg, target_ty) = match clean_ty.split_once('.') {
                                Some((alias, t)) => match imports.get(alias) {
                                    Some(dir) => (dir.clone(), type_name(t).to_owned()),
                                    None => continue,
                                },
                                None => (pkg.to_owned(), type_name(clean_ty).to_owned()),
                            };
                            let mut nc = decl.walk();
                            for name_n in decl.children_by_field_name("name", &mut nc) {
                                if let Some(fname) = source.get(name_n.byte_range()) {
                                    if !sname.is_empty() && !fname.is_empty() {
                                        out.insert(
                                            (pkg.to_owned(), sname.to_owned(), fname.to_owned()),
                                            (target_pkg.clone(), target_ty.clone()),
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        let mut c = node.walk();
        for ch in node.named_children(&mut c) {
            if !matches!(ch.kind(), "function_declaration" | "method_declaration") {
                stack.push(ch);
            }
        }
    }
}

fn collect_fn_return_types(
    pkg: &str,
    source: &str,
    root: Node<'_>,
    imports: &HashMap<String, String>,
    out: &mut HashMap<(String, String), (String, String)>,
) {
    let mut cursor = root.walk();
    for node in root.named_children(&mut cursor) {
        if !matches!(node.kind(), "function_declaration" | "method_declaration") {
            continue;
        }
        let Some((fn_key, _)) = go_fn_key(node, source) else {
            continue;
        };
        let Some(result_n) = node.child_by_field_name("result") else {
            continue;
        };
        let first_ty = if result_n.kind() == "parameter_list" {
            result_n
                .named_child(0)
                .and_then(|p| p.child_by_field_name("type").or(Some(p)))
        } else {
            Some(result_n)
        };
        let Some(ty_raw) = first_ty.and_then(|n| source.get(n.byte_range())) else {
            continue;
        };
        let clean = ty_raw.trim().trim_start_matches('*');
        if clean.is_empty() || is_go_scalar_type(clean) || clean == "error" {
            continue;
        }
        let resolved = match clean.split_once('.') {
            Some((alias, t)) => imports
                .get(alias)
                .map(|dir| (dir.clone(), type_name(t).to_owned())),
            None => Some((pkg.to_owned(), type_name(clean).to_owned())),
        };
        if let Some(rt) = resolved {
            out.insert((pkg.to_owned(), fn_key), rt);
        }
    }
}

fn go_fn_key(node: Node<'_>, source: &str) -> Option<(String, Option<(String, String)>)> {
    let name = node
        .child_by_field_name("name")
        .and_then(|n| source.get(n.byte_range()))?;
    if !is_plain_ident(name) {
        return None;
    }
    if node.kind() == "method_declaration" {
        let recv_decl = node.child_by_field_name("receiver")?.named_child(0)?;
        let recv_ty = type_name(
            recv_decl
                .child_by_field_name("type")
                .and_then(|n| source.get(n.byte_range()))?,
        )
        .to_owned();
        let recv_var = recv_decl
            .child_by_field_name("name")
            .and_then(|n| source.get(n.byte_range()))
            .unwrap_or("")
            .to_owned();
        return Some((format!("{recv_ty}.{name}"), Some((recv_var, recv_ty))));
    }
    Some((name.to_owned(), None))
}

fn collect_pkg_vars(
    pkg: &str,
    source: &str,
    root: Node<'_>,
    imports: &HashMap<String, String>,
    out: &mut PkgVars,
) {
    let mut cursor = root.walk();
    for node in root.named_children(&mut cursor) {
        if node.kind() != "var_declaration" {
            continue;
        }
        let mut sc = node.walk();
        for spec in node.named_children(&mut sc) {
            if spec.kind() != "var_spec" {
                continue;
            }
            let resolved = spec
                .child_by_field_name("type")
                .and_then(|t| source.get(t.byte_range()))
                .and_then(|ty_raw| {
                    let clean = ty_raw.trim().trim_start_matches('*');
                    if clean.is_empty() || is_go_scalar_type(clean) || clean == "error" {
                        return None;
                    }
                    match clean.split_once('.') {
                        Some((alias, t)) => imports
                            .get(alias)
                            .map(|dir| (dir.clone(), type_name(t).to_owned())),
                        None if is_plain_ident(clean) => {
                            Some((pkg.to_owned(), type_name(clean).to_owned()))
                        }
                        _ => None,
                    }
                });
            let Some(target_ty) = resolved else {
                continue;
            };
            let mut nc = spec.walk();
            for name_n in spec.children_by_field_name("name", &mut nc) {
                if let Some(vname) = source.get(name_n.byte_range()) {
                    if is_plain_ident(vname) {
                        out.insert((pkg.to_owned(), vname.to_owned()), target_ty.clone());
                    }
                }
            }
        }
    }
}

fn resolve_go_target_keys(
    all_fn_keys: &HashSet<(String, String)>,
    pkg_unique_methods: &HashMap<(String, String), Option<String>>,
    global_unique_methods: &HashMap<String, Option<(String, String)>>,
    pkg: &str,
    fn_key: &str,
) -> Option<(String, String)> {
    let exact = (pkg.to_owned(), fn_key.to_owned());
    if all_fn_keys.contains(&exact) {
        return Some(exact);
    }
    let method = fn_key.rsplit('.').next().unwrap_or(fn_key);
    if let Some(Some(unique)) = pkg_unique_methods.get(&(pkg.to_owned(), method.to_owned())) {
        return Some((pkg.to_owned(), unique.clone()));
    }
    if fn_key.contains('.') {
        if let Some(Some(unique)) = global_unique_methods.get(method) {
            return Some(unique.clone());
        }
    }
    None
}

fn resolve_go_target(
    functions: &HashMap<(String, String), GoFnSummary>,
    pkg_unique_methods: &HashMap<(String, String), Option<String>>,
    pkg: &str,
    fn_key: &str,
) -> Option<(String, String)> {
    let exact = (pkg.to_owned(), fn_key.to_owned());
    if functions.contains_key(&exact) {
        return Some(exact);
    }
    // Interface/method dispatch fallback: `InterfaceType.Method` -> sole `*Impl.Method` in package.
    let method = fn_key.rsplit('.').next().unwrap_or(fn_key);
    if let Some(Some(unique)) = pkg_unique_methods.get(&(pkg.to_owned(), method.to_owned())) {
        return Some((pkg.to_owned(), unique.clone()));
    }
    // Cross-package interface implementation: if a method name is unique across all packages, match it.
    if fn_key.contains('.') {
        let mut matches: Vec<&(String, String)> = functions
            .keys()
            .filter(|(_, k)| k.rsplit('.').next() == Some(method))
            .collect();
        if matches.len() == 1 {
            return Some(matches.remove(0).clone());
        }
    }
    None
}

struct GoFnAnalyzer<'a> {
    pkg: &'a str,
    source: &'a str,
    imports: &'a HashMap<String, String>,
    struct_fields: &'a StructFields,
    fn_return_types: &'a HashMap<(String, String), (String, String)>,
    pkg_vars: &'a PkgVars,
    all_fn_keys: &'a HashSet<(String, String)>,
    pkg_unique_methods: &'a HashMap<(String, String), Option<String>>,
    global_unique_methods: &'a HashMap<String, Option<(String, String)>>,
    safe_path_validators: &'a HashSet<(String, String)>,
    fn_returns: &'a FnReturnMap,
    receiver: Option<(String, String)>,
    vars: HashMap<String, GoFlowVal>,
    var_types: HashMap<String, (String, String)>,
    param_raw_types: HashMap<String, String>,
    normalized_vars: HashSet<String>,
    query_builder_vars: HashSet<String>,
    guarded_bits: u32,
    cross_ret_origin: HashMap<String, (String, u64)>,
    last_cross_origin: Option<(String, u64)>,
    summary: GoFnSummary,
    steps: u32,
}

#[allow(clippy::too_many_arguments)]
fn summarize_go_fn(
    file_rel: &str,
    pkg: &str,
    fn_node: Node<'_>,
    receiver: Option<(String, String)>,
    source: &str,
    imports: &HashMap<String, String>,
    struct_fields: &StructFields,
    fn_return_types: &HashMap<(String, String), (String, String)>,
    pkg_vars: &PkgVars,
    all_fn_keys: &HashSet<(String, String)>,
    pkg_unique_methods: &HashMap<(String, String), Option<String>>,
    global_unique_methods: &HashMap<String, Option<(String, String)>>,
    safe_path_validators: &HashSet<(String, String)>,
    fn_returns: &FnReturnMap,
) -> GoFnSummary {
    let mut analyzer = GoFnAnalyzer {
        pkg,
        source,
        imports,
        struct_fields,
        fn_return_types,
        pkg_vars,
        all_fn_keys,
        pkg_unique_methods,
        global_unique_methods,
        safe_path_validators,
        fn_returns,
        receiver,
        vars: HashMap::new(),
        var_types: HashMap::new(),
        param_raw_types: HashMap::new(),
        normalized_vars: HashSet::new(),
        query_builder_vars: HashSet::new(),
        guarded_bits: 0,
        cross_ret_origin: HashMap::new(),
        last_cross_origin: None,
        summary: GoFnSummary {
            file_rel: file_rel.to_owned(),
            fn_line: fn_node.start_position().row as u64 + 1,
            ..GoFnSummary::default()
        },
        steps: 0,
    };
    analyzer.bind_params(fn_node);
    if let Some(body) = fn_node.child_by_field_name("body") {
        analyzer.exec_node(body);
    }
    analyzer.summary
}

impl<'a> GoFnAnalyzer<'a> {
    fn text(&self, node: Node<'_>) -> &'a str {
        self.source.get(node.byte_range()).unwrap_or("")
    }

    fn line_of(&self, node: Node<'_>) -> u64 {
        node.start_position().row as u64 + 1
    }

    fn bind_params(&mut self, fn_node: Node<'_>) {
        let Some(params) = fn_node.child_by_field_name("parameters") else {
            return;
        };
        let mut idx = 0usize;
        let mut c = params.walk();
        for decl in params.named_children(&mut c) {
            if !matches!(
                decl.kind(),
                "parameter_declaration" | "variadic_parameter_declaration"
            ) {
                continue;
            }
            let ty_raw = decl
                .child_by_field_name("type")
                .map(|n| self.text(n))
                .unwrap_or("");
            let is_scalar = is_go_scalar_type(ty_raw);
            let clean_ty = ty_raw.trim().trim_start_matches('*');
            let resolved_ty = match clean_ty.split_once('.') {
                Some((alias, t)) => self
                    .imports
                    .get(alias)
                    .map(|d| (d.clone(), type_name(t).to_owned())),
                None if !clean_ty.is_empty() => {
                    Some((self.pkg.to_owned(), type_name(clean_ty).to_owned()))
                }
                _ => None,
            };
            let mut nc = decl.walk();
            let names: Vec<Node<'_>> = decl.children_by_field_name("name", &mut nc).collect();
            for name_n in names {
                let name = self.text(name_n);
                if idx <= MAX_PARAM_INDEX && is_plain_ident(name) {
                    let trimmed_ty = ty_raw.trim();
                    if !trimmed_ty.is_empty() {
                        self.param_raw_types
                            .insert(name.to_owned(), trimmed_ty.to_owned());
                    }
                    if let Some(ref rt) = resolved_ty {
                        self.var_types.insert(name.to_owned(), rt.clone());
                    }
                    if !is_scalar && !is_go_framework_param_type(ty_raw) {
                        self.vars.insert(name.to_owned(), GoFlowVal::param(idx));
                    }
                }
                idx += 1;
            }
        }
    }

    fn exec_node(&mut self, node: Node<'_>) {
        self.steps += 1;
        if self.steps > 800 {
            return;
        }
        match node.kind() {
            "block" | "statement_list" => {
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    self.exec_node(ch);
                }
            }
            "short_var_declaration" | "assignment_statement" => {
                let Some(left) = node.child_by_field_name("left") else {
                    return;
                };
                let Some(right) = node.child_by_field_name("right") else {
                    return;
                };
                let lhs_nodes: Vec<Node<'_>> = left.named_children(&mut left.walk()).collect();
                let rhs_nodes: Vec<Node<'_>> = right.named_children(&mut right.walk()).collect();
                for (i, &l) in lhs_nodes.iter().enumerate() {
                    let r_node = rhs_nodes.get(i).or_else(|| rhs_nodes.first()).copied();
                    self.last_cross_origin = None;
                    let val = r_node
                        .map(|r| self.eval_expr(r))
                        .unwrap_or(GoFlowVal::CLEAN);
                    let origin = self.last_cross_origin.take();
                    let lname = self.text(l).trim();
                    if is_plain_ident(lname) && lname != "_" {
                        if r_node.is_some_and(|r| is_go_path_clean(self.text(r))) {
                            self.normalized_vars.insert(lname.to_owned());
                        }
                        if i == 0 && r_node.is_some_and(|r| self.is_go_query_builder_expr(r)) {
                            self.query_builder_vars.insert(lname.to_owned());
                        }
                        if i == 0 {
                            if let Some(ty) = r_node.and_then(|r| self.infer_expr_type(r)) {
                                self.var_types.insert(lname.to_owned(), ty);
                            }
                        }
                        if i == 0 || rhs_nodes.len() > i {
                            if let Some(orig) = origin {
                                self.cross_ret_origin.insert(lname.to_owned(), orig);
                            }
                            self.vars.insert(lname.to_owned(), val);
                        }
                    }
                }
            }
            "var_declaration" => {
                let mut c = node.walk();
                for spec in node.named_children(&mut c) {
                    if spec.kind() == "var_spec" {
                        let val = spec
                            .child_by_field_name("value")
                            .map(|v| self.eval_expr(v))
                            .unwrap_or(GoFlowVal::CLEAN);
                        if let Some(name_n) = spec.child_by_field_name("name") {
                            let name = self.text(name_n);
                            if is_plain_ident(name) {
                                self.vars.insert(name.to_owned(), val);
                            }
                        }
                    }
                }
            }
            "expression_statement" => {
                if let Some(expr) = node.named_child(0) {
                    let _ = self.eval_expr(expr);
                }
            }
            "return_statement" => {
                let mut c = node.walk();
                let mut first_ret: Option<GoFlowVal> = None;
                for ch in node.named_children(&mut c) {
                    if ch.kind() == "expression_list" {
                        let mut ec = ch.walk();
                        for (idx, expr) in ch.named_children(&mut ec).enumerate() {
                            let val = self.eval_expr(expr);
                            if idx == 0 && first_ret.is_none() {
                                first_ret = Some(val);
                            }
                        }
                    } else {
                        let val = self.eval_expr(ch);
                        if first_ret.is_none() {
                            first_ret = Some(val);
                        }
                    }
                }
                if let Some(mut rv) = first_ret {
                    rv.bits &= !self.guarded_bits;
                    if rv.bits != 0 {
                        self.summary.return_val = self.summary.return_val.join(rv);
                    }
                }
            }
            "if_statement" => {
                if let Some(init) = node.child_by_field_name("initializer") {
                    self.exec_node(init);
                }
                let cond = node.child_by_field_name("condition");
                let cons = node.child_by_field_name("consequence");
                let alt = node.child_by_field_name("alternative");
                if let Some(c) = cond {
                    let _ = self.eval_expr(c);
                }
                let cons_exits = cons.is_some_and(go_block_exits);
                let alt_exits = alt.is_some_and(go_block_exits);
                if let Some(c) = cond {
                    if (cons_exits || alt_exits) && !is_trivial_go_guard(self.text(c)) {
                        self.guarded_bits |= self.collect_cond_bits(c) & (ALL_PARAM_BITS | SRC_BIT);
                    }
                }
                if let Some(c) = cond {
                    if cons_exits && alt.is_none() {
                        self.apply_guard(c, false);
                        if let Some(b) = cons {
                            self.exec_node(b);
                        }
                        return;
                    }
                }
                if let Some(b) = cons {
                    let saved = self.vars.clone();
                    if let Some(c) = cond {
                        self.apply_guard(c, true);
                    }
                    self.exec_node(b);
                    let after_cons = std::mem::replace(&mut self.vars, saved);
                    if let Some(a) = alt {
                        if let Some(c) = cond {
                            self.apply_guard(c, false);
                        }
                        self.exec_node(a);
                    }
                    for (k, v) in after_cons {
                        self.vars
                            .entry(k)
                            .and_modify(|cur| *cur = cur.join(v))
                            .or_insert(v);
                    }
                }
            }
            "expression_switch_statement" => {
                if let Some(val_n) = node.child_by_field_name("value") {
                    self.guarded_bits |= self.collect_cond_bits(val_n) & (ALL_PARAM_BITS | SRC_BIT);
                }
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    if ch.kind() != "func_literal" {
                        self.exec_node(ch);
                    }
                }
            }
            "for_statement" | "expression_case" | "default_case" => {
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    if ch.kind() != "func_literal" {
                        self.exec_node(ch);
                    }
                }
            }
            _ => {}
        }
    }

    fn apply_guard(&mut self, cond: Node<'_>, holds: bool) {
        let txt = self.text(cond).trim();
        let (negated, expr) = match txt.strip_prefix('!') {
            Some(rest) => (true, rest.trim()),
            None => (false, txt),
        };
        let effective = holds ^ negated;
        if !effective {
            return;
        }
        // `strings.HasPrefix(cleanPath, baseDir)`
        if let Some(rest) = expr.strip_prefix("strings.HasPrefix(") {
            if let Some(arg0) = rest.split(',').next() {
                let var = arg0.trim();
                if is_plain_ident(var) && self.normalized_vars.contains(var) {
                    if let Some(v) = self.vars.get_mut(var) {
                        *v = v.with_sanitized(CWE_MASK_PATH);
                    }
                    for val in self.vars.values_mut() {
                        if val.bits != 0 {
                            *val = val.with_sanitized(CWE_MASK_PATH);
                        }
                    }
                    return;
                }
            }
        }
        // `filepath.IsLocal(p)` or same-package/imported boolean path validator (`validRunID(id)`)
        if let Some((callee, rest)) = expr.split_once('(') {
            if let Some(arg) = rest.strip_suffix(')').map(str::trim) {
                let callee = callee.trim();
                let is_local = callee == "filepath.IsLocal";
                let is_validated = is_local
                    || self
                        .safe_path_validators
                        .contains(&(self.pkg.to_owned(), callee.to_owned()))
                    || callee
                        .split_once('.')
                        .and_then(|(alias, f)| {
                            self.imports.get(alias).map(|d| (d.clone(), f.to_owned()))
                        })
                        .is_some_and(|k| self.safe_path_validators.contains(&k));
                if is_validated && is_plain_ident(arg) {
                    if let Some(v) = self.vars.get_mut(arg) {
                        *v = v.with_sanitized(CWE_MASK_PATH);
                    }
                    return;
                }
            }
        }
        // `allowed[host]` map allowlist or `slices.Contains(allowed, val)`
        if expr.contains("slices.Contains(") {
            if let Some((_, rest)) = expr.split_once(',') {
                if let Some(arg) = rest.split(')').next() {
                    let var = arg.trim();
                    if is_plain_ident(var) {
                        if let Some(v) = self.vars.get_mut(var) {
                            *v = v.with_sanitized(
                                CWE_MASK_REDIRECT | CWE_MASK_SSRF | CWE_MASK_PATH | CWE_MASK_SQLI,
                            );
                        }
                    }
                }
            }
        }
    }

    fn eval_expr(&mut self, node: Node<'_>) -> GoFlowVal {
        self.steps += 1;
        if self.steps > 800 {
            return GoFlowVal::CLEAN;
        }
        match node.kind() {
            "interpreted_string_literal"
            | "raw_string_literal"
            | "int_literal"
            | "float_literal"
            | "true"
            | "false"
            | "nil" => GoFlowVal::CLEAN,
            "identifier" => {
                let ident = self.text(node);
                if let Some(orig) = self.cross_ret_origin.get(ident) {
                    self.last_cross_origin = Some(orig.clone());
                }
                self.vars.get(ident).copied().unwrap_or(GoFlowVal::CLEAN)
            }
            "selector_expression" => {
                let txt = self.text(node);
                if is_go_source_member(txt) {
                    return GoFlowVal::SOURCE;
                }
                node.child_by_field_name("operand")
                    .map(|o| self.eval_expr(o))
                    .unwrap_or(GoFlowVal::CLEAN)
            }
            "index_expression" => {
                let txt = self.text(node);
                if is_go_source_member(txt) {
                    return GoFlowVal::SOURCE;
                }
                node.child_by_field_name("operand")
                    .map(|o| self.eval_expr(o))
                    .unwrap_or(GoFlowVal::CLEAN)
            }
            "parenthesized_expression" | "unary_expression" | "type_assertion_expression" => node
                .named_child(0)
                .map(|ch| self.eval_expr(ch))
                .unwrap_or(GoFlowVal::CLEAN),
            "type_conversion_expression" => {
                let target_ty = node
                    .child_by_field_name("type")
                    .map(|n| self.text(n).trim())
                    .unwrap_or("");
                if is_go_scalar_type(target_ty) {
                    GoFlowVal::CLEAN
                } else {
                    node.child_by_field_name("operand")
                        .map(|o| self.eval_expr(o))
                        .unwrap_or(GoFlowVal::CLEAN)
                }
            }
            "binary_expression" => {
                let left_n = node.child_by_field_name("left");
                let l = left_n
                    .map(|n| self.eval_expr(n))
                    .unwrap_or(GoFlowVal::CLEAN);
                let mut r = node
                    .child_by_field_name("right")
                    .map(|n| self.eval_expr(n))
                    .unwrap_or(GoFlowVal::CLEAN);
                if left_n.is_some_and(|n| is_fixed_host_or_rooted_path_literal(self.text(n))) {
                    r = r.with_sanitized(CWE_MASK_REDIRECT | CWE_MASK_SSRF);
                }
                l.join(r)
            }
            "composite_literal" => {
                // Parameterized Masterminds/squirrel predicate maps (`squirrel.Eq`, `squirrel.Like`,
                // `squirrel.GtOrEq`, etc.) always bind values as SQL placeholders, never raw SQL.
                // `squirrel.And{...}` / `squirrel.Or{...}` still inspect their elements so raw
                // string predicates appended into them remain tainted.
                if let Some(ty_node) = node.child_by_field_name("type") {
                    let ty = self.text(ty_node).trim();
                    if is_squirrel_param_predicate(ty) {
                        return GoFlowVal::CLEAN;
                    }
                }
                let mut acc = GoFlowVal::CLEAN;
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    if ch.kind() == "literal_value" {
                        let mut vc = ch.walk();
                        for elem in ch.named_children(&mut vc) {
                            acc = acc.join(self.eval_expr(elem));
                        }
                    }
                }
                acc
            }
            "keyed_element" | "literal_element" => {
                let mut acc = GoFlowVal::CLEAN;
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    acc = acc.join(self.eval_expr(ch));
                }
                acc
            }
            "expression_list" => {
                let mut acc = GoFlowVal::CLEAN;
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    acc = acc.join(self.eval_expr(ch));
                }
                acc
            }
            "call_expression" => self.eval_call(node),
            "func_literal" => {
                // Walk returned / inline handler closures (`return func(c *gin.Context) { ... }`)
                // inheriting outer `var_types` (like `svc := service.NewOrderService(db)`).
                let saved_vars = self.vars.clone();
                let saved_types = self.var_types.clone();
                let saved_norm = self.normalized_vars.clone();
                let saved_qb = self.query_builder_vars.clone();
                if let Some(body) = node.child_by_field_name("body") {
                    self.exec_node(body);
                }
                self.vars = saved_vars;
                self.var_types = saved_types;
                self.normalized_vars = saved_norm;
                self.query_builder_vars = saved_qb;
                GoFlowVal::CLEAN
            }
            _ => GoFlowVal::CLEAN,
        }
    }

    /// Infers the concrete `(pkg, TypeName)` of a RHS expression such as
    /// `service.NewOrderService(db)`, `&OrderStore{}`, or `s.repo`.
    fn infer_expr_type(&self, node: Node<'_>) -> Option<(String, String)> {
        match node.kind() {
            "unary_expression" | "parenthesized_expression" => {
                node.named_child(0).and_then(|ch| self.infer_expr_type(ch))
            }
            "composite_literal" => {
                let ty_raw = node
                    .child_by_field_name("type")
                    .map(|n| self.text(n).trim().trim_start_matches('*'))?;
                match ty_raw.split_once('.') {
                    Some((alias, t)) => self
                        .imports
                        .get(alias)
                        .map(|d| (d.clone(), type_name(t).to_owned())),
                    None if is_plain_ident(ty_raw) => {
                        Some((self.pkg.to_owned(), ty_raw.to_owned()))
                    }
                    _ => None,
                }
            }
            "call_expression" => {
                let func_n = node.child_by_field_name("function")?;
                let func_txt = self.text(func_n).trim();
                let (target_pkg, target_fn) = self.resolve_go_callee(func_txt)?;
                self.fn_return_types.get(&(target_pkg, target_fn)).cloned()
            }
            "selector_expression" => {
                let operand = node.child_by_field_name("operand")?;
                let field = node.child_by_field_name("field").map(|n| self.text(n))?;
                let owner = self.text(operand).trim();
                let (op_pkg, op_ty) = if let Some((rname, rty)) = &self.receiver {
                    if rname == owner {
                        (self.pkg.to_owned(), rty.clone())
                    } else {
                        self.var_types.get(owner)?.clone()
                    }
                } else {
                    self.var_types.get(owner)?.clone()
                };
                self.struct_fields
                    .get(&(op_pkg, op_ty, field.to_owned()))
                    .cloned()
            }
            "identifier" => {
                let ident = self.text(node).trim();
                self.var_types
                    .get(ident)
                    .or_else(|| self.pkg_vars.get(&(self.pkg.to_owned(), ident.to_owned())))
                    .cloned()
            }
            _ => None,
        }
    }

    fn eval_call(&mut self, node: Node<'_>) -> GoFlowVal {
        let Some(func_n) = node.child_by_field_name("function") else {
            return GoFlowVal::CLEAN;
        };
        let func_txt = self.text(func_n).trim();
        let mname = func_n
            .child_by_field_name("field")
            .map(|f| self.text(f))
            .unwrap_or(func_txt);
        let recv_val = func_n
            .child_by_field_name("operand")
            .map(|o| self.eval_expr(o))
            .unwrap_or(GoFlowVal::CLEAN);

        let mut arg_nodes: Vec<Node<'_>> = Vec::new();
        if let Some(args_n) = node.child_by_field_name("arguments") {
            let mut c = args_n.walk();
            for ch in args_n.named_children(&mut c) {
                arg_nodes.push(ch);
            }
        }
        let arg_vals: Vec<GoFlowVal> = arg_nodes.iter().map(|&n| self.eval_expr(n)).collect();
        let args_txt: Vec<&str> = arg_nodes.iter().map(|&n| self.text(n)).collect();

        // Request body / JSON / form binding (`json.NewDecoder(r.Body).Decode(&req)`, `c.ShouldBindJSON(&req)`)
        if (is_go_binder(func_txt, mname) || is_go_decoder(mname))
            && (recv_val.bits & SRC_BIT != 0
                || func_txt.contains("r.Body")
                || func_txt.contains("req.Body")
                || is_go_binder(func_txt, mname))
        {
            if let Some(target_txt) = args_txt.first() {
                let target = target_txt.trim().trim_start_matches('&').trim();
                if is_plain_ident(target) {
                    self.vars.insert(target.to_owned(), GoFlowVal::SOURCE);
                }
            }
        }

        let local_callee = self.resolve_go_callee(func_txt);
        // 1. Check Go framework sinks reachable via parameter taint!
        if let Some(hit) = match_go_sink(func_txt, mname, &args_txt) {
            let relevant: Vec<GoFlowVal> = match hit.scope {
                SinkArgScope::All => arg_vals.clone(),
                SinkArgScope::Index(i) => arg_vals.get(i).copied().into_iter().collect(),
                SinkArgScope::From(i) => arg_vals.get(i..).unwrap_or(&[]).to_vec(),
                SinkArgScope::FirstN(n) => arg_vals.iter().take(n).copied().collect(),
                SinkArgScope::Last => arg_vals.last().copied().into_iter().collect(),
                SinkArgScope::Receiver => vec![recv_val],
                SinkArgScope::Unconditional => Vec::new(),
            };
            let is_fixed_ssrf = hit.cwe == "CWE-918"
                && match hit.scope {
                    SinkArgScope::Index(i) => args_txt
                        .get(i)
                        .is_some_and(|a| has_fixed_host_url_prefix(a)),
                    _ => args_txt
                        .first()
                        .is_some_and(|a| has_fixed_host_url_prefix(a)),
                };
            // Safe exec.Command with literal non-shell program name and args slice.
            let is_safe_exec = hit.cwe == "CWE-78"
                && (func_txt == "exec.Command" || func_txt == "exec.CommandContext")
                && {
                    let prog_idx = usize::from(func_txt == "exec.CommandContext");
                    args_txt.get(prog_idx).is_some_and(|prog| {
                        let p = prog.trim().trim_matches('"');
                        prog.trim().starts_with('"')
                            && !matches!(p, "sh" | "bash" | "zsh" | "/bin/sh" | "/bin/bash" | "cmd")
                    })
                };
            // A Go struct/non-string parameter (`query domain.RuleAuditQuery`) passed to
            // `dao.Query(ctx, query)` cannot be a raw SQL text template.
            let is_non_string_sql_arg = hit.cwe == "CWE-89"
                && matches!(hit.scope, SinkArgScope::Index(i) if args_txt.get(i).is_some_and(|arg| {
                    let ident = arg.trim();
                    is_plain_ident(ident)
                        && self.param_raw_types.get(ident).is_some_and(|ty| {
                            let clean = ty.trim().trim_start_matches('*');
                            !matches!(clean, "string" | "[]byte" | "any" | "interface{}")
                        })
                }));
            // Generic `io.Writer` / `bytes.Buffer` / `os.File` serializer parameters are not
            // HTTP HTML response writers (`http.ResponseWriter`).
            let is_non_http_writer = hit.cwe == "CWE-79" && {
                let writer_ident = match func_txt {
                    "fmt.Fprintf" | "fmt.Fprint" | "fmt.Fprintln" | "io.WriteString" => {
                        args_txt.first().map(|a| a.trim())
                    }
                    _ if matches!(mname, "Write" | "WriteString") => {
                        func_txt.rsplit_once('.').map(|(o, _)| o.trim())
                    }
                    _ => None,
                };
                writer_ident.is_some_and(|ident| {
                    is_plain_ident(ident)
                        && self
                            .param_raw_types
                            .get(ident)
                            .is_some_and(|ty| is_non_http_writer_type(ty))
                })
            };
            if !is_fixed_ssrf && !is_safe_exec && !is_non_string_sql_arg && !is_non_http_writer {
                for rv in &relevant {
                    if (rv.bits & ALL_PARAM_BITS) != 0 && rv.is_tainted_for(hit.mask) {
                        self.summary.param_sinks.push(GoParamSink {
                            param_bits: rv.bits & ALL_PARAM_BITS,
                            sanitized_mask: rv.sanitized,
                            sink_mask: hit.mask,
                            local_callee: local_callee.clone(),
                            sink: SinkObservation {
                                line: self.line_of(node),
                                cwe: hit.cwe,
                                rule_id: hit.rule_id,
                                message: hit.message,
                            },
                        });
                        break;
                    }
                }
                // Also record sinks reached via cross-file helper return values (`SRC_BIT | CROSS_RET_BIT`).
                let is_local_call = local_callee.as_ref().is_some_and(|(tp, tf)| {
                    resolve_go_target_keys(
                        self.all_fn_keys,
                        self.pkg_unique_methods,
                        self.global_unique_methods,
                        tp,
                        tf,
                    )
                    .is_some()
                });
                if !is_local_call && (self.guarded_bits & SRC_BIT) == 0 {
                    for rv in relevant {
                        if (rv.bits & (SRC_BIT | CROSS_RET_BIT)) == (SRC_BIT | CROSS_RET_BIT)
                            && rv.is_tainted_for(hit.mask)
                        {
                            let (orig_file, orig_line) =
                                self.last_cross_origin.clone().unwrap_or_else(|| {
                                    (self.summary.file_rel.clone(), self.line_of(node))
                                });
                            self.summary.direct_cross_sinks.push((
                                SinkObservation {
                                    line: self.line_of(node),
                                    cwe: hit.cwe,
                                    rule_id: hit.rule_id,
                                    message: hit.message,
                                },
                                orig_file,
                                orig_line,
                            ));
                            break;
                        }
                    }
                }
            }
        }

        // 2. Record outgoing call edges (same-package, cross-package, struct field, receiver method).
        if let Some((ref target_pkg, ref target_fn)) = local_callee {
            self.summary
                .called_targets
                .push((target_pkg.clone(), target_fn.clone()));
            let call_line = self.line_of(node);
            for (i, &av) in arg_vals.iter().enumerate() {
                if av.bits != 0 && i <= MAX_PARAM_INDEX {
                    self.summary.edges.push(GoCallEdge {
                        target_pkg: target_pkg.clone(),
                        target_fn: target_fn.clone(),
                        arg_index: i,
                        from_bits: av.bits,
                        sanitized_mask: av.sanitized,
                        call_line,
                    });
                }
            }
        }

        // 3. Return value of this call.
        // `sqlx.In(sqlTemplate, boundArgs...)` / `sqlx.Named(sqlTemplate, arg)` expand `?`/`:name`
        // placeholders without interpolating bound values into SQL; only `arg_vals[0]` is SQL text.
        // `db.Rebind(query)` / `sqlx.Rebind(bindType, query)` rewrite placeholder syntax only.
        if matches!(func_txt, "sqlx.In" | "sqlx.Named") && !arg_vals.is_empty() {
            return arg_vals[0];
        }
        if func_txt == "sqlx.Rebind" && arg_vals.len() >= 2 {
            return arg_vals[1];
        }
        if mname == "Rebind" && arg_vals.len() == 1 {
            return arg_vals[0];
        }
        let owner = func_txt.rsplit_once('.').map_or("", |(o, _)| o);
        if is_query_clause(owner, mname)
            || (self.query_builder_vars.contains(owner) && is_query_clause("db", mname))
        {
            // Query-builder clauses (`squirrel.Select(...).Where(squirrel.Eq{...})`,
            // `db.Where(&User{...})`, `.Values(...)`, `.Set(...)`) are already checked
            // for raw SQL at Step 1; bound parameter values never taint the SQL template.
            return recv_val;
        }
        if is_go_source_call(func_txt, mname) {
            return GoFlowVal::SOURCE;
        }
        // Scalar conversions/parsers kill injection taint.
        if matches!(
            func_txt,
            "strconv.Atoi"
                | "strconv.ParseInt"
                | "strconv.ParseUint"
                | "strconv.ParseFloat"
                | "strconv.ParseBool"
                | "uuid.Parse"
                | "uuid.FromString"
                | "int"
                | "int64"
                | "uint64"
                | "float64"
                | "bool"
        ) {
            return GoFlowVal::CLEAN;
        }
        if let Some(mask) = go_sanitizer_mask(func_txt, mname) {
            return arg_vals
                .first()
                .copied()
                .unwrap_or(recv_val)
                .with_sanitized(mask);
        }
        // `fmt.Sprintf`: propagate arg taint, sanitizing redirect/SSRF when the format string
        // begins with a fixed URL host (`"https://app.com/reset?h=%s"`) or rooted path (`"/reset?h=%s"`).
        if func_txt == "fmt.Sprintf" {
            let mut acc = arg_vals
                .iter()
                .skip(1)
                .fold(GoFlowVal::CLEAN, |acc, &v| acc.join(v));
            if args_txt
                .first()
                .is_some_and(|fmt_arg| is_fixed_host_or_rooted_path_fmt(fmt_arg))
            {
                acc = acc.with_sanitized(CWE_MASK_REDIRECT | CWE_MASK_SSRF);
            }
            return acc;
        }
        // String formatting & path building preserve taint (`filepath.Join`, `strings.*`, `[]byte(...)`).
        if matches!(
            func_txt,
            "filepath.Join"
                | "filepath.Clean"
                | "path.Join"
                | "path.Clean"
                | "strings.TrimSpace"
                | "strings.Trim"
                | "strings.TrimPrefix"
                | "strings.TrimSuffix"
                | "strings.ToLower"
                | "strings.ToUpper"
                | "strings.Replace"
                | "strings.ReplaceAll"
                | "strings.Join"
                | "string"
                | "[]byte"
                | "append"
        ) {
            return arg_vals
                .iter()
                .fold(GoFlowVal::CLEAN, |acc, &v| acc.join(v));
        }
        // Resolved project-local callee: use its converged return summary instead of blind tainting.
        if let Some((ref target_pkg, ref target_fn)) = local_callee {
            if let Some(resolved) = resolve_go_target_keys(
                self.all_fn_keys,
                self.pkg_unique_methods,
                self.global_unique_methods,
                target_pkg,
                target_fn,
            ) {
                if let Some(&(ret_sum, ref callee_file, callee_line)) =
                    self.fn_returns.get(&resolved)
                {
                    let mut out = GoFlowVal::CLEAN;
                    if (ret_sum.bits & SRC_BIT) != 0 {
                        out = out.join(GoFlowVal {
                            bits: SRC_BIT | CROSS_RET_BIT,
                            sanitized: ret_sum.sanitized,
                        });
                    }
                    for (i, &av) in arg_vals.iter().enumerate() {
                        if i <= MAX_PARAM_INDEX && (ret_sum.bits & (1u32 << i)) != 0 && av.bits != 0
                        {
                            let mut mapped = av.with_sanitized(ret_sum.sanitized);
                            if (mapped.bits & SRC_BIT) != 0 {
                                mapped.bits |= CROSS_RET_BIT;
                            }
                            out = out.join(mapped);
                        }
                    }
                    if (out.bits & CROSS_RET_BIT) != 0 {
                        self.last_cross_origin = Some((callee_file.clone(), callee_line));
                    }
                    return out;
                }
                return GoFlowVal::CLEAN;
            }
        }
        // Unknown external library calls (`config.GetKeyFromMap`, `redis.Get`, `svc.Lookup`) do
        // not blindly taint return values unless the receiver itself is tainted (fluent builder).
        recv_val
    }

    fn collect_cond_bits(&self, node: Node<'_>) -> u32 {
        let mut bits = 0u32;
        let mut stack = vec![node];
        while let Some(cur) = stack.pop() {
            if cur.kind() == "identifier" {
                if let Some(val) = self.vars.get(self.text(cur)) {
                    bits |= val.bits;
                }
            } else {
                let mut c = cur.walk();
                for ch in cur.named_children(&mut c) {
                    stack.push(ch);
                }
            }
        }
        bits
    }

    fn is_go_query_builder_expr(&self, node: Node<'_>) -> bool {
        let txt = self.text(node).trim();
        let Some((call_head, _)) = txt.split_once('(') else {
            return false;
        };
        let Some((owner, method)) = call_head.rsplit_once('.') else {
            return false;
        };
        let owner = owner.trim();
        let method = method.trim();
        is_query_clause(owner, method)
            || (self.query_builder_vars.contains(owner) && is_query_clause("db", method))
            || matches!(
                (owner, method),
                (
                    "squirrel" | "sq",
                    "Select" | "Insert" | "Update" | "Delete" | "StatementBuilder"
                )
            )
    }

    fn resolve_go_callee(&self, func_txt: &str) -> Option<(String, String)> {
        // Case A: Bare function in same package `findUser(db, id)`
        if is_plain_ident(func_txt) {
            return Some((self.pkg.to_owned(), func_txt.to_owned()));
        }
        let segs: Vec<&str> = func_txt.split('.').collect();
        match segs.as_slice() {
            // Case B: `pkg.Func(x)` or `recv.Method(x)`
            [owner, method] if is_plain_ident(owner) && is_plain_ident(method) => {
                if let Some(target_pkg) = self.imports.get(*owner) {
                    return Some((target_pkg.clone(), (*method).to_owned()));
                }
                if let Some((rname, rty)) = &self.receiver {
                    if rname == owner {
                        return Some((self.pkg.to_owned(), format!("{rty}.{method}")));
                    }
                }
                if let Some((tpkg, tty)) = self.var_types.get(*owner) {
                    return Some((tpkg.clone(), format!("{tty}.{method}")));
                }
                if let Some((tpkg, tty)) = self
                    .pkg_vars
                    .get(&(self.pkg.to_owned(), (*owner).to_owned()))
                {
                    return Some((tpkg.clone(), format!("{tty}.{method}")));
                }
                None
            }
            // Case C: `h.store.FindUser(id)` (struct field delegation!)
            [owner, field, method]
                if is_plain_ident(owner) && is_plain_ident(field) && is_plain_ident(method) =>
            {
                let owner_ty = if let Some((rname, rty)) = &self.receiver {
                    if rname == owner {
                        Some((self.pkg.to_owned(), rty.clone()))
                    } else {
                        self.var_types
                            .get(*owner)
                            .or_else(|| {
                                self.pkg_vars
                                    .get(&(self.pkg.to_owned(), (*owner).to_owned()))
                            })
                            .cloned()
                    }
                } else {
                    self.var_types
                        .get(*owner)
                        .or_else(|| {
                            self.pkg_vars
                                .get(&(self.pkg.to_owned(), (*owner).to_owned()))
                        })
                        .cloned()
                };
                if let Some((opkg, oty)) = owner_ty {
                    if let Some((fpkg, fty)) =
                        self.struct_fields.get(&(opkg, oty, (*field).to_owned()))
                    {
                        return Some((fpkg.clone(), format!("{fty}.{method}")));
                    }
                }
                None
            }
            _ => None,
        }
    }
}

fn is_trivial_go_guard(cond_txt: &str) -> bool {
    cond_txt.split("&&").flat_map(|p| p.split("||")).all(|raw| {
        let mut c = raw.trim();
        while let Some(inner) = c.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
            c = inner.trim();
        }
        let stripped = c.trim_start_matches('!').trim();
        stripped.ends_with("== \"\"")
            || stripped.ends_with("!= \"\"")
            || stripped.ends_with("== nil")
            || stripped.ends_with("!= nil")
            || stripped.starts_with("len(")
            || c.strip_prefix('!').is_some_and(|rest| {
                let rest = rest.trim();
                rest.strip_prefix("strings.HasPrefix(")
                    .and_then(|s| s.strip_suffix(')'))
                    .and_then(|inner| inner.rsplit_once(','))
                    .is_some_and(|(_, p)| {
                        matches!(
                            p.trim().to_ascii_lowercase().as_str(),
                            "\"http://\"" | "\"https://\"" | "\"ws://\"" | "\"wss://\""
                        )
                    })
            })
    })
}

fn is_fixed_host_or_rooted_path_literal(raw: &str) -> bool {
    let trimmed = raw.trim();
    let Some(inner) = trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| trimmed.strip_prefix('`').and_then(|s| s.strip_suffix('`')))
    else {
        return false;
    };
    has_fixed_host_url_prefix(inner)
        || (inner.starts_with('/') && inner.len() >= 2 && !inner.starts_with("//"))
}

fn is_fixed_host_or_rooted_path_fmt(raw: &str) -> bool {
    let trimmed = raw.trim();
    let Some(inner) = trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| trimmed.strip_prefix('`').and_then(|s| s.strip_suffix('`')))
    else {
        return false;
    };
    let prefix = inner.split('%').next().unwrap_or("");
    has_fixed_host_url_prefix(prefix)
        || (prefix.starts_with('/') && prefix.len() >= 2 && !prefix.starts_with("//"))
}

fn is_squirrel_param_predicate(ty: &str) -> bool {
    let Some((pkg, kind)) = ty.split_once('.') else {
        return false;
    };
    matches!(pkg, "squirrel" | "sq")
        && matches!(
            kind,
            "Eq" | "NotEq"
                | "Lt"
                | "LtOrEq"
                | "Gt"
                | "GtOrEq"
                | "Like"
                | "NotLike"
                | "ILike"
                | "NotILike"
        )
}

fn is_non_http_writer_type(ty: &str) -> bool {
    let clean = ty.trim().trim_start_matches('*');
    matches!(
        clean,
        "io.Writer"
            | "io.StringWriter"
            | "io.ReadWriter"
            | "io.WriteCloser"
            | "io.ReadWriteCloser"
            | "bytes.Buffer"
            | "strings.Builder"
            | "bufio.Writer"
            | "os.File"
            | "hash.Hash"
            | "gzip.Writer"
            | "zip.Writer"
            | "tar.Writer"
            | "csv.Writer"
            | "json.Encoder"
    )
}

fn is_go_framework_param_type(ty: &str) -> bool {
    let clean = ty.trim().trim_start_matches('*');
    matches!(
        clean,
        "http.ResponseWriter"
            | "http.Request"
            | "gin.Context"
            | "echo.Context"
            | "fiber.Ctx"
            | "context.Context"
            | "sql.DB"
            | "gorm.DB"
            | "sqlx.DB"
    )
}

fn is_go_path_clean(expr: &str) -> bool {
    let e = expr.trim();
    e.starts_with("filepath.Clean(")
        || e.starts_with("filepath.Abs(")
        || e.starts_with("filepath.EvalSymlinks(")
}

fn go_block_exits(node: Node<'_>) -> bool {
    if node.kind() == "return_statement" {
        return true;
    }
    let mut c = node.walk();
    let exits = node.named_children(&mut c).any(|ch| {
        ch.kind() == "return_statement" || (ch.kind() == "statement_list" && go_block_exits(ch))
    });
    exits
}

#[cfg(test)]
mod tests {
    use super::super::verify_sast_findings;
    use crate::ReachState;

    fn run_go_project(files: &[(&str, &str)]) -> Vec<(String, u64, String, Option<ReachState>)> {
        let dir = tempfile::tempdir().unwrap();
        for (rel, src) in files {
            let p = dir.path().join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, src).unwrap();
        }
        let mut findings = Vec::new();
        verify_sast_findings(dir.path(), &mut findings, true);
        let mut out: Vec<_> = findings
            .into_iter()
            .filter(|f| f.engine == "otto-verifier")
            .map(|f| {
                (
                    f.path,
                    f.line.unwrap_or(0),
                    f.cwe_ids.first().cloned().unwrap_or_default(),
                    f.reachability.map(|r| r.state),
                )
            })
            .collect();
        out.sort_by(|a, b| (&a.0, a.1, &a.2).cmp(&(&b.0, b.1, &b.2)));
        out
    }

    #[test]
    fn detects_cross_package_go_handler_service_store_sqli_and_respects_parameterized() {
        let hits = run_go_project(&[
            ("go.mod", "module example.com/app\n\ngo 1.22\n"),
            (
                "internal/handler/user.go",
                r#"package handler

import (
	"net/http"
	"example.com/app/internal/store"
)

type UserHandler struct {
	repo *store.UserStore
}

func (h *UserHandler) GetUser(w http.ResponseWriter, r *http.Request) {
	id := r.URL.Query().Get("id")
	h.repo.FindRaw(id)
	h.repo.FindSafe(id)
}
"#,
            ),
            (
                "internal/store/user.go",
                r#"package store

import "database/sql"

type UserStore struct {
	db *sql.DB
}

func (s *UserStore) FindRaw(id string) {
	s.db.Query("SELECT * FROM users WHERE id = '" + id + "'")
}

func (s *UserStore) FindSafe(id string) {
	s.db.Query("SELECT * FROM users WHERE id = $1", id)
}
"#,
            ),
        ]);
        assert!(
            hits.iter()
                .any(|(p, l, cwe, state)| p == "internal/store/user.go"
                    && *l == 10
                    && cwe == "CWE-89"
                    && *state == Some(ReachState::FlowReported)),
            "expected cross-package Go SQLi on internal/store/user.go:10, got {hits:?}"
        );
        assert!(
            !hits
                .iter()
                .any(|(p, l, _, _)| p == "internal/store/user.go" && *l == 14),
            "parameterized query must stay clean: {hits:?}"
        );
    }

    #[test]
    fn detects_same_package_cross_file_go_path_traversal_and_respects_prefix_guard() {
        let hits = run_go_project(&[
            ("go.mod", "module example.com/app\n\ngo 1.22\n"),
            (
                "handler.go",
                r#"package main

import "net/http"

func Download(w http.ResponseWriter, r *http.Request) {
	name := r.URL.Query().Get("file")
	readUnsafe(name)
	readSafe(name)
}
"#,
            ),
            (
                "files.go",
                r#"package main

import (
	"os"
	"path/filepath"
	"strings"
)

func readUnsafe(name string) {
	os.ReadFile(filepath.Join("/srv/files", name))
}

func readSafe(name string) {
	clean := filepath.Clean(filepath.Join("/srv/files", name))
	if !strings.HasPrefix(clean, "/srv/files/") {
		return
	}
	os.ReadFile(clean)
}
"#,
            ),
        ]);
        assert!(
            hits.iter()
                .any(|(p, l, cwe, _)| p == "files.go" && *l == 10 && cwe == "CWE-22"),
            "expected cross-file Go path traversal on files.go:10, got {hits:?}"
        );
        assert!(
            !hits.iter().any(|(p, l, _, _)| p == "files.go" && *l == 18),
            "guarded path must stay clean: {hits:?}"
        );
    }

    #[test]
    fn cross_file_squirrel_parameterized_eq_is_safe_and_raw_where_is_caught() {
        let hits = run_go_project(&[
            ("go.mod", "module example.com/currency\n\ngo 1.24\n"),
            (
                "controller/currency.go",
                r#"package controller

import (
	"context"
	"net/http"
	"example.com/currency/dao"
)

type Ctrl struct {
	d *dao.CurrencyDao
}

func (c *Ctrl) Handle(w http.ResponseWriter, r *http.Request) {
	country := r.URL.Query().Get("country")
	_, _ = c.d.GetSafe(context.Background(), 1, country)
	_, _ = c.d.GetUnsafe(context.Background(), country)
}
"#,
            ),
            (
                "dao/currency_dao.go",
                r#"package dao

import (
	"context"
	"github.com/Masterminds/squirrel"
)

type CurrencyDao struct {
	conn DB
}

func (d *CurrencyDao) GetSafe(ctx context.Context, brandID int, country string) (string, error) {
	query, args, err := squirrel.Select("currency_code").From("brand_country_currency").
		Where(squirrel.Eq{"brand_id": []int{brandID, -1}, "iso2_country_code": country}).
		OrderBy("brand_id DESC").Limit(1).ToSql()
	if err != nil {
		return "", err
	}
	var out string
	err = d.conn.GetContext(ctx, &out, query, args...)
	return out, err
}

func (d *CurrencyDao) GetUnsafe(ctx context.Context, country string) (string, error) {
	query, args, err := squirrel.Select("currency_code").From("brand_country_currency").
		Where("iso2_country_code = '" + country + "'").ToSql()
	if err != nil {
		return "", err
	}
	var out string
	err = d.conn.GetContext(ctx, &out, query, args...)
	return out, err
}
"#,
            ),
        ]);
        assert!(
            !hits
                .iter()
                .any(|(p, l, _, _)| p == "dao/currency_dao.go" && *l <= 22),
            "parameterized squirrel.Eq cross-file query must stay clean: {hits:?}"
        );
        assert!(
            hits.iter()
                .any(|(p, l, cwe, _)| p == "dao/currency_dao.go" && *l >= 24 && cwe == "CWE-89"),
            "raw string concat in cross-file squirrel.Where must be caught: {hits:?}"
        );
    }

    #[test]
    fn dao_query_struct_and_io_writer_serializer_are_not_fp_while_real_sinks_stay_caught() {
        let hits = run_go_project(&[
            ("go.mod", "module example.com/catalog\n\ngo 1.24\n"),
            (
                "app/handler.go",
                r#"package app

import (
	"bytes"
	"context"
	"net/http"
	"example.com/catalog/store"
)

type Handler struct {
	hist *store.History
}

func (h *Handler) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	before := r.URL.Query().Get("before")
	_, _ = h.hist.ReadSafe(context.Background(), store.AuditQuery{Before: before})
	_, _ = h.hist.ReadUnsafe(context.Background(), store.AuditQuery{Before: before})
	var buf bytes.Buffer
	_ = store.WriteKeyValue(&buf, []byte(before))
	store.RenderHtml(w, []byte(before))
}
"#,
            ),
            (
                "store/history.go",
                r#"package store

import (
	"context"
	"database/sql"
	"io"
	"net/http"
)

type AuditQuery struct {
	Before string
}

type SafeDao interface {
	Query(ctx context.Context, q AuditQuery) ([]string, error)
}

type SqlSafeDao struct {
	db *sql.DB
}

func (d *SqlSafeDao) Query(ctx context.Context, q AuditQuery) ([]string, error) {
	_, err := d.db.QueryContext(ctx, "SELECT id FROM audit WHERE id < ?", q.Before)
	return nil, err
}

type SqlUnsafeDao struct {
	db *sql.DB
}

func (d *SqlUnsafeDao) QueryUnsafe(ctx context.Context, q AuditQuery) ([]string, error) {
	_, err := d.db.QueryContext(ctx, "SELECT id FROM audit WHERE id < '"+q.Before+"'")
	return nil, err
}

type History struct {
	safe   SafeDao
	unsafe *SqlUnsafeDao
}

func (h *History) ReadSafe(ctx context.Context, q AuditQuery) ([]string, error) {
	return h.safe.Query(ctx, q)
}

func (h *History) ReadUnsafe(ctx context.Context, q AuditQuery) ([]string, error) {
	return h.unsafe.QueryUnsafe(ctx, q)
}

func WriteKeyValue(w io.Writer, key []byte) error {
	_, err := w.Write(key)
	return err
}

func RenderHtml(w http.ResponseWriter, body []byte) {
	_, _ = w.Write(body)
}
"#,
            ),
        ]);
        assert!(
            !hits
                .iter()
                .any(|(p, l, _, _)| p == "store/history.go" && (*l == 42 || *l == 50)),
            "DAO delegation with struct query and io.Writer serializer must not FP: {hits:?}"
        );
        assert!(
            hits.iter()
                .any(|(p, l, cwe, _)| p == "store/history.go" && *l == 32 && cwe == "CWE-89"),
            "real SQLi inside callee DAO must stay caught: {hits:?}"
        );
        assert!(
            hits.iter()
                .any(|(p, l, cwe, _)| p == "store/history.go" && *l == 55 && cwe == "CWE-79"),
            "real http.ResponseWriter XSS must stay caught: {hits:?}"
        );
    }

    #[test]
    fn squirrel_and_or_predicate_vars_are_safe_while_raw_string_element_is_caught() {
        let hits = run_go_project(&[
            ("go.mod", "module example.com/jira\n\ngo 1.24\n"),
            (
                "app/handler.go",
                r#"package app

import (
	"context"
	"net/http"
	"example.com/jira/dao"
)

type H struct{ d *dao.JiraDao }

func (h *H) Handle(w http.ResponseWriter, r *http.Request) {
	q := r.URL.Query().Get("search")
	_ = h.d.ListSafe(context.Background(), q)
	_ = h.d.ListUnsafe(context.Background(), q)
}
"#,
            ),
            (
                "dao/jira_dao.go",
                r#"package dao

import (
	"context"
	"github.com/Masterminds/squirrel"
)

type JiraDao struct{ db DB }

func (d *JiraDao) ListSafe(ctx context.Context, search string) error {
	where := squirrel.And{}
	like := "%" + search + "%"
	where = append(where, squirrel.Or{
		squirrel.Like{"customer_name": like},
		squirrel.Like{"epic_key": like},
	})
	where = append(where, squirrel.Eq{"status": search})
	q, args, _ := squirrel.Select("id").From("runs").Where(where).ToSql()
	_, err := d.db.QueryContext(ctx, q, args...)
	return err
}

func (d *JiraDao) ListUnsafe(ctx context.Context, search string) error {
	where := squirrel.And{}
	where = append(where, "customer_name = '"+search+"'")
	q, args, _ := squirrel.Select("id").From("runs").Where(where).ToSql()
	_, err := d.db.QueryContext(ctx, q, args...)
	return err
}
"#,
            ),
        ]);
        assert!(
            !hits
                .iter()
                .any(|(p, l, _, _)| p == "dao/jira_dao.go" && *l <= 21),
            "parameterized squirrel.And/Or/Like/Eq predicate slice must not FP: {hits:?}"
        );
        assert!(
            hits.iter()
                .any(|(p, l, cwe, _)| p == "dao/jira_dao.go" && *l >= 23 && cwe == "CWE-89"),
            "raw string predicate appended to squirrel.And must stay caught: {hits:?}"
        );
    }

    #[test]
    fn sqlx_in_and_scalar_int_slice_are_safe_while_tainted_template_stays_caught() {
        let hits = run_go_project(&[
            ("go.mod", "module example.com/billboard\n\ngo 1.24\n"),
            (
                "app/handler.go",
                r#"package app

import (
	"context"
	"net/http"
	"example.com/billboard/dao"
)

type H struct{ d *dao.BillboardDAO }

func (h *H) Handle(w http.ResponseWriter, r *http.Request) {
	raw := r.URL.Query().Get("filter")
	ids := []int{1, 2}
	_, _ = h.d.SafeByIntSlice(context.Background(), ids)
	_, _ = h.d.SafeByStringSlice(context.Background(), []string{raw})
	_, _ = h.d.UnsafeTemplate(context.Background(), raw, ids)
}
"#,
            ),
            (
                "dao/billboard_dao.go",
                r#"package dao

import (
	"context"
	"github.com/jmoiron/sqlx"
)

type BillboardDAO struct{ db *sqlx.DB }

func (d *BillboardDAO) SafeByIntSlice(ctx context.Context, playerIDs []int) ([]string, error) {
	query, args, err := sqlx.In("SELECT id FROM players WHERE RefId IN (?)", playerIDs)
	if err != nil {
		return nil, err
	}
	query = d.db.Rebind(query)
	var rows []string
	err = d.db.SelectContext(ctx, &rows, query, args...)
	return rows, err
}

func (d *BillboardDAO) SafeByStringSlice(ctx context.Context, names []string) ([]string, error) {
	query, args, err := sqlx.In("SELECT id FROM players WHERE name IN (?)", names)
	if err != nil {
		return nil, err
	}
	query = d.db.Rebind(query)
	var rows []string
	err = d.db.SelectContext(ctx, &rows, query, args...)
	return rows, err
}

func (d *BillboardDAO) UnsafeTemplate(ctx context.Context, filter string, playerIDs []int) ([]string, error) {
	query, args, err := sqlx.In("SELECT id FROM players WHERE "+filter+" AND RefId IN (?)", playerIDs)
	if err != nil {
		return nil, err
	}
	query = d.db.Rebind(query)
	var rows []string
	err = d.db.SelectContext(ctx, &rows, query, args...)
	return rows, err
}
"#,
            ),
        ]);
        assert!(
            !hits
                .iter()
                .any(|(p, l, _, _)| p == "dao/billboard_dao.go" && *l <= 30),
            "parameterized sqlx.In + Rebind must not FP: {hits:?}"
        );
        assert!(
            hits.iter()
                .any(|(p, l, cwe, _)| p == "dao/billboard_dao.go" && *l >= 32 && cwe == "CWE-89"),
            "tainted SQL template in sqlx.In must stay caught: {hits:?}"
        );
    }

    #[test]
    fn cross_file_return_taint_catches_open_redirect_and_respects_guards_and_fixed_host() {
        let hits = run_go_project(&[
            ("go.mod", "module example.com/admission\n\ngo 1.24\n"),
            (
                "resources/init.go",
                r#"package resources

import "example.com/admission/services"

var ForgotService services.ForgotPasswordService
"#,
            ),
            (
                "resources/handler.go",
                r#"package resources

import "github.com/gofiber/fiber/v2"

func ForgotUnsafe(ctx *fiber.Ctx) error {
	domain := ctx.Query("domain")
	hash := ctx.Query("hash")
	u, _ := ForgotService.BuildUnsafeURL(domain, hash)
	return ctx.Redirect(u, 303)
}

func ForgotFixedHost(ctx *fiber.Ctx) error {
	hash := ctx.Query("hash")
	u := ForgotService.BuildFixedHostURL(hash)
	return ctx.Redirect(u, 303)
}

func ForgotGuarded(ctx *fiber.Ctx) error {
	domain := ctx.Query("domain")
	u, err := ForgotService.BuildGuardedURL(domain)
	if err != nil {
		return err
	}
	return ctx.Redirect(u, 303)
}
"#,
            ),
            (
                "services/forgot.go",
                r#"package services

import (
	"errors"
	"fmt"
)

type ForgotPasswordService interface {
	BuildUnsafeURL(domain, hash string) (string, error)
	BuildFixedHostURL(hash string) string
	BuildGuardedURL(domain string) (string, error)
}

type ForgotPasswordServiceImpl struct{}

func (s *ForgotPasswordServiceImpl) BuildUnsafeURL(domain, hash string) (string, error) {
	uri := s.getUri(domain, hash)
	return fmt.Sprintf("https://%s", uri), nil
}

func (s *ForgotPasswordServiceImpl) getUri(domain, hash string) string {
	return domain + "/reset?h=" + hash
}

func (s *ForgotPasswordServiceImpl) BuildFixedHostURL(hash string) string {
	return fmt.Sprintf("https://casino.example.com/reset?h=%s", hash)
}

func (s *ForgotPasswordServiceImpl) BuildGuardedURL(domain string) (string, error) {
	if domain != "trusted.example.com" {
		return "", errors.New("forbidden")
	}
	return "https://" + domain, nil
}
"#,
            ),
        ]);
        assert!(
            hits.iter().any(|(p, l, cwe, state)| p == "resources/handler.go"
                && *l == 9
                && cwe == "CWE-601"
                && *state == Some(ReachState::FlowReported)),
            "multi-hop cross-file return-value open redirect must be caught with FlowReported: {hits:?}"
        );
        assert!(
            !hits
                .iter()
                .any(|(p, l, _, _)| p == "resources/handler.go" && *l > 11),
            "fixed-host and guarded return helpers must not FP: {hits:?}"
        );
    }
}
