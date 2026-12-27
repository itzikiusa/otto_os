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
    is_go_source_member, match_go_sink,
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
    param_sinks: Vec<GoParamSink>,
    edges: Vec<GoCallEdge>,
}

/// Maps `(pkg_dir, struct_name, field_name) -> (target_pkg_dir, target_type_name)`.
type StructFields = HashMap<(String, String, String), (String, String)>;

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

    // Pass 1: Read files and collect imports, struct field types, and factory return types.
    let mut parsed_files: Vec<(String, String, HashMap<String, String>, tree_sitter::Tree)> =
        Vec::with_capacity(go_files.len());
    let mut struct_fields: StructFields = HashMap::new();
    let mut fn_return_types: HashMap<(String, String), (String, String)> = HashMap::new();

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
        parsed_files.push((rel.clone(), source, imports, tree));
    }

    // Pass 2: Extract function summaries (param->sink and outgoing call edges) per file.
    let mut functions: HashMap<(String, String), GoFnSummary> = HashMap::new();
    // Map `(pkg, method_name)` -> unique `Type.method` when unambiguous in a package (handles interfaces!).
    let mut pkg_unique_methods: HashMap<(String, String), Option<String>> = HashMap::new();

    for (rel, source, imports, tree) in &parsed_files {
        let pkg = pkg_dir_of(rel);
        let root_node = tree.root_node();
        let mut cursor = root_node.walk();
        for node in root_node.named_children(&mut cursor) {
            if !matches!(node.kind(), "function_declaration" | "method_declaration") {
                continue;
            }
            let Some((fn_key, recv_info)) = go_fn_key(node, source) else {
                continue;
            };
            if let Some((_, mname)) = fn_key.split_once('.') {
                pkg_unique_methods
                    .entry((pkg.clone(), mname.to_owned()))
                    .and_modify(|entry| *entry = None)
                    .or_insert_with(|| Some(fn_key.clone()));
            }
            let summary = summarize_go_fn(
                rel,
                &pkg,
                node,
                recv_info,
                source,
                imports,
                &struct_fields,
                &fn_return_types,
            );
            functions.insert((pkg.clone(), fn_key), summary);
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

    let mut emitted: HashSet<(String, u64, &'static str)> = HashSet::new();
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
    receiver: Option<(String, String)>,
    vars: HashMap<String, GoFlowVal>,
    var_types: HashMap<String, (String, String)>,
    normalized_vars: HashSet<String>,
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
) -> GoFnSummary {
    let mut analyzer = GoFnAnalyzer {
        pkg,
        source,
        imports,
        struct_fields,
        fn_return_types,
        receiver,
        vars: HashMap::new(),
        var_types: HashMap::new(),
        normalized_vars: HashSet::new(),
        summary: GoFnSummary {
            file_rel: file_rel.to_owned(),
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
                    let val = r_node
                        .map(|r| self.eval_expr(r))
                        .unwrap_or(GoFlowVal::CLEAN);
                    let lname = self.text(l).trim();
                    if is_plain_ident(lname) && lname != "_" {
                        if r_node.is_some_and(|r| is_go_path_clean(self.text(r))) {
                            self.normalized_vars.insert(lname.to_owned());
                        }
                        if i == 0 {
                            if let Some(ty) = r_node.and_then(|r| self.infer_expr_type(r)) {
                                self.var_types.insert(lname.to_owned(), ty);
                            }
                        }
                        if i == 0 || rhs_nodes.len() > i {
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
                for ch in node.named_children(&mut c) {
                    let _ = self.eval_expr(ch);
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
            "for_statement"
            | "expression_switch_statement"
            | "expression_case"
            | "default_case" => {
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
            "identifier" => self
                .vars
                .get(self.text(node))
                .copied()
                .unwrap_or(GoFlowVal::CLEAN),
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
            "binary_expression" => {
                let l = node
                    .child_by_field_name("left")
                    .map(|n| self.eval_expr(n))
                    .unwrap_or(GoFlowVal::CLEAN);
                let r = node
                    .child_by_field_name("right")
                    .map(|n| self.eval_expr(n))
                    .unwrap_or(GoFlowVal::CLEAN);
                l.join(r)
            }
            "composite_literal" => {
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
                if let Some(body) = node.child_by_field_name("body") {
                    self.exec_node(body);
                }
                self.vars = saved_vars;
                self.var_types = saved_types;
                self.normalized_vars = saved_norm;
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
            "identifier" => self.var_types.get(self.text(node).trim()).cloned(),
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
            if !is_fixed_ssrf && !is_safe_exec {
                for rv in relevant {
                    if (rv.bits & ALL_PARAM_BITS) != 0 && rv.is_tainted_for(hit.mask) {
                        self.summary.param_sinks.push(GoParamSink {
                            param_bits: rv.bits & ALL_PARAM_BITS,
                            sanitized_mask: rv.sanitized,
                            sink_mask: hit.mask,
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
            }
        }

        // 2. Record outgoing call edges (same-package, cross-package, struct field, receiver method).
        if let Some((target_pkg, target_fn)) = self.resolve_go_callee(func_txt) {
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
        // String formatting & path building preserve taint (`fmt.Sprintf`, `filepath.Join`, `[]byte(...)`).
        if matches!(
            func_txt,
            "fmt.Sprintf"
                | "filepath.Join"
                | "filepath.Clean"
                | "path.Join"
                | "path.Clean"
                | "strings.TrimSpace"
                | "strings.ToLower"
                | "strings.ToUpper"
                | "strings.Replace"
                | "strings.ReplaceAll"
                | "string"
                | "[]byte"
        ) {
            return arg_vals
                .iter()
                .fold(GoFlowVal::CLEAN, |acc, &v| acc.join(v));
        }
        let mut combined = recv_val;
        for &av in &arg_vals {
            combined = combined.join(av);
        }
        combined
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
                        self.var_types.get(*owner).cloned()
                    }
                } else {
                    self.var_types.get(*owner).cloned()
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
}
